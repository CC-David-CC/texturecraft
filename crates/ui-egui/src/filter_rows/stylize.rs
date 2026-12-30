//! The stylize filters' rows: Anisotropic Kuwahara, PBR Validate, Height To Normal and Color Match

use craft::ui::value_drag::SliderFill;
use egui::Ui;
use serde_json::json;
use texturecraft_engine::core::{
    AnisotropicKuwahara, ColorMatch, Filter, HeightToNormal, ImageInput, PbrValidate, SourceColorMode, TargetColorMode, ValidationMode,
};

use super::shape::slider_rows;
use super::{ChoiceLook, FilterEdit, angle_row, card, choice_row, slider_row, toggle_row, whole_slider_row};
use crate::i18n::tr;

/// The decimals Height To Normal's Normal Intensity shows
const INTENSITY_DECIMALS: usize = 2;

/// Draws the rows of the stylize filters; false, without drawing, for any other filter
pub(crate) fn rows(ui: &mut Ui, edit: &mut FilterEdit<'_>, filter: &Filter) -> bool {
    match filter {
        Filter::AnisotropicKuwahara(kuwahara) => anisotropic_kuwahara(ui, edit, kuwahara),
        Filter::PbrValidate(validate) => pbr_validate(ui, edit, validate),
        Filter::HeightToNormal(filter) => height_to_normal(ui, edit, filter),
        Filter::ColorMatch(matcher) => color_match(ui, edit, matcher),
        _ => return false,
    }
    true
}

/// The name of an Extract Direction segment
fn input_name(custom: bool) -> &'static str {
    if custom { "Custom Input" } else { "Current Channel" }
}

/// Anisotropic Kuwahara: Extract Direction (its Custom Input right under it), Radius, Smoothness, Sharpness, Tensor Smoothness, Anisotropy and its Angle
fn anisotropic_kuwahara(ui: &mut Ui, edit: &mut FilterEdit<'_>, kuwahara: &AnisotropicKuwahara) {
    if let Some(custom) = choice_row(ui, tr("Extract Direction"), ChoiceLook::Segmented, &[false, true], kuwahara.custom_input, input_name) {
        edit.set("extractDirection", json!(if custom { "customInput" } else { "currentChannel" }), false);
    }
    if kuwahara.custom_input {
        edit.input_slot(ui, ImageInput::CUSTOM_INPUT, true);
    }
    slider_rows(
        ui,
        edit,
        &[
            ("radius", tr("Radius"), kuwahara.radius, 0.0..=AnisotropicKuwahara::MAX_RADIUS),
            ("smoothness", tr("Smoothness"), kuwahara.smoothness, 0.0..=1.0),
            ("sharpness", tr("Sharpness"), kuwahara.sharpness, AnisotropicKuwahara::MIN_SHARPNESS..=1.0),
            ("tensorSmoothness", tr("Tensor Smoothness"), kuwahara.tensor_smoothness, 0.0..=1.0),
            ("anisotropy", tr("Anisotropy"), kuwahara.anisotropy, 0.0..=1.0),
        ],
    );
    if let Some((degrees, merge)) = angle_row(ui, tr("Anisotropy Angle"), kuwahara.angle) {
        edit.set("angle", json!(degrees), merge);
    }
}

/// The name of an Albedo Dark Range Threshold segment, by its index in `PbrValidate::ALBEDO_DARK`
fn dark_name(index: usize) -> &'static str {
    ["50 sRGB", "30 sRGB"].get(index).copied().unwrap_or_default()
}

/// The name of a Metal Reflectance Range segment, by its index in `PbrValidate::METAL_LOW`
fn metal_name(index: usize) -> &'static str {
    ["70-100% Reflective", "60-100% Reflective"].get(index).copied().unwrap_or_default()
}

/// PBR Validate (Metallic Roughness): Validation Mode, Albedo Dark Range Threshold and Metal Reflectance Range
fn pbr_validate(ui: &mut Ui, edit: &mut FilterEdit<'_>, validate: &PbrValidate) {
    if let Some(picked) = choice_row(ui, tr("Validation Mode"), ChoiceLook::Segmented, &ValidationMode::ALL, validate.mode, ValidationMode::label) {
        edit.set("validationMode", json!(picked.id()), false);
    }
    let dark = PbrValidate::ALBEDO_DARK.iter().position(|value| *value == validate.albedo_dark).unwrap_or_default();
    if let Some(picked) = choice_row(ui, tr("Albedo Dark Range Threshold"), ChoiceLook::Segmented, &[0, 1], dark, dark_name) {
        edit.set("albedoDarkRangeThreshold", json!(PbrValidate::ALBEDO_DARK.get(picked)), false);
    }
    let low = PbrValidate::METAL_LOW.iter().position(|value| *value == validate.metal_low).unwrap_or_default();
    if let Some(picked) = choice_row(ui, tr("Metal Reflectance Range"), ChoiceLook::Segmented, &[0, 1], low, metal_name) {
        edit.set("metalReflectanceRange", json!(PbrValidate::METAL_LOW.get(picked)), false);
    }
}

/// Height To Normal: Overwrite Existing Normal, Use World Units, then Surface Size and Height Depth (whole cm) or Normal Intensity
fn height_to_normal(ui: &mut Ui, edit: &mut FilterEdit<'_>, filter: &HeightToNormal) {
    for (key, label, on) in
        [("overwriteExistingNormal", "Overwrite Existing Normal", filter.overwrite), ("useWorldUnits", "Use World Units", filter.world_units)]
    {
        if let Some(on) = toggle_row(ui, tr(label), on) {
            edit.set(key, json!(on), false);
        }
    }
    if filter.world_units {
        let rows = [
            ("surfaceSize", "Surface Size (cm)", filter.surface_size, HeightToNormal::MIN_SURFACE_SIZE..=HeightToNormal::MAX_SURFACE_SIZE),
            ("heightDepth", "Height Depth (cm)", filter.height_depth, 0.0..=HeightToNormal::MAX_HEIGHT_DEPTH),
        ];
        for (key, label, stored, range) in rows {
            if let Some((value, merge)) = whole_slider_row(ui, tr(label), stored, range) {
                edit.set(key, json!(value), merge);
            }
        }
    } else if let Some((value, merge)) =
        slider_row(ui, tr("Normal Intensity"), filter.intensity, 0.0..=HeightToNormal::MAX_INTENSITY, INTENSITY_DECIMALS, SliderFill::Start)
    {
        edit.set("normalIntensity", json!(value), merge);
    }
}

/// Color Match: each Color Mode with its color or image slot right under it, Custom Color Variation and, while it is on, the Color Variation group (Hue with its dial, Chroma, Luma)
fn color_match(ui: &mut Ui, edit: &mut FilterEdit<'_>, matcher: &ColorMatch) {
    if let Some(picked) = choice_row(ui, tr("Source Color Mode"), ChoiceLook::Select, &SourceColorMode::ALL, matcher.source_mode, SourceColorMode::label) {
        edit.set("sourceColorMode", json!(picked.id()), false);
    }
    match matcher.source_mode {
        SourceColorMode::Parameter => edit.color(ui, "sourceColor", tr("Source Color"), matcher.source_color),
        SourceColorMode::Input => edit.input_slot(ui, ImageInput::SOURCE_INPUT, true),
        SourceColorMode::Average => {}
    }
    if let Some(picked) = choice_row(ui, tr("Target Color Mode"), ChoiceLook::Segmented, &TargetColorMode::ALL, matcher.target_mode, TargetColorMode::label) {
        edit.set("targetColorMode", json!(picked.id()), false);
    }
    match matcher.target_mode {
        TargetColorMode::Parameter => edit.color(ui, "targetColor", tr("Target Color"), matcher.target_color),
        TargetColorMode::ImageInput => edit.input_slot(ui, ImageInput::TARGET_INPUT, true),
    }
    if let Some(on) = toggle_row(ui, tr("Custom Color Variation"), matcher.custom_variation) {
        edit.set("customColorVariation", json!(on), false);
    }
    if !matcher.custom_variation {
        return;
    }
    card(ui, tr("Color Variation").to_owned(), true, |ui| {
        if let Some((hue, merge)) = angle_row(ui, tr("Hue"), matcher.hue) {
            edit.set("hue", json!(hue), merge);
        }
        slider_rows(ui, edit, &[("chroma", tr("Chroma"), matcher.chroma, 0.0..=1.0), ("luma", tr("Luma"), matcher.luma, 0.0..=1.0)]);
    });
}
