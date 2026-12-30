//! The simple filters' rows: Highpass and Grayscale Conversion

use craft::ui::value_drag::SliderFill;
use egui::Ui;
use serde_json::json;
use texturecraft_engine::core::{ConversionMode, Filter, GrayscaleConversion, HighpassSpace, ImageInput};
use texturecraft_engine::filter_lib::BLUR_INTENSITY_SLIDER_MAX;

use super::shape::slider_rows;
use super::{ChoiceLook, FilterEdit, choice_row, slider_row, toggle_row};
use crate::i18n::tr;

/// Draws the rows of Highpass and the grayscale filters; false, without drawing, for any other filter
pub(crate) fn rows(ui: &mut Ui, edit: &mut FilterEdit<'_>, filter: &Filter) -> bool {
    match filter {
        Filter::HighPass { radius, space, alpha } => highpass(ui, edit, *radius, *space, *alpha),
        Filter::GrayscaleConversion(conversion) => grayscale_conversion(ui, edit, conversion),
        Filter::Grayscale => grayscale_conversion(ui, edit, &GrayscaleConversion::of_luminance()),
        _ => return false,
    }
    true
}

/// Highpass: Color Space, Radius (in Blur Intensity's unit) and Apply To Alpha
fn highpass(ui: &mut Ui, edit: &mut FilterEdit<'_>, radius: f32, space: HighpassSpace, alpha: bool) {
    if let Some(picked) = choice_row(ui, tr("Color Space"), ChoiceLook::Select, &HighpassSpace::ALL, space, HighpassSpace::label) {
        edit.set("colorSpace", json!(picked.id()), false);
    }
    if let Some((shown, merge)) = slider_row(ui, tr("Radius"), radius / Filter::BLUR_INTENSITY, 0.0..=BLUR_INTENSITY_SLIDER_MAX, 2, SliderFill::Start) {
        edit.set("intensity", json!(shown), merge);
    }
    if let Some(on) = toggle_row(ui, tr("Apply To Alpha"), alpha) {
        edit.set("applyToAlpha", json!(on), false);
    }
}

/// The name of a Channel Input segment
fn channel_input_name(custom: bool) -> &'static str {
    if custom { "Custom Input" } else { "Current Channel" }
}

/// Grayscale Conversion: Channel Input (its Custom Input right under it), Invert, Balance, Contrast, Mode and the Channels Weights
fn grayscale_conversion(ui: &mut Ui, edit: &mut FilterEdit<'_>, conversion: &GrayscaleConversion) {
    if let Some(custom) = choice_row(ui, tr("Channel Input"), ChoiceLook::Segmented, &[false, true], conversion.custom_input, channel_input_name) {
        edit.set("channelInput", json!(if custom { "customInput" } else { "currentChannel" }), false);
    }
    if conversion.custom_input {
        edit.input_slot(ui, ImageInput::CUSTOM_INPUT, true);
    }
    if let Some(on) = toggle_row(ui, tr("Invert"), conversion.invert) {
        edit.set("invert", json!(on), false);
    }
    slider_rows(ui, edit, &[("balance", tr("Balance"), conversion.balance, 0.0..=1.0), ("contrast", tr("Contrast"), conversion.contrast, 0.0..=1.0)]);
    if let Some(picked) = choice_row(ui, tr("Mode"), ChoiceLook::Select, &ConversionMode::ALL, conversion.mode, ConversionMode::label) {
        edit.set("mode", json!(picked.id()), false);
    }
    if conversion.mode == ConversionMode::ChannelsWeights {
        let [red, green, blue, alpha] = conversion.weights;
        slider_rows(
            ui,
            edit,
            &[
                ("red", tr("Red"), red, 0.0..=1.0),
                ("green", tr("Green"), green, 0.0..=1.0),
                ("blue", tr("Blue"), blue, 0.0..=1.0),
                ("alpha", tr("Alpha"), alpha, 0.0..=1.0),
            ],
        );
    }
}
