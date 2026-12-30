//! The Shader Settings panel: the shader and its instance name, then shader parameters and displacement under jump tabs

use std::ops::RangeInclusive;

use craft::behavior::IconId;
use craft::color_ui::ui::ColorPopoverKind;
use craft::ui::buttons::Button;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, BodyCx, Entry, LabelScheme, Props as _, RowAlign, Show as _, ShowContainer as _, TooltipSpec};
use craft::ui::form::{Field, FieldDecimals, SliderField};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::patterns::presets::{PickerField, PresetPicker, PresetRow, PresetSource};
use craft::ui::pickers::Select;
use craft::ui::primitives::IconSpec;
use craft::ui::sections::{JumpSection, JumpTabs, Section};
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::json;
use texturecraft_engine::core::project::{DisplaySettings, MAX_INDEX_OF_REFRACTION, MIN_INDEX_OF_REFRACTION};

use crate::TextureCraftApp;
use crate::color_bar::color_bar;
use crate::i18n::tr;
use crate::project_form::NOT_AVAILABLE;

/// The shader TextureCraft draws with, the one its shader picker names
pub(crate) const CURRENT_SHADER: &str = "open-pbr";

/// The reference's default instance name: the project's one shader, which every set uses
pub(crate) const INSTANCE_NAME: &str = "Main shader";

/// Index of refraction slider range: air to well past diamond (2.42)
const INDEX_OF_REFRACTION_RANGE: RangeInclusive<f32> = MIN_INDEX_OF_REFRACTION..=MAX_INDEX_OF_REFRACTION;

/// Values the reference's panel shows for controls TextureCraft lacks
const SCATTER_ANISOTROPY_SHOWN: f32 = 0.1;
const SUBDIVISION_COUNT_SHOWN: f32 = 1.0;

/// The keys of the two jump sections
const PARAMETERS: &str = "shader_parameters";
const DISPLACEMENT: &str = "displacement_tessellation";

/// The tabs of the page: each section's title and icon
fn sections() -> [JumpSection<&'static str>; 2] {
    [
        JumpSection::new(PARAMETERS, tr("Shader parameters"), IconSpec::svg(IconId::new("globe_hemisphere_west"))),
        JumpSection::new(DISPLACEMENT, tr("Displacement & tessellation"), IconSpec::svg(IconId::new("diamond"))),
    ]
}

/// The Shader Settings panel's strip, pinned above its body: the header and the section tabs. `cx` is the dock group's
/// context, whose scroll is the body's; the result is the section a tab click asked for, which the body reveals.
pub(crate) fn strip(app: &mut TextureCraftApp, ui: &mut Ui, cx: &BodyCx<'_>) -> Option<&'static str> {
    let mut jumped = None;
    let _ = Stack::new().fill_width().labels(LabelScheme::Inspector).show(ui, |ui, _| {
        header(app, ui);
        jumped = JumpTabs::new(&sections()).shows(craft::ui::tabs::TabShows::Icon).show_in_strip(ui, cx).jumped;
    });
    jumped
}

/// The Shader Settings panel body (a dock tab or flyout). The dock group is the body's panel and scrolls it, so the body
/// is measured at its content's height and a flyout opens as tall as the page; `jumped` is the section the strip's tab
/// click asked for in this pass.
pub(crate) fn body(app: &mut TextureCraftApp, ui: &mut Ui, jumped: Option<&&'static str>) {
    let _ = Stack::new().fill_width().labels(LabelScheme::Inspector).show(ui, |ui, _| {
        let _ = JumpTabs::section(ui, &PARAMETERS, jumped, None, |ui| shader_parameters(app, ui));
        let _ = JumpTabs::section(ui, &DISPLACEMENT, jumped, None, |ui| displacement(app, ui));
    });
}

/// The tooltip of a control that cannot work: it gives the reason, also while the control is disabled
fn unavailable() -> TooltipSpec {
    TooltipSpec::new(tr(NOT_AVAILABLE)).disabled_text(tr(NOT_AVAILABLE))
}

/// A checkbox the reference shows and TextureCraft lacks
fn checkbox_off(ui: &mut Ui, label: &str, shown: bool) {
    let _ = Checkbox::new(Bind::given(shown)).label(label.to_string()).enabled(false).tooltip(unavailable()).show(ui);
}

/// A slider the reference shows and TextureCraft lacks
fn slider_off(ui: &mut Ui, label: &str, shown: f32, range: RangeInclusive<f32>, decimals: usize) {
    let range = f64::from(*range.start())..=f64::from(*range.end());
    let _ = SliderField::new(label.to_string(), Bind::given(f64::from(shown)), range)
        .field_decimals(FieldDecimals::Fixed(decimals))
        .enabled(false)
        .tooltip(unavailable())
        .show(ui);
}

/// A choice the reference shows and TextureCraft lacks, holding its one entry
fn select_off(ui: &mut Ui, label: &str, shown: &str) {
    let entries = [Entry::new(0u8, shown.to_string())];
    let _ = Field::new(label.to_string())
        .show(ui, |ui, _| Select::new(label.to_string(), Bind::given(0u8), &entries).enabled(false).tooltip(unavailable()).show(ui));
}

/// How a display setting's slider reads: its label, range, decimals and tooltip
struct SliderLook<'a> {
    label: &'a str,
    range: RangeInclusive<f32>,
    decimals: usize,
    hint: Option<&'a str>,
}

/// A slider over a display setting: every committed value goes to `display.set` under `key`
fn display_slider(app: &mut TextureCraftApp, ui: &mut Ui, key: &str, value: f32, look: SliderLook<'_>) {
    let SliderLook { label, range, decimals, hint } = look;
    let range = f64::from(*range.start())..=f64::from(*range.end());
    let mut field = SliderField::new(label.to_string(), Bind::given(f64::from(value)), range).field_decimals(FieldDecimals::Fixed(decimals));
    if let Some(hint) = hint {
        field = field.tooltip(hint.to_string());
    }
    let shown = field.show(ui);
    let events: Vec<_> = shown.edit.events.iter().cloned().collect();
    // `display.set` takes no merge flag
    for (value, _merge) in crate::edit_merge::merged(ui.ctx(), &events) {
        app.run("display.set", json!({ key: value }));
    }
}

/// A checkbox over a boolean display setting; a change goes to `display.set` under `key`
fn display_checkbox(app: &mut TextureCraftApp, ui: &mut Ui, key: &str, label: &str, value: bool, hint: &str) {
    let mut on = value;
    let shown = Checkbox::new(Bind::bound(&mut on)).label(label.to_string()).tooltip(hint.to_string()).show(ui);
    if let Some(&on) = shown.events.committed() {
        app.run("display.set", json!({ key: on }));
    }
}

/// Undo and Redo of the shader's settings, the shader picker and the instance name
fn header(app: &mut TextureCraftApp, ui: &mut Ui) {
    // Undo and Redo share the row's width in equal halves
    let _ = Row::new().fill_width().show(ui, |ui, _| {
        for label in ["Undo", "Redo"] {
            let _ = Button::new(tr(label)).fill_weight(1.0).enabled(false).tooltip(unavailable()).show(ui);
        }
    });

    // The one shader TextureCraft draws with; the picker's own search filters it
    let rows = [PresetRow::item(CURRENT_SHADER.to_string(), CURRENT_SHADER, 0)];
    let source = PresetSource::listed(&rows);

    let _ = PresetPicker::new(tr("Shader"), Bind::given(Some(CURRENT_SHADER.to_string())), &source, Bind::bound(&mut app.ui.shader_picker))
        .field(PickerField::Name)
        .show(ui);

    let _ = Field::new(tr("Instance name"))
        .show(ui, |ui, _| TextField::new(tr("Instance name"), Bind::given(tr(INSTANCE_NAME).to_string())).enabled(false).tooltip(unavailable()).show(ui));
}

/// Base Surface, Specular, Transmission and Subsurface
fn shader_parameters(app: &mut TextureCraftApp, ui: &mut Ui) {
    let display = app.session.doc.project.display.clone();

    let _ = Section::new(tr("Base Surface")).show(ui, |ui, _| {
        shader_model(app, ui, &display);
        let look = SliderLook { label: tr("AO Intensity"), range: 0.0..=1.0, decimals: 2, hint: None };
        display_slider(app, ui, "aoIntensity", display.ao_intensity, look);
    });
    let _ = Section::new(tr("Specular")).show(ui, |ui, _| {
        checkbox_off(ui, tr("Enable anisotropy"), false);
        let look = SliderLook {
            label: tr("Index of refraction"),
            range: INDEX_OF_REFRACTION_RANGE,
            decimals: 2,
            hint: Some(tr("Controls how strongly transmissive surfaces bend light. When the checkbox below is on, it also controls dielectric reflectance.")),
        };
        display_slider(app, ui, "ior", display.ior, look);

        // The value stays shown while Specular Glossiness, which reads the Specular color channel, disables it
        let mut on = display.ior_specular;
        let shown = Checkbox::new(Bind::bound(&mut on))
            .label(tr("Use IOR for specular reflection"))
            .tooltip(
                TooltipSpec::new(tr(
                    "Uses the index of refraction for dielectric reflectance at normal incidence. Specular level adjusts the surface reflection.",
                ))
                .disabled_text(tr("Specular Glossiness uses the Specular color channel for reflectance.")),
            )
            .enabled(!display.spec_gloss)
            .show(ui);
        if let Some(&on) = shown.events.committed() {
            app.run("display.set", json!({"iorSpecular": on}));
        }

        checkbox_off(ui, tr("Enable specular color"), false);
    });
    let _ = Section::new(tr("Transmission")).show(ui, |ui, _| checkbox_off(ui, tr("Enable transmission"), false));
    let _ = Section::new(tr("Subsurface")).show(ui, |ui, _| {
        checkbox_off(ui, tr("Enable"), true);
        let look = SliderLook {
            label: tr("Subsurface radius"),
            range: 0.0..=1.0,
            decimals: 3,
            hint: Some(tr("How far light travels under the surface, as a fraction of the mesh size (where the Scattering weight channel is painted)")),
        };
        display_slider(app, ui, "scatterRadius", display.scatter_radius, look);
        slider_off(ui, tr("Subsurface scatter anisotropy"), SCATTER_ANISOTROPY_SHOWN, -1.0..=1.0, 1);
        checkbox_off(ui, tr("Use thickness map"), false);

        let description = tr("Color of the light that travels under the surface (each channel goes as far as its value)");
        if let Some(edit) = color_bar(app, ui, tr("Scatter color"), Some(description), display.scatter_color, ColorPopoverKind::Hanging) {
            app.run("display.set", json!({"scatterColor": edit.color}));
        }
    });
}

/// TextureCraft's two material models, with what each reads and how it lights
fn shader_model(app: &mut TextureCraftApp, ui: &mut Ui, display: &DisplaySettings) {
    let model_name = |spec_gloss: bool| if spec_gloss { tr("TextureCraft PBR - Specular Glossiness") } else { tr("TextureCraft PBR - Metallic Roughness") };
    let channels = if display.spec_gloss {
        tr("Base color is the diffuse color, Specular the F0 color and Glossiness 1 - roughness (add these channels in the texture set settings).")
    } else {
        tr("Base color, Metallic, Roughness and Specular level.")
    };
    let model_text = tr(
        "GGX specular with height-correlated Smith visibility, Lambert diffuse, split-sum image-based lighting with spherical-harmonics irradiance and horizon fading.",
    );
    let optional = tr(
        "Optional channels add a clear coat (Coat weight, Coat roughness, Coat normal), sheen (Sheen weight, color, roughness), anisotropy (Anisotropy level, angle), subsurface scattering (Scattering weight) and transmission (Transmission).",
    );

    let entries = [Entry::new(false, model_name(false)), Entry::new(true, model_name(true))];
    let shown = Select::new(tr("Shader model"), Bind::given(display.spec_gloss), &entries).tooltip(format!("{model_text} {channels} {optional}")).show(ui);
    if let Some(&spec_gloss) = shown.events.committed() {
        app.run("display.set", json!({"specGloss": spec_gloss}));
    }
}

/// The displacement switch, parallax, the displacement source and the tessellation, with Restore defaults
fn displacement(app: &mut TextureCraftApp, ui: &mut Ui) {
    let display = app.session.doc.project.display.clone();

    display_checkbox(
        app,
        ui,
        "displacement",
        tr("Enable"),
        display.displacement,
        tr(
            "Moves the surface by the height channel on a finer copy of the mesh, at the height to normal strength (viewport only: painting follows the base surface)",
        ),
    );
    display_checkbox(
        app,
        ui,
        "parallax",
        tr("Parallax occlusion (height channel)"),
        display.parallax,
        tr("Offsets the textures by the height channel, at the height to normal strength"),
    );

    let _ = Section::new(tr("Displacement")).show(ui, |ui, _| {
        // The height channel is the only source TextureCraft displaces by
        let entries = [Entry::new(0u8, tr("Height"))];
        let _ = Field::new(tr("Source Channel")).show(ui, |ui, _| Select::new(tr("Source Channel"), Bind::given(0u8), &entries).show(ui));
        select_off(ui, tr("Scale unit"), tr("Normalized"));
        slider_off(ui, tr("Scale amount"), 0.0, -1.0..=1.0, 0);
    });
    let _ = Section::new(tr("Tessellation")).show(ui, |ui, _| {
        select_off(ui, tr("Subdivision Mode"), tr("Uniform"));
        slider_off(ui, tr("Subdivision Count"), SUBDIVISION_COUNT_SHOWN, 1.0..=6.0, 0);
    });

    let defaults = DisplaySettings::default();
    let at_default = display.displacement == defaults.displacement && display.parallax == defaults.parallax;
    let _ = Row::new().fill_width().align(RowAlign::End).show(ui, |ui, _| {
        if Button::new(tr("Restore defaults")).enabled(!at_default).show(ui).clicked() {
            app.run("display.set", json!({"displacement": defaults.displacement, "parallax": defaults.parallax}));
        }
    });
}
