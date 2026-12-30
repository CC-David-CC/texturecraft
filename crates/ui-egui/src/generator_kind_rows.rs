//! The Parameters rows of the kinds with only their own controls: 3D Distance, 3D Linear Gradient, UV Border Distance, Grayscale Conversion, Dripping Rust, UV Random Color and UV Checker

use std::ops::RangeInclusive;

use craft::color_ui::ui::ColorPopoverKind;
use craft::color_ui::ui::gradient::{ColorStop, GradientEditor, GradientStops, StopRows, StopRules};
use craft::theme::Srgba;
use craft::ui::buttons::ToggleButton;
use craft::ui::contract::{Bind, FieldLayout, Props as _, Show as _, ShowContainer as _, SideLabel};
use craft::ui::form::Field;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::style::DataChannel;
use craft::ui::text::NumberField;
use craft::ui::value_drag::SliderFill;
use egui::Ui;
use serde_json::{Value as Json, json};
use texturecraft_engine::core::{
    BorderDistanceParameters, DistanceParameters, DrippingRustParameters, Generator, GeneratorGrayscale, GrayscaleConversionParameters, KindControls,
    LinearGradientParameters, UvCheckerParameters, UvRandomColorParameters,
};

use crate::TextureCraftApp;
use crate::edit_merge::last_edit;
// PLAN: assumed `crate::color_bar::color_bar` (ct.A2)
use crate::color_bar::color_bar;
use crate::filter_rows::{self, ChoiceLook};
use crate::generator_panel::preview_button;
use crate::generator_params::{kind_params, merged};
use crate::generator_point_pick::GeneratorPointPick;
use crate::i18n::{n_, tr, trf};
use crate::seed_field::seed_field;

/// A slider row over `range`, bound to `value`; a range that starts below 0 fills from 0, `decimals` 0 steps whole numbers. The result is the edit's merge flag
pub(crate) fn slider_row(ui: &mut Ui, label: &str, value: &mut f32, range: RangeInclusive<f32>, decimals: usize) -> Option<bool> {
    let edit = if decimals == 0 {
        filter_rows::whole_slider_row(ui, label, *value, range)
    } else {
        let fill = if *range.start() < 0.0 { SliderFill::From(0.0) } else { SliderFill::Start };
        filter_rows::slider_row(ui, label, *value, range, decimals, fill)
    };
    edit.map(|(edited, merge)| {
        *value = edited;
        merge
    })
}

/// A slider over 0..=1 with two places
pub(crate) fn unit_row(ui: &mut Ui, label: &str, value: &mut f32) -> Option<bool> {
    slider_row(ui, label, value, 0.0..=1.0, 2)
}

/// An angle row (slider and dial) over one turn
pub(crate) fn angle_row(ui: &mut Ui, label: &str, value: &mut f32) -> Option<bool> {
    // PLAN: `filter_rows::angle_row` (properties-w10) has no degree suffix, whole-degree decimals or range option
    filter_rows::angle_row(ui, label, *value).map(|(edited, merge)| {
        *value = edited;
        merge
    })
}

/// A switch row; true when it was flipped
pub(crate) fn switch_row(ui: &mut Ui, label: &str, value: &mut bool) -> bool {
    match filter_rows::toggle_row(ui, label, *value) {
        Some(flipped) => {
            *value = flipped;
            true
        }
        None => false,
    }
}

/// The preview beside the stack of controls `sliders` draws
pub(crate) fn picture_beside(app: &mut TextureCraftApp, ui: &mut Ui, id: u64, generator: &Generator, solo: Option<usize>, mut sliders: impl FnMut(&mut Ui)) {
    Row::new().show(ui, |ui, _| {
        preview_button(app, ui, id, generator, solo);
        Stack::new().show(ui, |ui, _| sliders(ui));
    });
}

/// The rows of generator effect `id`, whose own controls are `controls`
pub(crate) fn kind_rows(app: &mut TextureCraftApp, ui: &mut Ui, id: u64, generator: &Generator, controls: KindControls) {
    if generator.kind.includes_randomness()
        && let Some(seed) = seed_field(ui, tr("Seed"), generator.seed)
    {
        app.run("effect.set", json!({"effect": id, "seed": seed}));
    }

    // UV Random Color and UV Checker make colors: Invert is the reference's on the grayscale kinds only
    if !matches!(controls, KindControls::UvRandomColor(_) | KindControls::UvChecker(_)) {
        let mut invert = generator.invert;
        if switch_row(ui, tr("Invert"), &mut invert) {
            app.run("effect.set", json!({"effect": id, "invert": invert}));
        }
    }

    let edit = match controls {
        KindControls::Distance(distance) => distance_rows(app, ui, id, generator, distance),
        KindControls::LinearGradient(gradient) => linear_gradient_rows(app, ui, id, generator, gradient),
        KindControls::BorderDistance(border) => border_rows(app, ui, id, generator, border),
        KindControls::Grayscale(grayscale) => grayscale_rows(app, ui, id, generator, grayscale),
        KindControls::DrippingRust(rust) => rust_rows(app, ui, id, generator, rust),
        KindControls::UvRandomColor(random) => random_color_rows(ui, random),
        KindControls::UvChecker(checker) => checker_rows(app, ui, id, generator, checker),
    };
    if let Some((merge, edited)) = edit {
        app.run("effect.set", merged(json!({"effect": id, "merge": merge}), edited));
    }
}

/// An edit: whether it continues the last undo step, and the controls to send
type KindEdit = Option<(bool, Json)>;

/// The controls `controls` to send when `merge` says one was edited
fn sent(merge: Option<bool>, controls: KindControls) -> KindEdit {
    merge.map(|merge| (merge, kind_params(&controls)))
}

/// A point's X, Y and Z (across the mesh's evenly scaled bounds) with its pick-on-mesh button; returns its edit
fn point_row(app: &mut TextureCraftApp, ui: &mut Ui, label: &str, point: &mut [f32; 3], pick: GeneratorPointPick) -> Option<bool> {
    let armed = app.generator_point_pick == Some(pick);
    let mut edit = None;
    let mut toggled = false;
    Field::new(label.to_owned()).show(ui, |ui, _| {
        Row::new().show(ui, |ui, _| {
            let axes = [("X", DataChannel::Red), ("Y", DataChannel::Green), ("Z", DataChannel::Blue)];
            for ((letter, channel), coordinate) in axes.into_iter().zip(point.iter_mut()) {
                let side = SideLabel::new().hue(channel);
                let shown = Field::new(letter).side(side).layout(FieldLayout::Inside).show(ui, |ui, _| {
                    NumberField::new(letter, Bind::given(Some(f64::from(*coordinate)))).range(0.0..=1.0).step(0.01).scrub_step(POINT_DRAG_STEP).show(ui)
                });
                if let Some((Some(value), merge)) = shown.inner.as_ref().and_then(|out| last_edit(ui.ctx(), &out.events)) {
                    *coordinate = (value as f32).clamp(0.0, 1.0);
                    edit = edit.or(Some(merge));
                }
            }
            // PLAN: assumed icon id `crosshair` (the catalog's CROSSHAIR_SIMPLE)
            let button = ToggleButton::new(trf("Pick {name} on the mesh", &[("name", &label)]), Bind::given(armed))
                .icon(craft::ui::primitives::IconSpec::svg(craft::behavior::IconId::new("crosshair")))
                .icon_only()
                .tooltip(tr("Pick on the mesh"))
                .show(ui);
            toggled |= !button.events.is_empty();
        });
    });
    if toggled {
        GeneratorPointPick::toggle(app, pick);
    }
    edit
}

/// Change of a point's coordinate per point scrubbed
const POINT_DRAG_STEP: f64 = 0.005;

/// 3D Distance: Radius, Offset and Contrast beside the preview, then its point
fn distance_rows(app: &mut TextureCraftApp, ui: &mut Ui, id: u64, generator: &Generator, shown: DistanceParameters) -> KindEdit {
    let mut edited = shown;
    let mut edit = None;
    picture_beside(app, ui, id, generator, None, |ui| {
        edit = edit.or(slider_row(ui, tr("Radius"), &mut edited.radius, DistanceParameters::RADIUS_RANGE, 2));
        edit = edit.or(unit_row(ui, tr("Offset"), &mut edited.offset));
        edit = edit.or(unit_row(ui, tr("Contrast"), &mut edited.contrast));
    });
    edit = edit.or(point_row(app, ui, tr("3D Position"), &mut edited.point, GeneratorPointPick { effect: id, point: "distance" }));
    sent(edit, KindControls::Distance(edited))
}

/// 3D Linear Gradient: Balance and Contrast beside the preview, then its start and end
fn linear_gradient_rows(app: &mut TextureCraftApp, ui: &mut Ui, id: u64, generator: &Generator, shown: LinearGradientParameters) -> KindEdit {
    let mut edited = shown;
    let mut edit = None;
    picture_beside(app, ui, id, generator, None, |ui| {
        edit = edit.or(unit_row(ui, tr("Balance"), &mut edited.balance));
        edit = edit.or(unit_row(ui, tr("Contrast"), &mut edited.contrast));
    });
    edit = edit.or(point_row(app, ui, tr("3D Position Start"), &mut edited.start, GeneratorPointPick { effect: id, point: "start" }));
    edit = edit.or(point_row(app, ui, tr("3D Position End"), &mut edited.end, GeneratorPointPick { effect: id, point: "end" }));
    sent(edit, KindControls::LinearGradient(edited))
}

/// UV Border Distance: Distance, Smoothness and Balance beside the preview, then Contrast
fn border_rows(app: &mut TextureCraftApp, ui: &mut Ui, id: u64, generator: &Generator, shown: BorderDistanceParameters) -> KindEdit {
    let mut edited = shown;
    let mut edit = None;
    picture_beside(app, ui, id, generator, None, |ui| {
        edit = edit.or(unit_row(ui, tr("Distance"), &mut edited.distance));
        edit = edit.or(unit_row(ui, tr("Smoothness"), &mut edited.smoothness));
        edit = edit.or(unit_row(ui, tr("Balance"), &mut edited.balance));
    });
    edit = edit.or(unit_row(ui, tr("Contrast"), &mut edited.contrast));
    sent(edit, KindControls::BorderDistance(edited))
}

/// Grayscale Conversion: its type, Balance, Contrast and Tile beside the preview, then Rotation and Safe Rotation (its image is in Image inputs)
fn grayscale_rows(app: &mut TextureCraftApp, ui: &mut Ui, id: u64, generator: &Generator, shown: GrayscaleConversionParameters) -> KindEdit {
    let mut edited = shown;
    let mut edit = None;
    let all = &GeneratorGrayscale::ALL;
    if let Some(picked) = filter_rows::choice_row(ui, tr("Grayscale Type"), ChoiceLook::Select, all, edited.grayscale, |grayscale| grayscale.label()) {
        edited.grayscale = picked;
        edit = Some(false);
    }
    picture_beside(app, ui, id, generator, None, |ui| {
        edit = edit.or(unit_row(ui, tr("Balance"), &mut edited.balance));
        edit = edit.or(unit_row(ui, tr("Contrast"), &mut edited.contrast));
        edit = edit.or(slider_row(ui, tr("Tile"), &mut edited.tile, GrayscaleConversionParameters::TILE_RANGE, 0));
    });
    edited.tile = edited.tile.round();
    edit = edit.or(angle_row(ui, tr("Rotation"), &mut edited.rotation));
    if switch_row(ui, tr("Safe Rotation"), &mut edited.safe_rotation) {
        edit = Some(false);
    }
    sent(edit, KindControls::Grayscale(edited))
}

/// The rust coverage and specks sit beside the preview, with streak controls below
fn rust_rows(app: &mut TextureCraftApp, ui: &mut Ui, id: u64, generator: &Generator, shown: DrippingRustParameters) -> KindEdit {
    let mut edited = shown;
    let mut edit = None;
    picture_beside(app, ui, id, generator, None, |ui| {
        edit = edit.or(unit_row(ui, tr("Rust Coverage"), &mut edited.spreading));
        edit = edit.or(unit_row(ui, tr("Speck Definition"), &mut edited.contrast));
        edit = edit.or(unit_row(ui, tr("Speck Softness"), &mut edited.spreading_smoothness));
    });
    edit = edit.or(unit_row(ui, tr("Streak Reach"), &mut edited.drips_intensity));
    edit = edit.or(unit_row(ui, tr("Streak Softness"), &mut edited.drips_smoothness));
    let mut samples = edited.drips_samples as f32;
    if let Some(merge) = slider_row(ui, tr("Samples per Streak"), &mut samples, 0.0..=DrippingRustParameters::MAX_SAMPLES as f32, 0) {
        edited.drips_samples = samples.round() as u32;
        edit = edit.or(Some(merge));
    }
    let axis_name = |axis: u8| match axis {
        0 => n_("X"),
        1 => n_("Y"),
        _ => n_("Z"),
    };
    if let Some(picked) = filter_rows::choice_row(ui, tr("Flow Axis"), ChoiceLook::Segmented, &[0u8, 1, 2], edited.axis, axis_name) {
        edited.axis = picked;
        edit = Some(false);
    }
    sent(edit, KindControls::DrippingRust(edited))
}

/// UV Random Color: where its colors come from; a custom gradient shows the gradient editor (as the Gradient filter's)
fn random_color_rows(ui: &mut Ui, shown: UvRandomColorParameters) -> KindEdit {
    let mut edited = shown.clone();
    let mut edit: KindEdit = None;
    let source_name = |custom: bool| if custom { n_("Custom Gradient") } else { n_("Random") };
    if let Some(custom) = filter_rows::choice_row(ui, tr("Color Source Mode"), ChoiceLook::Segmented, &[false, true], edited.custom_gradient, source_name) {
        edited.custom_gradient = custom;
        edit = sent(Some(false), KindControls::UvRandomColor(edited.clone()));
    }

    if !edited.custom_gradient {
        return edit;
    }

    // The editor moves and recolours the shown stops; the quantity slider alone changes how many show
    let used = shown.used_colors().to_vec();
    let places = shown.used_positions();
    let count = used.len();
    let stops = GradientStops::new(used.iter().zip(&places).map(|(color, place)| ColorStop::new(*place, Srgba::from_linear_rgb(*color))).collect());
    let output = GradientEditor::new(tr("Custom Gradient"), Bind::given(stops.clone())).rules(StopRules::new(StopRows::ColorOnly).stops(count, count)).show(ui);
    if let Some((next, merge)) = last_edit(ui.ctx(), &output.edit.events) {
        let mut params = json!({});
        let mut recoloured = false;
        let mut moved = places.clone();
        for (index, stop) in next.color.iter().enumerate().take(count) {
            let unchanged = stops.color.get(index).is_some_and(|before| before.color.to_array() == stop.color.to_array());
            if !unchanged && let Some(slot) = edited.gradient.get_mut(index) {
                *slot = stop.color.to_linear_rgb();
                recoloured = true;
            }
            if let Some(place) = moved.get_mut(index) {
                *place = stop.location;
            }
        }
        if recoloured {
            params = merged(params, gradient_colors(&edited));
        }
        if moved != places {
            params = merged(params, gradient_places(&shown, &moved));
        }
        if recoloured || moved != places {
            edit = edit.or(Some((merge, params)));
        }
    }

    let mut quantity = count as f32;
    let range = f32::from(UvRandomColorParameters::MIN_QUANTITY)..=UvRandomColorParameters::MAX_GRADIENT_COLORS as f32;
    let counted = slider_row(ui, tr("Color Quantity"), &mut quantity, range, 0).map(|merge| (merge, json!({"gradientQuantity": quantity.round()})));
    edit.or(counted)
}

/// The colors of `random` to send: all of them, then its count again (the colors reset it)
fn gradient_colors(random: &UvRandomColorParameters) -> Json {
    let mut params = json!({"gradientColors": random.gradient});
    if let Some(quantity) = random.quantity {
        params["gradientQuantity"] = json!(quantity);
    }
    params
}

/// The places to send: `used` (the used colors' places) and the hidden colors' own
fn gradient_places(random: &UvRandomColorParameters, used: &[f32]) -> Json {
    let hidden = random.positions.iter().skip(used.len()).copied();
    json!({"gradientPositions": used.iter().copied().chain(hidden).collect::<Vec<f32>>()})
}

/// One colour bar of a UV Checker: the bar's edit; the bar routes its own screen pick
fn checker_color(app: &mut TextureCraftApp, ui: &mut Ui, label: &'static str, value: &mut [f32; 3]) -> Option<bool> {
    let changed = color_bar(app, ui, label, None, *value, ColorPopoverKind::Hanging)?;
    *value = changed.color;
    Some(changed.merge)
}

/// UV Checker: its color mode with the uniform color, Checker Grid Tile, Checker Grid Opacity and UV Borders Width beside the preview, then UV Borders Color
fn checker_rows(app: &mut TextureCraftApp, ui: &mut Ui, id: u64, generator: &Generator, shown: UvCheckerParameters) -> KindEdit {
    let mut edited = shown;
    let mut edit = None;
    let mode_name = |random: bool| if random { n_("Random") } else { n_("Uniform") };
    if let Some(random) = filter_rows::choice_row(ui, tr("Checker Color Mode"), ChoiceLook::Segmented, &[false, true], edited.random_colors, mode_name) {
        edited.random_colors = random;
        edit = Some(false);
    }
    if !edited.random_colors {
        edit = edit.or(checker_color(app, ui, tr("Checker Color"), &mut edited.checker_color));
    }

    let mut tile = edited.grid_tile as f32;
    let tiles = *UvCheckerParameters::GRID_TILE_RANGE.start() as f32..=*UvCheckerParameters::GRID_TILE_RANGE.end() as f32;
    picture_beside(app, ui, id, generator, None, |ui| {
        edit = edit.or(slider_row(ui, tr("Checker Grid Tile"), &mut tile, tiles.clone(), 0));
        edit = edit.or(unit_row(ui, tr("Checker Grid Opacity"), &mut edited.grid_opacity));
        edit = edit.or(unit_row(ui, tr("UV Borders Width"), &mut edited.border_width));
    });
    edited.grid_tile = tile.round() as u32;

    edit = edit.or(checker_color(app, ui, tr("UV Borders Color"), &mut edited.border_color));
    sent(edit, KindControls::UvChecker(edited))
}
