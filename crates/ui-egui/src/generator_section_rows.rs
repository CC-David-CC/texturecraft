//! The Parameters rows of Curvature, Ambient Occlusion, Position and World Space Normals: the global block, the kind's own card, its axes, Use Texture; and the earlier model's ramp

use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _, SideLabel};
use craft::ui::display::Text;
use craft::ui::form::Field;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::pickers::Select;
use craft::ui::sections::{GateLook, Section};
use craft::ui::style::DataChannel;
use craft::ui::value_drag::{Slider, SliderFill};
use egui::Ui;
use serde_json::json;
use texturecraft_engine::core::{
    AxisBlend, CurvatureDetail, CurvatureMode, Generator, GeneratorGrayscale, GeneratorKind, LayerId, SectionParameters, TextureBlend, TextureLayer,
};

use crate::TextureCraftApp;
use crate::edit_merge::last_edit;
use crate::filter_rows::{self, ChoiceLook};
use crate::generator_input_card::input_card;
use crate::generator_input_slot::GeneratorInputSlot;
use crate::generator_kind_rows::{picture_beside, slider_row, switch_row, unit_row};
use crate::generator_params::{merged, section_params, texture_params};
use crate::i18n::{n_, tr};
use crate::seed_field::seed_field;
use crate::shelf_preview::ShelfPreview;
// PLAN: assumed `AppThumbKey::shelf(ShelfPreview)` and `Thumbs::paint(cx, rect, &key)` (as.A9, assets-w6)
use crate::thumbs::AppThumbKey;

/// The number of Curvature size columns
const SIZE_COLUMNS: usize = 7;

/// The id of Curvature size column `index` of effect `effect`: the columns draw with it and [`solo_size`] asks the pointer about it
fn size_column_id(effect: u64, index: usize) -> egui::Id {
    egui::Id::unique(("curvature_size_column", effect, index))
}

/// The Curvature size column of `effect` the pointer is over or holds, which the preview shows alone
pub(crate) fn solo_size(ctx: &egui::Context, effect: u64) -> Option<usize> {
    (0..SIZE_COLUMNS).find(|&index| craft::ui::runtime::pointer::active_part(ctx, size_column_id(effect, index)).is_some())
}

/// Global Invert, then the preview beside Global Blur, Balance and Contrast: what every generator applies to its finished value
pub(crate) fn global_rows(app: &mut TextureCraftApp, ui: &mut Ui, id: u64, generator: &Generator) {
    let (mut invert, mut global) = (generator.invert, generator.global);
    let mut edit = switch_row(ui, tr("Global Invert"), &mut invert).then_some(false);
    let solo = solo_size(ui.ctx(), id);
    picture_beside(app, ui, id, generator, solo, |ui| {
        edit = edit.or(unit_row(ui, tr("Global Blur"), &mut global.blur));
        edit = edit.or(unit_row(ui, tr("Global Balance"), &mut global.balance));
        edit = edit.or(unit_row(ui, tr("Global Contrast"), &mut global.contrast));
    });
    if let Some(merge) = edit {
        app.run(
            "effect.set",
            json!({"effect": id, "invert": invert, "blur": global.blur, "balance": global.balance, "contrast": global.contrast, "merge": merge}),
        );
    }
}

/// The kind's own card (Curvature's mode and sizes in it), then one card per axis, showing `shown`
pub(crate) fn section_rows(app: &mut TextureCraftApp, ui: &mut Ui, id: u64, generator: &Generator, shown: SectionParameters) {
    let kind = generator.kind;
    let title = match kind {
        GeneratorKind::Curvature => tr("Curvature"),
        GeneratorKind::AmbientOcclusion => tr("Ambient Occlusion"),
        GeneratorKind::Position => tr("Position Gradient"),
        _ => tr("World Space Normal"),
    };
    let mut edited = shown;
    let mut edit = None;
    Section::new(title).show(ui, |ui, _| {
        edit = edit.or(switch_row(ui, tr("Invert"), &mut edited.invert).then_some(false));
        if kind == GeneratorKind::Curvature {
            curvature_detail_rows(app, ui, id, generator.detail.as_ref());
        }
        if SectionParameters::has_blur(kind) {
            edit = edit.or(slider_row(ui, tr("Blur"), &mut edited.blur, SectionParameters::BLUR_RANGE, 2));
        }
        if SectionParameters::has_balance(kind) {
            edit = edit.or(unit_row(ui, tr("Balance"), &mut edited.balance));
        }
        edit = edit.or(unit_row(ui, tr("Contrast"), &mut edited.contrast));
        if SectionParameters::has_brightness(kind) {
            edit = edit.or(slider_row(ui, tr("Brightness"), &mut edited.brightness, SectionParameters::BRIGHTNESS_RANGE, 2));
        }
    });

    if SectionParameters::has_axes(kind) {
        let axes =
            [("X", tr("Right to Left"), DataChannel::Red), ("Y", tr("Top To Bottom"), DataChannel::Green), ("Z", tr("Front to Back"), DataChannel::Blue)];
        for (axis, (letter, name, channel)) in edited.axes.iter_mut().zip(axes) {
            Section::new(name).show(ui, |ui, _| {
                let field = Field::new(letter).side(SideLabel::new().hue(channel));
                if let Some((weight, merge)) = filter_rows::slider_in(ui, field, axis.weight, 0.0..=1.0, 2, SliderFill::Start) {
                    axis.weight = weight;
                    edit = edit.or(Some(merge));
                }
                edit = edit.or(switch_row(ui, tr("Invert"), &mut axis.invert).then_some(false));
                if let Some(picked) = filter_rows::choice_row(ui, tr("Blending Mode"), ChoiceLook::Select, &AxisBlend::ALL, axis.blend, axis_blend_label) {
                    axis.blend = picked;
                    edit = Some(false);
                }
            });
        }
    }
    if let Some(merge) = edit {
        app.run("effect.set", merged(json!({"effect": id, "merge": merge}), section_params(kind, &edited)));
    }
}

/// Curvature's Mode, each mode pictured, and its detail sizes as columns (`detail` None: saved before detail sizes)
fn curvature_detail_rows(app: &mut TextureCraftApp, ui: &mut Ui, id: u64, detail: Option<&CurvatureDetail>) {
    let shown = detail.cloned().unwrap_or_default();
    let entries: Vec<Entry<CurvatureMode>> = CurvatureMode::ALL.into_iter().map(|mode| Entry::new(mode, curvature_mode_label(mode))).collect();
    let picked = {
        let thumbs = &app.thumbs;
        let field = Field::new(tr("Mode")).show(ui, |ui, _| {
            Select::new(tr("Mode"), Bind::given(shown.mode), &entries)
                .picture(move |mode, cx, rect| {
                    thumbs.paint(cx, rect, &AppThumbKey::shelf(ShelfPreview::Curvature { mode: *mode, solo: None }));
                })
                .show(ui)
        });
        field.inner.as_ref().and_then(|out| last_edit(ui.ctx(), &out.events))
    };
    if let Some((mode, _)) = picked {
        app.run("effect.set", json!({"effect": id, "mode": format!("{mode:?}")}));
    }

    let names = [tr("Sharp"), tr("Fine"), tr("Soft"), tr("Medium"), tr("Large"), tr("Big"), tr("Huge")];
    debug_assert_eq!(names.len(), SIZE_COLUMNS);
    let mut weights = shown.weights;
    let mut edit = None;
    Row::new().show(ui, |ui, _| {
        for (index, (name, weight)) in names.into_iter().zip(weights.iter_mut()).enumerate() {
            Stack::new().show(ui, |ui, _| {
                Text::new(format!("{:.2}", *weight)).show(ui);
                let column =
                    Slider::new(Bind::given(f64::from(*weight)), 0.0..=1.0).axis(craft::behavior::Axis::Y).label(name).id(size_column_id(id, index)).show(ui);
                if let Some((value, merge)) = last_edit(ui.ctx(), &column.events) {
                    *weight = value as f32;
                    edit = edit.or(Some(merge));
                }
                Text::new(name).show(ui);
            });
        }
    });
    if let Some(merge) = edit {
        app.run("effect.set", json!({"effect": id, "sizes": weights, "merge": merge}));
    }
}

/// Use Texture's switch card: while on, the texture's slot and controls
pub(crate) fn texture_card(app: &mut TextureCraftApp, ui: &mut Ui, (layer, id): (LayerId, u64), shown: TextureLayer) {
    let mut edited = shown.clone();
    let mut enabled = shown.enabled;
    let mut edit = None;
    Section::new(tr("Use Texture")).gate(Bind::bound(&mut enabled)).gate_look(GateLook::Switch).show(ui, |ui, _| {
        // The rows show only while the texture is on
        if !shown.enabled {
            return;
        }
        input_card(app, ui, (layer, id), GeneratorInputSlot::Texture, shown.source.as_ref());
        edit = edit.or(switch_row(ui, tr("Invert"), &mut edited.invert).then_some(false));
        if let Some(picked) =
            filter_rows::choice_row(ui, tr("Grayscale Conversion"), ChoiceLook::Select, &GeneratorGrayscale::ALL, edited.grayscale, |mode| mode.label())
        {
            edited.grayscale = picked;
            edit = Some(false);
        }
        if let Some(picked) = filter_rows::choice_row(ui, tr("Blending Mode"), ChoiceLook::Select, &TextureBlend::ALL, edited.blend, |blend| blend.label()) {
            edited.blend = picked;
            edit = Some(false);
        }
        edit = edit.or(slider_row(ui, tr("Scale"), &mut edited.scale, TextureLayer::SCALE_RANGE, 2));
        edit = edit.or(slider_row(ui, tr("Contrast"), &mut edited.contrast, -1.0..=1.0, 2));
        edit = edit.or(slider_row(ui, tr("Brightness"), &mut edited.brightness, -1.0..=1.0, 2));
        edit = edit.or(switch_row(ui, tr("Triplanar"), &mut edited.triplanar).then_some(false));
        if edited.triplanar {
            edit = edit.or(slider_row(ui, tr("Triplanar Contrast"), &mut edited.triplanar_contrast, TextureLayer::TRIPLANAR_CONTRAST_RANGE, 2));
        }
        edit = edit.or(unit_row(ui, tr("Texture Opacity"), &mut edited.opacity));
    });
    if enabled != shown.enabled {
        edited.enabled = enabled;
        edit = Some(false);
    }
    if let Some(merge) = edit {
        app.run("effect.set", merged(json!({"effect": id, "merge": merge}), texture_params(&edited)));
    }
}

/// The earlier model's ramp: where it starts, how soft it is, the noise breaking it up, its offset and its seed
pub(crate) fn ramp_rows(app: &mut TextureCraftApp, ui: &mut Ui, id: u64, generator: &Generator) {
    let (mut level, mut softness, mut noise, mut noise_scale, mut offset) =
        (generator.level, generator.softness, generator.noise_amount, generator.noise_scale, generator.offset);
    let mut edit = unit_row(ui, tr("Level"), &mut level);
    edit = edit.or(unit_row(ui, tr("Softness"), &mut softness));
    edit = edit.or(slider_row(ui, tr("Noise Amount"), &mut noise, 0.0..=Generator::MAX_NOISE_AMOUNT, 2));
    edit = edit.or(slider_row(ui, tr("Noise Scale"), &mut noise_scale, EARLIER_NOISE_SCALE, 1));
    edit = edit.or(slider_row(ui, tr("Offset"), &mut offset, -1.0..=1.0, 2));
    if let Some(merge) = edit {
        app.run(
            "effect.set",
            json!({"effect": id, "level": level, "softness": softness, "noise": noise, "noiseScale": noise_scale, "offset": offset, "merge": merge}),
        );
    }
    if let Some(seed) = seed_field(ui, tr("Seed"), generator.seed) {
        app.run("effect.set", json!({"effect": id, "seed": seed}));
    }
}

/// What the earlier model's Noise Scale slider spans: the noise sizes it was tuned over
const EARLIER_NOISE_SCALE: std::ops::RangeInclusive<f32> = 0.1..=64.0;

/// The name key of axis blending mode `blend`; the choice row translates it
fn axis_blend_label(blend: AxisBlend) -> &'static str {
    match blend {
        AxisBlend::Normal => n_("Normal"),
        AxisBlend::Add => n_("Linear Dodge (Add)"),
        AxisBlend::Subtract => n_("Subtract"),
        AxisBlend::Multiply => n_("Multiply"),
        AxisBlend::AddSub => n_("Add/Sub"),
        AxisBlend::Max => n_("Max (Lighten)"),
    }
}

/// The translated name of curvature mode `mode`
fn curvature_mode_label(mode: CurvatureMode) -> &'static str {
    match mode {
        CurvatureMode::Edges => tr("Edges"),
        CurvatureMode::Cavities => tr("Cavities"),
        CurvatureMode::Both => tr("Dual"),
        CurvatureMode::Raw => tr("Unprocessed"),
    }
}
