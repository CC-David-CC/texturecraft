//! The bake bar: Bake, or the running bake's progress with Cancel and the preview choice, and the way back to painting

use craft::ui::bars::{Bar, BarKind};
use craft::ui::buttons::Button;
use craft::ui::contract::{Entry, Props as _, Show};
use craft::ui::display::{Progress, Text};
use craft::ui::layout::Placed;
use craft::ui::pickers::Select;
use craft::ui::style::Variant;
use egui::Ui;
use serde_json::json;
use texturecraft_engine::PreviewShow;
use texturecraft_engine::core::BakedMap;

use crate::TextureCraftApp;
use crate::i18n::{tr, trf};
use crate::state::Mode;

/// The narrowest 3D view of a split that keeps the bake bar; a narrower one leaves the bar to span both views.
pub(crate) const BAKE_PROGRESS_WIDTH: f32 = 220.0;

/// What the bar asks for in a pass.
pub(crate) enum BarOutput {
    /// Bake the texture sets the next bake includes.
    Bake,
    /// Stop the running bake.
    Cancel,
    /// Leave bake mode.
    Paint,
    /// Show another picture in the 3D view while the bake runs.
    Preview(PreviewShow),
}

impl BarOutput {
    /// Does what the bar's part asked for.
    pub(crate) fn apply(self, app: &mut TextureCraftApp) {
        match self {
            BarOutput::Bake => {
                let texture_sets = app.bakeable_sets();
                app.start_bake(texture_sets);
            }
            BarOutput::Cancel => app.cancel_bake(),
            // PLAN: no mode command exists at the base, so the mode is set as the old button did.
            BarOutput::Paint => app.ui.mode = Mode::Painting,
            BarOutput::Preview(show) => {
                app.run("bake.preview", json!({ "show": show.id() }));
            }
        }
    }
}

/// What the preview choice reads of the running bake.
struct PreviewChoice {
    show: PreviewShow,
    /// The maps of the set baking now, and whether each is finished.
    maps: Vec<(BakedMap, bool)>,
}

/// How many maps baking `texture_sets` makes, counted as the reference's Bake button counts them: checked maps × included UV tiles, per set
pub(crate) fn maps_to_bake(app: &TextureCraftApp, texture_sets: &[usize]) -> usize {
    texture_sets
        .iter()
        .filter_map(|index| app.session.doc.project.texture_sets.get(*index))
        .map(|set| {
            let tiles = if set.uv_tiles.is_empty() { 1 } else { set.uv_tiles.iter().filter(|tile| !set.bake_excluded_tiles.contains(tile)).count() };
            set.bake.maps.enabled().count() * tiles
        })
        .sum()
}

/// The bake bar for the bottom centre of the 3D view; its press or pick leaves in `out`
pub(crate) fn bar<'c>(app: &'c TextureCraftApp, out: &'c mut Option<BarOutput>) -> Option<Placed<'c>> {
    let progress = app.bake_progress();
    let maps = maps_to_bake(app, &app.bakeable_sets());
    let bake_label = trf("Bake ({n})", &[("n", &maps)]);
    let percent = progress.map(|fraction| trf("{percent}%", &[("percent", &format!("{:.0}", fraction * 100.0))]));
    // With live preview off the bake leaves the view alone, so there is nothing to pick
    let preview = app.session.bake_preview.as_ref().filter(|preview| !preview.keeps_view).map(|preview| PreviewChoice {
        show: preview.show,
        // Finished maps of the set baking now can be pinned; the others are still neutral
        maps: preview.current_set().map(|set| set.order.iter().map(|&map| (map, set.baked.maps.contains_key(&map))).collect()).unwrap_or_default(),
    });

    let body = move |ui: &mut Ui, _: &mut craft::ui::contract::BodyCx<'_>| {
        let mut output = None;
        if let Some(fraction) = progress {
            Progress::new(fraction).show(ui);
            if let Some(percent) = &percent {
                Text::new(percent.clone()).show(ui);
            }
            if Button::new(tr("Cancel")).show(ui).clicked() {
                output = Some(BarOutput::Cancel);
            }
            if let Some(show) = preview.as_ref().and_then(|preview| preview_select(ui, preview)) {
                output = Some(BarOutput::Preview(show));
            }
        } else if Button::new(bake_label.clone()).variant(Variant::PRIMARY).enabled(maps > 0).show(ui).clicked() {
            output = Some(BarOutput::Bake);
        }
        if Button::new(tr("Return to Painting Mode")).show(ui).clicked() {
            output = Some(BarOutput::Paint);
        }
        output
    };
    Some(Placed::container_with_output("bake_bar", Bar::new(tr("Bake"), BarKind::Tool), body, out))
}

/// The status line over the bar, while the bake has something to say
pub(crate) fn status<'c>(app: &'c TextureCraftApp) -> Option<Placed<'c>> {
    app.bake_status().map(|status| Placed::new("bake_status", Text::new(status.to_string())))
}

/// What the 3D view shows while a bake runs: the newest finished map, one finished map or the material; the pick, when there is one
fn preview_select(ui: &mut Ui, preview: &PreviewChoice) -> Option<PreviewShow> {
    let pinned = |map: BakedMap| trf("Mesh map: {map}", &[("map", &tr(crate::i18n::baked_map_label(map)))]);
    let mut entries = vec![Entry::new(PreviewShow::Follow, tr("Follow Newest Map"))];
    for &(map, done) in &preview.maps {
        let entry = Entry::new(PreviewShow::Pin(map), pinned(map)).enabled(done);
        entries.push(if done { entry } else { entry.disabled_reason(tr("Not baked yet")) });
    }
    entries.push(Entry::new(PreviewShow::Material, tr("Material")));

    let mut show = preview.show;
    Select::new(tr("Preview"), craft::ui::contract::Bind::bound(&mut show), &entries)
        .tooltip(tr(
            "What the 3D view shows while the bake runs: the newest finished map, one finished map, or the material. Maps not baked yet show a neutral value.",
        ))
        .show(ui);
    (show != preview.show).then_some(show)
}
