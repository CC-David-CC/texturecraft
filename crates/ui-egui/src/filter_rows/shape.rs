//! The shape filters' rows: Threshold, Mirror, Mask Outline, Bevel, Bevel Smooth, Warp and Blur Slope

use std::ops::RangeInclusive;

use craft::behavior::Value;
use craft::ui::contract::{Bind, Entry, Show as _, ShowContainer as _};
use craft::ui::form::Field;
use craft::ui::pickers::Select;
use craft::ui::primitives::ContentPainterCx;
use craft::ui::runtime::env::Label;
use craft::ui::value_drag::SliderFill;
use egui::{Rect, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use texturecraft_engine::core::ImageInput;
use texturecraft_engine::core::{
    Bevel, BevelBlur, BevelCorner, BevelDirection, BevelSmooth, Filter, MaskOutline, Mirror, MirrorCorner, MirrorMode, OutlinePosition, SlopeBlending,
    SourceSlopeBlur, SourceWarp, ThresholdMode, WarpBlending, WarpMode, WarpSourceMode,
};
use texturecraft_engine::filter_lib::{BEVEL_SMOOTHING_MAX, DISTANCE_BEVEL_SMOOTHING_MAX, SMOOTH_DISTANCE_MAX, SOURCE_TILING_MAX, SOURCE_TILING_MIN};

use super::{ChoiceLook, FilterEdit, angle_row, card, choice_row, slider_in, slider_row, toggle_row};
use crate::i18n::tr;
use crate::seed_field::seed_field;

/// The display range for Blur Slope's source blur, stored on the shared 0..1 scale
const SLOPE_SOURCE_BLUR_DISPLAY_MAX: f32 = 20.0;

/// Where a blending picture's bar starts down its square (and ends as far from the bottom)
const SLOPE_BAR_TOP: f32 = 0.25;

/// How far each soft layer of the Blur picture's bar spreads past the bar (shares of the square), widest first
const SLOPE_BLUR_SPREADS: [f32; 4] = [0.12, 0.08, 0.04, 0.0];

/// How opaque the Blur picture's soft layers stack up to
const SLOPE_BLUR_LAYER_ALPHA: f32 = 0.45;

/// How much of a Blur layer's sideways spread it also grows up and down: half, so the smear reads wider than tall
const SLOPE_BLUR_VERTICAL_SHARE: f32 = 0.5;

/// How round a Blur layer's corners are, as a share of the square: soft, where the Min and Max bars are square
const SLOPE_BLUR_LAYER_ROUNDING: f32 = 0.04;

/// How much of the ink the picture's frame takes
const FRAME_INK_SHARE: f32 = 0.35;

/// The left and right ends of each slope blur mode's bar, as shares of the pictogram's width
const BLUR_BAR: (f32, f32) = (0.3, 0.62);
const MIN_BAR: (f32, f32) = (0.42, 0.58);
const MAX_BAR: (f32, f32) = (0.18, 0.82);

/// Draws the rows of the shape filters; false, without drawing, for any other filter
pub(crate) fn rows(ui: &mut Ui, edit: &mut FilterEdit<'_>, filter: &Filter) -> bool {
    match filter {
        Filter::Threshold { level, mode } => threshold(ui, edit, *level, *mode),
        Filter::Mirror(mirror) => mirror_rows(ui, edit, mirror),
        Filter::MaskOutline(outline) => mask_outline(ui, edit, outline),
        Filter::DistanceBevel(bevel) => bevel_rows(ui, edit, bevel),
        Filter::BevelSmooth(smooth) => bevel_smooth(ui, edit, smooth),
        Filter::SourceWarp(warp) => source_warp(ui, edit, warp),
        Filter::SourceSlopeBlur(slope) => slope_blur(ui, edit, slope),
        _ => return false,
    }
    true
}

/// A choice's shown name and its id, each read from the value
type NameAndId<T> = (fn(T) -> &'static str, fn(T) -> &'static str);

/// A choice among `all` setting `key` to the picked one's id
fn pick_key<T: Copy + PartialEq + Send + Sync + 'static>(
    ui: &mut Ui,
    edit: &mut FilterEdit<'_>,
    (label, key): (&str, &str),
    look: ChoiceLook,
    all: &[T],
    current: T,
    (name, id_of): NameAndId<T>,
) {
    if let Some(picked) = choice_row(ui, tr(label), look, all, current, name) {
        edit.set(key, json!(id_of(picked)), false);
    }
}

/// A choice with a picture per entry, drawn by `paint` into the row's and the face's thumbnail; the picked entry, if it changed
pub(crate) fn pictured_choice<T: Copy + PartialEq + Value + 'static>(
    ui: &mut Ui,
    label: &str,
    all: &[T],
    current: T,
    name: fn(T) -> &'static str,
    paint: impl Fn(T, &ContentPainterCx, Rect) + 'static,
) -> Option<T> {
    let entries: Vec<Entry<T>> = all.iter().map(|&value| Entry::new(value, tr(name(value)))).collect();
    let label = Label::from(tr(label).to_owned());
    let mut picked = None;
    Field::new(label.clone()).show(ui, |ui, _| {
        let shown =
            Select::new(label.clone(), Bind::given(current), &entries).picture(|value: &T, cx: &ContentPainterCx, rect: Rect| paint(*value, cx, rect)).show(ui);
        if let Some(value) = shown.events.value().copied().filter(|value| *value != current) {
            picked = Some(value);
        }
    });
    picked
}

/// The fill of a slider over `range`: from 0 when the range is signed, else from its start
pub(crate) fn range_fill(range: &RangeInclusive<f32>) -> SliderFill {
    if *range.start() < 0.0 { SliderFill::From(0.0) } else { SliderFill::Start }
}

/// Sliders setting `effect.set` keys: (key, label, value, range), signed ranges filling from 0
// PLAN: properties-w10 owns `filter_rows/mod.rs`, where this shared helper belongs; it moves there and this copy goes
pub(crate) fn slider_rows(ui: &mut Ui, edit: &mut FilterEdit<'_>, rows: &[(&str, &str, f32, RangeInclusive<f32>)]) {
    for (key, label, value, range) in rows {
        if let Some((value, merge)) = slider_row(ui, label, *value, range.clone(), 2, range_fill(range)) {
            edit.set(key, json!(value), merge);
        }
    }
}

/// Threshold: its level, then the Mode comparing a value with it (>, ≥, <, ≤)
fn threshold(ui: &mut Ui, edit: &mut FilterEdit<'_>, level: f32, mode: ThresholdMode) {
    if let Some((value, merge)) = slider_row(ui, tr("Threshold"), level, 0.0..=1.0, 2, SliderFill::Start) {
        edit.set("level", json!(value), merge);
    }
    pick_key(ui, edit, ("Mode", "mode"), ChoiceLook::Segmented, &ThresholdMode::ALL, mode, (ThresholdMode::sign, ThresholdMode::id));
}

/// Mirror: Display Debug and Mode, then the axis's offset and Invert switch, or the Corner Type of a corner mirror
fn mirror_rows(ui: &mut Ui, edit: &mut FilterEdit<'_>, mirror: &Mirror) {
    if let Some(debug) = toggle_row(ui, tr("Display Debug"), mirror.debug) {
        edit.set("displayDebug", json!(debug), false);
    }
    pick_key(ui, edit, ("Mode", "mode"), ChoiceLook::Select, &MirrorMode::ALL, mirror.mode, (MirrorMode::label, MirrorMode::id));
    let ([x_offset, y_offset], [x_invert, y_invert]) = (mirror.offset, mirror.invert);
    let (offset_key, offset_label, offset, invert_key, invert_label, invert) = match mirror.mode {
        MirrorMode::AxisX => ("axisXOffset", "Axis X Offset", x_offset, "invertAxisX", "Invert Axis X", x_invert),
        MirrorMode::AxisY => ("axisYOffset", "Axis Y Offset", y_offset, "invertAxisY", "Invert Axis Y", y_invert),
        MirrorMode::Corner => {
            pick_key(ui, edit, ("Corner Type", "cornerType"), ChoiceLook::Select, &MirrorCorner::ALL, mirror.corner, (MirrorCorner::label, MirrorCorner::id));
            return;
        }
    };
    if let Some((value, merge)) = slider_row(ui, tr(offset_label), offset, 0.0..=1.0, 2, SliderFill::Start) {
        edit.set(offset_key, json!(value), merge);
    }
    if let Some(on) = toggle_row(ui, tr(invert_label), invert) {
        edit.set(invert_key, json!(on), false);
    }
}

/// Mask Outline: Mask Position and Start From Black, then the band's Threshold, Width, Blur and Curve Shape
fn mask_outline(ui: &mut Ui, edit: &mut FilterEdit<'_>, outline: &MaskOutline) {
    pick_key(
        ui,
        edit,
        ("Mask Position", "maskPosition"),
        ChoiceLook::Segmented,
        &OutlinePosition::ALL,
        outline.position,
        (OutlinePosition::label, OutlinePosition::id),
    );
    if let Some(on) = toggle_row(ui, tr("Start From Black"), outline.from_black) {
        edit.set("startFromBlack", json!(on), false);
    }
    slider_rows(
        ui,
        edit,
        &[
            ("threshold", tr("Threshold"), outline.threshold, 0.0..=1.0),
            ("width", tr("Width"), outline.width, 0.0..=1.0),
            ("blur", tr("Blur"), outline.blur, 0.0..=1.0),
            ("curveShape", tr("Curve Shape"), outline.curve, -1.0..=1.0),
        ],
    );
}

/// The Bevel Wrap switch of a bevel
fn bevel_wrap(ui: &mut Ui, edit: &mut FilterEdit<'_>, wrap: bool) {
    if let Some(on) = toggle_row(ui, tr("Bevel Wrap"), wrap) {
        edit.set("wrap", json!(on), false);
    }
}

/// Bevel: Bevel Wrap, the signed Distance (inwards below 0), Corner Type, Smoothing and Blur Mode
fn bevel_rows(ui: &mut Ui, edit: &mut FilterEdit<'_>, bevel: &Bevel) {
    bevel_wrap(ui, edit, bevel.wrap);
    slider_rows(ui, edit, &[("distance", tr("Distance"), bevel.distance, -1.0..=1.0)]);
    pick_key(ui, edit, ("Corner Type", "cornerType"), ChoiceLook::Segmented, &BevelCorner::ALL, bevel.corner, (BevelCorner::label, BevelCorner::id));
    slider_rows(ui, edit, &[("smoothing", tr("Smoothing"), bevel.smoothing, 0.0..=DISTANCE_BEVEL_SMOOTHING_MAX)]);
    pick_key(ui, edit, ("Blur Mode", "blurMode"), ChoiceLook::Segmented, &BevelBlur::ALL, bevel.blur, (BevelBlur::label, BevelBlur::id));
}

/// Bevel Smooth: Direction, the ramp's Distance, Smoothing, Curve Offset and Shape, Mask Threshold, Distance Map Multiplier and Bevel Wrap
fn bevel_smooth(ui: &mut Ui, edit: &mut FilterEdit<'_>, smooth: &BevelSmooth) {
    pick_key(ui, edit, ("Direction", "direction"), ChoiceLook::Segmented, &BevelDirection::ALL, smooth.direction, (BevelDirection::label, BevelDirection::id));
    slider_rows(
        ui,
        edit,
        &[
            ("distance", tr("Distance"), smooth.distance, 0.0..=SMOOTH_DISTANCE_MAX),
            ("smoothing", tr("Smoothing"), smooth.smoothing, 0.0..=BEVEL_SMOOTHING_MAX),
            ("curveOffset", tr("Curve Offset"), smooth.curve_offset, -1.0..=1.0),
            ("curveShape", tr("Curve Shape"), smooth.curve_shape, -1.0..=1.0),
            ("maskThreshold", tr("Mask Threshold"), smooth.threshold, 0.0..=1.0),
            ("distanceMapMultiplier", tr("Distance Map Multiplier"), smooth.multiplier, 0.0..=1.0),
        ],
    );
    bevel_wrap(ui, edit, smooth.wrap);
}

/// Intensity with its "÷10" Divider chip beside its caption; the chip's list picks 1, 10, 100 or 1000
pub(crate) fn intensity_row(ui: &mut Ui, edit: &mut FilterEdit<'_>, key: &str, value: f32, range: RangeInclusive<f32>, divider: u16) {
    let entries: Vec<Entry<u16>> = Filter::DIVIDERS.iter().map(|&divider| Entry::new(divider, format!("÷{divider}"))).collect();
    let mut picked = None;
    let field = Field::new(tr("Intensity").to_owned()).trailing(|ui, _| {
        let shown = Select::new(Label::from(tr("Divider").to_owned()), Bind::given(divider), &entries).number_cell().show(ui);
        if let Some(value) = shown.events.value().copied().filter(|value| *value != divider) {
            picked = Some(value);
        }
    });
    if let Some((value, merge)) = slider_in(ui, field, value, range, 2, SliderFill::Start) {
        edit.set(key, json!(value), merge);
    }
    if let Some(divider) = picked {
        edit.set("divider", json!(divider), false);
    }
}

/// Warp and Blur Slope's Source Parameters: Source Mode (named `label` in the card) and its Custom Noise input slot
fn source_mode_row(ui: &mut Ui, edit: &mut FilterEdit<'_>, label: &str, mode: WarpSourceMode) {
    pick_key(ui, edit, (label, "sourceMode"), ChoiceLook::Select, &WarpSourceMode::ALL, mode, (WarpSourceMode::label, WarpSourceMode::id));
    if mode == WarpSourceMode::CustomNoise {
        edit.input_slot(ui, ImageInput::CUSTOM_NOISE, true);
    }
}

/// Warp: Seed, Warp Mode, Intensity with its Divider, the directional modes' Angle (Multi Directional's Directions, Blending Mode), then Source Parameters
fn source_warp(ui: &mut Ui, edit: &mut FilterEdit<'_>, warp: &SourceWarp) {
    if let Some(seed) = seed_field(ui, tr("Seed"), warp.seed) {
        edit.set("seed", json!(seed), false);
    }
    pick_key(ui, edit, ("Warp Mode", "warpMode"), ChoiceLook::Select, &WarpMode::ALL, warp.mode, (WarpMode::label, WarpMode::id));
    intensity_row(ui, edit, "intensity", warp.intensity, 0.0..=1.0, warp.divider);
    if warp.mode != WarpMode::Warp
        && let Some((degrees, merge)) = angle_row(ui, tr("Angle"), warp.angle)
    {
        edit.set("angle", json!(degrees), merge);
    }
    if warp.mode == WarpMode::MultiDirectional {
        if let Some(count) = choice_row(ui, tr("Directions"), ChoiceLook::Segmented, &SourceWarp::DIRECTIONS, warp.directions, direction_name) {
            edit.set("directions", json!(count), false);
        }
        pick_key(ui, edit, ("Blending Mode", "blendingMode"), ChoiceLook::Select, &WarpBlending::ALL, warp.blending, (WarpBlending::label, WarpBlending::id));
    }
    card(ui, tr("Source Parameters").to_owned(), true, |ui| {
        let source = &warp.source;
        source_mode_row(ui, edit, "Source Mode", source.mode);
        slider_rows(
            ui,
            edit,
            &[
                ("sourceBlur", tr("Source Blur"), source.blur, 0.0..=1.0),
                ("sourceBalance", tr("Source Balance"), source.balance, 0.0..=1.0),
                ("sourceContrast", tr("Source Contrast"), source.contrast, 0.0..=1.0),
                ("sourceTiling", tr("Source Tiling"), source.tiling, SOURCE_TILING_MIN..=SOURCE_TILING_MAX),
            ],
        );
    });
}

/// The count of a Directions segment: the number itself, which reads in any language
fn direction_name(count: u8) -> &'static str {
    match count {
        1 => "1",
        2 => "2",
        4 => "4",
        _ => "",
    }
}

/// Blur Slope: Seed, Intensity with its Divider, Blending Mode (each drawn as what it does to a bar), Quality, then Source Parameters
fn slope_blur(ui: &mut Ui, edit: &mut FilterEdit<'_>, slope: &SourceSlopeBlur) {
    if let Some(seed) = seed_field(ui, tr("Seed"), slope.seed) {
        edit.set("seed", json!(seed), false);
    }
    intensity_row(ui, edit, "intensity", slope.intensity, 0.0..=1.0, slope.divider);
    if let Some(picked) = pictured_choice(ui, "Blending Mode", &SlopeBlending::ALL, slope.blending, SlopeBlending::label, |blending, cx, rect| {
        slope_blending_picture(cx, rect, blending)
    }) {
        edit.set("blendingMode", json!(picked.id()), false);
    }
    slider_rows(ui, edit, &[("quality", tr("Quality"), slope.quality, 0.0..=1.0)]);
    card(ui, tr("Source Parameters").to_owned(), true, |ui| {
        let source = &slope.source;
        source_mode_row(ui, edit, "Source Type", source.mode);
        if let Some((shown, merge)) =
            slider_row(ui, tr("Blur"), source.blur * SLOPE_SOURCE_BLUR_DISPLAY_MAX, 0.0..=SLOPE_SOURCE_BLUR_DISPLAY_MAX, 2, SliderFill::Start)
        {
            edit.set("sourceBlur", json!(shown / SLOPE_SOURCE_BLUR_DISPLAY_MAX), merge);
        }
        slider_rows(
            ui,
            edit,
            &[
                ("sourceBalance", tr("Position"), source.balance, 0.0..=1.0),
                ("sourceContrast", tr("Contrast"), source.contrast, 0.0..=1.0),
                ("sourceTiling", tr("Source Tiling"), source.tiling, SOURCE_TILING_MIN..=SOURCE_TILING_MAX),
            ],
        );
    });
}

/// A light bar on the field after the slope pass: smeared (Blur), eaten away (Min) or grown (Max)
fn slope_blending_picture(cx: &ContentPainterCx, rect: Rect, blending: SlopeBlending) {
    let (painter, ink) = (&cx.painter, cx.ink());
    let bar = |left: f32, right: f32| {
        let (top, bottom) = (rect.top() + rect.height() * SLOPE_BAR_TOP, rect.top() + rect.height() * (1.0 - SLOPE_BAR_TOP));
        Rect::from_min_max(pos2(rect.left() + rect.width() * left, top), pos2(rect.left() + rect.width() * right, bottom))
    };
    let rounding = (rect.width() * SLOPE_BLUR_LAYER_ROUNDING).round().clamp(0.0, 255.0) as u8;
    match blending {
        SlopeBlending::Blur => {
            for (step, spread) in SLOPE_BLUR_SPREADS.iter().enumerate() {
                let share = (step + 1) as f32 / SLOPE_BLUR_SPREADS.len() as f32;
                let tint = ink.gamma_multiply(share * SLOPE_BLUR_LAYER_ALPHA);
                painter.rect_filled(
                    bar(BLUR_BAR.0 - spread, BLUR_BAR.1 + spread).expand2(vec2(0.0, spread * rect.height() * SLOPE_BLUR_VERTICAL_SHARE)),
                    rounding,
                    tint,
                );
            }
        }
        SlopeBlending::Min => {
            painter.rect_filled(bar(MIN_BAR.0, MIN_BAR.1), 0, ink);
        }
        SlopeBlending::Max => {
            painter.rect_filled(bar(MAX_BAR.0, MAX_BAR.1), 0, ink);
        }
    }

    // A hairline: one device pixel wide
    painter.rect_stroke(rect, 0, Stroke::new(painter.ctx().pixels_per_point().recip(), ink.gamma_multiply(FRAME_INK_SHARE)), StrokeKind::Inside);
}
