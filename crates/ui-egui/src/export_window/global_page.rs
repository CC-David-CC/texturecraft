//! The Global settings page: the export parameters every texture set inherits, and their reset.

#[cfg(not(target_arch = "wasm32"))]
use std::cell::Cell;

use craft::behavior::IconId;
use craft::ui::buttons::IconButton;
use craft::ui::choice::Checkbox;
#[cfg(target_arch = "wasm32")]
use craft::ui::contract::TooltipSpec;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _};
use craft::ui::form::{Field, FieldGroup};
use craft::ui::pickers::Select;
use craft::ui::sections::Section;
use egui::Ui;

use super::choices::{SizeScope, file_type_field, normal_entries, padding_field, size_entries, template_select};
use crate::TextureCraftApp;
#[cfg(not(target_arch = "wasm32"))]
use crate::file_dialogs::Bound;
use crate::i18n::tr;
#[cfg(target_arch = "wasm32")]
use crate::project_form::NOT_AVAILABLE;
use crate::state::ExportUi;

/// The colour spaces the Color space list offers after Default (the empty value)
const COLOR_SPACES: [&str; 4] = ["sRGB", "Linear Rec.709", "ACEScg", "ACES2065-1"];

/// Puts the Global page's parameters back to their defaults and selects the default template.
/// The texture sets' ticks stay: the page reset is about parameters, not about what is exported.
pub(crate) fn reset_parameters(app: &mut TextureCraftApp) {
    let defaults = ExportUi::default();
    let settings = &mut app.ui.export;
    (
        settings.dir,
        settings.format,
        settings.bit_depth,
        settings.dithering,
        settings.size,
        settings.padding,
        settings.dilation,
        settings.normal_format,
        settings.color_space,
        settings.usd_asset,
        settings.materialx,
        settings.shader_parameters,
    ) = (
        defaults.dir,
        defaults.format,
        defaults.bit_depth,
        defaults.dithering,
        defaults.size,
        defaults.padding,
        defaults.dilation,
        defaults.normal_format,
        defaults.color_space,
        defaults.usd_asset,
        defaults.materialx,
        defaults.shader_parameters,
    );
    crate::export_templates::select(app, defaults.preset);
}

/// The Global settings page: a fixed section whose header holds the reset command, over the
/// output directory (not in the browser), template, file type, size, padding, normal map format and
/// colour space, then the extra files to write.
pub(super) fn show(app: &mut TextureCraftApp, ui: &mut Ui) {
    let mut picked_template = None;
    #[cfg(not(target_arch = "wasm32"))]
    let mut browse = false;
    Section::fixed(tr("General Export Parameters"))
        .controls(|ui, _| {
            let reset = tr("Restore the default export parameters");
            IconButton::command(IconId::new("reset"), "ui.export.resetParameters").label(reset).tooltip(reset).show(ui);
        })
        .show(ui, |ui, _| {
            FieldGroup::new(tr("Export parameters")).show(ui, |ui, _| {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    browse = output_directory(app, ui);
                }
                picked_template = template_field(app, ui);
                parameter_fields(app, ui);
            });
            extra_files(app, ui);
        });

    if let Some(name) = picked_template {
        crate::export_templates::select(app, name);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if browse {
        choose_output_directory(app);
    }
}

/// Output directory: the path, Browse and a reset to the default folder; true when Browse was
/// pressed this pass
#[cfg(not(target_arch = "wasm32"))]
fn output_directory(app: &mut TextureCraftApp, ui: &mut Ui) -> bool {
    let reset = Cell::new(false);
    let mut browse = false;
    Field::new(tr("Output directory"))
        .trailing(|ui, _| {
            let out = IconButton::new(IconId::new("reset")).label(tr("Reset to default")).tooltip(tr("Reset to default")).show(ui);
            if craft::ui::contract::clicked(&out.response) {
                reset.set(true);
            }
        })
        .show(ui, |ui, _| {
            // The path is shown, never typed; Browse or a click on it opens the picker
            let out = craft::ui::patterns::form_dialogs::PathRow::new(tr("Output directory"), Bind::given(app.ui.export.dir.clone()))
                .entry(craft::ui::patterns::form_dialogs::PathEntry::Picked)
                .browse_look(craft::ui::patterns::form_dialogs::BrowseLook::Icon)
                .button(tr("Choose the output folder"))
                .show(ui);
            browse = out.browse;
        });
    if reset.get() {
        app.ui.export.dir = ExportUi::default().dir;
    }
    browse
}

/// Asks for the output folder, starting at the current one. The picked folder is kept even if
/// the export options are then cancelled.
#[cfg(not(target_arch = "wasm32"))]
fn choose_output_directory(app: &mut TextureCraftApp) {
    let request = craft::host::PickRequest::folder("export.output").directory(app.ui.export.dir.clone());
    app.ask_file(request, Bound::App, |app, paths| {
        if let Some(directory) = paths.first() {
            let export = &mut app.ui.export;
            export.dir = directory.display().to_string();
            if let Some(before) = export.opened_with.as_mut() {
                before.dir.clone_from(&export.dir);
            }
        }
    });
}

/// Output template; the template picked this pass, which the caller selects after the page
fn template_field(app: &TextureCraftApp, ui: &mut Ui) -> Option<String> {
    let mut picked = None;
    Field::new(tr("Output template")).show(ui, |ui, _| {
        picked = template_select(app, ui, tr("Output template"), &app.ui.export.preset, &[]);
    });
    picked
}

/// File type, Size, Padding, Normal map format and Color space
fn parameter_fields(app: &mut TextureCraftApp, ui: &mut Ui) {
    let settings = &mut app.ui.export;
    Field::new(tr("File type")).show(ui, |ui, _| {
        file_type_field(ui, &mut settings.format, &mut settings.bit_depth, &mut settings.dithering, true);
    });

    let sizes = size_entries(SizeScope::Global);
    Field::new(tr("Size")).show(ui, |ui, _| {
        Select::new(tr("Size"), Bind::bound(&mut settings.size), &sizes).show(ui);
    });

    Field::new(tr("Padding")).show(ui, |ui, _| {
        padding_field(ui, &mut settings.padding, &mut settings.dilation);
    });

    let normals = normal_entries();
    Field::new(tr("Normal map format")).show(ui, |ui, _| {
        Select::new(tr("Normal map format"), Bind::bound(&mut settings.normal_format), &normals).show(ui);
    });

    let mut spaces = vec![Entry::new(String::new(), tr("Default"))];
    spaces.extend(COLOR_SPACES.iter().map(|&name| Entry::new(name.to_string(), name)));
    Field::new(tr("Color space")).show(ui, |ui, _| {
        Select::new(tr("Color space"), Bind::bound(&mut settings.color_space), &spaces)
            .tooltip(tr("Color maps only: normal, roughness, metallic and other data maps stay linear"))
            .show(ui);
    });
}

/// The extra files written beside the textures; the browser cannot write the USD asset or
/// MaterialX yet, so those two are greyed there with the reason
fn extra_files(app: &mut TextureCraftApp, ui: &mut Ui) {
    let settings = &mut app.ui.export;
    let usd_tip = tr("Also write <mesh>.usd next to the textures: the whole mesh, with a material per texture set that reads the exported textures");
    #[cfg(not(target_arch = "wasm32"))]
    {
        Checkbox::new(Bind::bound(&mut settings.usd_asset)).label(tr("Export USD asset")).tooltip(usd_tip).show(ui);
        Checkbox::new(Bind::bound(&mut settings.materialx)).label(tr("Export MaterialX")).show(ui);
    }
    #[cfg(target_arch = "wasm32")]
    {
        let usd = TooltipSpec::new(usd_tip).disabled_text(tr(NOT_AVAILABLE));
        Checkbox::new(Bind::given(false)).label(tr("Export USD asset")).enabled(false).tooltip(usd).show(ui);
        let materialx = TooltipSpec::new(tr("Export MaterialX")).disabled_text(tr(NOT_AVAILABLE));
        Checkbox::new(Bind::given(false)).label(tr("Export MaterialX")).enabled(false).tooltip(materialx).show(ui);
    }
    Checkbox::new(Bind::bound(&mut settings.shader_parameters))
        .label(tr("Export shader settings"))
        .tooltip(tr("Save the settings of each shader instance in a JSON file"))
        .show(ui);
}
