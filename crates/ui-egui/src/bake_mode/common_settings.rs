use super::Edits;
use crate::TextureCraftApp;
use crate::i18n::tr;
use craft::behavior::{IconId, Mixed};
use craft::ui::buttons::{IconButton, ToggleButton};
use craft::ui::contract::overlay::Trigger;
use craft::ui::contract::{Bind, Entry, FieldLayout, Props, Show as _, ShowContainer as _};
use craft::ui::form::Field;
use craft::ui::layout_components::Row;
use craft::ui::menu::Menu;
use craft::ui::pickers::Select;
use craft::ui::sections::{HeaderStrength, Section};
use egui::Ui;
use serde_json::{Map, Value, json};
use std::cell::Cell;
use texturecraft_engine::core::{
    BakeAntialiasing, BakePaintTarget, BakeResolution, BakeSettings, CageType, CommonBakeSettings, MeshMatchMode, SkewCorrectionMethod,
};

/// The high poly list is never shorter than this many rows, so it reads as a list while empty
const HIGH_POLY_LIST_MIN_ROWS: u16 = 2;

/// The Cage and Skew Correction ⟲ menus' items, in their order: reset the parameters, clear the paint strokes, both
const RESET_PARAMETERS: usize = 0;
const CLEAR_STROKES: usize = 1;
const RESET_AND_CLEAR: usize = 2;

/// The cage list holds one file, so one row shows while it is empty
const CAGE_LIST_MIN_ROWS: u16 = 1;

/// Decimals of the cage distance fields
const CAGE_DISTANCE_DECIMALS: usize = 4;

/// A paint brush's first value: half the frontal distance for the cage, full correction for skew
const CAGE_BRUSH_VALUE: f32 = 0.5;
const SKEW_BRUSH_VALUE: f32 = 1.0;

/// The paint brush's radius range, in UV units
const BRUSH_RADIUS: std::ops::RangeInclusive<f32> = 0.002..=0.2;

/// Widest dilation the slider offers, in texels (the bake settings command accepts the same)
const MAX_DILATION_WIDTH: u32 = 128;

/// The icon of every section's reset button
const RESET_ICON: &str = "clock-counter-clockwise";

/// The settings this panel compares across selected texture sets
pub(super) fn model(settings: &BakeSettings) -> Value {
    json!({
        "common": settings.common,
        "high_poly": settings.high_poly,
        "cage": settings.cage,
        "skew": settings.skew,
    })
}

/// The Common Settings, Cage and Skew Correction sections, cage and skew greyed with the reason when they can't apply
pub(super) fn show(app: &mut TextureCraftApp, ui: &mut Ui, edits: &mut Edits, settings: &mut BakeSettings) -> Option<Value> {
    let mut reset = Map::new();
    let has_high = !app.session.doc.bake_meshes.high.is_empty();
    let common_reset = section(ui, tr("Common Settings"), tr("Reset Common Settings"), &[], |ui| {
        sub_header(ui, tr("Output Settings"), |ui| {
            output_size(ui, edits, &mut settings.common);
            let antialiasing = BakeAntialiasing::ALL.map(|option| (option, antialiasing_label(option)));
            edits.choice(ui, "common.antialiasing", tr("Antialiasing"), &mut settings.common.antialiasing, &antialiasing);
            edits.integer(ui, "common.dilation", tr("Dilation Width"), &mut settings.common.dilation, 0..=MAX_DILATION_WIDTH);
            edits.check(ui, "common.apply_diffusion", tr("Apply Diffusion"), &mut settings.common.apply_diffusion);
        });
        sub_header(ui, tr("High-Poly Parameters"), |ui| {
            edits.check(ui, "high_poly.use_low_as_high", tr("Use Low Poly Mesh as High Poly Mesh"), &mut settings.high_poly.use_low_as_high);
            high_poly_scene(app, ui);

            // Keep high-poly controls visible when their input is missing
            edits.greyed(has_high, Some(tr("These settings apply once a high poly mesh is loaded.")), |edits| {
                edits.check(ui, "high_poly.ignore_backface", tr("Ignore Backface"), &mut settings.high_poly.ignore_backface);
                edits.choice(
                    ui,
                    "high_poly.match_mode",
                    tr("Match"),
                    &mut settings.high_poly.match_mode,
                    &[(MeshMatchMode::Always, tr("Always")), (MeshMatchMode::ByMeshName, tr("By Mesh Name"))],
                );
                edits.text(ui, "high_poly.low_suffix", tr("Low Poly Mesh Suffix"), &mut settings.high_poly.low_suffix);
                edits.text(ui, "high_poly.high_suffix", tr("High Poly Mesh Suffix"), &mut settings.high_poly.high_suffix);
                edits.text(ui, "high_poly.ignore_backface_suffix", tr("Ignore Backface Suffix"), &mut settings.high_poly.ignore_backface_suffix);
            });
        });
    });
    if common_reset.is_some() {
        // Restoring keeps whether the texture set is included in the bake
        settings.common = CommonBakeSettings { is_enabled: settings.common.is_enabled, ..CommonBakeSettings::default() };
        let mut defaults = json!(settings.common);
        if let Some(fields) = defaults.as_object_mut() {
            fields.remove("is_enabled");
        }
        reset.insert("common".into(), defaults);
        settings.high_poly = Default::default();
        reset.insert("high_poly".into(), json!(settings.high_poly));
    }

    let cage_menu = reset_menu(tr("Reset Cage Parameters"), tr("Clear All Cage Paint Strokes"));
    let cage_reset = section(ui, tr("Cage"), tr("Reset Cage"), &cage_menu, |ui| {
        // The cage steers rays toward a separate high poly, so it has nothing to do without one
        let cage_applies = has_high && !settings.high_poly.use_low_as_high;
        let reason = if has_high {
            tr("The cage is not used while the low poly mesh is used as the high poly mesh.")
        } else {
            tr("The cage applies once a high poly mesh is loaded.")
        };
        edits.greyed(cage_applies, Some(reason), |edits| {
            edits.choice(
                ui,
                "cage.kind",
                tr("Cage Type"),
                &mut settings.cage.kind,
                &[
                    (CageType::DistanceBased, tr("Distance-Based")),
                    (CageType::Automatic, tr("Automatic (Experimental)")),
                    (CageType::CustomFile, tr("Custom File")),
                ],
            );
            if settings.cage.kind == CageType::DistanceBased {
                paint_button(app, ui, edits, BakePaintTarget::Cage);
                edits.dependent(ui, true, tr("Cage distances"), |edits, ui| {
                    let max_cage_distance = edits.distance_limits().cage(settings.cage.relative_to_bounding_box);
                    edits.number(
                        ui,
                        "cage.max_frontal",
                        tr("Max Frontal Distance"),
                        &mut settings.cage.max_frontal,
                        0.0..=max_cage_distance,
                        CAGE_DISTANCE_DECIMALS,
                    );
                    edits.number(ui, "cage.max_rear", tr("Max Rear Distance"), &mut settings.cage.max_rear, 0.0..=max_cage_distance, CAGE_DISTANCE_DECIMALS);
                    edits.check(ui, "cage.relative_to_bounding_box", tr("Relative to Bounding Box"), &mut settings.cage.relative_to_bounding_box);
                    edits.check(ui, "cage.average_normals", tr("Average Normals"), &mut settings.cage.average_normals);
                });
            }
        });

        // A loaded cage stays listed and removable while the cage can't apply, so a saved one can still be dropped
        if settings.cage.kind == CageType::CustomFile {
            cage_file(app, ui, cage_applies);
        }
    });
    if let Some(item) = cage_reset {
        if matches!(item, RESET_PARAMETERS | RESET_AND_CLEAR) {
            settings.cage = Default::default();
            reset.insert("cage".into(), json!(settings.cage));
        }
        if matches!(item, CLEAR_STROKES | RESET_AND_CLEAR) {
            app.run("bake.cage.reset", json!({}));
        }
    }

    // Explain why the disabled control is unavailable
    let skew_applies = has_high && settings.skew_applies();
    let skew_menu = reset_menu(tr("Reset Skew Correction Parameters"), tr("Clear All Skew Paint Strokes"));
    let skew_reset = section(ui, tr("Skew Correction"), tr("Reset Skew Correction"), &skew_menu, |ui| {
        edits.greyed(skew_applies, Some(skew_unavailable_reason(settings, has_high)), |edits| {
            paint_button(app, ui, edits, BakePaintTarget::Skew);
            edits.check(ui, "skew.edge_protection", tr("Edge Protection"), &mut settings.skew.edge_protection);
            let edge_protection = settings.skew.edge_protection;
            edits.dependent(ui, edge_protection, tr("Edge settings"), |edits, ui| {
                edits.number(ui, "skew.edge_distance", tr("Edge Distance"), &mut settings.skew.edge_distance, 0.0..=1.0, 2);
                edits.number(ui, "skew.edge_contrast", tr("Edge Contrast"), &mut settings.skew.edge_contrast, 0.0..=1.0, 2);
            });
            edits.choice(
                ui,
                "skew.method",
                tr("Skew Correction Method"),
                &mut settings.skew.method,
                &[(SkewCorrectionMethod::MeshNormalsBased, tr("Mesh Normals Based")), (SkewCorrectionMethod::FaceNormalsBased, tr("Face Normals Based"))],
            );
        });
    });
    if let Some(item) = skew_reset {
        if matches!(item, RESET_PARAMETERS | RESET_AND_CLEAR) {
            settings.skew = Default::default();
            reset.insert("skew".into(), json!(settings.skew));
        }
        if matches!(item, CLEAR_STROKES | RESET_AND_CLEAR) {
            app.run("bake.skew.clear", json!({}));
        }
    }

    (!reset.is_empty()).then_some(Value::Object(reset))
}

/// A section whose header holds a reset button: a plain one without `menu`, else one that opens `menu`.
/// Returns the item the user picked (or `RESET_PARAMETERS` for the plain button)
fn section(ui: &mut Ui, title: &'static str, reset_label: &'static str, menu: &[Entry<usize>], mut body: impl FnMut(&mut Ui)) -> Option<usize> {
    let picked = Cell::new(None);
    Section::fixed(title)
        .strength(HeaderStrength::Section)
        .controls(|ui, _| {
            let button = IconButton::new(IconId::new(RESET_ICON)).label(reset_label).show(ui);
            if menu.is_empty() {
                if button.response.clicked() {
                    picked.set(Some(RESET_PARAMETERS));
                }
            } else if let Some(item) = Menu::new(reset_label).opened_by(&button.response, Trigger::Press).pick(ui, menu).picked {
                picked.set(Some(item));
            }
        })
        .show(ui, |ui, _| body(ui));
    picked.get()
}

/// A sub-heading over a group of a section's controls
fn sub_header(ui: &mut Ui, title: &'static str, mut body: impl FnMut(&mut Ui)) {
    Section::fixed(title).strength(HeaderStrength::Subheading).show(ui, |ui, _| body(ui));
}

/// The three items of a Cage or Skew Correction reset menu
fn reset_menu(parameters: &'static str, strokes: &'static str) -> [Entry<usize>; 3] {
    [Entry::new(RESET_PARAMETERS, parameters), Entry::new(CLEAR_STROKES, strokes), Entry::new(RESET_AND_CLEAR, tr("Reset and Clear All"))]
}

/// Why Skew Correction can't apply: no high poly (`has_high` false), or `settings` rule it out (see [`BakeSettings::skew_applies`])
fn skew_unavailable_reason(settings: &BakeSettings, has_high: bool) -> &'static str {
    if !has_high {
        tr("Skew Correction applies once a high poly mesh is loaded.")
    } else if settings.high_poly.use_low_as_high {
        tr("Skew Correction is not available while the low poly mesh is used as the high poly mesh.")
    } else if settings.cage.kind == CageType::CustomFile {
        tr("Skew Correction needs a distance-based cage: a custom cage file sets the ray directions itself.")
    } else if settings.cage.kind == CageType::Automatic {
        tr("Skew Correction needs a distance-based cage: the automatic cage is fitted to the high poly as it is.")
    } else {
        tr("Skew Correction needs Average Normals turned on in the cage settings.")
    }
}

/// How the Antialiasing dropdown names `antialiasing`
pub(super) fn antialiasing_label(antialiasing: BakeAntialiasing) -> &'static str {
    match antialiasing {
        BakeAntialiasing::None => tr("None"),
        BakeAntialiasing::Subsampling2x2 => tr("Subsampling 2x2"),
        BakeAntialiasing::Subsampling4x4 => tr("Subsampling 4x4"),
        BakeAntialiasing::Subsampling8x8 => tr("Subsampling 8x8"),
    }
}

/// The smallest output size offered, as in the reference; a project saved with a smaller one keeps it
const SMALLEST_OUTPUT_SIZE: u32 = 32;

/// Width, the link, then the height it ties to the width, as in the reference. Each shows mixed while the selected
/// sets differ; toggling the link goes to the command, so over a range each set's height follows its own width, or
/// keeps its own height when unlinked
fn output_size(ui: &mut Ui, edits: &mut Edits, settings: &mut CommonBakeSettings) {
    let sizes: Vec<Entry<BakeResolution>> = BakeResolution::ALL
        .into_iter()
        .filter(|resolution| resolution.pixels() >= SMALLEST_OUTPUT_SIZE)
        .map(|resolution| Entry::new(resolution, resolution.pixels().to_string()))
        .collect();
    let was_linked = settings.resolution_height.is_none();
    let mut linked = was_linked;
    let width = settings.resolution;
    let height = settings.resolution_height.unwrap_or(width);
    let shown_width = if edits.is_mixed("common.resolution", width) { Mixed::Mixed } else { Mixed::Same(width) };
    let shown_height = if edits.is_mixed("common.resolution_height", settings.resolution_height) { Mixed::Mixed } else { Mixed::Same(height) };
    let mut picked_width = None;
    let mut picked_height = None;
    Field::new(tr("Output Size")).layout(FieldLayout::Above).show(ui, |ui, _| {
        Row::new().show(ui, |ui, _| {
            let events = edits.dress(Select::new(tr("Output Width"), Bind::given(shown_width), &sizes)).show(ui).events;
            picked_width = edits.record(&events);
            edits.link(ui, tr("Lock Output Size"), &mut linked, true);

            // While linked the height follows the width
            let events = edits.dress(Select::new(tr("Output Height"), Bind::given(shown_height), &sizes).enabled(!linked)).show(ui).events;
            picked_height = edits.record(&events);
        });
    });
    if let Some(size) = picked_width {
        settings.resolution = size;
        edits.set("common.resolution", size);
    }
    if let Some(size) = picked_height {
        settings.resolution_height = Some(size);
        edits.set("common.resolution_height", size);
    }
    if linked != was_linked {
        edits.set_output_size_linked(linked);
    }
}

/// The high poly meshes, one row each with × to remove it, and + beside them to add some; files still loading show greyed
fn high_poly_scene(app: &mut TextureCraftApp, ui: &mut Ui) {
    #[cfg(not(target_arch = "wasm32"))]
    let loading: Vec<String> =
        app.high_poly_job.iter().flat_map(|job| job.file_names()).map(|name| crate::i18n::trf("Loading {name}...", &[("name", &name)])).collect();
    #[cfg(target_arch = "wasm32")]
    let loading: [String; 0] = [];

    let meshes = &app.session.doc.bake_meshes.high;
    let rows: Vec<crate::file_list::FileRow<'_>> = meshes
        .iter()
        .map(|mesh| crate::file_list::FileRow { name: &mesh.name, folder: mesh.folder.as_deref(), loading: false })
        .chain(loading.iter().map(|name| crate::file_list::FileRow { name, folder: None, loading: true }))
        .collect();
    let answer = crate::file_list::file_list(
        ui,
        tr("High Poly Scene"),
        &rows,
        HIGH_POLY_LIST_MIN_ROWS,
        crate::file_list::FileListAdd { icon: IconId::new("plus"), label: tr("Add High-Poly Meshes"), enabled: true },
        tr("Remove"),
    );
    if let Some(index) = answer.removed {
        app.run("bake.highPoly.remove", json!({ "index": index }));
    }
    if answer.add {
        crate::web_files::import_bake_mesh(app, &ui.ctx().clone(), false);
    }
}

/// The cage file's row, with the folder button that loads one while the cage `applies`
fn cage_file(app: &mut TextureCraftApp, ui: &mut Ui, applies: bool) {
    let cage = app.session.doc.bake_meshes.cage.as_ref();
    let rows: Vec<crate::file_list::FileRow<'_>> =
        cage.iter().map(|mesh| crate::file_list::FileRow { name: &mesh.name, folder: mesh.folder.as_deref(), loading: false }).collect();
    let answer = crate::file_list::file_list(
        ui,
        tr("Cage Scene"),
        &rows,
        CAGE_LIST_MIN_ROWS,
        crate::file_list::FileListAdd { icon: IconId::new("folder-open"), label: tr("Load Cage"), enabled: applies },
        tr("Remove Cage"),
    );
    if answer.removed.is_some() {
        app.run("bake.cage.clear", json!({}));
    }
    if answer.add {
        crate::web_files::import_bake_mesh(app, &ui.ctx().clone(), true);
    }
}

/// "Paint Cage" or "Paint Skew Correction", held down as "Stop Painting" while that brush is on, with the brush sliders under it
fn paint_button(app: &mut TextureCraftApp, ui: &mut Ui, edits: &mut Edits, target: BakePaintTarget) {
    let label = match target {
        BakePaintTarget::Cage => tr("Paint Cage"),
        BakePaintTarget::Skew => tr("Paint Skew Correction"),
    };
    let mut brush = app.ui.bake_paint_brush;
    let active = brush.on && brush.target == target;
    let (glyph, text) = if active { ("prohibit", tr("Stop Painting")) } else { ("pencil-simple", label) };
    let toggled = edits.dress(ToggleButton::new(text, Bind::given(active)).icon(IconId::new(glyph))).show(ui).edit.events;
    if toggled.value().is_some() {
        brush.on = !active;
        if brush.target != target {
            brush.value = match target {
                BakePaintTarget::Cage => CAGE_BRUSH_VALUE,
                BakePaintTarget::Skew => SKEW_BRUSH_VALUE,
            };
        }
        brush.target = target;
    }
    if brush.on && brush.target == target {
        // The brush belongs to the view, not to the bake settings: its sliders record no edit
        edits.dependent(ui, true, tr("Brush"), |edits, ui| {
            for (name, value, range, decimals) in [
                (tr("Radius"), &mut brush.radius, BRUSH_RADIUS, 3),
                (tr("Value"), &mut brush.value, 0.0..=1.0, 2),
                (tr("Hardness"), &mut brush.hardness, 0.0..=1.0, 2),
            ] {
                let range = f64::from(*range.start())..=f64::from(*range.end());
                if let Some(picked) = edits.slider(ui, name, Mixed::Same(f64::from(*value)), range, decimals, true).value() {
                    *value = *picked as f32;
                }
            }
        });
        if app.ui.layout == crate::state::ViewLayout::Only3D {
            app.ui.layout = crate::state::ViewLayout::Split;
        }
    }
    app.ui.bake_paint_brush = brush;
}
