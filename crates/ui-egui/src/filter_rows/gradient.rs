//! The gradient filters' rows: Gradient Map, Gradient Curve and Gradient Dynamic.

use craft::color_ui::ui::ShownSpace;
use craft::color_ui::ui::gradient::{ColorStop, GradientEditor, GradientStops, StopRows, StopRules};
use craft::theme::Srgba;
use craft::ui::contract::{Bind, Entry, Show as _};
use craft::ui::pickers::Select;
use craft::ui::primitives::{ContentPainterCx, StrokeWidth}; // PLAN: assumed `StrokeWidth` is exported beside `ContentPainterCx`
use craft::ui::value_drag::SliderFill; // PLAN: assumed path of `SliderFill` (ct.C17)
use egui::{Rect, Shape, Stroke, Ui};
use serde_json::json;
use texturecraft_engine::core::{CurvePreset, Filter, GrayscaleMode};
use texturecraft_engine::filter_lib::{BLUR_INTENSITY_SLIDER_MAX, GRADIENT_QUANTITY_MIN};
use texturecraft_engine::texel::{linear_to_srgb, srgb_to_linear};

use super::{ChoiceLook, FilterEdit, card, choice_row, slider_row, toggle_row, whole_slider_row};
use crate::color_bar::picker_setup;
use crate::edit_merge::merged;
use crate::i18n::tr;

/// How many straight pieces a curve picture's line is drawn with
const CURVE_PICTURE_STEPS: usize = 30;

/// The rows of Gradient Map, Gradient Curve and Gradient Dynamic; false for any other filter
pub(crate) fn rows(ui: &mut Ui, edit: &mut FilterEdit<'_>, filter: &Filter) -> bool {
    match filter {
        Filter::GradientMap { .. } => gradient_map(ui, edit, filter),
        Filter::GradientCurve { preset, invert, balance, contrast } => gradient_curve(ui, edit, *preset, *invert, [*balance, *contrast]),
        Filter::GradientDynamic { vertical, position, .. } => gradient_dynamic(ui, edit, *vertical, *position),
        _ => return false,
    }
    true
}

/// Gradient Dynamic's Gradient Source: a uniform colour, one colour row
pub(crate) fn source(ui: &mut Ui, edit: &mut FilterEdit<'_>, color: [f32; 3]) {
    edit.color(ui, "color", tr("Gradient Source"), color);
}

/// The encoded stop colour of a stored linear colour
fn encode(linear: [f32; 3]) -> Srgba {
    Srgba::rgb(linear_to_srgb(linear[0]), linear_to_srgb(linear[1]), linear_to_srgb(linear[2]))
}

/// The stored linear colour of an encoded stop colour
fn decode(color: Srgba) -> [f32; 3] {
    [srgb_to_linear(color.r), srgb_to_linear(color.g), srgb_to_linear(color.b)]
}

/// Display Gradient (Debug), the Input Transformation card, then the Colors card
fn gradient_map(ui: &mut Ui, edit: &mut FilterEdit<'_>, filter: &Filter) {
    let Filter::GradientMap { colors: stored, positions, input, linear, debug, .. } = filter else { return };
    if let Some(shown) = toggle_row(ui, tr("Display Gradient (Debug)"), *debug) {
        edit.set("debug", json!(shown), false);
    }

    card(ui, "Input Transformation", true, |ui| {
        if let Some(mode) = choice_row(ui, tr("Grayscale Mode"), ChoiceLook::Select, &GrayscaleMode::ALL, input.mode, |mode| tr(mode.label())) {
            edit.set("grayscaleMode", json!(mode.id()), false);
        }
        let rows = [
            ("blur", "Blur Intensity", input.blur, BLUR_INTENSITY_SLIDER_MAX),
            ("balance", "Balance", input.balance, 1.0),
            ("contrast", "Contrast", input.contrast, 1.0),
        ];
        for (key, label, value, max) in rows {
            if let Some((value, merge)) = slider_row(ui, tr(label), value, 0.0..=max, 2, SliderFill::Start) {
                edit.set(key, json!(value), merge);
            }
        }
        if let Some(invert) = toggle_row(ui, tr("Invert"), input.invert) {
            edit.set("invert", json!(invert), false);
        }
    });

    card(ui, "Colors", true, |ui| colors(ui, edit, filter, stored, positions, *linear));
}

/// The Colors card: the ramp, Color Quantity and Blend Color in Linear
fn colors(ui: &mut Ui, edit: &mut FilterEdit<'_>, filter: &Filter, stored: &[[f32; 3]], positions: &[f32], linear: bool) {
    let used = filter.ramp_colors().to_vec();
    let count = used.len();

    // The colours beyond the quantity stay stored: an edit replaces only the stop it moved
    let mut stored_colors = stored.to_vec();
    stored_colors.extend(used.iter().skip(stored_colors.len()).copied());

    // An evenly spaced ramp (projects saved before) shows its places, and keeps them once one moves
    let last = count.saturating_sub(1).max(1) as f32;
    let places: Vec<f32> = (0..stored_colors.len()).map(|index| positions.get(index).copied().unwrap_or(index as f32 / last)).collect();

    // A stop's tag is its place in `used` plus one, so an edit finds its colour again however the stops reorder
    let mut order: Vec<usize> = (0..count).collect();
    order.sort_by(|a, b| places[*a].total_cmp(&places[*b]));
    let stops = GradientStops::new(order.iter().map(|&index| ColorStop::new(places[index], encode(used[index])).with_tag(index as u64 + 1)).collect());
    // The editor's sampler owns what it reads
    let ramp = filter.clone();
    let sampler = move |_: &GradientStops, at: f32| encode(ramp.ramp_at(at).unwrap_or([0.0; 3]));
    let output = GradientEditor::<()>::new(tr("Gradient").to_owned(), Bind::given(stops))
        .rules(StopRules::new(StopRows::ColorOnly).stops(count, count))
        .sampler(&sampler)
        .color_popover(true)
        .picker(picker_setup(ShownSpace::Encoded, None))
        .show(ui);

    let events: Vec<_> = output.edit.events.iter().cloned().collect();
    for (moved, merge) in merged(ui.ctx(), &events) {
        let mut new_colors = stored_colors.clone();
        let mut new_places = places.clone();
        for stop in &moved.color {
            let Some(index) = usize::try_from(stop.tag).ok().and_then(|tag| tag.checked_sub(1)).filter(|index| *index < count) else { continue };
            new_colors[index] = decode(stop.color);
            new_places[index] = stop.location;
        }
        let mut merge = merge;
        if new_colors != stored_colors {
            edit.set("colors", json!(new_colors), merge);
            merge = true;
        }
        if new_places != places {
            edit.set("positions", json!(new_places), merge);
        }
    }

    let range = f32::from(GRADIENT_QUANTITY_MIN)..=f32::from(Filter::MAX_GRADIENT_COLORS);
    if let Some((quantity, merge)) = whole_slider_row(ui, tr("Color Quantity"), count as f32, range) {
        edit.set("quantity", json!(quantity.round()), merge);
    }
    if let Some(shown) = toggle_row(ui, tr("Blend Color in Linear"), linear) {
        edit.set("linear", json!(shown), false);
    }
}

/// Gradient Curve: Preset (each drawn as its curve), Invert, Balance and Contrast
fn gradient_curve(ui: &mut Ui, edit: &mut FilterEdit<'_>, preset: CurvePreset, invert: bool, [balance, contrast]: [f32; 2]) {
    let entries: Vec<Entry<CurvePreset>> = CurvePreset::ALL.iter().map(|preset| Entry::new(*preset, tr(preset.label()).to_owned())).collect();
    let picked = Select::new(tr("Preset").to_owned(), Bind::given(preset), &entries)
        .picture(|preset: &CurvePreset, cx: &ContentPainterCx, rect: Rect| curve_picture(cx, rect, *preset))
        .show(ui)
        .value()
        .copied();
    if let Some(picked) = picked {
        edit.set("preset", json!(picked.id()), false);
    }
    if let Some(inverted) = toggle_row(ui, tr("Invert"), invert) {
        edit.set("invert", json!(inverted), false);
    }
    for (key, label, value) in [("balance", "Balance", balance), ("contrast", "Contrast", contrast)] {
        if let Some((value, merge)) = slider_row(ui, tr(label), value, 0.0..=1.0, 2, SliderFill::Start) {
            edit.set(key, json!(value), merge);
        }
    }
}

/// A curve preset's line in the ink of the surface it is drawn on, as wide as the theme's medium stroke
fn curve_picture(cx: &ContentPainterCx, rect: Rect, preset: CurvePreset) {
    let width = cx.stroke_width(StrokeWidth::Medium);
    let inner = rect.shrink(width);
    let points: Vec<egui::Pos2> = (0..=CURVE_PICTURE_STEPS)
        .map(|step| {
            let t = step as f32 / CURVE_PICTURE_STEPS as f32;
            egui::pos2(inner.left() + inner.width() * t, inner.bottom() - inner.height() * preset.at(t))
        })
        .collect();
    cx.painter.add(Shape::line(points, Stroke::new(width, cx.ink())));
}

/// Gradient Dynamic: Gradient Orientation and Gradient Input Position (its Gradient Source follows the filter's cards)
fn gradient_dynamic(ui: &mut Ui, edit: &mut FilterEdit<'_>, vertical: bool, position: f32) {
    if let Some(vertical) =
        choice_row(
            ui,
            tr("Gradient Orientation"),
            ChoiceLook::Segmented,
            &[false, true],
            vertical,
            |vertical| {
                if vertical { tr("Vertical") } else { tr("Horizontal") }
            },
        )
    {
        edit.set("orientation", json!(if vertical { "vertical" } else { "horizontal" }), false);
    }
    if let Some((value, merge)) = slider_row(ui, tr("Gradient Input Position"), position, 0.0..=1.0, 2, SliderFill::Start) {
        edit.set("position", json!(value), merge);
    }
}
