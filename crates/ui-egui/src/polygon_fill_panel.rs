//! The polygon fill tool's settings: how it selects and fills, its blending, then what it fills with (the tool's
//! material, the gray of a mask, or why it cannot fill)

use craft::behavior::IconId;
use craft::ui::choice::{Checkbox, Segmented};
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _, SideLabel};
use craft::ui::display::{Shade, Text};
use craft::ui::form::{Field, SliderField};
use craft::ui::sections::Section;
use egui::Ui;
use serde_json::json;
use texturecraft_engine::brush_ranges::PERCENT;
use texturecraft_engine::core::LayerKind;
use texturecraft_engine::{FillHitTest, StackTarget};

use crate::TextureCraftApp;
use crate::i18n::{tr, trf};
use crate::layers_panel::targets_content;
use crate::material_sheet::{channel_value, gray_ramp};
use crate::tool_channel_pills;

/// The polygon fill section's body: Selection mode, Fill mode, Hit-test, Visible polygons only and Blending, then
/// the material, the mask gray or the note `polygon_fill_paints_mask` gives. Every change runs a command.
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut Ui) {
    Section::fixed(tr("Polygon fill")).show(ui, |ui, _| settings(app, ui));
}

/// The settings under the section's head.
fn settings(app: &mut TextureCraftApp, ui: &mut Ui) {
    // A click fills under it and a drag fills what its rectangle selects: one way to select, shown and not editable.
    let selection = [Entry::new((), tr("Rectangle fill")).icon(IconId::new("rect_dashed"))];
    Field::new(tr("Selection mode"))
        .side(SideLabel::new().info(tr("A click fills what is under it; a dragged rectangle fills what it selects as it grows")))
        .show(ui, |ui, _| {
            let _ = Segmented::new(tr("Selection mode"), Bind::given(()), &selection).read_only(true).show(ui);
        });

    Field::new(tr("Fill mode"))
        .side(
            SideLabel::new().info(tr("Triangle fills single triangles, Polygon whole quads and n-gons, Mesh the connected geometry, UV island the UV islands")),
        )
        .show(ui, |ui, _| crate::toolbar::fill_modes(app, ui));

    let hit_tests = [
        Entry::new(FillHitTest::Intersection, tr("Intersection: fill polygons the rectangle touches")).icon(IconId::new("squares_subtract")),
        Entry::new(FillHitTest::ContainedCenter, tr("Contained center: fill polygons whose center is in the rectangle"))
            .icon(IconId::new("selection_foreground")),
    ];
    let hit_test = app.session.tool.fill_hit_test;
    let picked = Field::new(tr("Hit-test"))
        .side(SideLabel::new().info(tr("How a rectangle selects polygons")))
        .show(ui, |ui, _| Segmented::new(tr("Hit-test"), Bind::given(hit_test), &hit_tests).show(ui).value().copied())
        .inner
        .flatten();
    if let Some(picked) = picked.filter(|picked| *picked != hit_test) {
        let name = match picked {
            FillHitTest::Intersection => "intersection",
            FillHitTest::ContainedCenter => "containedCenter",
        };
        app.run("tool.fillSelection", json!({"hitTest": name}));
    }

    let visible_only = app.session.tool.fill_visible_only;
    let checked = Field::new(tr("Visible polygons only"))
        .side(SideLabel::new().info(tr("Fill only polygons the camera sees (3D view)")))
        .show(ui, |ui, _| Checkbox::new(Bind::given(visible_only)).label(tr("On")).show(ui).value().copied())
        .inner
        .flatten();
    if let Some(checked) = checked.filter(|checked| *checked != visible_only) {
        app.run("tool.fillSelection", json!({"visibleOnly": checked}));
    }

    let opacity = f64::from(app.session.tool.brush.opacity * PERCENT);
    let blending = Section::new(tr("Blending"))
        .initially_open(false)
        .show(ui, |ui, _| SliderField::new(tr("Opacity"), Bind::given(opacity), 0.0..=f64::from(PERCENT)).step(1.0).show(ui).value().copied());
    if let Some(percent) = blending.inner.flatten() {
        app.run("tool.brush", json!({"opacity": percent}));
    }

    match polygon_fill_paints_mask(app) {
        Ok(false) => {
            Section::fixed(tr("Material")).show(ui, |ui, _| {
                for channel in tool_channel_pills::show(app, ui, tr("Channels"), None) {
                    channel_value(app, ui, channel);
                }
            });
        }
        Ok(true) => {
            let gray = app.session.tool.mask_value;
            // PLAN: assumed gray_ramp -> Option<(f32, bool)>, the bool being the gesture's merge flag (pt.T13, decision 12)
            let ramp = Section::fixed(tr("Grayscale")).show(ui, |ui, _| gray_ramp(ui, tr("Value"), gray, 0.0..=1.0));
            if let Some((gray, merge)) = ramp.inner.flatten() {
                app.run("tool.material", json!({"maskValue": gray, "merge": merge}));
            }
        }
        Err(note) => {
            Text::new(note).shade(Shade::Muted).show(ui);
        }
    }
}

/// What a polygon fill paints into now: `Ok(true)` a mask (gray), `Ok(false)` layer content (material), or a note on
/// why it can't fill
pub(crate) fn polygon_fill_paints_mask(app: &TextureCraftApp) -> Result<bool, String> {
    if app.session.quick_mask.editing {
        return Err(tr("Editing the quick mask: fills paint where painting is allowed. Press U to finish.").to_string());
    }

    let project = &app.session.doc.project;
    let Some(layer) = app.session.selected_layer().and_then(|id| project.layers.get(&id)) else {
        return Err(tr("Select a paint layer or a layer's mask to fill").to_string());
    };

    match app.session.target {
        StackTarget::Mask => Ok(true),
        StackTarget::Effect(_) => Ok(!targets_content(app)),
        StackTarget::Content => {
            let content = project.content_layer(layer.id).unwrap_or(layer);
            if matches!(content.kind, LayerKind::Paint) {
                Ok(false)
            } else {
                Err(trf("\"{layer}\" can't be filled: select a paint layer or a layer's mask", &[("layer", &layer.name)]))
            }
        }
    }
}
