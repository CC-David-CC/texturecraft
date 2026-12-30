//! A generator effect's properties, laid out like the reference app's: its slot, Parameters, Image inputs, Resolution, Attributes

use craft::behavior::IconId;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Picture, Shade, Text};
use craft::ui::form::Field;

use craft::ui::patterns::presets::PickerField;
use craft::ui::sections::Section;
use craft::ui::tile_grid::TileZoom;
use egui::{Ui, pos2};
use serde_json::json;
use texturecraft_engine::core::{
    CookResolution, Generator, GeneratorKind, KindControls, LayerId, LightParameters, ResolutionMode, SectionParameters, WearParameters,
};

use crate::TextureCraftApp;
use crate::fill_material_panel::{band_size, texture_set_size};
use crate::generator_input_card::input_card;
use crate::generator_input_slot::GeneratorInputSlot;
use crate::generator_params::{defaults_of, differs_from_defaults};
use crate::generator_section_rows::{global_rows, ramp_rows, section_rows, texture_card};
use crate::generator_wear_rows::{light_rows, micro_switch_card, wear_rows};
use crate::i18n::tr;
use crate::resource_picker;
use crate::shelf_preview::ShelfPreview;
use crate::state::GeneratorPreview;
use crate::thumbs::AppThumbKey;

mod bake_note;

/// The texture set size a project without one is shown against
const FALLBACK_TEXTURE_SET_SIZE: u32 = 2048;

/// From the small preview's left edge to the enlarged window's right edge when it first opens, in points: clear of the properties panel
const BESIDE_GAP: f32 = 24.0;

/// Three wider tiles fit long generator names on two lines in the Properties panel
const GENERATOR_PICKER_COLUMNS: u16 = 3;
/// Start at 1.5 times the card thumbnail size and allow enlargement in quarter-size steps
const GENERATOR_PICKER_ZOOM: TileZoom = TileZoom::bounded(1.5, 5.0, 0.25, 1.5);

/// The settings of generator effect `id` on `layer`
pub(crate) fn generator_properties(app: &mut TextureCraftApp, ui: &mut Ui, layer: LayerId, id: u64, generator: &Generator) {
    Section::fixed(tr("Generator")).show(ui, |ui, _| {
        slot_card(app, ui, id, generator);
        bake_note::bake_notes(app, ui, generator);
    });

    let changed = differs_from_defaults(generator);
    let mut reset = false;
    Section::new(tr("Parameters"))
        .controls(|ui, _| {
            if IconButton::new(IconId::new("undo")).label(tr("Restore defaults")).enabled(changed).show(ui).clicks > 0 {
                reset = true;
            }
        })
        .show(ui, |ui, _| rows(app, ui, (layer, id), generator));
    if reset {
        app.run("effect.set", defaults_of(id, generator));
    }

    // Only Grayscale Conversion accepts an image among generators with dedicated controls
    let slots: Vec<GeneratorInputSlot> = match generator.kind_controls() {
        Some(KindControls::Grayscale(_)) => vec![GeneratorInputSlot::Image],
        Some(_) => Vec::new(),
        None => generator.inputs_in_use().iter().map(|map| GeneratorInputSlot::Map(*map)).collect(),
    };
    if !slots.is_empty() {
        let count = slots.len().to_string();
        Section::new(tr("Image inputs"))
            .initially_open(false)
            .controls(move |ui, _| {
                Text::new(count.clone()).shade(Shade::Muted).show(ui);
            })
            .show(ui, |ui, _| {
                for slot in &slots {
                    input_card(app, ui, (layer, id), *slot, slot.source(generator));
                }
            });
    }

    let texture_set = texture_set_size(app, FALLBACK_TEXTURE_SET_SIZE);
    if let Some(picked) = crate::resolution_band::resolution_band(ui, band_size(generator.resolution, texture_set), texture_set) {
        let size = match picked {
            CookResolution::Relative(factor) => json!({"resolution": format!("{:?}", ResolutionMode::Auto), "resolutionFactor": factor}),
            CookResolution::Fixed(size) => json!({"resolution": format!("{:?}", ResolutionMode::Custom), "customResolution": size, "resolutionFactor": 0}),
        };
        app.run("effect.set", crate::generator_params::merged(json!({"effect": id}), size));
    }

    Section::new(tr("Attributes")).initially_open(false).show(ui, |ui, _| attributes(ui, generator.kind));
}

/// The card naming the generator: its orb and name; a click opens the generator picker
fn slot_card(app: &mut TextureCraftApp, ui: &mut Ui, id: u64, generator: &Generator) {
    // Give the picker the full panel width to accommodate long captions
    let panel_width = ui.available_width();
    let tabs = crate::generator_slot::tabs();
    let mut shown = Some(generator.kind.id());

    let output = resource_picker::show(ui, tr(generator.kind.label()), Bind::bound(&mut shown), &tabs, &app.thumbs, |picker| {
        picker.field(PickerField::Card).detail(tr("Generator")).width(panel_width).columns(GENERATOR_PICKER_COLUMNS).thumb_range(GENERATOR_PICKER_ZOOM)
    });

    if let Some(picked) = output.picked {
        crate::generator_slot::pick_kind(app, id, generator.kind, picked);
    }
}

/// The preview of generator effect `effect` as set, or Curvature size `solo` alone while one is under the pointer or held
pub(crate) fn preview_picture<'a>(app: &'a TextureCraftApp, effect: u64, generator: &Generator, solo: Option<usize>) -> Picture<'a> {
    app.thumbs.picture(tr("Preview"), AppThumbKey::generator_preview(effect, preview_of(app, generator, solo)))
}

/// The enlarged window's picture of generator effect `effect`: always the whole set, under a key of its own so the small preview's solo renders never restart it
// PLAN: assumed `AppThumbKey::generator_window(effect: u64, preview: ShelfPreview) -> Self` (L-146 decision 30, assets-w6)
pub(crate) fn window_picture<'a>(app: &'a TextureCraftApp, effect: u64, generator: &Generator) -> Picture<'a> {
    app.thumbs.picture(tr("Preview"), AppThumbKey::generator_window(effect, preview_of(app, generator, None)))
}

/// What a preview of `generator` shows: Curvature size `solo` alone when asked for, else the set as it is
fn preview_of(app: &TextureCraftApp, generator: &Generator, solo: Option<usize>) -> ShelfPreview {
    match (generator.kind, generator.detail_in_use(), solo) {
        (GeneratorKind::Curvature, Some(detail), Some(size)) => ShelfPreview::Curvature { mode: detail.mode, solo: Some(size) },
        _ => ShelfPreview::generator_set(generator, &app.session.images),
    }
}

/// The preview of generator effect `effect` as a button: a click opens it enlarged beside the button, or closes it when it is the one open
pub(crate) fn preview_button(app: &mut TextureCraftApp, ui: &mut Ui, effect: u64, generator: &Generator, solo: Option<usize>) {
    let open = app.ui.windows.generator_preview.as_ref().is_some_and(|preview| preview.effect == effect);
    let clicked = {
        let picture = preview_picture(app, effect, generator, solo);
        // PLAN: assumed `Button::picture_face(picture)`, the variant whose face is the picture at the size its row gives (L-146 decision 65, controls-w4)
        let shown = Button::new(tr("Enlarge preview")).picture_face(picture).selected(open).show(ui);
        shown.clicked().then_some(shown.response.rect)
    };
    if let Some(rect) = clicked {
        app.ui.windows.generator_preview = (!open).then(|| GeneratorPreview { effect, beside: pos2(rect.left() - BESIDE_GAP, rect.center().y) });
    }
}

/// The Parameters section's rows: the kind's own controls, else the global block and the earlier model's ramp
fn rows(app: &mut TextureCraftApp, ui: &mut Ui, (layer, id): (LayerId, u64), generator: &Generator) {
    let kind = generator.kind;
    if let Some(controls) = generator.kind_controls() {
        crate::generator_kind_rows::kind_rows(app, ui, id, generator, controls);
        return;
    }

    if let Some(defaults) = WearParameters::defaults(kind) {
        // A wear generator saved before its wear controls shows them at their defaults: editing one moves it onto them
        wear_rows(app, ui, (layer, id), generator, generator.wear.unwrap_or(defaults));
        return;
    }

    if let Some(light) = generator.light {
        light_rows(app, ui, id, generator, Some(generator.invert), light);
        return;
    }

    global_rows(app, ui, id, generator);
    if generator.on_earlier_model() {
        ramp_rows(app, ui, id, generator);
    }

    // Saved before the section or light controls, a generator shows them at their defaults: editing one moves it onto them
    if let Some(defaults) = SectionParameters::defaults(kind) {
        section_rows(app, ui, id, generator, generator.section_controls().unwrap_or(defaults));
        texture_card(app, ui, (layer, id), generator.texture.as_deref().cloned().unwrap_or_default());
        micro_switch_card(app, ui, (layer, id), generator);
    }
    if let Some(defaults) = LightParameters::defaults(kind) {
        light_rows(app, ui, id, generator, None, defaults);
    }
}

/// What a generator kind makes, its category and its tags (read only)
fn attributes(ui: &mut Ui, kind: GeneratorKind) {
    let (description, tags) = match kind {
        GeneratorKind::EdgeWear => (tr("Worn metal edges, scratched."), [tr("mask"), tr("generator"), tr("grayscale"), tr("curvature")]),
        GeneratorKind::FiberGlassEdgeWear => (tr("Worn fibreglass edges."), [tr("mask"), tr("generator"), tr("grayscale"), tr("curvature")]),
        GeneratorKind::Dirt => (tr("Grime in cavities."), [tr("mask"), tr("generator"), tr("grayscale"), tr("ambient occlusion")]),
        GeneratorKind::ThinAreas => (tr("Thin parts of the mesh."), [tr("mask"), tr("generator"), tr("grayscale"), tr("thickness")]),
        GeneratorKind::Curvature => (tr("Convex edges and cavities."), [tr("mask"), tr("generator"), tr("grayscale"), tr("curvature")]),
        GeneratorKind::AmbientOcclusion => (tr("Occluded areas."), [tr("mask"), tr("generator"), tr("grayscale"), tr("ambient occlusion")]),
        GeneratorKind::Position => (tr("A gradient across the mesh."), [tr("mask"), tr("generator"), tr("grayscale"), tr("position")]),
        GeneratorKind::Direction => (tr("Surfaces facing a light."), [tr("mask"), tr("generator"), tr("grayscale"), tr("normal")]),
        GeneratorKind::WorldSpaceNormals => (tr("Surfaces facing along the world's axes."), [tr("mask"), tr("generator"), tr("grayscale"), tr("normal")]),
        GeneratorKind::ThreeDDistance => (tr("A gradient around a point on the mesh."), [tr("mask"), tr("generator"), tr("grayscale"), tr("position")]),
        GeneratorKind::ThreeDLinearGradient => {
            (tr("A gradient between two points on the mesh."), [tr("mask"), tr("generator"), tr("grayscale"), tr("position")])
        }
        GeneratorKind::UvBorderDistance => (tr("A gradient in from the UV islands' borders."), [tr("mask"), tr("generator"), tr("grayscale"), tr("uv")]),
        GeneratorKind::GrayscaleConversion => (tr("An image turned gray."), [tr("mask"), tr("generator"), tr("grayscale"), tr("image")]),
        GeneratorKind::DrippingRust => {
            (tr("Rust in occluded areas, running down in drips."), [tr("mask"), tr("generator"), tr("grayscale"), tr("ambient occlusion")])
        }
        GeneratorKind::UvRandomColor => (tr("A random value per UV island."), [tr("mask"), tr("generator"), tr("grayscale"), tr("uv")]),
        GeneratorKind::UvChecker => (tr("A checker over the UV layout."), [tr("mask"), tr("generator"), tr("grayscale"), tr("uv")]),
    };
    attribute(ui, tr("Description"), description.to_owned());
    attribute(ui, tr("Category"), tr("Generators").to_owned());
    attribute(ui, tr("Tags"), tags.join(", "));
}

/// A read-only row: `text` beside `label`, reported as the row's value
fn attribute(ui: &mut Ui, label: &'static str, text: String) {
    Field::new(label).value(text.clone()).show(ui, |ui, _| {
        Text::new(text.clone()).show(ui);
    });
}
