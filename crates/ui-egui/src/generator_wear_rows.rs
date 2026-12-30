//! The Parameters rows of the wear kinds and the Light generator, and the Micro Details rows they share with Curvature and Ambient Occlusion

use craft::ui::contract::{Bind, ShowContainer as _};
use craft::ui::sections::{GateLook, Section};
use egui::Ui;
use serde_json::json;
use texturecraft_engine::core::{Generator, GeneratorKind, LayerId, LightParameters, MicroCurvatureType, MicroDetails, WearParameters};

use crate::TextureCraftApp;
use crate::filter_rows::{self, ChoiceLook};
use crate::generator_input_card::input_card;
use crate::generator_input_slot::GeneratorInputSlot;
use crate::generator_kind_rows::{angle_row, picture_beside, slider_row, switch_row, unit_row};
use crate::generator_params::{light_params, merged, micro_params, wear_params};
use crate::i18n::tr;
use crate::seed_field::seed_field;

/// The wear controls of generator effect `id` on `layer` in the reference's order, showing `wear`
pub(crate) fn wear_rows(app: &mut TextureCraftApp, ui: &mut Ui, (layer, id): (LayerId, u64), generator: &Generator, wear: WearParameters) {
    let kind = generator.kind;
    if let Some(seed) = seed_field(ui, tr("Seed"), generator.seed) {
        app.run("effect.set", json!({"effect": id, "seed": seed}));
    }
    let mut invert = generator.invert;
    if switch_row(ui, tr("Invert"), &mut invert) {
        app.run("effect.set", json!({"effect": id, "invert": invert}));
    }

    let dirt = kind == GeneratorKind::Dirt;
    let (level_label, contrast_label) = if dirt { (tr("Dirt Coverage"), tr("Dirt Definition")) } else { (tr("Wear Coverage"), tr("Wear Definition")) };
    let mut edited = wear;
    let mut edit = None;
    picture_beside(app, ui, id, generator, None, |ui| {
        edit = edit.or(unit_row(ui, level_label, &mut edited.level));
        edit = edit.or(unit_row(ui, contrast_label, &mut edited.contrast));
        edit = edit.or(unit_row(ui, tr("Pattern Influence"), &mut edited.grunge_amount));
    });
    if kind != GeneratorKind::FiberGlassEdgeWear {
        edit = edit.or(slider_row(ui, tr("Pattern Repeats"), &mut edited.grunge_scale, WearParameters::GRUNGE_SCALE_RANGE, 0));
    }
    if dirt {
        edit = edit.or(unit_row(ui, tr("Keep Raised Edges Clean"), &mut edited.edges_masking));
    } else {
        edit = edit.or(slider_row(ui, tr("Edge Falloff"), &mut edited.edges_smoothness, WearParameters::EDGES_SMOOTHNESS_RANGE, 2));
        edit = edit.or(unit_row(ui, tr("Keep Recesses Clean"), &mut edited.ao_masking));
        edit = edit.or(unit_row(ui, tr("Convex Edge Influence"), &mut edited.curvature_weight));
    }

    // The rows of a switch card show only while its switch is on
    let was_triplanar = edited.triplanar;
    let mut triplanar = was_triplanar;
    Section::new(tr("Project on Three Axes")).gate(Bind::bound(&mut triplanar)).gate_look(GateLook::Switch).show(ui, |ui, _| {
        if was_triplanar {
            edit = edit.or(unit_row(ui, tr("Projection Blend Hardness"), &mut edited.triplanar_contrast));
        }
    });
    if triplanar != was_triplanar {
        edited.triplanar = triplanar;
        edit = Some(false);
    }

    let was_custom = edited.custom_grunge;
    let mut custom = was_custom;
    Section::new(tr("Custom Wear Pattern")).gate(Bind::bound(&mut custom)).gate_look(GateLook::Switch).show(ui, |ui, _| {
        if was_custom {
            input_card(app, ui, (layer, id), GeneratorInputSlot::Grunge, generator.grunge.as_ref());
        }
    });
    if custom != was_custom {
        edited.custom_grunge = custom;
        edit = Some(false);
    }

    if let Some(merge) = edit {
        app.run("effect.set", merged(json!({"effect": id, "merge": merge}), wear_params(kind, &edited)));
    }

    Section::new(tr("Micro Details")).initially_open(false).show(ui, |ui, _| {
        micro_rows(app, ui, (layer, id), generator);
    });
}

/// The Light generator's controls of effect `id`, showing `shown`; `invert` adds its Invert row (None on the earlier model, whose global invert it is)
// PLAN: pp.A14 gains `generator` here; properties-w13's two calls in generator_panel.rs pass it
pub(crate) fn light_rows(app: &mut TextureCraftApp, ui: &mut Ui, id: u64, generator: &Generator, invert: Option<bool>, shown: LightParameters) {
    if let Some(mut invert) = invert
        && switch_row(ui, tr("Invert"), &mut invert)
    {
        app.run("effect.set", json!({"effect": id, "invert": invert}));
    }

    let mut edited = shown;
    let mut edit = None;
    picture_beside(app, ui, id, generator, None, |ui| {
        edit = edit.or(angle_row(ui, tr("Horizontal Angle"), &mut edited.horizontal));
        edit = edit.or(angle_row(ui, tr("Vertical Angle"), &mut edited.vertical));
        edit = edit.or(unit_row(ui, tr("Light Attenuation"), &mut edited.attenuation));
    });
    edit = edit.or(slider_row(ui, tr("Highlight Glossiness"), &mut edited.glossiness, LightParameters::GLOSSINESS_RANGE, 2));
    edit = edit.or(unit_row(ui, tr("Highlight Level"), &mut edited.highlight_level));
    if let Some(merge) = edit {
        app.run("effect.set", merged(json!({"effect": id, "merge": merge}), light_params(&edited)));
    }
}

/// Curvature's and Ambient Occlusion's Use Micro Details: its switch card, holding the micro details rows while on
pub(crate) fn micro_switch_card(app: &mut TextureCraftApp, ui: &mut Ui, (layer, id): (LayerId, u64), generator: &Generator) {
    let Some(defaults) = MicroDetails::defaults(generator.kind) else { return };

    let before = generator.micro.as_ref().map_or(defaults.enabled, |micro| micro.enabled);
    let mut on = before;
    Section::new(tr("Use Micro Details")).gate(Bind::bound(&mut on)).gate_look(GateLook::Switch).show(ui, |ui, _| {
        if before {
            micro_rows(app, ui, (layer, id), generator);
        }
    });
    if on != before {
        app.run("effect.set", json!({"effect": id, "useMicroDetails": on}));
    }
}

/// The micro details rows of generator effect `id`, inside the card open now: each image's switch with its slot while on, then the kind's settings
fn micro_rows(app: &mut TextureCraftApp, ui: &mut Ui, (layer, id): (LayerId, u64), generator: &Generator) {
    let kind = generator.kind;
    let Some(defaults) = MicroDetails::defaults(kind) else { return };

    let shown = generator.micro.as_deref().cloned().unwrap_or(defaults);
    let mut edited = shown.clone();
    let mut edit = None;
    if switch_row(ui, tr("Micro Height"), &mut edited.height) {
        edit = Some(false);
    }
    if edited.height {
        input_card(app, ui, (layer, id), GeneratorInputSlot::MicroHeight, shown.height_source.as_ref());
    }
    if switch_row(ui, tr("Micro Normal"), &mut edited.normal) {
        edit = Some(false);
    }
    if edited.normal {
        input_card(app, ui, (layer, id), GeneratorInputSlot::MicroNormal, shown.normal_source.as_ref());
    }
    if MicroDetails::has_curvature(kind) {
        if let Some(picked) =
            filter_rows::choice_row(ui, tr("Curvature Type"), ChoiceLook::Select, &MicroCurvatureType::ALL, edited.curvature_type, |kind| kind.label())
        {
            edited.curvature_type = picked;
            edit = Some(false);
        }
        let range = MicroDetails::curvature_intensity_range(kind);
        edit = edit.or(slider_row(ui, tr("Curvature Intensity"), &mut edited.curvature_intensity, range, 2));
        edit = edit.or(slider_row(ui, tr("Height Details Intensity"), &mut edited.height_intensity, MicroDetails::HEIGHT_INTENSITY_RANGE, 2));
    }
    if MicroDetails::has_occlusion(kind) {
        edit = edit.or(unit_row(ui, tr("AO Radius"), &mut edited.ao_radius));
        edit = edit.or(unit_row(ui, tr("AO Depth"), &mut edited.ao_depth));
    }
    if let Some(merge) = edit {
        app.run("effect.set", merged(json!({"effect": id, "merge": merge}), micro_params(kind, &edited)));
    }
}
