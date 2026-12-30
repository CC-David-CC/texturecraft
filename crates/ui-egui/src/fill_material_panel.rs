//! A fill's Material section: the channel strip, the orb with the Material | Channels switch, then one slot card per channel that is on (Channels) or the fill's whole material (Material)

use std::cell::Cell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::RangeInclusive;
use std::sync::Arc;

use craft::behavior::{EditEvent, IconId, Mixed};
// PLAN: `craft` (the facade) is not yet a dependency of texturecraft-ui-egui; chrome-w19 adds the colour crates (ct.A6) and owns Cargo.toml
use craft::color_ui::ui::ColorPopoverKind;
#[cfg(not(target_arch = "wasm32"))]
use craft::ui::buttons::Button;
use craft::ui::buttons::IconButton;
use craft::ui::choice::{Segmented, Switch};
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _};
use craft::ui::form::{FieldDecimals, SliderField};
use craft::ui::layout_components::Row;
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::patterns::presets::PickerField;
use craft::ui::pickers::Select;
use craft::ui::primitives::FacePaint;
use craft::ui::runtime::env::Label;
use craft::ui::sections::{DropAction, JumpTabs, Section};
use craft::ui::text::TextField;
use craft::ui::value_drag::SliderFill;
use egui::{Color32, Ui};
use serde_json::{Value, json};
use texturecraft_engine::Session;
use texturecraft_engine::compose::ImageRes;
use texturecraft_engine::core::{
    Channel, ChannelKind, CookResolution, Fill, LayerId, LinkParam, MaterialLink, NormalFormat, OutputResolution, Procedural, ProceduralKind, ResolutionMode,
    Source,
};
use texturecraft_engine::fill_material_cmds::whole_materials;
use texturecraft_engine::materials::find;
use texturecraft_engine::paint::alphas;
use texturecraft_engine::texel::linear_to_srgb;

use crate::TextureCraftApp;
use crate::channel_pills::{channel_pills, pill_name};
use crate::color_bar::{ColorEdit, color_bar};
use crate::dock::{anchors_below, project_effect_anchors_below, with};
use crate::edit_merge::merged;
use crate::fill_panel::fill_key;
use crate::filter_rows::slider_row;
use crate::i18n::tr;
use crate::material_orb::orb_picture;
use crate::orb_material::OrbMaterial;
use crate::pattern_panel::tile_generator_sections;
use crate::pattern_target::PatternTarget;
use crate::picker_group::PickerGroup;
use crate::picker_tab::PickerTab;
use crate::resolution_band::{resolution_band, resolution_row};
use crate::resource_panel::output_size_label;
use crate::resource_picker;
use crate::resource_picker_item::ResourcePickerItem;
use crate::seed_field::seed_field;
use crate::shelf::{Asset, ShelfDrag};
use crate::shelf_drop::{AssetZone, slot_takes};
use crate::source_choice::SourceChoice;
use crate::source_slot::SourceSlot;
use crate::state::{FillMaterialMode, UiState};
use crate::thumbs::AppThumbKey;
use crate::tile_picture::TilePicture;

/// Decimals a linked material's number input shows
const FLOAT_DECIMALS: usize = 2;

/// Decimals a pattern's number rows show
const PATTERN_DECIMALS: usize = 2;

/// Pattern scale a procedural's slider runs over (typed values stay inside it too)
const PATTERN_SCALE: RangeInclusive<f32> = 0.1..=32.0;

/// Pattern contrast a procedural's slider runs over
const PATTERN_CONTRAST: RangeInclusive<f32> = 0.0..=2.0;

/// Pattern balance a procedural's slider runs over: below the middle darker, above lighter
const PATTERN_BALANCE: RangeInclusive<f32> = -1.0..=1.0;

/// The size a pattern's Resolution reads the texture set at when none is open: a new project's default
const FALLBACK_TEXTURE_SET_SIZE: u32 = 2048;

/// The catalog icon of the source picker's Resources tab
const RESOURCES_ICON: IconId = IconId::new("layout_grid");

/// The catalog icon of an anchor point: its tab and its tiles
const ANCHOR_ICON: IconId = IconId::new("anchor");

/// The catalog icon of a material: the material picker's tab and a linked material's preset tiles
const MATERIAL_ICON: IconId = IconId::new("sphere");

/// The catalog icon of a uniform gray's Invert button
const INVERT_ICON: IconId = IconId::new("contrast");

/// The catalog icon of Open in MaterialCraft
#[cfg(not(target_arch = "wasm32"))]
const OPEN_ICON: IconId = IconId::new("open");

/// One parameter edit of a pattern's rows: its command key, its value and whether it continues the gesture's undo step
type Edit = (&'static str, Value, bool);

/// The Material section of the fill at `base`; `on` holds the channels the fill writes; `jumped` is the section the strip's tab click asked for in this pass
pub(crate) fn material_section(
    app: &mut TextureCraftApp,
    ui: &mut Ui,
    fill: &Fill,
    base: &Value,
    on: &[Channel],
    reader: LayerId,
    jumped: Option<&'static str>,
) {
    // PLAN: assumed `JumpTabs::section(ui, key, jumped, estimate: Option<f32>, body)` (decision 14: `None` takes the section's last measured size)
    let _ = JumpTabs::section(ui, &tr("Material"), jumped.as_ref(), None, |ui| {
        let _ = Section::new(tr("Material")).show(ui, |ui, _| material_rows(app, ui, fill, base, on, reader));
    });
}

/// The Material section's rows: the strip, the orb and its switch, then the side the switch shows
fn material_rows(app: &mut TextureCraftApp, ui: &mut Ui, fill: &Fill, base: &Value, on: &[Channel], reader: LayerId) {
    let channels = app.session.doc.project.texture_set(app.session.ts()).map(|texture_set| texture_set.channel_list()).unwrap_or_default();
    let names: Vec<Label> = channels.iter().map(|channel| Label::from(tr(pill_name(*channel)))).collect();
    let enabled: Vec<bool> = channels.iter().map(|channel| on.contains(channel)).collect();
    if let Some(pick) = channel_pills(ui, tr("Channels"), &names, &enabled, None, None)
        && let Some(channel) = channels.get(pick.index)
    {
        let enable = pick.solo || !enabled.get(pick.index).copied().unwrap_or(false);
        app.run("layer.fill.set", with(base, json!({"channel": channel.id(), "enabled": enable, "solo": pick.solo})));
    }

    let salt = fill_key(base);
    let look = OrbMaterial::of_fill(fill, on, &app.session.images);
    let channel_look = channel_orb_look(&app.ui, fill, on, &app.session.images);
    let shown = channel_look.as_ref().unwrap_or(&look);
    let link = fill.link.as_deref().zip(base.get("layer").and_then(Value::as_u64)).map(|(link, layer)| (link, LayerId(layer)));

    // A fill opens on the side that made it: a material (linked or built-in) on Material, separate sources on Channels
    let made_whole = link.is_some() || fill.material.is_some();
    let mode =
        app.ui.property_views.material_mode.get(&salt).copied().unwrap_or(if made_whole { FillMaterialMode::Material } else { FillMaterialMode::Channels });
    let modes = [Entry::new(FillMaterialMode::Material, tr("Material")), Entry::new(FillMaterialMode::Channels, tr("Channels"))];
    let thumbs = &app.thumbs;
    let picked = Row::new()
        .show(ui, |ui, _| {
            let _ = orb_picture(tr("Material preview"), shown, (salt, "orb"), thumbs).show(ui);
            Segmented::new(tr("Material mode"), Bind::given(mode), &modes).show(ui).events.committed().copied()
        })
        .inner
        .flatten();
    if let Some(picked) = picked {
        app.ui.property_views.material_mode.insert(salt, picked);
    }

    match (link, mode) {
        (Some((link, layer)), FillMaterialMode::Material) => {
            let shown_look = shown;
            let shown: Vec<Channel> = channels.into_iter().filter(|channel| on.contains(channel)).collect();
            material_card(app, ui, link, layer, shown_look, salt);
            mapping_band(app, ui, fill, &shown, layer);
            let texture_set = texture_set_size(app, link.size);
            let picked = resolution_band(ui, link.resolution.unwrap_or(CookResolution::TEXTURE_SET), texture_set).filter(|_| LINK_EDITABLE);
            if let Some(picked) = picked {
                let size = resolution_json(picked);
                if app.run("material.link.resolution", with(&json!({"layer": layer.0, "cook": false}), size)).is_some() {
                    app.cook_link(layer);
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            if Button::new(tr("Open in MaterialCraft")).icon(OPEN_ICON).show(ui).clicked() {
                crate::dock::open_link_in_materialcraft(app, layer, link);
            }
        }
        (None, FillMaterialMode::Material) => whole_material_card(app, ui, fill, base),
        _ => {
            for channel in channels.into_iter().filter(|channel| on.contains(channel)) {
                source_card(app, ui, &fill.source(channel), base, SourceSlot::Channel(channel), reader, false);
            }
        }
    }
}

/// Whether a linked material's settings can change here: a change cooks it again, which needs the MaterialCraft CLI the browser has not got (it shows them as they were cooked)
const LINK_EDITABLE: bool = cfg!(not(target_arch = "wasm32"));

/// What the orb shows instead of the whole material, following the Layers panel's channel list: the channel picked there alone (None: the whole material)
fn channel_orb_look(ui: &UiState, fill: &Fill, on: &[Channel], images: &HashMap<String, Arc<ImageRes>>) -> Option<OrbMaterial> {
    (!ui.layer_material_view).then(|| OrbMaterial::of_channel(fill, ui.layer_channel, on, images))
}

/// `resolution` as the commands read it: `{"relative": factor}` or `{"fixed": size}`
fn resolution_json(resolution: CookResolution) -> Value {
    match resolution {
        CookResolution::Relative(factor) => json!({"relative": factor}),
        CookResolution::Fixed(size) => json!({"fixed": size}),
    }
}

/// The size of the texture set being painted, `fallback` when none is
pub(crate) fn texture_set_size(app: &TextureCraftApp, fallback: u32) -> u32 {
    app.session.doc.project.texture_set(app.session.ts()).map_or(fallback, |texture_set| texture_set.resolution)
}

/// A linear colour as the sRGB colour the screen shows
pub(crate) fn shown_color(linear: [f32; 3]) -> Color32 {
    let [r, g, b] = linear.map(|channel_value| (linear_to_srgb(channel_value.clamp(0.0, 1.0)) * 255.0).round() as u8);
    Color32::from_rgb(r, g, b)
}

/// What the slot's source line says
pub(crate) fn source_line(app: &TextureCraftApp, source: &Source) -> String {
    match source {
        Source::Uniform(_) => tr("Uniform").to_owned(),
        Source::Procedural { pattern, .. } => format!("{} · {}", tr(pattern.kind.label()), tr("procedural")),
        Source::Image { name, .. } => match app.session.library_alpha(name) {
            Some(alpha) => format!("{} · {}", tr(&alpha.label), tr("alpha")),
            None => format!("{name} · {}", tr("image")),
        },
        Source::ImageTiles { tiles, .. } => format!("{} · {}", tiles.values().next().map_or("", String::as_str), tr("image")),
        Source::Anchor { anchor, .. } => {
            let name = app.session.doc.project.effect(*anchor).map_or_else(|| tr("missing").to_owned(), |(_, effect)| effect.name.clone());
            format!("{} · {name}", tr("Anchor"))
        }
    }
}

/// One source's card (a channel's, a mask fill's grayscale or a filter's image input): its slot (the card opens the source picker, takes a texture dropped from the shelf), then the source's own settings; `in_card`: only its slot and Scale and Contrast, inside the card open now
pub(crate) fn source_card(app: &mut TextureCraftApp, ui: &mut Ui, source: &Source, base: &Value, slot_of: SourceSlot, reader: LayerId, in_card: bool) {
    let set = |extra: Value| with(base, with(&slot_of.fields(), extra));
    let line = source_line(app, source);
    let uniform = matches!(source, Source::Uniform(_));
    let reset = match source {
        Source::Procedural { pattern, .. } => Some(differs_from_defaults(pattern)),
        _ => None,
    };
    let current = source_choice(&app.session, source);
    let uniform_value = match source {
        Source::Uniform(value) => *value,
        _ => slot_of.default_value(),
    };

    // Inherited mask fills can only read anchors below both the reader and the effect's owner
    let anchors = match base.get("effect").and_then(Value::as_u64).map(LayerId) {
        Some(effect) => project_effect_anchors_below(&app.session.doc.project, reader, effect),
        None => anchors_below(&app.session.doc.project, reader),
    };
    let tabs = source_tabs(&app.session, &anchors, shown_color(uniform_value), true);

    // PLAN: `DropAction::new` needs an accept test that is `Send + Sync + 'static`; as.A14 gives `slot_takes` a plain `impl Fn(&ShelfDrag) -> bool`, so its return type takes those bounds
    let thumbs = &app.thumbs;
    let shown = DropAction::new(slot_takes(AssetZone::ImageSlot)).show(ui, |ui, _| {
        resource_picker::show(ui, slot_of.name(), Bind::given(Some(current.clone())), &tabs, thumbs, |picker| {
            let picker = picker.field(PickerField::Card).detail(line.clone()).reveal_current(current != SourceChoice::Uniform);
            let picker = if uniform { picker } else { picker.clear_part(tr("Clear")) };
            match reset {
                Some(changed) => picker.reset_part(changed),
                None => picker,
            }
        })
    });
    let dropped = shown.output.dropped.as_ref().and_then(|drag: &ShelfDrag| match &drag.asset {
        Asset::Texture(name) => Some(name.clone()),
        _ => None,
    });
    if let Some(name) = dropped {
        app.run("layer.fill.set", set(json!({"image": name})));
    }
    let Some(picker) = shown.inner else { return };

    if let SourceSlot::Channel(channel) = slot_of {
        copy_settings_menu(app, ui, &picker.edit.response, base, channel);
    }
    if let Some(choice) = picker.picked.as_ref().filter(|choice| replaces_source(source, &current, choice)) {
        pick_source(app, ui, slot_of, choice.clone(), &set);
    }
    if picker.cleared {
        app.run("layer.fill.set", set(json!({"value": slot_of.default_value()})));
    }
    if picker.reset
        && let Source::Procedural { pattern, low, high, .. } = source
    {
        app.run("layer.fill.set", set(restored_pattern(pattern, [*low, *high])));
        return;
    }

    // Embedded procedural slots share the surrounding mode card: the slot's Scale and Contrast, nothing more
    if in_card {
        match source {
            Source::Uniform(value) => uniform_rows(app, ui, slot_of, *value, &set),
            Source::Procedural { pattern, .. } => {
                let edits = scale_and_contrast(ui, pattern);
                send_pattern_edits(app, &set, pattern.kind.label(), edits);
            }
            _ => {}
        }
        return;
    }

    match source {
        Source::Uniform(value) => uniform_rows(app, ui, slot_of, *value, &set),
        Source::Procedural { pattern, low, high, .. } => procedural_rows(app, ui, slot_of, pattern, [*low, *high], &set),
        Source::Image { normal_format, .. } | Source::ImageTiles { normal_format, .. } if slot_of.kind() == ChannelKind::NormalMap => {
            let directx = *normal_format == NormalFormat::DirectX;
            let formats = [Entry::new(false, tr("OpenGL")), Entry::new(true, tr("DirectX"))];
            let picked = Section::new(tr("Attributes"))
                .initially_open(false)
                .show(ui, |ui, _| Segmented::new(tr("Normal format"), Bind::given(directx), &formats).show(ui).events.committed().copied())
                .inner
                .flatten();
            if let Some(directx) = picked {
                app.run("layer.fill.set", set(json!({"normalFormat": if directx { "directX" } else { "openGl" }})));
            }
        }
        Source::Anchor { anchor, channel, .. } if slot_of == SourceSlot::Grayscale && !crate::dock::anchor_in_mask(app, *anchor) => {
            anchor_channel_row(app, ui, base, reader, *channel);
        }
        Source::Image { .. } | Source::ImageTiles { .. } | Source::Anchor { .. } => {}
    }
}

/// The channel card's menu: Copy settings to, listing the texture set's other channels
fn copy_settings_menu(app: &mut TextureCraftApp, ui: &mut Ui, opener: &egui::Response, base: &Value, channel: Channel) {
    let channels = app.session.doc.project.texture_set(app.session.ts()).map(|set| set.channel_list()).unwrap_or_default();
    let destinations: Vec<Channel> = channels.into_iter().filter(|destination| *destination != channel).collect();
    let copy_to = Cell::new(None);
    let _ = Menu::context(tr("Channel menu"), opener).show(ui, |ui, _| {
        let _ = Menu::submenu_row(ui, tr("Copy settings to"), |ui, _| {
            for destination in &destinations {
                if MenuItem::new(tr(destination.label())).show(ui).ran {
                    copy_to.set(Some(*destination));
                }
            }
        });
    });
    if let Some(destination) = copy_to.get() {
        app.run("layer.fill.copyChannel", with(base, json!({"from": channel.id(), "to": destination.id()})));
    }
}

/// Whether a pattern's settings differ from its kind's defaults, which enables its card's reset part
fn differs_from_defaults(pattern: &Procedural) -> bool {
    let fresh = Procedural::new(pattern.kind);
    (pattern.scale, pattern.contrast, pattern.seed, pattern.balance, pattern.invert) != (fresh.scale, fresh.contrast, fresh.seed, fresh.balance, fresh.invert)
        || !pattern.resolution.is_default()
}

/// The settings that return a pattern to its kind's defaults, keeping its kind and its two values
fn restored_pattern(pattern: &Procedural, [low, high]: [[f32; 3]; 2]) -> Value {
    let fresh = Procedural::new(pattern.kind);
    json!({
        "procedural": pattern.kind.label(), "scale": fresh.scale, "contrast": fresh.contrast, "seed": fresh.seed,
        "balance": fresh.balance, "invert": fresh.invert, "low": low, "high": high, "merge": false,
        "resolution": "auto", "customResolution": fresh.resolution.custom, "resolutionFactor": fresh.resolution.factor,
    })
}

/// The channel a mask fill reads from a content anchor point as gray (a mask anchor point reads its mask's one gray)
fn anchor_channel_row(app: &mut TextureCraftApp, ui: &mut Ui, base: &Value, reader: LayerId, channel: Channel) {
    let project = &app.session.doc.project;
    let channels = project.locate(reader).and_then(|(set, _, _)| project.texture_set(set).ok()).map(|set| set.channel_list()).unwrap_or_default();
    let entries: Vec<Entry<Channel>> = channels.iter().map(|option| Entry::new(*option, tr(option.label()))).collect();
    if let Some(picked) = Select::new(tr("Channel"), Bind::given(channel), &entries).show(ui).events.committed().copied() {
        app.run("effect.set", with(base, json!({"anchorChannel": picked.id()})));
    }
}

/// Runs the fill command `choice` asks for on the slot (Import opens the import dialog)
fn pick_source(app: &mut TextureCraftApp, ui: &Ui, slot_of: SourceSlot, choice: SourceChoice, set: &impl Fn(Value) -> Value) {
    match choice {
        SourceChoice::Uniform => {
            app.run("layer.fill.set", set(json!({"value": slot_of.default_value()})));
        }
        SourceChoice::Procedural(kind) => {
            let (low, high) = slot_of.procedural_ends();
            app.run("layer.fill.set", set(json!({"procedural": kind.label(), "low": low, "high": high})));
        }
        SourceChoice::Image(name) => {
            app.run("layer.fill.set", set(json!({"image": name})));
        }
        SourceChoice::Alpha(id) => {
            app.run("layer.fill.set", set(json!({"alpha": id})));
        }
        SourceChoice::Import => crate::menus::invoke(app, &ui.ctx().clone(), "resource.import"),
        SourceChoice::Anchor(anchor) => {
            app.run("layer.fill.set", set(json!({"anchor": anchor.0})));
        }
    }
}

/// Whether picking `choice` changes the slot showing `source` (its picker choice `current`): any
/// image picked for UV tiles replaces them, though the picker shows the tiles as their first image
pub(crate) fn replaces_source(source: &Source, current: &SourceChoice, choice: &SourceChoice) -> bool {
    matches!(source, Source::ImageTiles { .. }) || choice != current
}

/// The picker's choice `source` is: a library alpha's image is its alpha
pub(crate) fn source_choice(session: &Session, source: &Source) -> SourceChoice {
    match source {
        Source::Uniform(_) => SourceChoice::Uniform,
        Source::Procedural { pattern, .. } => SourceChoice::Procedural(pattern.kind),
        Source::Image { name, .. } => {
            session.library_alpha(name).map_or_else(|| SourceChoice::Image(name.clone()), |alpha| SourceChoice::Alpha(alpha.id.as_str()))
        }
        Source::ImageTiles { tiles, .. } => SourceChoice::Image(tiles.values().next().cloned().unwrap_or_default()),
        Source::Anchor { anchor, .. } => SourceChoice::Anchor(*anchor),
    }
}

/// The source picker's tabs: Resources (Procedurals, Textures with Import... first, Alphas in their shelf groups, Uniform) and the stack's Anchor points
pub(crate) fn source_tabs(session: &Session, anchors: &[(LayerId, String)], uniform: Color32, include_alphas: bool) -> Vec<PickerTab<SourceChoice>> {
    let procedurals =
        ProceduralKind::ALL.into_iter().map(|kind| tile(SourceChoice::Procedural(kind), tr(kind.label()), None, TilePicture::Procedural(kind))).collect();
    let textures = ResourcePickerItem::textures(session, SourceChoice::Import, |name| SourceChoice::Image(name.to_owned()));
    let mut resources =
        vec![PickerGroup { header: Some(tr("Procedurals")), items: procedurals }, PickerGroup { header: Some(tr("Textures")), items: textures }];
    if include_alphas {
        let items = alphas::library()
            .iter()
            .map(|alpha| tile(SourceChoice::Alpha(alpha.id.as_str()), tr(&alpha.label), Some(tr(alpha.category)), TilePicture::Alpha(alpha)))
            .collect();
        resources.push(PickerGroup { header: Some(tr("Alphas")), items });
    }

    let uniform = tile(SourceChoice::Uniform, tr("Uniform value"), None, TilePicture::Swatch(uniform));
    resources.push(PickerGroup { header: Some(tr("Uniform")), items: vec![uniform] });
    let anchors = anchors.iter().map(|(anchor, label)| tile(SourceChoice::Anchor(*anchor), label, None, TilePicture::Glyph(ANCHOR_ICON))).collect();
    vec![
        PickerTab { icon: RESOURCES_ICON, name: tr("Resources"), groups: resources },
        PickerTab { icon: ANCHOR_ICON, name: tr("Anchor points"), groups: vec![PickerGroup { header: None, items: anchors }] },
    ]
}

/// One tile of the source picker
fn tile(id: SourceChoice, label: &str, caption: Option<&'static str>, picture: TilePicture) -> ResourcePickerItem<SourceChoice> {
    ResourcePickerItem { id, label: label.to_owned(), caption, picture }
}

/// A uniform source: the colour bar (a click opens the picker) or the gray slider with its Invert button
fn uniform_rows(app: &mut TextureCraftApp, ui: &mut Ui, slot_of: SourceSlot, value: [f32; 3], set: &impl Fn(Value) -> Value) {
    let label = slot_of.name();
    if slot_of.kind() == ChannelKind::Color {
        if let Some(changed) = color_bar(app, ui, label, None, value, ColorPopoverKind::Window) {
            app.run("layer.fill.set", set(json!({"color": changed.color, "merge": changed.merge})));
        }
        return;
    }

    let gray = value[0];
    // PLAN: assumed pp.A12 `slider_row(ui, label, value, range, decimals, fill: SliderFill)` (decision 22)
    if let Some((edited, merge)) = slider_row(ui, label, gray, slot_of.range(), PATTERN_DECIMALS, range_fill(&slot_of.range())) {
        app.run("layer.fill.set", set(json!({"value": edited, "merge": merge})));
    }
    if IconButton::new(INVERT_ICON).label(tr("Invert")).show(ui).clicked() {
        let inverted = if slot_of.kind() == ChannelKind::Signed { -gray } else { 1.0 - gray };
        app.run("layer.fill.set", set(json!({"value": inverted})));
    }
}

/// The fill of a slider over `range`: a track that crosses zero fills from its centre, the others from the start
fn range_fill(range: &RangeInclusive<f32>) -> SliderFill {
    if *range.start() < 0.0 { SliderFill::From(0.0) } else { SliderFill::Start }
}

/// A pattern's Scale and Contrast rows; returns their edits
fn scale_and_contrast(ui: &mut Ui, pattern: &Procedural) -> Vec<Edit> {
    let mut edits = Vec::new();
    if let Some((scale, merge)) = slider_row(ui, tr("Scale"), pattern.scale, PATTERN_SCALE, PATTERN_DECIMALS, SliderFill::Start) {
        edits.push(("scale", json!(scale), merge));
    }
    if let Some((contrast, merge)) = slider_row(ui, tr("Contrast"), pattern.contrast, PATTERN_CONTRAST, PATTERN_DECIMALS, SliderFill::Start) {
        edits.push(("contrast", json!(contrast), merge));
    }
    edits
}

/// A pattern's Balance and Seed rows; returns their edits
fn balance_and_seed(ui: &mut Ui, pattern: &Procedural) -> Vec<Edit> {
    let mut edits = Vec::new();
    if let Some((balance, merge)) = slider_row(ui, tr("Balance"), pattern.balance, PATTERN_BALANCE, PATTERN_DECIMALS, SliderFill::From(0.0)) {
        edits.push(("balance", json!(balance), merge));
    }
    if let Some(seed) = seed_field(ui, tr("Seed"), pattern.seed) {
        edits.push(("seed", json!(seed), false));
    }
    edits
}

/// Sends each of a pattern's edits as its own fill command, which carries only that parameter
fn send_pattern_edits(app: &mut TextureCraftApp, set: &impl Fn(Value) -> Value, kind: &str, edits: Vec<Edit>) {
    for (key, value, merge) in edits {
        let mut settings = json!({"procedural": kind, "merge": merge});
        settings[key] = value;
        app.run("layer.fill.set", set(settings));
    }
}

/// A procedural source: Scale and Contrast, then its Attributes (seed, balance, invert and its two values), each sending only its own parameter
fn procedural_rows(
    app: &mut TextureCraftApp,
    ui: &mut Ui,
    slot_of: SourceSlot,
    pattern: &Procedural,
    [low, high]: [[f32; 3]; 2],
    set: &impl Fn(Value) -> Value,
) {
    let kind = pattern.kind.label();
    let mut edits = scale_and_contrast(ui, pattern);

    // Grayscale source cards show Balance and Seed alongside Scale and Contrast
    let gray = matches!(slot_of, SourceSlot::Grayscale | SourceSlot::Input(_));
    if gray {
        edits.extend(balance_and_seed(ui, pattern));
    }
    let attributes = Section::new(tr("Attributes")).initially_open(false).show(ui, |ui, _| {
        let mut edits = Vec::new();
        if !gray {
            edits.extend(balance_and_seed(ui, pattern));
        }
        if let Some(&invert) = Switch::new(Bind::given(pattern.invert)).label(tr("Invert")).show(ui).events.committed() {
            edits.push(("invert", json!(invert), false));
        }
        let ends = [("low", tr("Low"), low), ("high", tr("High"), high)];
        for (key, label, value) in ends {
            if slot_of.kind() == ChannelKind::Color {
                if let Some(changed) = color_bar(app, ui, label, None, value, ColorPopoverKind::Window) {
                    edits.push((key, json!(changed.color), changed.merge));
                }
            } else if let Some((gray, merge)) = slider_row(ui, label, value[0], slot_of.range(), PATTERN_DECIMALS, range_fill(&slot_of.range())) {
                edits.push((key, json!([gray, gray, gray]), merge));
            }
        }
        edits
    });
    edits.extend(attributes.inner.unwrap_or_default());

    // The size the pattern is made at, as a cooked texture would be (the texture set's own by default)
    let texture_set = texture_set_size(app, FALLBACK_TEXTURE_SET_SIZE);
    let picked = resolution_row(ui, band_size(pattern.resolution, texture_set), texture_set);
    if let Ok(texture_set) = app.session.doc.project.texture_set(app.session.ts()) {
        TextField::new(tr("Output size"), Bind::given(output_size_label(&pattern.resolution, texture_set))).read_only(true).show(ui);
    }
    if let Some(picked) = picked {
        let size = match picked {
            CookResolution::Relative(factor) => json!({"resolution": "auto", "resolutionFactor": factor}),
            CookResolution::Fixed(size) => json!({"resolution": "custom", "customResolution": size, "resolutionFactor": 0}),
        };
        app.run("layer.fill.set", set(with(&json!({"procedural": kind}), size)));
        return;
    }
    send_pattern_edits(app, set, kind, edits);

    // The Tile Generator's own parameters and image inputs follow the rows every pattern has
    if let Some(tile) = pattern.tile.as_deref() {
        let base = set(json!({"low": low, "high": high}));
        let target = PatternTarget { command: "layer.fill.set", salt: base.to_string(), base };
        tile_generator_sections(app, ui, &target, pattern, tile);
    }
}

/// The Resolution band's reading of a pattern's saved output resolution: a size of its own is Fixed, any other follows the texture set
pub(crate) fn band_size(resolution: OutputResolution, texture_set: u32) -> CookResolution {
    match resolution.mode {
        ResolutionMode::Custom => CookResolution::Fixed(resolution.output_size(texture_set, texture_set)),
        _ => CookResolution::Relative(resolution.factor),
    }
}

/// The Material side of a linked material: its card (the picker lists the material's presets), then its inputs
fn material_card(
    app: &mut TextureCraftApp,
    ui: &mut Ui,
    link: &MaterialLink,
    layer: LayerId,
    look: &OrbMaterial,
    salt: impl std::hash::Hash + std::fmt::Debug,
) {
    let base = json!({"layer": layer.0, "cook": false});
    let presets = link
        .presets
        .iter()
        .map(|preset| ResourcePickerItem { id: preset.name.clone(), label: preset.name.clone(), caption: None, picture: TilePicture::Glyph(MATERIAL_ICON) })
        .collect();
    let tabs = [PickerTab { icon: MATERIAL_ICON, name: tr("Presets"), groups: vec![PickerGroup { header: None, items: presets }] }];

    // The face shows the material's orb: the store handle is shared (decision 33), so the face painter owns it
    let thumbs = app.thumbs.clone();
    let key = AppThumbKey::orb(Arc::new(look.clone()), (salt, "card"));
    let mut face_key = DefaultHasher::new();
    key.hash(&mut face_key);
    let face = FacePaint::new(face_key.finish(), move |cx, rect| {
        thumbs.paint(cx, rect, &key);
    });
    let picked = resource_picker::show(ui, link.name.clone(), Bind::given(None), &tabs, &app.thumbs, |picker| {
        picker.field(PickerField::Card).display_name(link.name.clone()).detail(tr("Material")).face_thumb(face)
    })
    .picked;
    if let Some(name) = picked.filter(|_| LINK_EDITABLE)
        && app.run("material.link.preset", with(&base, json!({"name": name}))).is_some()
    {
        app.cook_link(layer);
    }

    // A drag stores every step; the maps cook once the gesture ends (an edit that applies in one step cooks at once)
    let mut cook = false;
    for param in &link.params {
        let edit = link_input(app, ui, param);
        if !LINK_EDITABLE {
            continue;
        }
        for (value, merge) in edit.values {
            app.run("material.link.set", with(&base, json!({"id": param.id, "value": value, "merge": merge})));
        }
        cook |= edit.ended;
    }
    if cook {
        app.cook_link(layer);
    }
}

/// The Material side of a fill without a linked material: one card holding the built-in material its sources came from (the picker lists every plain material, the clear part returns the channels to their defaults)
fn whole_material_card(app: &mut TextureCraftApp, ui: &mut Ui, fill: &Fill, base: &Value) {
    let held = fill.material.as_deref().and_then(find);
    let current = held.map(|material| material.id);
    let tabs = material_tabs();
    let picker = resource_picker::show(ui, tr("Material"), Bind::given(current), &tabs, &app.thumbs, |picker| {
        let picker = picker.field(PickerField::Card).placeholder(tr("None")).detail(tr("Material"));
        if held.is_some() { picker.clear_part(tr("Clear")) } else { picker }
    });
    if let Some(id) = picker.picked.filter(|id| Some(*id) != current) {
        app.run("layer.fill.material", with(base, json!({"material": id})));
    }
    if picker.cleared {
        app.run("layer.fill.material", with(base, json!({"material": null})));
    }
}

/// The material picker's one tab: every plain material's preview ball, grouped under its shelf category in library order
fn material_tabs() -> Vec<PickerTab<&'static str>> {
    let mut groups: Vec<PickerGroup<&'static str>> = Vec::new();
    for material in whole_materials() {
        let item = ResourcePickerItem { id: material.id, label: tr(material.label).to_owned(), caption: None, picture: TilePicture::Material(material.id) };
        let header = Some(tr(material.category));
        match groups.iter_mut().find(|group| group.header == header) {
            Some(group) => group.items.push(item),
            None => groups.push(PickerGroup { header, items: vec![item] }),
        }
    }
    vec![PickerTab { icon: MATERIAL_ICON, name: tr("Materials"), groups }]
}

/// Channels mapping: which of the material's outputs each channel that is on reads
fn mapping_band(app: &mut TextureCraftApp, ui: &mut Ui, fill: &Fill, shown: &[Channel], layer: LayerId) {
    let Some(link) = &fill.link else { return };
    let entries: Vec<Entry<String>> = fill.link_outputs().into_keys().map(|output| Entry::new(output.clone(), output)).collect();
    let picks = Section::new(tr("Channels mapping")).show(ui, |ui, _| {
        let mut picks = Vec::new();
        for channel in shown {
            let reads = link.output_of(*channel).to_owned();
            if let Some(output) = Select::new(tr(channel.label()), Bind::given(reads), &entries).show(ui).events.committed() {
                picks.push((*channel, output.clone()));
            }
        }
        picks
    });
    for (channel, output) in picks.inner.unwrap_or_default() {
        app.run("material.link.map", json!({"layer": layer.0, "channel": channel.id(), "output": output}));
    }
}

/// What one input of a linked material did this pass: the typed values to store, each with its `merge` flag, and whether an edit ended, which cooks the maps
#[derive(Default)]
struct LinkEdit {
    values: Vec<(Value, bool)>,
    ended: bool,
}

/// One input of the material: a slider for numbers, a switch, a list for choices, the colour bar for colours and a slider per component for vectors
fn link_input(app: &mut TextureCraftApp, ui: &mut Ui, param: &LinkParam) -> LinkEdit {
    let kind = param.default.get("t").and_then(Value::as_str).unwrap_or("");
    let value = param.value.get("v").unwrap_or(&Value::Null);
    let number = |item: &Value| item.as_f64().unwrap_or(0.0) as f32;
    let current = number(value);
    let range = if param.max > param.min { param.min..=param.max } else { 0.0..=1.0 };
    let once = |value: Value| LinkEdit { values: vec![(value, false)], ended: true };
    match kind {
        "bool" => {
            let on = value.as_bool().unwrap_or(current != 0.0);
            Switch::new(Bind::given(on)).label(param.label.clone()).show(ui).events.committed().map(|&on| once(json!(on))).unwrap_or_default()
        }
        "enum" if !param.options.is_empty() => {
            let entries: Vec<Entry<usize>> = param.options.iter().enumerate().map(|(index, option)| Entry::new(index, option.clone())).collect();
            let picked = Select::new(param.label.clone(), Bind::given(current.max(0.0) as usize), &entries).show(ui).events.committed().copied();
            picked.map(|index| once(json!(index))).unwrap_or_default()
        }
        "float" => link_slider(ui, param.label.clone(), current, range, false),
        "int" | "enum" => link_slider(ui, param.label.clone(), current, range, true),
        "color" => {
            let components: Vec<f32> = value.as_array().map(|items| items.iter().map(number).collect()).unwrap_or_default();
            let rgb = [0, 1, 2].map(|index| components.get(index).copied().unwrap_or(1.0));
            let alpha = components.get(3).copied().unwrap_or(1.0);

            // The link's colour is linear, as the bar stores it; the maps cook when the gesture ends
            match color_bar(app, ui, &param.label, None, rgb, ColorPopoverKind::Window) {
                Some(ColorEdit { color: [r, g, b], merge, end }) => LinkEdit { values: vec![(json!([r, g, b, alpha]), merge)], ended: end },
                None => LinkEdit::default(),
            }
        }
        _ => vector_input(ui, param, kind, range),
    }
}

/// A vector input: one slider per component, in stored order; an edit applies when a component's gesture ends or a value arrives in one step
fn vector_input(ui: &mut Ui, param: &LinkParam, kind: &str, range: RangeInclusive<f32>) -> LinkEdit {
    let components: Vec<f32> =
        param.value.get("v").and_then(Value::as_array).map(|items| items.iter().map(|item| item.as_f64().unwrap_or(0.0) as f32).collect()).unwrap_or_default();
    let whole = kind == "int2";
    let mut edit = LinkEdit::default();
    for (index, (component, axis)) in components.iter().zip(["x", "y", "z", "w"]).enumerate() {
        let label = format!("{} {axis}", param.label);
        let events = slider_events(ui, label, *component, range.clone(), whole);
        let ended = events.iter().rev().find_map(|event| match event {
            EditEvent::Commit { before, after, .. } | EditEvent::Set { before, after, .. } => {
                (!matches!(before, Mixed::Same(held) if held == after)).then_some(*after)
            }
            _ => None,
        });
        if let Some(after) = ended {
            let mut edited = components.clone();
            if let Some(slot) = edited.get_mut(index) {
                *slot = if whole { after.round() as f32 } else { after as f32 };
            }
            edit.values.push((json!(edited), false));
            edit.ended = true;
        }
    }
    edit
}

/// A linked number input's slider: its values merged into undo steps, and whether the gesture ended on a change in this pass (a `Commit`, or a `Set` that applies in one step)
fn link_slider(ui: &mut Ui, label: String, value: f32, range: RangeInclusive<f32>, whole: bool) -> LinkEdit {
    let events = slider_events(ui, label, value, range, whole);
    let ended = events.iter().any(|event| match event {
        EditEvent::Commit { before, after, .. } | EditEvent::Set { before, after, .. } => !matches!(before, Mixed::Same(held) if held == after),
        _ => false,
    });
    let values = merged(ui.ctx(), &events).into_iter().map(|(value, merge)| (if whole { json!(value.round()) } else { json!(value) }, merge)).collect();
    LinkEdit { values, ended }
}

/// A linked material's slider over `range` widened to hold `value`; a whole-number slider steps by one and proposes only whole numbers, so a press that stays on the held number is no edit
fn slider_events(ui: &mut Ui, label: String, value: f32, range: RangeInclusive<f32>, whole: bool) -> Vec<EditEvent<f64>> {
    let range = f64::from(range.start().min(value))..=f64::from(range.end().max(value));
    let field = SliderField::new(label, Bind::given(f64::from(value)), range);
    let field = if whole {
        field.step(1.0).pointer_model_step(1.0).field_decimals(FieldDecimals::Fixed(0))
    } else {
        field.field_decimals(FieldDecimals::Fixed(FLOAT_DECIMALS))
    };
    field.show(ui).edit.events.iter().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_orb_shows_the_channel_the_layers_panel_shows_and_the_whole_material_on_material() {
        let mut ui = UiState::default();
        let on = [Channel::BaseColor, Channel::Roughness];

        let whole = OrbMaterial::of_fill(&Fill::default(), &on, &HashMap::new());
        let starting = channel_orb_look(&ui, &Fill::default(), &on, &HashMap::new());
        ui.layer_material_view = false;
        ui.layer_channel = Channel::Roughness;
        let roughness = channel_orb_look(&ui, &Fill::default(), &on, &HashMap::new()).unwrap();

        assert!(starting.is_none(), "the list starts on Material: the whole material");
        assert_eq!(whole.alone(), None);
        assert_eq!(roughness.alone(), Some(Channel::Roughness));
        assert_ne!(whole.key(), roughness.key(), "a new pick draws a new orb");
    }

    #[test]
    fn an_image_picked_for_uv_tiles_replaces_them() {
        let tiles = Source::ImageTiles { tiles: [(1001, "a.png".to_owned()), (1002, "b.png".to_owned())].into(), normal_format: Default::default() };
        let first = SourceChoice::Image("a.png".into());
        let single = Source::Image { name: "a.png".into(), normal_format: Default::default() };

        assert!(replaces_source(&tiles, &first, &first), "the tiles' first image picked alone replaces the tiles");
        assert!(!replaces_source(&single, &first, &first), "the image already shown stays");
    }
}
