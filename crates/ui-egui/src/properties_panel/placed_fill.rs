//! A placed fill effect's Properties: its Fill section (the grayscale source card, then the rows of the source it reads) and, for an image, the projection rows with their UV transformations

use std::ops::RangeInclusive;

use craft::behavior::Mixed;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Shade, Text};
use craft::ui::form::Field;
use craft::ui::pickers::Select;
use craft::ui::sections::{JumpTabs, Section};
use craft::ui::text::{LinkMode, LinkedFields};
use craft::ui::value_drag::SliderFill;
use egui::Ui;
use serde_json::{Value, json};
use texturecraft_engine::core::{Layer, LayerId, Projection, Source};

use crate::TextureCraftApp;
use crate::dock::with;
use crate::edit_merge::merged;
use crate::fill_material_panel::source_card;
use crate::filter_rows::slider_row;
use crate::i18n::{n_, tr, trf};
use crate::source_slot::SourceSlot;
use crate::state::ViewLink;

/// Slider range of a fill's scale or tiling
const FILL_SCALE_RANGE: RangeInclusive<f32> = 0.01..=20.0;

/// Slider range of a UV fill's rotation, a full turn
const FILL_ROTATION_DEGREES_RANGE: RangeInclusive<f32> = 0.0..=360.0;

/// Slider range of a fill's UV offset and world offset, one texture or mesh width either way
const FILL_OFFSET_RANGE: RangeInclusive<f32> = -1.0..=1.0;

/// Tri-planar hardness, the exponent weighting the three projections; `layer.fill.projection` clamps to the same range
const TRIPLANAR_HARDNESS_RANGE: RangeInclusive<f32> = 1.0..=64.0;

/// The projections a placed fill offers: the `projection` param of `effect.set` and the label `Projection::label` gives it
const PROJECTION_KINDS: [(&str, &str); 5] = [
    ("uv", n_("UV projection")),
    ("triplanar", n_("Tri-planar projection")),
    ("planar", n_("Planar projection")),
    ("spherical", n_("Spherical projection")),
    ("cylindrical", n_("Cylindrical projection")),
];

/// The axes a planar or cylindrical projection runs along, by their `axis` param
const AXES: [&str; 3] = ["X", "Y", "Z"];

/// The Properties of placed fill effect `effect_id` of `layer`, reading `source` through `projection`; `jumped` is the section a jump tab revealed this pass
pub(crate) fn placed_fill_properties(
    app: &mut TextureCraftApp,
    ui: &mut Ui,
    layer: &Layer,
    effect_id: LayerId,
    source: &Source,
    projection: &Projection,
    jumped: Option<&'static str>,
) {
    let id = effect_id.0;
    let base = json!({"effect": id});
    let no_anchors = crate::dock::project_effect_anchors_below(&app.session.doc.project, layer.id, effect_id).is_empty();

    // The rows hand back their edits, run once after the section shows: a measuring run of the body edits nothing
    // PLAN: assumed `JumpTabs::section(ui, &key, jumped: Option<&K>, estimate: Option<f32>, body)` with `K = &'static str` (decisions 13 and 14)
    let shown = JumpTabs::section(ui, &"fill", jumped.as_ref(), None, |ui| {
        Section::new(tr("Fill")).id_salt(("placed_fill", id)).show(ui, |ui, _| {
            // PLAN: note 9 lists the Value slider, the anchor channel Select and `pattern_properties` among this arm's rows, but pp.A8 `source_card` shows a Grayscale slot's uniform value, its content anchor's channel and its pattern's rows itself (fill_material_panel.rs:266-282), so this body adds only what the card does not
            source_card(app, ui, source, &base, SourceSlot::Grayscale, layer.id, false);

            let edits = match source {
                Source::Anchor { anchor, .. } if crate::dock::anchor_in_mask(app, *anchor) => {
                    // PLAN: `mask_anchor_enabled` is private in dock.rs (dock.rs:2370); layers-w5 keeps it as `pub(crate)` for this note
                    let note =
                        if crate::dock::mask_anchor_enabled(app, *anchor) == Some(false) { tr("Off") } else { tr("A mask anchor reads as its mask's gray.") };
                    Text::new(note).shade(Shade::Muted).show(ui);
                    Vec::new()
                }
                Source::Anchor { .. } => {
                    Text::new(tr("Colors read as gray. Add a levels or blur effect above to shape the result.")).shade(Shade::Muted).show(ui);
                    Vec::new()
                }
                Source::Image { .. } | Source::ImageTiles { .. } => projection_editor(app, ui, projection, id),
                Source::Uniform(_) | Source::Procedural { .. } => Vec::new(),
            };
            if no_anchors {
                Text::new(tr("Add an anchor point to a layer below to use its stack as a mask.")).shade(Shade::Muted).show(ui);
            }
            edits
        })
    });

    // Each edit sends only the fields it changed; the command keeps the others
    for fields in shown.and_then(|shown| shown.inner).unwrap_or_default() {
        app.run("effect.set", with(&base, fields));
    }
}

/// A placed fill's projection kind, axis and hardness, then its collapsible UV transformations: the `effect.set` fields of the pass's edits
fn projection_editor(app: &mut TextureCraftApp, ui: &mut Ui, projection: &Projection, effect: u64) -> Vec<Value> {
    let mut edits = Vec::new();
    if let Some(kind) = projection_select(ui, projection) {
        edits.push(json!({"projection": kind}));
    }
    if let Projection::Planar { axis, .. } | Projection::Cylindrical { axis, .. } = projection
        && let Some(picked) = axis_select(ui, *axis)
    {
        edits.push(json!({"axis": picked}));
    }
    if let Projection::Triplanar { sharpness, .. } = projection {
        let hardness = slider_row(ui, tr("Hardness"), *sharpness, TRIPLANAR_HARDNESS_RANGE, 1, SliderFill::Start);
        edits.extend(hardness.into_iter().map(|(sharpness, merge)| json!({"sharpness": sharpness, "merge": merge})));
    }

    // One id per fill so each keeps its own open or closed state
    let transform =
        Section::new(tr("UV transformations")).id_salt(("sec_fill_transform", effect)).show(ui, |ui, _| projection_transform(app, ui, projection, effect));
    edits.extend(transform.inner.unwrap_or_default());
    edits
}

/// The projection kind picked this pass, if it differs from `projection`'s
fn projection_select(ui: &mut Ui, projection: &Projection) -> Option<&'static str> {
    let entries: Vec<Entry<&'static str>> = PROJECTION_KINDS.into_iter().map(|(kind, label)| Entry::new(kind, tr(label))).collect();
    // A UV-tile or warp projection is none of the kinds offered: the face shows its own name until another is picked
    let current = PROJECTION_KINDS.into_iter().find(|(_, label)| *label == projection.label()).map_or("", |(kind, _)| kind);
    let picked = Field::new(tr("Projection")).show(ui, |ui, _| {
        Select::new(tr("Projection"), Bind::given(current), &entries).unlisted_label(tr(projection.label())).show(ui).events.committed().copied()
    });
    picked.inner.flatten().filter(|kind| *kind != current)
}

/// The axis a planar or cylindrical projection runs along: the one picked this pass, if it differs from `axis`
fn axis_select(ui: &mut Ui, axis: u8) -> Option<u8> {
    let entries: Vec<Entry<u8>> = (0u8..).zip(AXES).map(|(index, name)| Entry::new(index, name)).collect();
    let picked = Field::new(tr("Axis")).show(ui, |ui, _| Select::new(tr("Axis"), Bind::given(axis), &entries).show(ui).events.committed().copied());
    picked.inner.flatten().filter(|picked| *picked != axis)
}

/// A projection's UV transformations: tiling across and down (linked until unlinked), rotation and offset; a 3D projection's scale and world offset too. The `effect.set` fields of the pass's edits
fn projection_transform(app: &mut TextureCraftApp, ui: &mut Ui, projection: &Projection, effect: u64) -> Vec<Value> {
    let (tiling, rotation, offset, offset_key) = match projection {
        Projection::Uv { scale, rotation, offset } => (*scale, *rotation, *offset, "offset"),
        Projection::Triplanar { uv, .. }
        | Projection::Planar { uv, .. }
        | Projection::Spherical { uv, .. }
        | Projection::Cylindrical { uv, .. }
        | Projection::Warp { uv, .. } => (uv.tiling, uv.rotation, uv.offset, "uvOffset"),
        Projection::UvTile => return Vec::new(),
    };

    let mut edits = Vec::new();
    edits.extend(tiling_row(app, ui, tiling, effect).into_iter().map(|(tiling, merge)| json!({"tiling": tiling, "merge": merge})));
    let turned = slider_row(ui, tr("Rotation"), rotation, FILL_ROTATION_DEGREES_RANGE, 0, SliderFill::Start);
    edits.extend(turned.into_iter().map(|(rotation, merge)| json!({"rotation": rotation, "merge": merge})));
    edits.extend(offset_sliders(ui, ["U", "V"], offset).into_iter().map(|(offset, merge)| json!({offset_key: offset, "merge": merge})));

    match projection {
        Projection::Triplanar { scale, offset, .. } | Projection::Planar { scale, offset, .. } => {
            edits.extend(world_scale(ui, *scale));
            edits.extend(offset_sliders(ui, AXES, *offset).into_iter().map(|(offset, merge)| json!({"offset": offset, "merge": merge})));
        }
        Projection::Spherical { scale, .. } | Projection::Cylindrical { scale, .. } => edits.extend(world_scale(ui, *scale)),
        Projection::Uv { .. } | Projection::UvTile | Projection::Warp { .. } => {}
    }
    edits
}

/// Tiling across and down, linked so an edit of one sets both while the link is on; the link starts on for an even
/// tiling and is remembered per fill in the session's view state. The pass's tilings, each with its undo `merge` flag
fn tiling_row(app: &mut TextureCraftApp, ui: &mut Ui, tiling: [f32; 2], effect: u64) -> Vec<([f32; 2], bool)> {
    let key = ViewLink::LegacyTiling(effect);
    let mut linked = app.ui.property_views.links.get(&key).copied().unwrap_or(tiling[0] == tiling[1]);
    let was_linked = linked;
    let values = tiling.map(|value| Mixed::Same(Some(f64::from(value))));
    let shown = LinkedFields::new(tr("Tiling"), Bind::given(values), Bind::bound(&mut linked)).mode(LinkMode::Equal).range(wide(&FILL_SCALE_RANGE)).show(ui);
    if linked != was_linked {
        app.ui.property_views.links.insert(key, linked);
    }

    let events: Vec<_> = shown.edit.events.iter().cloned().collect();
    merged(ui.ctx(), &events)
        .into_iter()
        .map(|(parts, merge)| {
            // A part the edit left blank keeps the tiling shown this pass
            let [across, down] = [0, 1].map(|at| match parts.get(at) {
                Some(Mixed::Same(Some(value))) => *value as f32,
                _ => tiling[at],
            });
            ([across, down], merge)
        })
        .collect()
}

/// A 3D projection's scale, how many times its pattern fits across the mesh: the `effect.set` fields of the pass's edits
fn world_scale(ui: &mut Ui, scale: f32) -> Vec<Value> {
    slider_row(ui, tr("Scale"), scale, FILL_SCALE_RANGE, 2, SliderFill::Start)
        .into_iter()
        .map(|(scale, merge)| json!({"scale": scale, "merge": merge}))
        .collect()
}

/// A slider per offset component ("Offset U", …): the whole offset after each edit of the pass, with its undo `merge` flag
fn offset_sliders<const N: usize>(ui: &mut Ui, axes: [&str; N], mut values: [f32; N]) -> Vec<([f32; N], bool)> {
    let mut edits = Vec::new();
    for (at, axis) in axes.into_iter().enumerate() {
        let Some(current) = values.get(at).copied() else { continue };
        if let Some((value, merge)) = slider_row(ui, &trf("Offset {axis}", &[("axis", &axis)]), current, FILL_OFFSET_RANGE, 2, SliderFill::Start) {
            if let Some(slot) = values.get_mut(at) {
                *slot = value;
            }
            edits.push((values, merge));
        }
    }
    edits
}

/// `range` in the framework's `f64` values
fn wide(range: &RangeInclusive<f32>) -> RangeInclusive<f64> {
    f64::from(*range.start())..=f64::from(*range.end())
}
