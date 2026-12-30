//! The light and shadow filters' rows: Glow, Drop Shadow and Baked Lighting Stylized.

use craft::color_ui::ui::ColorPopoverKind;
use craft::ui::value_drag::SliderFill; // PLAN: assumed path of `SliderFill` (ct.C17)
use egui::Ui;
use serde_json::json;
use texturecraft_engine::core::{DirectionalLight, Filter, LightingOutput, StylizedLighting};
use texturecraft_engine::filter_lib::{
    MAX_CAVITY_SMOOTHNESS, MAX_DIELECTRIC_REFLECTANCE, MAX_HEIGHT_TO_NORMAL, MAX_LIGHT_INTENSITY, SKY_INTENSITY_SLIDER_MAX, SUN_INTENSITY_MAX, scalar_params,
};
use texturecraft_engine::paint::FULL_TURN_DEGREES;

use super::{ChoiceLook, FilterEdit, angle_row, card, choice_row, slider_row, toggle_row};
use crate::color_bar::color_bar;
use crate::i18n::tr;

/// The rows of Glow, Drop Shadow and Baked Lighting Stylized; false for any other filter
pub(crate) fn rows(ui: &mut Ui, edit: &mut FilterEdit<'_>, filter: &Filter) -> bool {
    match filter {
        Filter::HaloGlow { on_mask, precise, color, .. } => glow(ui, edit, filter, (*on_mask, *precise), *color),
        Filter::DropShadow { color, .. } => drop_shadow(ui, edit, filter, *color),
        Filter::BakedLighting { .. } => baked_lighting_stylized(ui, edit, filter),
        _ => return false,
    }
    true
}

/// A range that reaches below 0 fills from 0 (a signed value), any other from its start
fn fill_of(min: f32) -> SliderFill {
    if min < 0.0 { SliderFill::From(0.0) } else { SliderFill::Start }
}

/// Glow: Used on a Mask, Mode (Soft | Precise), Width (inner below 0), Spread, Opacity and its Color
fn glow(ui: &mut Ui, edit: &mut FilterEdit<'_>, filter: &Filter, (on_mask, precise): (bool, bool), color: [f32; 3]) {
    if let Some(used) = toggle_row(ui, tr("Used on a Mask"), on_mask) {
        edit.set("usedOnMask", json!(used), false);
    }
    if let Some(precise) =
        choice_row(ui, tr("Mode"), ChoiceLook::Segmented, &[false, true], precise, |precise| if precise { tr("Precise") } else { tr("Soft") })
    {
        edit.set("mode", json!(if precise { "precise" } else { "soft" }), false);
    }
    for (key, label, value, min, max) in scalar_params(filter) {
        if let Some((value, merge)) = slider_row(ui, tr(label), value, min..=max, 2, fill_of(min)) {
            edit.set(key, json!(value), merge);
        }
    }
    edit.color(ui, "color", tr("Color"), color);
}

/// Drop Shadow: Angle with its dial, Distance (either way), Size, Spread, Opacity and its Color
fn drop_shadow(ui: &mut Ui, edit: &mut FilterEdit<'_>, filter: &Filter, color: [f32; 3]) {
    for (key, label, value, min, max) in scalar_params(filter) {
        let sent = if key == "angle" { angle_row(ui, tr(label), value) } else { slider_row(ui, tr(label), value, min..=max, 2, fill_of(min)) };
        if let Some((value, merge)) = sent {
            edit.set(key, json!(value), merge);
        }
    }
    edit.color(ui, "color", tr("Color"), color);
}

/// A card each for the Sun, the Sky, Light 1 and 2, Occlusion and cavity, the Material and Normal details (one saved before shows its plain settings)
fn baked_lighting_stylized(ui: &mut Ui, edit: &mut FilterEdit<'_>, filter: &Filter) {
    let Filter::BakedLighting { azimuth, elevation, light, ambient, occlusion, stylized } = filter else { return };
    let lighting = stylized.as_deref().unwrap_or(&StylizedLighting::PLAIN);

    card(ui, "Sun", true, |ui| {
        if let Some((value, merge)) = slider_row(ui, tr("Sun Intensity"), *light, 0.0..=SUN_INTENSITY_MAX, 2, SliderFill::Start) {
            edit.set("light", json!(value), merge);
        }
        for (key, label, value) in [("azimuth", "Sun Horizontal Angle", *azimuth), ("elevation", "Sun Vertical Angle", elevation.rem_euclid(FULL_TURN_DEGREES))]
        {
            if let Some((value, merge)) = angle_row(ui, tr(label), value) {
                edit.set(key, json!(value), merge);
            }
        }
        edit.color(ui, "sunColor", tr("Sun Color"), lighting.sun_color);
    });

    card(ui, "Sky", true, |ui| {
        if let Some((value, merge)) = slider_row(ui, tr("Sky Intensity"), *ambient, 0.0..=SKY_INTENSITY_SLIDER_MAX, 2, SliderFill::Start) {
            edit.set("ambient", json!(value), merge);
        }
        for (key, label, color) in [
            ("skyColor", "Sky Color", lighting.sky_color),
            ("horizonColor", "Horizon Color", lighting.horizon_color),
            ("groundColor", "Ground Color", lighting.ground_color),
        ] {
            edit.color(ui, key, tr(label), color);
        }
    });

    for (key, title, extra) in [("light1", "Light 1", lighting.lights[0]), ("light2", "Light 2", lighting.lights[1])] {
        card(ui, title, true, |ui| extra_light(ui, edit, key, extra));
    }

    card(ui, "Occlusion and cavity", true, |ui| {
        let rows = [
            ("occlusion", "Diffuse AO", *occlusion, 1.0),
            ("diffuseCavity", "Diffuse Cavity", lighting.diffuse_cavity, 1.0),
            ("specularAo", "Specular AO", lighting.specular_ao, 1.0),
            ("specularCavity", "Specular Cavity", lighting.specular_cavity, 1.0),
            ("cavitySmoothness", "Cavity Smoothness", lighting.cavity_smoothness, MAX_CAVITY_SMOOTHNESS),
            ("edgesIntensity", "Edges Intensity", lighting.edges_intensity, 1.0),
            ("edgesSmoothness", "Edges Smoothness", lighting.edges_smoothness, 1.0),
        ];
        for (key, label, value, max) in rows {
            if let Some((value, merge)) = slider_row(ui, tr(label), value, 0.0..=max, 2, SliderFill::Start) {
                edit.set(key, json!(value), merge);
            }
        }
    });

    card(ui, "Material", true, |ui| {
        let input = |glossiness: bool| if glossiness { tr("Specular / Glossiness") } else { tr("Metal / Roughness") };
        if let Some(glossiness) = choice_row(ui, tr("Input"), ChoiceLook::Select, &[false, true], lighting.specular_glossiness, input) {
            edit.set("input", json!(if glossiness { "specularGlossiness" } else { "metalRoughness" }), false);
        }
        if let Some(output) = choice_row(ui, tr("Output"), ChoiceLook::Select, &LightingOutput::ALL, lighting.output, |output| tr(output.label())) {
            edit.set("output", json!(output.id()), false);
        }
        if let Some((value, merge)) =
            slider_row(ui, tr("Dielectric Reflectance"), lighting.dielectric_reflectance, 0.0..=MAX_DIELECTRIC_REFLECTANCE, 2, SliderFill::Start)
        {
            edit.set("dielectricReflectance", json!(value), merge);
        }
    });

    card(ui, "Normal details", true, |ui| {
        let details = |mesh_only: bool| if mesh_only { tr("Mesh only") } else { tr("Mesh + Height + Normal") };
        if let Some(mesh_only) = choice_row(ui, tr("Normal Details Type"), ChoiceLook::Select, &[true, false], lighting.mesh_only, details) {
            edit.set("normalDetails", json!(if mesh_only { "mesh" } else { "meshHeightNormal" }), false);
        }
        if let Some((value, merge)) =
            slider_row(ui, tr("Height to Normal Intensity"), lighting.height_to_normal, 0.0..=MAX_HEIGHT_TO_NORMAL, 2, SliderFill::Start)
        {
            edit.set("heightToNormal", json!(value), merge);
        }
    });
}

/// Light 1 or 2's rows (`key` names it to `effect.set`, which takes the parts nested): Horizontal and Vertical Angle with their dials, Intensity and Color
fn extra_light(ui: &mut Ui, edit: &mut FilterEdit<'_>, key: &str, light: DirectionalLight) {
    let angles = [("azimuth", "Horizontal Angle", light.azimuth), ("elevation", "Vertical Angle", light.elevation.rem_euclid(FULL_TURN_DEGREES))];
    for (part, label, value) in angles {
        if let Some((value, merge)) = angle_row(ui, tr(label), value) {
            edit.set(key, json!({ part: value }), merge);
        }
    }
    if let Some((value, merge)) = slider_row(ui, tr("Intensity"), light.intensity, 0.0..=MAX_LIGHT_INTENSITY, 2, SliderFill::Start) {
        edit.set(key, json!({ "intensity": value }), merge);
    }
    if let Some(changed) = color_bar(edit.app, ui, tr("Color"), None, light.color, ColorPopoverKind::Window) {
        edit.set(key, json!({ "color": changed.color }), changed.merge);
    }
}
