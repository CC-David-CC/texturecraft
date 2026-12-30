use super::Edits;
use crate::i18n::tr;
use craft::behavior::Mixed;
use craft::ui::contract::Show as _;
use craft::ui::display::Text;
use egui::Ui;
use serde::Serialize;
use serde_json::{Value, json};
use texturecraft_engine::core::{
    AmbientOcclusionAttenuation, AmbientOcclusionSettings, BackfaceMode, BakedMap, BentNormalSettings, CurvatureMethod, CurvatureSettings, HeightNormalization,
    HeightSettings, IdColorGenerator, IdColorSource, IdSettings, MeshMapSettings, PositionAxis, PositionMode, PositionNormalizationScale, PositionSettings,
    RayDistribution, RaySettings, SelfOcclusion, ThicknessNormalization, ThicknessSettings,
};

/// Most secondary rays a slider offers, as the reference's does (the bake settings command accepts the same)
const MAX_SECONDARY_RAYS: u32 = 256;

/// Smallest distance, radius or divisor a slider offers: the bake settings command's lower limit
const SHORTEST_DISTANCE: f32 = 0.00001;

/// Largest Min Occluder Distance a slider offers (the bake settings command's limit)
const MAX_MIN_OCCLUDER_DISTANCE: f32 = 1.0;

/// Widest ray spread a slider offers, in degrees: a hemisphere
const MAX_SPREAD_DEGREES: f32 = 180.0;

/// Mesh curvature's value bounds a slider offers, plus or minus (the bake settings command's limit)
const CURVATURE_VALUE_BOUND: f32 = 10.0;

/// Whether `map` has parameters (and so a Restore Defaults)
pub(super) fn has_parameters(map: BakedMap) -> bool {
    !matches!(map, BakedMap::Normal | BakedMap::WorldNormal | BakedMap::Opacity)
}

/// Draw `map`'s parameters; `restore` sets them back to the defaults. Maps without parameters say so
pub(super) fn show(ui: &mut Ui, edits: &mut Edits, map: BakedMap, settings: &mut MeshMapSettings, restore: bool) -> Option<Value> {
    match map {
        BakedMap::Normal | BakedMap::WorldNormal | BakedMap::Opacity => {
            Text::new(tr("No Parameters")).show(ui);
            None
        }
        BakedMap::Id => parameters(ui, edits, "id", &mut settings.id.parameters, restore, id),
        BakedMap::AmbientOcclusion => parameters(ui, edits, "ao", &mut settings.ao.parameters, restore, ambient_occlusion),
        BakedMap::Curvature => parameters(ui, edits, "curvature", &mut settings.curvature.parameters, restore, curvature),
        BakedMap::Position => parameters(ui, edits, "position", &mut settings.position.parameters, restore, position),
        BakedMap::Thickness => parameters(ui, edits, "thickness", &mut settings.thickness.parameters, restore, thickness),
        BakedMap::Height => parameters(ui, edits, "height", &mut settings.height.parameters, restore, height),
        BakedMap::BentNormal => parameters(ui, edits, "bent_normal", &mut settings.bent_normal.parameters, restore, bent_normal),
    }
}

/// A map's controls, their fields under the map's parameters in the settings patch; on `restore` only its parameters
/// go back to the defaults
fn parameters<T: Default + Serialize>(
    ui: &mut Ui,
    edits: &mut Edits,
    map_key: &str,
    parameters: &mut T,
    restore: bool,
    controls: impl FnOnce(&mut Ui, &mut Edits, &mut T),
) -> Option<Value> {
    edits.prefixed(format!("maps.{map_key}.parameters"), |edits| controls(ui, edits, parameters));
    if restore {
        *parameters = T::default();
        return Some(json!({"maps": {map_key: {"parameters": parameters}}}));
    }

    None
}

fn id(ui: &mut Ui, edits: &mut Edits, settings: &mut IdSettings) {
    edits.choice(
        ui,
        "source",
        tr("Color Source"),
        &mut settings.source,
        &[
            (IdColorSource::VertexColor, tr("Vertex Color")),
            (IdColorSource::MaterialColor, tr("Material Color")),
            (IdColorSource::FileId, tr("File ID")),
            (IdColorSource::MeshId, tr("Mesh ID / Polygroup")),
            (IdColorSource::Submesh, tr("Submesh")),
        ],
    );

    // Keep dependent controls visible when disabled
    let generates_colors = matches!(settings.source, IdColorSource::FileId | IdColorSource::MeshId | IdColorSource::Submesh);
    edits.dependent(ui, generates_colors, tr("Generated colors"), |edits, ui| {
        edits.choice(
            ui,
            "generator",
            tr("Color Generator"),
            &mut settings.generator,
            &[(IdColorGenerator::Random, tr("Random")), (IdColorGenerator::HueShift, tr("Hue Shift")), (IdColorGenerator::Grayscale, tr("Grayscale"))],
        );
    });
}

fn rays(ui: &mut Ui, edits: &mut Edits, settings: &mut RaySettings) {
    let limits = edits.distance_limits();
    edits.integer(ui, "rays.rays", tr("Secondary Rays"), &mut settings.rays, 1..=MAX_SECONDARY_RAYS);
    edits.number(ui, "rays.min_distance", tr("Min Occluder Distance"), &mut settings.min_distance, SHORTEST_DISTANCE..=MAX_MIN_OCCLUDER_DISTANCE, 5);
    edits.number(
        ui,
        "rays.max_distance",
        tr("Max Occluder Distance"),
        &mut settings.max_distance,
        SHORTEST_DISTANCE..=limits.occluder(settings.relative_to_bounding_box),
        5,
    );
    // Over a range each set keeps its own distance where it fits
    if edits.check(ui, "rays.relative_to_bounding_box", tr("Relative to Bounding Box"), &mut settings.relative_to_bounding_box)
        && settings.relative_to_bounding_box
        && !edits.in_range()
    {
        settings.max_distance = settings.max_distance.min(limits.occluder(true));
    }
    edits.number(ui, "rays.spread", tr("Spread Angle"), &mut settings.spread, 0.0..=MAX_SPREAD_DEGREES, 0);
    edits.choice(
        ui,
        "rays.distribution",
        tr("Distribution"),
        &mut settings.distribution,
        &[(RayDistribution::Uniform, tr("Uniform")), (RayDistribution::Cosine, tr("Cosine"))],
    );
}

fn backface(ui: &mut Ui, edits: &mut Edits, settings: &mut BackfaceMode) {
    edits.choice(
        ui,
        "ignore_backface",
        tr("Ignore Backface"),
        settings,
        &[(BackfaceMode::Never, tr("Never")), (BackfaceMode::Always, tr("Always")), (BackfaceMode::ByMeshName, tr("By Mesh Name"))],
    );
}

fn occlusion(ui: &mut Ui, edits: &mut Edits, field: &str, label: &'static str, settings: &mut SelfOcclusion) {
    edits.choice(ui, field, label, settings, &[(SelfOcclusion::Always, tr("Always")), (SelfOcclusion::SameMeshName, tr("Only Same Mesh Name"))]);
}

fn ambient_occlusion(ui: &mut Ui, edits: &mut Edits, settings: &mut AmbientOcclusionSettings) {
    rays(ui, edits, &mut settings.rays);
    backface(ui, edits, &mut settings.ignore_backface);
    occlusion(ui, edits, "self_occlusion", tr("Self Occlusion"), &mut settings.self_occlusion);
    edits.choice(
        ui,
        "attenuation",
        tr("Attenuation"),
        &mut settings.attenuation,
        &[
            (AmbientOcclusionAttenuation::None, tr("None")),
            (AmbientOcclusionAttenuation::Smooth, tr("Smooth")),
            (AmbientOcclusionAttenuation::Linear, tr("Linear")),
        ],
    );
    edits.check(ui, "ground_plane.enabled", tr("Ground Plane"), &mut settings.ground_plane.enabled);
    let ground_plane = settings.ground_plane.enabled;
    edits.dependent(ui, ground_plane, tr("Ground plane settings"), |edits, ui| {
        edits.number(ui, "ground_plane.offset", tr("Ground Plane Offset"), &mut settings.ground_plane.offset, 0.0..=100.0, 2);
    });
}

fn curvature(ui: &mut Ui, edits: &mut Edits, settings: &mut CurvatureSettings) {
    edits.choice(
        ui,
        "method",
        tr("Method"),
        &mut settings.method,
        &[(CurvatureMethod::Mesh, tr("Generate from Mesh")), (CurvatureMethod::NormalMap, tr("Generate from Normal Map"))],
    );
    match settings.method {
        CurvatureMethod::NormalMap => {
            edits.number(ui, "normal_map.details", tr("Details"), &mut settings.normal_map.details, 0.0..=1.0, 2);
            edits.check(ui, "normal_map.enable_seams", tr("Enable Seams"), &mut settings.normal_map.enable_seams);
            let seams = settings.normal_map.enable_seams;
            edits.dependent(ui, seams, tr("Seam settings"), |edits, ui| {
                edits.number(ui, "normal_map.seams_intensity", tr("Seams Intensity"), &mut settings.normal_map.seams_intensity, 0.0..=1.0, 2);
            });
        }
        CurvatureMethod::Mesh => {
            let mesh = &mut settings.mesh;
            let limits = edits.distance_limits();
            edits.integer(ui, "mesh.rays", tr("Secondary Rays"), &mut mesh.rays, 1..=MAX_SECONDARY_RAYS);
            edits.number(
                ui,
                "mesh.sampling_radius",
                tr("Sampling Radius"),
                &mut mesh.sampling_radius,
                SHORTEST_DISTANCE..=limits.sampling_radius(mesh.relative_to_bounding_box),
                5,
            );
            edits.check(ui, "mesh.relative_to_bounding_box", tr("Relative to Bounding Box"), &mut mesh.relative_to_bounding_box);
            occlusion(ui, edits, "mesh.self_intersection", tr("Self Intersection"), &mut mesh.self_intersection);
            edits.check(ui, "mesh.auto_tonemapping", tr("Auto Tonemapping (per UV Tile)"), &mut mesh.auto_tonemapping);
            let manual_bounds = !mesh.auto_tonemapping;
            edits.dependent(ui, manual_bounds, tr("Value bounds"), |edits, ui| {
                edits.number(ui, "mesh.value_min", tr("Value Bounds Min"), &mut mesh.value_min, -CURVATURE_VALUE_BOUND..=CURVATURE_VALUE_BOUND, 2);
                edits.number(ui, "mesh.value_max", tr("Value Bounds Max"), &mut mesh.value_max, -CURVATURE_VALUE_BOUND..=CURVATURE_VALUE_BOUND, 2);
            });
        }
    }
}

fn position(ui: &mut Ui, edits: &mut Edits, settings: &mut PositionSettings) {
    // Axis selection applies only in One Axis mode. The mode goes to the command, which keeps each set's own axis and
    // gives X to a set on all axes
    let mut one_axis = settings.axis != PositionAxis::All;
    let all = json!(PositionAxis::All);
    let mixed_mode = edits.any_other("axis", |axis| (axis != &all) != one_axis);
    let shown = if mixed_mode { Mixed::Mixed } else { Mixed::Same(one_axis) };
    if edits.pick(ui, tr("Mode"), shown, &mut one_axis, &[(false, tr("All Axis")), (true, tr("One Axis"))]) {
        edits.set_position_mode(one_axis);
    }
    edits.dependent(ui, one_axis, tr("Axis settings"), |edits, ui| {
        let mut axis = if settings.axis == PositionAxis::All { PositionAxis::X } else { settings.axis };
        let shown = if edits.is_mixed("axis", axis) { Mixed::Mixed } else { Mixed::Same(axis) };
        if edits.pick(ui, tr("Axis"), shown, &mut axis, &[(PositionAxis::X, "X"), (PositionAxis::Y, "Y"), (PositionAxis::Z, "Z")]) {
            settings.axis = axis;
            edits.set("axis", axis);
        }
    });
    edits.choice(
        ui,
        "normalization",
        tr("Normalization Type"),
        &mut settings.normalization,
        &[(PositionMode::BoundingBox, tr("BBox")), (PositionMode::BoundingSphere, tr("BSphere")), (PositionMode::None, tr("None"))],
    );
    edits.choice(
        ui,
        "scale",
        tr("Normalization Scale"),
        &mut settings.scale,
        &[(PositionNormalizationScale::PerMaterial, tr("Per Material")), (PositionNormalizationScale::FullScene, tr("Full Scene"))],
    );
}

fn thickness(ui: &mut Ui, edits: &mut Edits, settings: &mut ThicknessSettings) {
    rays(ui, edits, &mut settings.rays);
    occlusion(ui, edits, "self_occlusion", tr("Self Occlusion"), &mut settings.self_occlusion);
    edits.choice(
        ui,
        "normalization",
        tr("Normalization"),
        &mut settings.normalization,
        &[
            (ThicknessNormalization::RelativeToRayDistances, tr("Relative to Ray Distances")),
            (ThicknessNormalization::RelativeToMinMax, tr("Relative to Min/Max (per UV Tile)")),
            (ThicknessNormalization::None, tr("None")),
        ],
    );
}

fn height(ui: &mut Ui, edits: &mut Edits, settings: &mut HeightSettings) {
    edits.choice(
        ui,
        "normalization",
        tr("Normalization"),
        &mut settings.normalization,
        &[
            (HeightNormalization::RelativeToRayDistances, tr("Relative to Ray Distances")),
            (HeightNormalization::RelativeToLowMesh, tr("Relative to Low Mesh (per UV Tile)")),
            (HeightNormalization::RelativeToMinMax, tr("Relative to Min/Max (per UV Tile)")),
            (HeightNormalization::Manual, tr("Manual")),
        ],
    );
    let manual = settings.normalization == HeightNormalization::Manual;
    edits.dependent(ui, manual, tr("Manual scaling"), |edits, ui| {
        edits.number(ui, "scaling_divisor", tr("Scaling Divisor"), &mut settings.scaling_divisor, SHORTEST_DISTANCE..=100.0, 5);
    });
}

fn bent_normal(ui: &mut Ui, edits: &mut Edits, settings: &mut BentNormalSettings) {
    rays(ui, edits, &mut settings.rays);
    backface(ui, edits, &mut settings.ignore_backface);
    occlusion(ui, edits, "self_occlusion", tr("Self Occlusion"), &mut settings.self_occlusion);
}
