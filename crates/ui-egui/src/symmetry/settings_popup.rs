//! The symmetry settings popover: independent mirror and radial copies, their position and display

use craft::color_ui::ui::ColorPopoverKind;
use craft::ui::buttons::{Button, ToggleButton};
use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Picture, PictureSize};
use craft::ui::form::{FieldDecimals, SliderField};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::{ThumbAspect, ThumbSize};
use craft::ui::primitives::{ContentPainterCx, PaintShape, StrokeWidth};
use craft::ui::sections::Section;
use craft::ui::style::{Corners, DataColor, SurfaceKind};
use egui::{Color32, Rect, Ui, vec2};
use texturecraft_engine::paint::{FULL_TURN_DEGREES, MAX_RADIAL_COPIES, Symmetry};

use super::{DEFAULT_RADIAL_COUNT, movable_axes};
use crate::TextureCraftApp;
use crate::i18n::tr;
use crate::theme::AXIS_NAMES;

/// The Manipulator size slider's range
const MANIPULATOR_SIZES: std::ops::RangeInclusive<f64> = 0.1..=1.0;

/// Decimals of the axis position fields and of the Manipulator size field
const OFFSET_DECIMALS: usize = 2;
const SIZE_DECIMALS: usize = 1;

/// The popover's content. Brush settings go through the brush command on an edit only; display preferences are
/// written on their own edits
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut Ui) {
    let (minimum, maximum) = app.viewport_mesh_bounds.get(&app.session.mesh);
    let half_extent = (maximum - minimum) * 0.5;
    let mut edited = app.session.tool.brush.symmetry;
    let mut edits = false;

    Section::new(tr("Mirror symmetry")).show(ui, |ui, _| {
        Row::new().show(ui, |ui, _| {
            for (axis, name) in AXIS_NAMES.into_iter().enumerate() {
                let on = mirror(&mut edited, axis);
                if let Some(&checked) = Checkbox::new(Bind::given(*on)).label(name).id_salt(axis).show(ui).value() {
                    *on = checked;
                    edits = true;
                }
            }
        });
    });

    // Radial copies are on from two: turning them on gives the default count, turning them off none
    if let Some(&on) = Checkbox::new(Bind::given(edited.radial > 1)).label(tr("Radial symmetry")).show(ui).value() {
        edited.radial = if on { DEFAULT_RADIAL_COUNT } else { 0 };
        edits = true;
    }
    let radial = edited.radial > 1;

    if radial {
        let preview_color = super::view_overlay::color(app.ui.symmetry.color, u8::MAX);
        Section::new(tr("Radial settings")).show(ui, |ui, _| {
            let axis = RadioGroup::new(tr("Axis"), Bind::given(edited.axis)).show(ui, |ui, _| {
                Row::new().show(ui, |ui, _| {
                    for (axis, name) in AXIS_NAMES.into_iter().enumerate() {
                        Radio::new(axis as u8).label(name).show(ui);
                    }
                });
            });
            if let Some(&axis) = axis.output.value() {
                edited.axis = axis;
                edits = true;
            }

            Row::new().show(ui, |ui, _| {
                Stack::new().show(ui, |ui, _| {
                    let count = SliderField::new(tr("Count"), Bind::given(f64::from(edited.radial)), 2.0..=f64::from(MAX_RADIAL_COPIES))
                        .step(1.0)
                        .field_decimals(FieldDecimals::Fixed(0))
                        .show(ui);
                    if let Some(&count) = count.value() {
                        edited.radial = count.round().clamp(2.0, f64::from(MAX_RADIAL_COPIES)) as u8;
                        edits = true;
                    }

                    let span = SliderField::new(tr("Angle span"), Bind::given(f64::from(edited.angle_span)), 0.0..=f64::from(FULL_TURN_DEGREES))
                        .step(1.0)
                        .field_decimals(FieldDecimals::Fixed(0))
                        .show(ui);
                    if let Some(&span) = span.value() {
                        edited.angle_span = span as f32;
                        edits = true;
                    }
                });

                let copies = edited;
                Picture::painter(tr("Radial copies"), ThumbAspect::SQUARE, move |cx, rect| copies_preview(cx, rect, &copies, preview_color))
                    .extent(PictureSize::Thumb(ThumbSize::Large))
                    .show(ui);
            });
        });
    }

    let movable = movable_axes(&edited);
    Section::new(tr("Axis position")).show(ui, |ui, _| {
        for (axis, name) in AXIS_NAMES.into_iter().enumerate() {
            let range = f64::from(-half_extent[axis])..=f64::from(half_extent[axis]);
            let position = SliderField::new(name, Bind::given(f64::from(edited.offset[axis])), range)
                .field_decimals(FieldDecimals::Fixed(OFFSET_DECIMALS))
                .enabled(movable[axis])
                .id_salt(axis)
                .show(ui);
            if let Some(&position) = position.value() {
                edited.offset[axis] = position as f32;
                edits = true;
            }
        }

        // One button per axis: the plane goes back to the middle of the model
        Row::new().show(ui, |ui, _| {
            for (axis, name) in AXIS_NAMES.into_iter().enumerate() {
                let label = format!("{} {name}", tr("Center"));
                if Button::new(label).enabled(movable[axis]).id_salt(axis).show(ui).clicks != 0 {
                    edited.offset[axis] = 0.0;
                    edits = true;
                }
            }
        });

        ToggleButton::new(tr("Pick point"), Bind::bound(&mut app.picking_symmetry_plane)).enabled(movable.contains(&true)).show(ui);
    });

    Section::new(tr("Display")).show(ui, |ui, _| {
        let color = app.ui.symmetry.color;
        if let Some(edit) = crate::color_bar::color_bar(app, ui, tr("Symmetry color display"), None, color, ColorPopoverKind::Hanging) {
            app.ui.symmetry.color = edit.color;
        }
        if edited.x || edited.y || edited.z {
            check(ui, tr("Show plane"), &mut app.ui.symmetry.show_plane, true);
        }
        if radial {
            check(ui, tr("Show axis"), &mut app.ui.symmetry.show_axis, true);
        }
        check(ui, tr("Show intersection"), &mut app.ui.symmetry.show_intersection, true);
        check(ui, tr("Show cursor"), &mut app.ui.symmetry.show_cursor, true);
        let show_cursor = app.ui.symmetry.show_cursor;
        Stack::new().indent(1).show(ui, |ui, _| {
            check(ui, tr("Hide while painting"), &mut app.ui.symmetry.hide_while_painting, show_cursor);
        });
        check(ui, tr("Show axis position manipulator"), &mut app.ui.symmetry.show_manipulator, true);

        let size = SliderField::new(tr("Manipulator size"), Bind::given(f64::from(app.ui.symmetry.manipulator_size)), MANIPULATOR_SIZES)
            .field_decimals(FieldDecimals::Fixed(SIZE_DECIMALS))
            .enabled(app.ui.symmetry.show_manipulator)
            .show(ui);
        if let Some(&size) = size.value() {
            app.ui.symmetry.manipulator_size = size as f32;
        }
    });

    // `apply` sends the whole symmetry and does nothing when it matches the session's
    if edits {
        super::apply(app, edited);
    }
}

/// The mirror flag of `axis` (0 X, 1 Y, 2 Z)
fn mirror(symmetry: &mut Symmetry, axis: usize) -> &mut bool {
    match axis {
        0 => &mut symmetry.x,
        1 => &mut symmetry.y,
        _ => &mut symmetry.z,
    }
}

/// A display check box labelled `label` that writes `value` on its edit, enabled while `enabled`
fn check(ui: &mut Ui, label: &'static str, value: &mut bool, enabled: bool) {
    Checkbox::new(Bind::bound(value)).label(label).enabled(enabled).show(ui);
}

/// Where the radial copies go, on a dark well: the stroke in the well's ink on the right, its copies in `copy_color`
fn copies_preview(cx: &ContentPainterCx, rect: Rect, symmetry: &Symmetry, copy_color: Color32) {
    const RING_FRACTION: f32 = 0.32;
    const DOT_RADIUS: f32 = 3.0;
    const CROSS_HALF: f32 = 4.0;

    let center = rect.center();
    let ring = rect.width().min(rect.height()) * RING_FRACTION;
    let ink = cx.ink();
    cx.with_draw(|draw| {
        draw.surface(rect, SurfaceKind::Well, Corners::All);
        for copy in 0..symmetry.radial {
            // Screen y points down: positive angles turn counter-clockwise
            let angle = symmetry.radial_angle(copy);
            let at = center + vec2(angle.cos(), -angle.sin()) * ring;
            let dot = if copy == 0 { ink } else { copy_color };
            draw.data_fill(&PaintShape::Circle(at, DOT_RADIUS), DataColor::new(dot));
        }
        for arm in [vec2(CROSS_HALF, 0.0), vec2(0.0, CROSS_HALF)] {
            draw.stroke(&PaintShape::Path(vec![center - arm, center + arm]), StrokeWidth::Thin, DataColor::new(ink));
        }
    });
}
