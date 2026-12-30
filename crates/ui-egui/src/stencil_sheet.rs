//! The Stencil section of a brush tool's Properties: the stencil's slot with its picker, its Tiling mode, and its placement beside a picture of where it sits in the view

use std::cell::Cell;
use std::ops::RangeInclusive;

use craft::behavior::IconId;
use craft::ui::buttons::IconButton;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _, clicked};
use craft::ui::display::Picture;
use craft::ui::display::PictureSize;
use craft::ui::form::{Field, FieldDecimals, SliderField};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::{ThumbAspect, ThumbSize};
use craft::ui::patterns::presets::PickerField;
use craft::ui::pickers::Select;
use craft::ui::primitives::ContentPainterCx;
use craft::ui::primitives::textures::Priority;
use craft::ui::sections::DropAction;
use craft::ui::value_drag::AngleDial;
use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Stroke, StrokeKind, TextureId, Ui, pos2, vec2};
use serde_json::{Value, json};
use texturecraft_engine::session::StencilState;

use crate::TextureCraftApp;
use crate::i18n::tr;
use crate::picker_group::PickerGroup;
use crate::picker_tab::PickerTab;
use crate::resource_picker;
use crate::resource_picker_item::ResourcePickerItem;
use crate::shelf::{Asset, ShelfDrag};
use crate::shelf_drop::{AssetZone, slot_takes};
use crate::stencil_choice::StencilChoice;
use crate::thumbs::AppThumbKey;

/// Scale = the image's height as a fraction of the view's
const SCALE_RANGE: RangeInclusive<f32> = 0.05..=4.0;

/// How far the Position sliders move the stencil's center from the middle of the view (NDC; -1..1 is the view)
const POSITION_RANGE: RangeInclusive<f32> = -2.0..=2.0;

/// The Rotation dial's range in degrees
const ROTATION_RANGE: RangeInclusive<f32> = 0.0..=360.0;

/// The view's outline in the placement picture
const VIEW_OUTLINE_WIDTH: f32 = 1.0;

/// Air between the placement picture's edge and the view drawn in it
const VIEW_INSET: f32 = 6.0;

/// A Tiling mode picture's cell: its share of the picture and the air between two cells
const TILE_CELL_FRACTION: f32 = 0.42;
const TILE_CELL_GAP: f32 = 2.0;

/// The Stencil section's body under the page's header: the slot, then, with a stencil set, Tiling mode, the placement and the overlay's opacity
pub(crate) fn stencil_section(app: &mut TextureCraftApp, ui: &mut Ui) {
    stencil_slot(app, ui);
    let Some(stencil) = app.session.tool.stencil.clone() else { return };

    let entries = [Entry::new(false, tr("No Tiling").to_owned()), Entry::new(true, tr("H and V Tiling").to_owned())];
    let picked = Cell::new(None);
    Field::new(tr("Tiling mode")).show(ui, |ui, _| {
        let tile = Select::new(tr("Tiling mode"), Bind::given(stencil.tile), &entries)
            .picture(|tile: &bool, cx: &ContentPainterCx, rect: Rect| paint_tiling(cx, rect, *tile))
            .show(ui)
            .events
            .committed()
            .copied();
        picked.set(tile);
    });
    if let Some(tile) = picked.get() {
        app.run("tool.stencil", json!({ "tile": tile }));
    }

    placement_rows(app, ui, &stencil);

    if let Some(opacity) = value_slider(ui, tr("Overlay opacity"), stencil.opacity, 0.0..=1.0, 2, None) {
        app.run("tool.stencil", json!({ "opacity": opacity }));
    }
}

/// The "Restore defaults" button of the Stencil header: puts the stencil back in the middle of the view; disabled while it is there or none is set
pub(crate) fn reset_button(app: &mut TextureCraftApp, ui: &mut Ui) {
    let start = app.session.tool.stencil.as_ref().map(|stencil| StencilState::new(&stencil.image));
    let moved = app.session.tool.stencil.as_ref().zip(start.as_ref()).is_some_and(|(stencil, start)| placement(stencil) != placement(start));
    let button = IconButton::new(IconId::new("reset")).label(tr("Restore defaults")).enabled(moved).show(ui);
    if clicked(&button)
        && let Some(start) = start
    {
        app.run("tool.stencil", json!({"center": start.center, "scale": start.scale, "rotation": start.rotation}));
    }
}

/// What the section's reset puts back: where the stencil sits, its size and its turn
fn placement(stencil: &StencilState) -> ([f32; 2], f32, f32) {
    (stencil.center, stencil.scale, stencil.rotation)
}

/// The slot showing the stencil's image; a click opens the picker of images, the clear part takes the stencil away, an image from the Assets panel dropped on it becomes the stencil
fn stencil_slot(app: &mut TextureCraftApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let current = app.session.tool.stencil.as_ref().map(|stencil| StencilChoice::Image(stencil.image.clone()));
    let has_stencil = current.is_some();
    let detail = if has_stencil { tr("Imported image") } else { tr("Pick an image to paint through") };
    let textures = ResourcePickerItem::textures(&app.session, StencilChoice::Import, |name| StencilChoice::Image(name.to_owned()));
    let tabs = [PickerTab { icon: IconId::new("frame_corners"), name: tr("Stencils"), groups: vec![PickerGroup { header: None, items: textures }] }];

    let mut output = None;
    let drop = DropAction::<ShelfDrag>::new(slot_takes(AssetZone::ImageSlot)).show(ui, |ui, _| {
        let shown = resource_picker::show(ui, tr("Stencil"), Bind::given(current.clone()), &tabs, &app.thumbs, |picker| {
            let picker = picker
                .field(PickerField::Card)
                .detail(detail)
                .tooltip(tr("S + left-drag rotates (with Shift in 15° steps), S + right-drag scales, S + middle-drag moves the stencil"));
            if has_stencil { picker.clear_part(tr("Clear stencil")) } else { picker }
        });
        if shown.picked.is_some() || shown.cleared {
            output = Some(shown);
        }
    });

    if let Some(shown) = output {
        match shown.picked {
            Some(StencilChoice::Import) => crate::menus::invoke(app, &ctx, "resource.import"),
            Some(StencilChoice::Image(name)) if current != Some(StencilChoice::Image(name.clone())) => {
                app.run("tool.stencil", json!({ "image": name }));
            }
            _ => {}
        }
        if shown.cleared {
            app.run("tool.stencil", json!({"clear": true}));
        }
    }
    if let Some(ShelfDrag { asset: Asset::Texture(name), .. }) = drop.output.dropped {
        app.run("tool.stencil", json!({ "image": name }));
    }
}

/// A slider field over `value` that reports the value an edit proposes: `decimals` shown and stepped, `unit` after the number
fn value_slider(ui: &mut Ui, label: &'static str, value: f32, range: RangeInclusive<f32>, decimals: usize, unit: Option<&'static str>) -> Option<f32> {
    let field = SliderField::new(label, Bind::given(f64::from(value)), f64::from(*range.start())..=f64::from(*range.end()))
        .step(10f64.powi(-(decimals as i32)))
        .field_decimals(FieldDecimals::Fixed(decimals));
    let field = match unit {
        Some(unit) => field.unit(unit),
        None => field,
    };
    field.show(ui).events.value().map(|edited| *edited as f32)
}

/// Scale, Rotation and Position X / Y beside a picture of the view with the stencil placed in it
fn placement_rows(app: &mut TextureCraftApp, ui: &mut Ui, stencil: &StencilState) {
    let image = app.session.images.get(&stencil.image).cloned();
    let view_aspect = app.session.viewport.x.max(1.0) / app.session.viewport.y.max(1.0);
    let image_aspect = image.as_ref().map_or(1.0, |image| image.width as f32 / image.height.max(1) as f32);
    let thumbs = &app.thumbs;

    let (scale, rotation, x, y) = (Cell::new(None), Cell::new(None), Cell::new(None), Cell::new(None));
    Row::new().fill_width().show(ui, |ui, _| {
        let picture = Picture::painter(tr("Stencil placement"), ThumbAspect::new(1, 1), |cx: &ContentPainterCx, rect: Rect| {
            let (well, panel, outline) =
                cx.with_draw(|draw| (draw.role(|c| c.surface.sunken).egui(), draw.role(|c| c.surface.panel).egui(), draw.role(|c| c.text.muted).egui()));
            cx.painter.rect_filled(rect, CornerRadius::ZERO, well);
            let view = fit(rect.shrink(VIEW_INSET), view_aspect);
            cx.painter.rect_filled(view, CornerRadius::ZERO, panel);
            // The picture's drawn width sizes the stencil texture; the store has no texture until its job ends
            let texture = image.as_ref().and_then(|image| thumbs.texture(cx.painter.ctx(), &AppThumbKey::stencil(image), rect.width(), Priority::VISIBLE));
            if let Some(texture) = texture {
                paint_stencil(&cx.painter.with_clip_rect(view), view, texture, stencil, image_aspect, Color32::WHITE, stencil.tile);
            }
            cx.painter.rect_stroke(view, CornerRadius::ZERO, Stroke::new(VIEW_OUTLINE_WIDTH, outline), StrokeKind::Inside);
        })
        .extent(PictureSize::Thumb(ThumbSize::Large));
        picture.show(ui);
        Stack::new().fill_width().show(ui, |ui, _| {
            let keep = |cell: &Cell<Option<f32>>, edit: Option<f32>| {
                if edit.is_some() {
                    cell.set(edit);
                }
            };
            keep(&scale, value_slider(ui, tr("Scale"), stencil.scale, SCALE_RANGE, 2, None));

            let dial = AngleDial::new(Bind::given(f64::from(stencil.rotation))).label(tr("Rotation angle")).range(0.0..=360.0).show(ui);
            keep(&rotation, dial.events.value().map(|edited| *edited as f32));
            keep(&rotation, value_slider(ui, tr("Rotation"), stencil.rotation, ROTATION_RANGE, 0, Some("°")));

            keep(&x, value_slider(ui, tr("Position X"), stencil.center[0], POSITION_RANGE, 2, None));
            keep(&y, value_slider(ui, tr("Position Y"), stencil.center[1], POSITION_RANGE, 2, None));
        });
    });

    let mut params = serde_json::Map::new();
    if let Some(scale) = scale.get() {
        params.insert("scale".into(), json!(scale));
    }
    if let Some(rotation) = rotation.get() {
        params.insert("rotation".into(), json!(rotation));
    }
    if x.get().is_some() || y.get().is_some() {
        params.insert("center".into(), json!([x.get().unwrap_or(stencil.center[0]), y.get().unwrap_or(stencil.center[1])]));
    }
    if !params.is_empty() {
        app.run("tool.stencil", Value::Object(params));
    }
}

/// The largest rect of `aspect` (width / height) centred in `outer`
fn fit(outer: Rect, aspect: f32) -> Rect {
    let width = outer.width().min(outer.height() * aspect);
    Rect::from_center_size(outer.center(), vec2(width, width / aspect.max(f32::EPSILON)))
}

/// The corners of the image's square in the stencil's own space, top left first and clockwise
const SQUARE: [(f32, f32); 4] = [(-1.0, 1.0), (1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)];

/// The point of the view `rect` at (`x`, `y`) in the view's space, which runs -1 to 1 from the bottom left
fn view_point(rect: Rect, x: f32, y: f32) -> Pos2 {
    pos2(rect.left() + (x * 0.5 + 0.5) * rect.width(), rect.top() + (0.5 - y * 0.5) * rect.height())
}

/// The corners (top left, top right, bottom right, bottom left) of the stencil's middle copy where it sits in the view `rect`
pub(crate) fn stencil_corners(rect: Rect, stencil: &StencilState, image_aspect: f32) -> [Pos2; 4] {
    let (center, half_size, rotation) = stencil.placement(image_aspect, rect.width() / rect.height().max(1.0));
    let (sine, cosine) = rotation.sin_cos();
    SQUARE.map(|(x, y)| {
        let (x, y) = (x * half_size[0], y * half_size[1]);
        view_point(rect, center[0] + x * cosine - y * sine, center[1] + x * sine + y * cosine)
    })
}

/// Paints the stencil's image where it sits in the view `rect`, `tint`ed: one copy, or every copy that reaches the view when `tiled`; returns the middle copy's corners (top left, top right, bottom right, bottom left)
pub(crate) fn paint_stencil(
    painter: &Painter,
    rect: Rect,
    texture: TextureId,
    stencil: &StencilState,
    image_aspect: f32,
    tint: Color32,
    tiled: bool,
) -> [Pos2; 4] {
    let corners = stencil_corners(rect, stencil, image_aspect);
    let (center, half_size, rotation) = stencil.placement(image_aspect, rect.width() / rect.height().max(1.0));
    let to_screen = |x: f32, y: f32| view_point(rect, x, y);
    let (sine, cosine) = rotation.sin_cos();

    let mut mesh = egui::Mesh::with_texture(texture);
    for ((x, y), corner) in SQUARE.into_iter().zip(corners) {
        let (position, local_x, local_y) = if tiled {
            // Map view corners back into stencil space so the sampler repeats at any scale
            let (dx, dy) = (x - center[0], y - center[1]);
            (to_screen(x, y), (dx * cosine + dy * sine) / half_size[0].max(f32::EPSILON), (dy * cosine - dx * sine) / half_size[1].max(f32::EPSILON))
        } else {
            (corner, x, y)
        };
        let uv = pos2(0.5 + local_x * 0.5, 0.5 - local_y * 0.5);
        mesh.vertices.push(egui::epaint::Vertex { pos: position, uv, color: tint });
    }

    mesh.indices.extend([0, 1, 2, 0, 2, 3]);
    painter.add(egui::Shape::mesh(mesh));
    corners
}

/// A Tiling mode's picture: one square for No Tiling, four for H and V Tiling
fn paint_tiling(cx: &ContentPainterCx, rect: Rect, tile: bool) {
    let color = cx.ink();
    let cell = rect.width() * TILE_CELL_FRACTION;
    if !tile {
        cx.painter.rect_filled(Rect::from_center_size(rect.center(), vec2(cell, cell)), CornerRadius::ZERO, color);
        return;
    }

    let half_step = (cell + TILE_CELL_GAP) / 2.0;
    for (direction_x, direction_y) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        let center = rect.center() + vec2(direction_x * half_step, direction_y * half_step);
        cx.painter.rect_filled(Rect::from_center_size(center, vec2(cell, cell)), CornerRadius::ZERO, color);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use craft::host::ManualJobs;
    use craft::ui::primitives::ThumbnailOptions;

    use super::*;
    use crate::thumbs::Thumbs;

    #[test]
    fn a_tiny_offset_tiled_stencil_repeats_across_the_placement_picture() {
        let ctx = egui::Context::default();
        let view = Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 200.0));
        let image = Arc::new(texturecraft_engine::compose::ImageRes::new(2, 8, vec![[1.0; 4]; 16], false));
        let stencil = StencilState { center: [2.0, 2.0], scale: 0.05, rotation: 90.0, tile: true, ..StencilState::new("offset") };
        let jobs = Arc::new(ManualJobs::new());
        let thumbs = Thumbs::with_stencil_queue(&ctx, Arc::default(), ThumbnailOptions::new().lanes(1).jobs(jobs.clone()));
        let key = AppThumbKey::stencil(&image);

        // A repaint can arrive before the stencil job finishes, so run the job between frames
        let request = |ui: &egui::Ui| thumbs.texture(ui.ctx(), &key, view.width(), Priority::VISIBLE);
        let mut first = ctx.run_ui(egui::RawInput::default(), |ui| {
            request(ui);
        });
        first.textures_delta.clear();
        assert!(jobs.run_next(), "the stencil store queued its image");

        let mut texture = None;
        let mut upload = ctx.run_ui(egui::RawInput::default(), |ui| texture = request(ui));
        let texture = texture.expect("the stencil store makes its texture");
        let options = upload.textures_delta.set.get(&texture).and_then(|set| set.first()).expect("the texture was uploaded").options;
        upload.textures_delta.clear();

        let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| {
            paint_stencil(ui.painter(), view, texture, &stencil, 0.25, Color32::WHITE, true);
        });
        let mesh = frame
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Mesh(mesh) if mesh.texture_id == texture => Some(mesh),
                _ => None,
            })
            .expect("the stencil picture");

        assert!(mesh.calc_bounds().contains_rect(view), "the rotated tiles reach the entire view");
        if mesh.vertices.iter().any(|vertex| !(0.0..=1.0).contains(&vertex.uv.x) || !(0.0..=1.0).contains(&vertex.uv.y)) {
            assert_eq!(options.wrap_mode, egui::TextureWrapMode::Repeat, "the image repeats outside its first tile");
        }
        frame.textures_delta.clear();
    }
}
