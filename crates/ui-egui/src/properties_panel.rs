//! The Properties panel: what the selected layer, mask or effect has to edit, else the paint tool's settings, under
//! jump tabs that stay put while the body scrolls. The docked tab and the right-click popup show the same panel.

mod height_mask;
mod path_list;
mod placed_fill;

use std::cell::{Cell, RefCell};

use craft::behavior::IconId;
use craft::theme::variant::Tone;
use craft::ui::contract::{LabelScheme, PastEnd, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Shade, Text};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::primitives::IconSpec;
use craft::ui::sections::{JumpSection, JumpTabs, Panel};
use egui::Ui;
use serde_json::json;
use texturecraft_engine::core::{Channel, EffectKind, Layer, LayerId, LayerKind, Project, Projection, Sampling, Source};
use texturecraft_engine::{StackTarget, Tool};

use crate::TextureCraftApp;
use crate::i18n::{n_, tr};
use crate::tabbed_page::TabbedPage;

/// The Properties tab title: what the panel edits
pub(crate) fn properties_title(app: &TextureCraftApp) -> String {
    if !app.session.project_open {
        return tr("Properties").to_string();
    }

    let project = &app.session.doc.project;
    let tool = app.session.tool.tool;
    let tool_usable = app.session.tool_usable(tool);
    let what = match (app.session.selected_layer().and_then(|id| project.layers.get(&id)), app.session.target) {
        // Polygon fill keeps its own properties wherever it can fill
        _ if tool == Tool::PolygonFill && tool_usable => tr(tool.label()).to_string(),

        // Filters share a title even when the effect is renamed
        (Some(_), StackTarget::Effect(effect)) => project.effect(effect).map(|(_, found)| tr(effect_type_label(&found.kind)).to_string()).unwrap_or_default(),
        (Some(layer), StackTarget::Content) if matches!(layer.kind, LayerKind::Fill(_)) => tr("Fill").to_string(),
        (Some(layer), StackTarget::Content) if layer.is_group() => tr("Folder").to_string(),
        (Some(layer), StackTarget::Content) if layer.instance_source().is_some() => tr("Instance").to_string(),
        (Some(_), StackTarget::Mask) if !tool_usable => tr("Mask").to_string(),
        (None, _) if !tool_usable => return tr("Properties").to_string(),
        _ => tr(tool.label()).to_string(),
    };
    format!("{} - {what}", tr("Properties"))
}

/// The name of effect type `kind` in the Properties title
fn effect_type_label(kind: &EffectKind) -> &'static str {
    match kind {
        EffectKind::Filter(_) => n_("Filter"),
        other => other.name(),
    }
}

/// The Properties panel in `ui`: the jump tabs of the page it shows (with the brush preview under the tool's), then
/// its scrolling body. `past_end` is the room after the body's end: the dock keeps it always, so its last section can
/// reach the top; the popup only while it scrolls, so a popup that fits its rows keeps their size.
pub(crate) fn properties(app: &mut TextureCraftApp, ui: &mut Ui, past_end: PastEnd) {
    let title = properties_title(app);
    let selection = properties_selection(app);
    let project = app.session.project_id;
    let page = tabbed_page(app);
    let sections = page.map(|page| jump_sections(app, page)).unwrap_or_default();

    // The strip reads the app and the body edits it; `Panel::show` runs the strip before the body and never both at
    // once, so a failed borrow is a bug in that order, not a state to paint around
    let app = RefCell::new(app);
    // The section a tab click revealed this pass: the body's `JumpTabs::section` calls reveal it
    let jumped = Cell::new(None);
    let _ = Panel::new(title)
        .labels(LabelScheme::Inspector)
        // Both hosts salt by the same selection: their own scopes keep their scroll states apart. The project's id
        // joins it, as layer ids restart in each project: a new project's layer starts at the top, not at the place
        // an old project's layer of the same id was left (main cleared its offsets on a project replace)
        .id_salt((project, selection))
        .past_end(past_end)
        .strip(|ui, cx| {
            if !sections.is_empty() {
                jumped.set(JumpTabs::new(&sections).show_in_strip(ui, cx).jumped);
            }
            if page == Some(TabbedPage::Tool) {
                let Ok(app) = app.try_borrow() else {
                    debug_assert!(false, "the strip and the body of the Properties panel never run together");
                    return;
                };
                crate::tool_page::brush_preview_band(&app, ui);
            }
        })
        .show(ui, |ui, _| {
            let Ok(mut app) = app.try_borrow_mut() else {
                debug_assert!(false, "the strip and the body of the Properties panel never run together");
                return;
            };
            properties_contents(&mut app, ui, jumped.get());
        });
}

/// The layer and target the panel shows, or `None` for the polygon fill tool's own settings: the panel's id salt, so
/// each selection keeps its own scroll offset
fn properties_selection(app: &TextureCraftApp) -> Option<(LayerId, StackTarget)> {
    // Disabled polygon fill shows the selected layer's settings
    if app.session.tool.tool == Tool::PolygonFill && app.session.tool_usable(Tool::PolygonFill) {
        return None;
    }

    app.session.selected_layer().map(|layer| (layer, app.session.target))
}

/// The jump tabs over `page`, keyed by the titles of the sections the page's body shows
fn jump_sections(app: &TextureCraftApp, page: TabbedPage) -> Vec<JumpSection<&'static str>> {
    match page {
        TabbedPage::Fill { mask } => {
            // A mask fill reads one gray; a fill layer paints a material
            let last = if mask { (tr("Grayscale"), "square_half") } else { (tr("Material"), "contrast") };
            [(tr("Fill"), "adjustments"), (tr("Symmetry"), "flip_horizontal"), last]
                .into_iter()
                .map(|(key, icon)| JumpSection::new(key, key, IconSpec::svg(IconId::new(icon))))
                .collect()
        }
        TabbedPage::Tool => crate::tool_page::tool_jump_sections(app),
    }
}

/// The page under the panel's jump tabs, if it shows one
fn tabbed_page(app: &TextureCraftApp) -> Option<TabbedPage> {
    if !app.session.project_open || app.session.tool.tool == Tool::PolygonFill && app.session.tool_usable(Tool::PolygonFill) {
        return None;
    }

    let project = &app.session.doc.project;
    let layer = app.session.selected_layer().and_then(|id| project.layers.get(&id));
    let tool_shown = match (layer, app.session.target) {
        (Some(layer), StackTarget::Content) if matches!(layer.kind, LayerKind::Fill(_)) => {
            return matches!(&layer.kind, LayerKind::Fill(fill) if fill.projection.placed().is_none()).then_some(TabbedPage::Fill { mask: false });
        }
        (Some(_), StackTarget::Effect(effect)) => match project.effect(effect).map(|(_, effect)| &effect.kind) {
            Some(EffectKind::Paint | EffectKind::Path(_)) => true,
            _ => return mask_fill_of(project, effect).map(|_| TabbedPage::Fill { mask: true }),
        },
        (Some(layer), StackTarget::Content) => !layer.is_group() && layer.instance_source().is_none(),
        _ => true,
    };

    // Everything else shows the tool's sections where the tool can paint
    (tool_shown && app.session.tool_usable(app.session.tool.tool)).then_some(TabbedPage::Tool)
}

/// Effect `effect`'s source, projection and sampling when it is a mask fill the Properties panel lays out like a fill (a decal's placed fill keeps its own rows)
pub(crate) fn mask_fill_of(project: &Project, effect: LayerId) -> Option<(&Source, &Projection, Sampling)> {
    match &project.effect(effect)?.1.kind {
        EffectKind::Fill { source, projection, sampling } if projection.placed().is_none() => Some((source, projection, *sampling)),
        _ => None,
    }
}

/// What the Properties panel edits: polygon fill's own settings, the selected effect, fill, folder, instance or mask, else the tool (or a hint to select a layer when it can't act). `jumped` is the section the jump tabs just revealed.
pub(crate) fn properties_contents(app: &mut TextureCraftApp, ui: &mut Ui, jumped: Option<&'static str>) {
    if !app.session.project_open {
        let _ = Notice::new(Tone::Info, tr("No properties found")).layout(NoticeLayout::Centred).show(ui);
        return;
    }

    let selected = app.session.selected_layer();
    let tool = app.session.tool.tool;
    let tool_usable = app.session.tool_usable(tool);

    match (selected.and_then(|id| app.session.project().layers.get(&id)), app.session.target) {
        // Polygon fill keeps its own settings on any target it can fill
        _ if tool == Tool::PolygonFill && tool_usable => crate::polygon_fill_panel::show(app, ui),
        (Some(layer), StackTarget::Effect(effect)) if mask_fill_of(&app.session.doc.project, effect).is_some() => {
            let layer_id = layer.id;
            // PLAN: assumed `jumped: Option<&'static str>` as the last parameter (decision 13, properties-w6)
            crate::mask_fill_panel::mask_fill_properties(app, ui, layer_id, effect, jumped);
        }
        (Some(layer), StackTarget::Effect(effect)) => {
            let layer_id = layer.id;
            effect_properties(app, ui, layer_id, effect.0, jumped);
        }
        (Some(layer), StackTarget::Content) if matches!(layer.kind, LayerKind::Fill(_)) => {
            let snapshot = layer.clone();
            fill_properties(app, ui, &snapshot, jumped);
        }
        (Some(layer), StackTarget::Content) if layer.is_group() => crate::folder_properties::folder_properties(app, ui, layer.id),
        (Some(layer), StackTarget::Content) if layer.instance_source().is_some() => {
            let snapshot = layer.clone();
            crate::instance_properties::instance_properties(app, ui, &snapshot);
        }
        (Some(layer), StackTarget::Mask) => {
            let layer_id = layer.id;

            // Saved height masks can still be turned off here
            if app.session.doc.project.content_layer(layer_id).is_some_and(|content| content.height_mask.enabled) {
                height_mask::section(app, ui, layer_id);
            }
            if tool_usable {
                crate::tool_page::tool_page(app, ui, jumped);
            }
        }
        (None, _) if !tool_usable => {
            let _ = Text::new(tr("Select a layer to paint on")).shade(Shade::Muted).show(ui);
        }
        _ => crate::tool_page::tool_page(app, ui, jumped),
    }
}

/// A fill layer's Fill, Symmetry and Material sections, over the channels the layer paints
fn fill_properties(app: &mut TextureCraftApp, ui: &mut Ui, layer: &Layer, jumped: Option<&'static str>) {
    let LayerKind::Fill(fill) = &layer.kind else { return };
    let on: Vec<Channel> = layer.channels.keys().copied().collect();
    // PLAN: assumed `jumped: Option<&'static str>` as the last parameter (decision 13, properties-w5)
    crate::fill_panel::fill_properties(app, ui, fill, &json!({"layer": layer.id.0}), &on, layer.id, jumped);
}

/// The properties of effect `effect` of `layer`: each kind's own settings
pub(crate) fn effect_properties(app: &mut TextureCraftApp, ui: &mut Ui, layer: LayerId, effect: u64, jumped: Option<&'static str>) {
    let effect_id = LayerId(effect);
    let project = &app.session.doc.project;
    let (Some(layer), Some(effect)) = (project.layers.get(&layer).cloned(), project.effect(effect_id).map(|(_, found)| found.clone())) else {
        return;
    };
    let id = effect_id.0;

    match &effect.kind {
        EffectKind::Generator(generator) => crate::generator_panel::generator_properties(app, ui, layer.id, id, generator),
        EffectKind::Levels(levels) => crate::levels_properties::levels_properties(app, ui, &layer, effect_id, levels),
        // PLAN: assumed `jumped: Option<&'static str>` as the last parameter of both bodies (decision 13, properties-w6, properties-w5)
        EffectKind::Fill { source, projection, .. } => placed_fill::placed_fill_properties(app, ui, &layer, effect_id, source, projection, jumped),
        EffectKind::Material(fill) => {
            let enabled: Vec<Channel> = fill.sources.keys().copied().collect();
            crate::fill_panel::fill_properties(app, ui, fill, &json!({"effect": id}), &enabled, layer.id, jumped);
        }
        EffectKind::Anchor => crate::anchor_properties::anchor_properties(app, ui, effect_id, &effect.name),
        EffectKind::Paint => {
            let hint = if layer.content_effects.iter().any(|content| content.id == effect_id) {
                tr("Paint on the mesh to edit the layer content.")
            } else {
                tr("Paint on the mesh to edit this mask.")
            };
            let _ = Text::new(hint).shade(Shade::Muted).show(ui);
            if app.session.tool_usable(app.session.tool.tool) {
                crate::tool_page::tool_page(app, ui, jumped);
            }
        }
        EffectKind::Path(paths) => {
            path_list::path_list(app, ui, effect_id, paths.len());
            if app.session.tool_usable(app.session.tool.tool) {
                crate::tool_page::tool_page(app, ui, jumped);
            }
        }
        EffectKind::Filter(filter) => crate::filter_properties::filter_properties(app, ui, effect_id, filter),
        EffectKind::ColorSelection(selection) => crate::color_selection_editor::color_selection_properties(app, ui, effect_id, selection),
        EffectKind::Compare { op, value, tolerance, left, right, channel, hardness } => {
            let settings = crate::compare_settings::CompareSettings {
                op: *op,
                constant: *value,
                tolerance: *tolerance,
                left: *left,
                right: *right,
                channel: *channel,
                hardness: *hardness,
            };
            crate::compare_properties::compare_properties(app, ui, &layer, effect_id, settings);
        }
    }
}
