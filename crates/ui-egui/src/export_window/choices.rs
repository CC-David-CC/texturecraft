//! The settings choices the Global, texture set and output map pages share: the lists they offer
//! (templates, file types, bit depths, sizes, paddings, normal map formats) and the controls that
//! edit a file type with its bit depth and a padding with its dilation width.

use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _, TooltipSpec};
use craft::ui::layout_components::Row;
use craft::ui::pickers::Select;
use craft::ui::runtime::env::Label;
use craft::ui::text::NumberField;
use egui::Ui;
use texturecraft_engine::formats::{ExportPreset, FileFormat};

use crate::TextureCraftApp;
use crate::i18n::{n_, tr, trf};
use crate::project_form::NOT_AVAILABLE;
use crate::state::SIZE_OF_LARGEST_SET;

/// The widest dilation the slider offers, the cap `export.run` puts on its `dilation`
pub(crate) const MAX_DILATION_PIXELS: u32 = 256;

/// The output sizes the Size list offers, in texels per side
pub(crate) const SIZES: [u32; 7] = [128, 256, 512, 1024, 2048, 4096, 8192];

/// Templates the reference lists above the separator, in its order (one more carries a vendor
/// name and is left out). TextureCraft has some of them; the others are listed greyed.
pub(crate) const FIRST_GROUP: [&str; 7] = [
    "2D View",
    "Document channels + Normal + AO (No Alpha)",
    "Document channels + Normal + AO (With Alpha)",
    "Sketchfab",
    "USDz (Apple AR)",
    "glTF PBR Metal Roughness",
    "glTF PBR Metal Roughness + Displacement texture (experimental)",
];

/// First-group templates a texture set cannot override to (the reference leaves them out there)
pub(crate) const NOT_PER_SET: [&str; 4] =
    ["Sketchfab", "USDz (Apple AR)", "glTF PBR Metal Roughness", "glTF PBR Metal Roughness + Displacement texture (experimental)"];

/// The File type list in the reference order: (name, the format; None for the ones TextureCraft
/// cannot write yet, listed greyed)
pub(crate) const FILE_TYPES: [(&str, Option<FileFormat>); 14] = [
    ("bmp", Some(FileFormat::Bmp)),
    ("jpeg", Some(FileFormat::Jpeg)),
    ("jng", Some(FileFormat::Jng)),
    ("pgm", Some(FileFormat::Pgm)),
    ("png", Some(FileFormat::Png)),
    ("targa", Some(FileFormat::Tga)),
    ("tiff", Some(FileFormat::Tiff)),
    ("hdr", Some(FileFormat::Hdr)),
    ("exr", Some(FileFormat::Exr)),
    ("j2k", None),
    ("jp2", None),
    ("webp", Some(FileFormat::Webp)),
    ("psd", Some(FileFormat::Psd)),
    ("sbsar", None),
];

/// The padding types, in the reference order: (`file.exportTextures` value, label)
pub(crate) const PADDINGS: [(&str, &str); 5] = [
    ("none", n_("No padding (passthrough)")),
    ("infinite", n_("Dilation infinite")),
    ("dilation", n_("Dilation + transparent")),
    ("dilationDefault", n_("Dilation + default background color")),
    ("diffusion", n_("Dilation + diffusion")),
];

/// The normal map formats: (`file.exportTextures` value, label); the empty value leaves it to the
/// template and the project
const NORMAL_FORMATS: [(&str, &str); 3] = [("", n_("From template / project")), ("openGl", "OpenGL"), ("directX", "DirectX")];

/// The bit depths `format` is written with, as the bit depth list offers them: (bits,
/// dithering)
pub(crate) fn depth_options(format: FileFormat) -> Vec<(u8, bool)> {
    format.bit_depths().iter().flat_map(|&d| if d == 8 && !format.holds_float(8) { vec![(8, false), (8, true)] } else { vec![(d, false)] }).collect()
}

/// A bit depth as listed: "8 bits", "8 bits + dithering", "16 bits", "16f bits", "32f bits"
pub(crate) fn depth_label(format: Option<FileFormat>, bit_depth: u8, dithering: bool) -> String {
    match (bit_depth, dithering) {
        (8, true) => tr("8 bits + dithering").to_string(),
        (16, _) if format == Some(FileFormat::Exr) => tr("16f bits").to_string(),
        (32, _) => tr("32f bits").to_string(),
        (n, _) => trf("{n} bits", &[("n", &n)]),
    }
}

/// The untranslated label of a stored padding; an unknown one reads as the default, infinite
pub(crate) fn padding_label(padding: &str) -> &'static str {
    PADDINGS.iter().find(|(v, _)| *v == padding).map_or("Dilation infinite", |(_, l)| l)
}

/// Paddings with a width: the others ignore the dilation
pub(crate) fn has_width(padding: &str) -> bool {
    matches!(padding, "dilation" | "dilationDefault" | "diffusion")
}

/// The name a stored file type is listed under ("" when the template decides)
pub(crate) fn file_type_name(format: &str) -> String {
    FileFormat::from_extension(format).map_or_else(|| format.to_string(), |f| f.name().to_string())
}

/// The template list: the first group (name, whether TextureCraft has it), then the others
/// (built-in and user templates) sorted by name.
pub(crate) fn template_groups(app: &TextureCraftApp, builtins: &[ExportPreset]) -> (Vec<(&'static str, bool)>, Vec<String>) {
    let first = FIRST_GROUP.iter().map(|name| (*name, builtins.iter().any(|p| p.name == *name))).collect();
    let mut rest: Vec<String> = builtins
        .iter()
        .filter(|preset| !FIRST_GROUP.contains(&preset.name.as_str()))
        .map(|preset| app.session.builtin_export_preset_id(&preset.name).into_owned())
        .collect();
    rest.extend(app.session.export_presets.list.iter().map(|p| p.name.clone()));
    rest.sort_by(|left, right| super::template_label(&app.session, left).cmp(super::template_label(&app.session, right)).then_with(|| left.cmp(right)));
    rest.dedup();
    (first, rest)
}

/// The number shown for an output size
pub(crate) fn size_label(size: u32) -> String {
    match size {
        0 => tr("Based on each Texture Set's size").to_string(),
        SIZE_OF_LARGEST_SET => tr("Maximum size for all Texture Sets").to_string(),
        n => n.to_string(),
    }
}

/// Which page a size list is on, which decides its inherit entry and its labels
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SizeScope {
    /// The Global page: each set's own size (0), the largest set's, then the sizes
    Global,
    /// A texture set's override: the sizes, labelled with the set's scaled width and height
    Set {
        /// The set's own width and height
        native: (u32, u32),
    },
    /// An output map's own size: the export size (0), then the sizes as on its set
    Map {
        /// The width and height of the map's texture set
        native: (u32, u32),
    },
}

/// The template list's entries: the first group without `leave_out` (the ones TextureCraft does
/// not have greyed), a separator, then the built-in and user templates by name
pub(super) fn template_entries(app: &TextureCraftApp, leave_out: &[&str]) -> Vec<Entry<String>> {
    let (first, rest) = template_groups(app, texturecraft_engine::formats::builtin_preset_catalog());
    let mut entries: Vec<Entry<String>> = first
        .into_iter()
        .filter(|(name, _)| !leave_out.contains(name))
        .map(|(name, have)| {
            let entry = Entry::new(name.to_string(), name);
            if have { entry } else { entry.disabled_reason(tr(NOT_AVAILABLE)) }
        })
        .collect();
    entries.push(Entry::separator());
    entries.extend(rest.into_iter().map(|name| {
        let label = super::template_label(&app.session, &name).to_owned();
        let described = label != name;
        let entry = Entry::new(name.clone(), label);
        // A renamed built-in keeps its stored name within reach
        if described { entry.description(name) } else { entry }
    }));
    entries
}

/// The File type list's entries; `from_template` puts "Based on output template" (the empty
/// value) first. The types TextureCraft cannot write are greyed.
pub(super) fn file_type_entries(from_template: bool) -> Vec<Entry<String>> {
    let mut entries = Vec::new();
    if from_template {
        entries.push(Entry::new(String::new(), tr("Based on output template")));
        entries.push(Entry::separator());
    }
    entries.extend(FILE_TYPES.iter().map(|(name, format)| {
        let entry = Entry::new(name.to_string(), *name);
        if format.is_some() { entry } else { entry.disabled_reason(tr(NOT_AVAILABLE)) }
    }));
    entries
}

/// The bit depths the stored file type `format` offers; none for an unknown or empty type
pub(super) fn depth_entries(format: &str) -> Vec<Entry<(u8, bool)>> {
    let Some(parsed) = FileFormat::from_extension(format) else { return Vec::new() };
    depth_options(parsed).into_iter().map(|(depth, dither)| Entry::new((depth, dither), depth_label(Some(parsed), depth, dither))).collect()
}

/// The Size list's entries for `scope`; the value 0 is the entry that inherits
pub(super) fn size_entries(scope: SizeScope) -> Vec<Entry<u32>> {
    let scaled =
        |native: (u32, u32)| SIZES.into_iter().map(move |side| Entry::new(side, super::set_size_label(super::scaled_block_size(side, native), native)));
    match scope {
        SizeScope::Global => {
            let mut entries = vec![Entry::new(0, size_label(0)), Entry::separator(), Entry::new(SIZE_OF_LARGEST_SET, size_label(SIZE_OF_LARGEST_SET))];
            entries.extend(SIZES.into_iter().map(|side| Entry::new(side, size_label(side))));
            entries
        }
        SizeScope::Set { native } => scaled(native).collect(),
        SizeScope::Map { native } => {
            let mut entries =
                vec![Entry::new(0, tr("Export size")).description(tr("This map's own size, which wins over the export size")), Entry::separator()];
            entries.extend(scaled(native));
            entries
        }
    }
}

/// The Padding list's entries, translated
pub(super) fn padding_entries() -> Vec<Entry<String>> {
    PADDINGS.iter().map(|&(value, label)| Entry::new(value.to_string(), tr(label))).collect()
}

/// The Normal map format list's entries
pub(super) fn normal_entries() -> Vec<Entry<String>> {
    NORMAL_FORMATS.iter().map(|&(value, label)| Entry::new(value.to_string(), tr(label))).collect()
}

/// A template list named `label` showing `current`, without the first-group names in
/// `leave_out`; the template picked this pass, which the caller applies
pub(super) fn template_select(app: &TextureCraftApp, ui: &mut Ui, label: impl Into<Label>, current: &str, leave_out: &[&str]) -> Option<String> {
    let entries = template_entries(app, leave_out);
    let shown = super::template_label(&app.session, current).to_owned();
    let out = Select::new(label, Bind::given(current.to_owned()), &entries).unlisted_label(shown).show(ui);
    out.events.committed().filter(|picked| picked.as_str() != current).cloned()
}

/// The file type list and its bit depth list side by side. A depth the type does not have (or
/// none) becomes the type's default; a new type starts at its default depth. The bit depth list is
/// greyed while the type offers fewer than two. True when anything changed.
pub(super) fn file_type_field(ui: &mut Ui, format: &mut String, bit_depth: &mut u8, dithering: &mut bool, from_template: bool) -> bool {
    let mut changed = false;
    if let Some(f) = FileFormat::from_extension(format)
        && !depth_options(f).contains(&(*bit_depth, *dithering))
    {
        (*bit_depth, *dithering) = (f.default_depth(), false);
        changed = true;
    }

    let types = file_type_entries(from_template);
    let depths = depth_entries(format);
    let shown_type = file_type_name(format);
    let depth = (*bit_depth, *dithering);
    let mut picked_type = None;
    let mut picked_depth = None;
    Row::new().show(ui, |ui, _| {
        let out = Select::new(tr("File type"), Bind::given(shown_type.clone()), &types).show(ui);
        picked_type = out.events.committed().filter(|picked| **picked != shown_type).cloned();
        let out = Select::new(tr("Bit depth"), Bind::given(depth), &depths).enabled(depths.len() >= 2).show(ui);
        picked_depth = out.events.committed().filter(|picked| **picked != depth).copied();
    });

    if let Some(name) = picked_type {
        match FileFormat::from_extension(&name) {
            Some(f) => (*bit_depth, *dithering) = (f.default_depth(), false),
            None => (*bit_depth, *dithering) = (0, false),
        }
        *format = name;
        changed = true;
    } else if let Some(picked) = picked_depth {
        (*bit_depth, *dithering) = picked;
        changed = true;
    }
    changed
}

/// The padding list and the dilation width after it, which caps at `MAX_DILATION_PIXELS` and is
/// greyed with its reason while the padding has no width. True when anything changed.
pub(super) fn padding_field(ui: &mut Ui, padding: &mut String, dilation: &mut u32) -> bool {
    let entries = padding_entries();
    let current = padding.clone();
    let width = *dilation;
    let enabled = has_width(padding);
    let cap = f64::from(MAX_DILATION_PIXELS);
    let mut picked = None;
    let mut typed = None;
    Row::new().show(ui, |ui, _| {
        let out = Select::new(tr("Padding"), Bind::given(current.clone()), &entries).show(ui);
        picked = out.events.committed().filter(|value| **value != current).cloned();
        let tip = TooltipSpec::new(tr("Dilation in pixels")).disabled_text(tr("This padding mode does not use a dilation width"));
        let out = NumberField::new(tr("Dilation (pixels)"), Bind::given(Some(f64::from(width))))
            .range(0.0..=cap)
            .step(1.0)
            .whole_only(true)
            .popup_slider(0.0..=cap)
            .enabled(enabled)
            .tooltip(tip)
            .show(ui);
        typed = out.edit.events.landed().copied().flatten();
    });

    let mut changed = false;
    if let Some(value) = picked {
        *padding = value;
        changed = true;
    }
    // The field holds the value to its range; the rounding keeps a slider's fraction off the width
    if let Some(value) = typed {
        let value = value.round().clamp(0.0, cap) as u32;
        if value != *dilation {
            *dilation = value;
            changed = true;
        }
    }
    changed
}
