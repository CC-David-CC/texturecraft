//! The Transform filter's rows: Scaling and Offset beside a preview of the moved tile, Tile Safe Rotation, Rotation, Repeat mode and Flip mode

use std::ops::RangeInclusive;

use craft::behavior::Mixed;
use craft::ui::contract::{Bind, Show as _, ShowContainer as _};
use craft::ui::display::{Picture, PictureSize};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::{ThumbAspect, ThumbSize};
use craft::ui::primitives::{ContentPainterCx, Revision};
use craft::ui::runtime::env::Label;
use craft::ui::text::{LinkMode, LinkedFields, LinkedLayout};
use egui::{Rect, Ui, pos2};
use serde_json::json;
use texturecraft_engine::core::{Filter, FlipMode, RepeatMode, TileTransform, UvWrap};

use crate::edit_merge::last_edit;
use crate::fill_pictures::{lattice_preview, wrap_picture};
use crate::filter_rows::shape::pictured_choice;
use crate::filter_rows::{FilterEdit, angle_row, toggle_row};
use crate::i18n::tr;
use crate::state::ViewLink;

/// What the Scaling track spans (a fill's Tiling track); typing reaches the filter's whole range
const SCALING_TRACK: RangeInclusive<f32> = 0.01..=5.0;

/// What the Offset track spans, in tiles: one tile either way covers every position of a repeating tile
const OFFSET_TRACK: RangeInclusive<f32> = -1.0..=1.0;

/// The decimals of the Scaling and Offset fields
const PAIR_DECIMALS: usize = 2;

/// What one linked slider pair of the rows reported in a pass
#[derive(Default)]
struct PairEdit {
    /// The values after the pass's last edit and whether it joins the undo step the gesture opened
    values: Option<([f32; 2], bool)>,
    /// The link toggle's new state, when it was clicked
    link: Option<bool>,
}

/// One pair of linked sliders named `label` over `track`, typing reaching `typed`; `linked` is the link toggle's state, `None` for a pair with no link
fn pair(
    ui: &mut Ui,
    label: &str,
    shown: [f32; 2],
    linked: Option<bool>,
    mode: LinkMode,
    (track, typed): (RangeInclusive<f32>, RangeInclusive<f32>),
) -> PairEdit {
    let values = shown.map(|value| Mixed::Same(Some(f64::from(value))));
    let widen = |range: &RangeInclusive<f32>| f64::from(*range.start())..=f64::from(*range.end());
    // PLAN: assumed `LinkedLayout::Sliders` with `track(range)` and `decimals(n)` (ruling 21, controls-w2), and `linkable(false)` for a pair without a link toggle
    let fields = LinkedFields::new(Label::from(label.to_owned()), Bind::given(values), Bind::given(linked.unwrap_or(false)))
        .mode(mode)
        .layout(LinkedLayout::Sliders)
        .track(widen(&track))
        .decimals(PAIR_DECIMALS)
        .range(widen(&typed));
    let fields = if linked.is_some() { fields } else { fields.linkable(false) };
    let shown_fields = fields.show(ui);
    let mut found = PairEdit::default();
    if let Some(on) = shown_fields.link.value().copied().filter(|on| Some(*on) != linked) {
        found.link = Some(on);
    }
    if let Some((parts, merge)) = last_edit(ui.ctx(), &shown_fields.edit.events) {
        let values: [f32; 2] = std::array::from_fn(|axis| match parts[axis] {
            Mixed::Same(Some(value)) => value as f32,
            _ => shown[axis],
        });
        found.values = Some((values, merge));
    }
    found
}

/// Draws the Transform filter's rows in the reference's order; false, without drawing, for any other filter
pub(crate) fn rows(ui: &mut Ui, edit: &mut FilterEdit<'_>, filter: &Filter) -> bool {
    let Filter::Transform(transform) = filter else { return false };
    let key = ViewLink::TransformScaling(edit.effect);
    let linked = edit.app.ui.property_views.links.get(&key).copied().unwrap_or(transform.scaling[0] == transform.scaling[1]);
    let (low, high) = TileTransform::SCALING;
    let reach = TileTransform::MAX_OFFSET;
    let (map, repeat) = (transform.affine(), transform.repeat == RepeatMode::HorizontallyAndVertically);
    let ([[a, b], [c, d]], [x, y]) = map;
    let revision = ([a, b, c, d, x, y].map(f32::to_bits), repeat);

    let (mut scaling, mut offset) = (PairEdit::default(), PairEdit::default());
    Row::new().show(ui, |ui, _| {
        Picture::painter(Label::from(tr("Tile preview").to_owned()), ThumbAspect::SQUARE, move |cx, rect| lattice_preview(cx, rect, map, repeat))
            .extent(PictureSize::Thumb(ThumbSize::Medium))
            .revision(Revision::of(&revision))
            .show(ui);
        Stack::new().show(ui, |ui, _| {
            scaling = pair(ui, tr("Scaling"), transform.scaling, Some(linked), LinkMode::Ratio, (SCALING_TRACK, low..=high));
            offset = pair(ui, tr("Offset"), transform.offset, None, LinkMode::Equal, (OFFSET_TRACK, -reach..=reach));
        });
    });

    // The flag is written only by the toggle, so an unlinked pair stays unlinked while its values happen to be equal
    if let Some(on) = scaling.link {
        edit.app.ui.property_views.links.insert(key, on);
    }
    if let Some((values, merge)) = scaling.values.filter(|(values, _)| *values != transform.scaling) {
        edit.set("scaling", json!(values), merge);
    }
    if let Some((values, merge)) = offset.values.filter(|(values, _)| *values != transform.offset) {
        edit.set("offset", json!(values), merge);
    }

    if let Some(on) = toggle_row(ui, tr("Tile Safe Rotation"), transform.tile_safe) {
        edit.set("tileSafeRotation", json!(on), false);
    }
    if let Some((degrees, merge)) = angle_row(ui, tr("Rotation"), transform.rotation) {
        edit.set("rotation", json!(degrees), merge);
    }
    if let Some(picked) = pictured_choice(ui, "Repeat mode", &RepeatMode::ALL, transform.repeat, RepeatMode::label, |mode, cx, rect| {
        wrap_picture(cx, rect, if mode == RepeatMode::None { UvWrap::None } else { UvWrap::Repeat });
    }) {
        edit.set("repeatMode", json!(picked.id()), false);
    }
    if let Some(picked) = pictured_choice(ui, "Flip mode", &FlipMode::ALL, transform.flip, FlipMode::label, flip_picture) {
        edit.set("flipMode", json!(picked.id()), false);
    }
    true
}

/// An L, turned over the way the flip mode turns the tile (no letters, so it reads in any language)
fn flip_picture(mode: FlipMode, cx: &ContentPainterCx, rect: Rect) {
    const L_SHAPE: [[f32; 2]; 6] = [[0.3, 0.2], [0.45, 0.2], [0.45, 0.65], [0.75, 0.65], [0.75, 0.8], [0.3, 0.8]];
    let [across, down] = mode.sides();

    // An L is not convex: two rectangles draw it
    let [top, _, joint, _, far, bottom] = L_SHAPE.map(|[u, v]| {
        let (u, v) = (if across { 1.0 - u } else { u }, if down { 1.0 - v } else { v });
        pos2(rect.left() + u * rect.width(), rect.top() + v * rect.height())
    });
    cx.painter.rect_filled(Rect::from_two_pos(top, pos2(joint.x, bottom.y)), 0, cx.ink());
    cx.painter.rect_filled(Rect::from_two_pos(joint, far), 0, cx.ink());
}
