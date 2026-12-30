//! The menus of the Layers panel: the Add effect and Add mask items, and the row, thumbnail, effect-row and empty-slot
//! menus as `LayersPanel::row_menu` rows with the pick run after the panel has shown.

use craft::behavior::IconId;
use craft::layers::ui::panel::MenuTarget;
use craft::layers::ui::tree::{LayerPart, LayerRowKey, SubRowGroup};
use craft::theme::Srgba;
use craft::ui::contract::Entry;
use craft::ui::menu::MenuRow;
use egui::{Context, Rect};
use serde_json::{Value, json};
use texturecraft_engine::core::{Channel, ChannelBlend, Effect, EffectKind, Layer, LayerId};

use super::events::toggle_solo;
use super::tree::LayerKey;
use crate::TextureCraftApp;
#[cfg(not(target_arch = "wasm32"))]
use crate::i18n::trf;
use crate::i18n::{n_, tr};

/// The grey of Add mask's White swatch: it stands for the mask's value, which no theme token names.
const WHITE_VALUE: u8 = 235;
/// The grey of Add mask's Black swatch.
const BLACK_VALUE: u8 = 10;

/// The command of Add mask's Bitmap: the texture picker opens first and adds the mask with the picked texture.
pub(crate) const BITMAP_MASK: &str = "mask.add.bitmap";

/// The filter Add filter adds: an empty one, which changes nothing until its slot's picker swaps a filter into it.
pub(crate) const NEW_FILTER: &str = texturecraft_engine::mask_cmds::EMPTY_FILTER;

// A row names its command in its value (`command#variant`); these name the picks that are not engine commands.
const UI_SOLO: &str = "ui.solo";
const UI_SOLO_MASK: &str = "ui.soloMask";
const UI_GEOMETRY: &str = "ui.geometry";
const UI_GEOMETRY_ALL: &str = "ui.geometryAll";
#[cfg(not(target_arch = "wasm32"))]
const UI_EXPORT_MASK: &str = "ui.exportMask";
const UI_COPY_MASK_IMAGE: &str = "ui.copyMaskImage";
#[cfg(not(target_arch = "wasm32"))]
const UI_SMART_MASK: &str = "ui.smartMask";
#[cfg(not(target_arch = "wasm32"))]
const UI_SMART_MATERIAL: &str = "ui.smartMaterial";
const UI_BLEND_ALL: &str = "ui.blendAll";
const UI_BLEND_COPY: &str = "ui.blendCopy";
const UI_BLEND_PASTE: &str = "ui.blendPaste";
const UI_RENAME_EFFECT: &str = "ui.renameEffect";

/// The wells of Add mask's White and Black items.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DataSwatch {
    /// A mask that shows everything.
    White,
    /// A mask that hides everything.
    Black,
}

impl DataSwatch {
    /// The grey the well shows.
    fn color(self) -> Srgba {
        let value = f32::from(match self {
            DataSwatch::White => WHITE_VALUE,
            DataSwatch::Black => BLACK_VALUE,
        }) / 255.0;
        Srgba::rgb(value, value, value)
    }
}

/// The icon of an Add item.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum AddIcon {
    /// A catalog glyph.
    Glyph(IconId),
    /// A well of the mask's value.
    Swatch(DataSwatch),
}

/// One Add effect or Add mask item: what it is called, the command it runs and whether it can run here.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AddItem {
    /// The icon.
    pub(crate) icon: AddIcon,
    /// The short name of the toolbar menus.
    pub(crate) short: &'static str,
    /// The long name of the row menus.
    pub(crate) long: &'static str,
    /// The engine command the item runs (`BITMAP_MASK` opens the picker first).
    pub(crate) command: &'static str,
    /// The command's params beyond the layer.
    pub(crate) params: Value,
    /// An item that can't go here is greyed, not sent elsewhere.
    pub(crate) enabled: bool,
}

impl AddItem {
    /// The menu entry of the item, valued by its command; `long` picks the long name.
    pub(crate) fn entry(&self, long: bool) -> Entry<String> {
        let name = if long { self.long } else { self.short };
        let entry = Entry::new(self.command.to_string(), tr(name)).enabled(self.enabled);
        match &self.icon {
            AddIcon::Glyph(glyph) => entry.icon(glyph.clone()),
            AddIcon::Swatch(swatch) => entry.swatch(swatch.color()),
        }
    }
}

/// The icon of the Add item of an effect of `kind`.
pub(crate) fn effect_icon(kind: &EffectKind) -> IconId {
    IconId::new(match kind {
        EffectKind::Compare { .. } => "scales",
        EffectKind::Levels(_) => "chart_bar",
        EffectKind::Filter(_) => "funnel",
        EffectKind::ColorSelection(_) => "rect_dashed",
        EffectKind::Generator(_) => "sparkles",
        EffectKind::Paint | EffectKind::Path(_) => "brush",
        EffectKind::Anchor => "anchor",
        EffectKind::Fill { .. } | EffectKind::Material(_) => "paint_bucket",
    })
}

/// The Add effect items for `layer`: on its content when `content_thumbnail` (the menu of the layer's content
/// thumbnail) or when the content is the selected target; in its mask when `force_mask` (the mask thumbnail menu) or
/// otherwise when the mask is the target. An item that can't go there is greyed, not sent elsewhere (all of them
/// without a layer).
pub(crate) fn effect_items(app: &TextureCraftApp, layer: Option<&Layer>, content_thumbnail: bool, force_mask: bool) -> Vec<AddItem> {
    let content = !force_mask
        && layer.is_some_and(|layer| content_thumbnail || (!layer.is_group() && app.session.selected_layer() == Some(layer.id) && super::targets_content(app)));
    let target = if content { "content" } else { "mask" };

    // Generators, compare masks and colour selections go in masks only
    let anywhere = layer.is_some();
    let mask_only = anywhere && !content;
    let item = |icon: &'static str, short, long, command, params: Value, enabled| AddItem {
        icon: AddIcon::Glyph(IconId::new(icon)),
        short,
        long,
        command,
        params,
        enabled,
    };
    let mut items = vec![
        item("sparkles", n_("Generator"), n_("Add generator"), "effect.add.generator", json!({}), mask_only),
        item("brush", n_("Paint"), n_("Add paint"), "effect.add.paint", json!({"target": target}), anywhere),
        item("paint_bucket", n_("Fill"), n_("Add fill"), "effect.add.fill", json!({"target": target}), anywhere),
        item("chart_bar", n_("Levels"), n_("Add levels"), "effect.add.levels", json!({"target": target}), anywhere),
        item("scales", n_("Compare mask"), n_("Add compare mask"), "effect.add.compare", json!({}), mask_only),
        item("funnel", n_("Filter"), n_("Add filter"), "effect.add.filter", json!({"target": target, "filter": NEW_FILTER}), anywhere),
        item("rect_dashed", n_("Color selection"), n_("Add color selection"), "effect.add.colorSelection", json!({}), mask_only),
    ];

    // An anchor point records layer content, so the mask thumbnail menu leaves it out
    if !force_mask {
        items.push(item("anchor", n_("Anchor point"), n_("Add anchor point"), "effect.add.anchor", json!({"target": target}), anywhere));
    }
    items
}

/// The Add mask items: a layer that has a mask of its own adds to it through Add effect instead.
pub(crate) fn mask_items(layer: Option<&Layer>) -> Vec<AddItem> {
    let enabled = layer.is_some_and(|layer| layer.mask.is_none());
    let item = |icon, short, long, command| AddItem { icon, short, long, command, params: json!({}), enabled };
    vec![
        item(AddIcon::Swatch(DataSwatch::White), n_("White"), n_("Add white mask"), "mask.add.white"),
        item(AddIcon::Swatch(DataSwatch::Black), n_("Black"), n_("Add black mask"), "mask.add.black"),
        item(AddIcon::Glyph(IconId::new("image")), n_("Bitmap"), n_("Add bitmap mask"), BITMAP_MASK),
        item(AddIcon::Glyph(IconId::new("rect_dashed")), n_("Color selection"), n_("Add mask with color selection"), "mask.add.colorSelection"),
        item(AddIcon::Glyph(IconId::new("scales")), n_("Height combination"), n_("Add mask with height combination"), "mask.add.heightCombination"),
    ]
}

/// The channel an effect row edits the blend of: the displayed channel on content rows, none in the Material view and
/// in masks (they have no individual channel to propagate).
pub(crate) fn effect_channel(app: &TextureCraftApp, in_mask: bool) -> Option<Channel> {
    (!in_mask && !app.ui.layer_material_view).then_some(app.ui.layer_channel)
}

/// Which menu a press on a row opened, by the thumbnail it landed on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    /// The row itself.
    Row,
    /// The content thumbnail: acts on its own layer.
    Content,
    /// The mask thumbnail, or the empty mask slot.
    Mask,
}

/// The menu a press on thumbnail `part` opens.
fn menu_of(part: Option<&LayerPart>) -> Menu {
    match part {
        None => Menu::Row,
        Some(LayerPart::Pixels) => Menu::Content,
        Some(_) => Menu::Mask,
    }
}

/// An effect row of the panel and where it sits in its stack.
struct EffectRow<'a> {
    owner: LayerId,
    effect: &'a Effect,
    in_mask: bool,
    /// Index from the bottom of the stack (0 is applied first).
    position: usize,
    len: usize,
}

/// The effect a row key names; rows list a stack top first.
fn effect_row<'a>(app: &'a TextureCraftApp, row: &LayerRowKey<LayerKey>) -> Option<EffectRow<'a>> {
    let (owner, index, in_mask) = match row {
        LayerRowKey::Effects(key, Some(index)) => (key.0, *index, false),
        LayerRowKey::MaskEffects(key, Some(index)) => (key.0, *index, true),
        _ => return None,
    };
    let group = if in_mask { SubRowGroup::MaskEffects } else { SubRowGroup::Effects };
    let project = &app.session.doc.project;
    let len = super::tree::effect_rows(project, owner, group).count();
    let effect = super::tree::effect_rows(project, owner, group).nth(index)?;
    Some(EffectRow { owner, effect, in_mask, position: len - 1 - index, len })
}

/// The layer's mask, or the one its instance inherits.
fn has_mask(app: &TextureCraftApp, layer: LayerId) -> bool {
    let project = &app.session.doc.project;
    project.layers.get(&project.mask_owner(layer)).is_some_and(|owner| owner.mask.is_some())
}

fn separator() -> MenuRow<String> {
    MenuRow::Entry(Entry::separator())
}

/// A row that runs `value`, showing the shortcut of `keys` when it has one.
fn item(app: &TextureCraftApp, label: &'static str, value: &str, keys: Option<&str>, enabled: bool, checked: bool) -> MenuRow<String> {
    let entry = Entry::new(value.to_string(), tr(label)).enabled(enabled).checked(checked);
    match keys.and_then(|id| app.bindings.hint(id)) {
        Some(shortcut) => MenuRow::Shortcut(entry, shortcut.into_owned().into()),
        None => MenuRow::Entry(entry),
    }
}

/// A row that runs `value` and shows the shortcut of the command its value names.
fn plain(app: &TextureCraftApp, label: &'static str, value: &str, enabled: bool) -> MenuRow<String> {
    item(app, label, value, Some(value.split('#').next().unwrap_or(value)), enabled, false)
}

/// The rows the menu opened on `target` shows; none on a row without a menu.
pub(crate) fn rows(app: &TextureCraftApp, target: &MenuTarget<LayerKey>) -> Vec<MenuRow<String>> {
    match &target.row {
        Some(LayerRowKey::Layer(key)) => {
            let Some(layer) = app.session.doc.project.layers.get(&key.0) else { return Vec::new() };
            match menu_of(target.part.as_ref()) {
                Menu::Mask if !has_mask(app, layer.id) => mask_items(Some(layer)).iter().map(|item| MenuRow::Entry(item.entry(true))).collect(),
                Menu::Mask => {
                    let mut rows = mask_management(app, layer);
                    rows.push(separator());
                    rows.extend(effect_items(app, Some(layer), false, true).iter().map(|item| MenuRow::Entry(item.entry(true))));
                    rows
                }
                menu => layer_rows(app, layer, menu == Menu::Content),
            }
        }
        Some(row @ (LayerRowKey::Effects(..) | LayerRowKey::MaskEffects(..))) => effect_rows(app, row),
        _ => Vec::new(),
    }
}

/// The row menu of a layer, or of its content thumbnail (`content_thumbnail`, which always acts on its own layer).
fn layer_rows(app: &TextureCraftApp, layer: &Layer, content_thumbnail: bool) -> Vec<MenuRow<String>> {
    let project = &app.session.doc.project;
    let mut rows: Vec<MenuRow<String>> = Vec::new();

    // Only white and black depend on the layer having no mask; the others add to it or open a picker
    for add in mask_items(Some(layer)) {
        let mut add = add;
        if !matches!(add.command, "mask.add.white" | "mask.add.black") {
            add.enabled = true;
        }
        rows.push(MenuRow::Entry(add.entry(true)));
    }
    if !content_thumbnail {
        rows.push(separator());
        rows.extend(mask_management(app, layer));
    }
    rows.extend(geometry_mask_rows(app, layer));

    rows.push(separator());
    let solo = app.session.solo.filter(|solo| solo.layer == layer.id);
    rows.push(item(app, "Solo layer", UI_SOLO, None, true, solo.is_some()));
    rows.push(item(app, "Solo layer without its mask", UI_SOLO_MASK, None, true, solo.is_some_and(|solo| solo.ignore_mask)));
    rows.push(separator());
    let flatten = if layer.is_group() { "Flatten folder" } else { "Flatten layer" };
    rows.push(plain(app, flatten, "layer.flatten", true));
    let source = project.content_layer(layer.id).map_or(layer.id, |source| source.id);
    let instanced = !texturecraft_engine::layer_ops::instances_of(project, source).is_empty();
    rows.push(plain(app, "Flatten all instances", "layer.flattenInstances", instanced));
    #[cfg(not(target_arch = "wasm32"))]
    rows.push(item(app, "Create smart material", UI_SMART_MATERIAL, None, true, false));
    rows.push(separator());
    rows.push(plain(app, "Cut layer(s)", "layer.cut", true));
    rows.push(plain(app, "Copy layer(s)", "layer.copy", true));
    rows.push(plain(app, "Paste layer(s)", "layer.paste", crate::menus::enabled(app, "layer.paste")));
    let has_content_stack = project.content_layer(layer.id).is_some_and(|owner| !owner.is_group());
    let paste_effect = if content_thumbnail {
        let compatible =
            app.session.clipboard.as_ref().and_then(|(doc, id)| doc.project.effect(*id)).is_some_and(|(_, effect)| effect.kind.content_only() != Some(false));
        has_content_stack && compatible
    } else {
        texturecraft_engine::effect_clipboard::clipboard_effect(&app.session).is_some()
    };
    rows.push(plain(app, "Paste effect", "effect.paste", paste_effect));
    rows.push(plain(app, "Paste layer as instance", "layer.pasteInstance", crate::menus::enabled(app, "layer.pasteInstance")));
    rows.push(plain(app, "Duplicate layer(s)", "layer.duplicate", true));
    let many_sets = app.session.set_count() > 1;
    rows.push(plain(app, "Instantiate across texture sets", "layer.instantiateAll", many_sets));
    rows.push(item(app, "Copy to all texture sets", "layer.instantiateAll#copy", None, many_sets, false));
    rows.push(plain(app, "Remove layer(s)", "layer.remove", true));
    rows.push(plain(app, "Group layer(s)", "layer.group", true));
    rows.push(blending_options_rows(app, layer));

    if !content_thumbnail || has_content_stack {
        rows.push(separator());
        rows.extend(effect_items(app, Some(layer), content_thumbnail, false).iter().map(|item| MenuRow::Entry(item.entry(true))));
    }
    rows
}

/// Geometry mask: the mesh parts of the layer's texture set it shows on (when the set has several parts).
fn geometry_mask_rows(app: &TextureCraftApp, layer: &Layer) -> Option<MenuRow<String>> {
    let ts = app.session.doc.project.locate(layer.id).map_or(app.session.ts(), |(ts, _, _)| ts);
    let parts = texturecraft_engine::set_cmds::parts(&app.session, ts);
    if parts.len() < 2 {
        return None;
    }
    let shown = layer.geometry_mask.clone().unwrap_or_else(|| parts.clone());
    let mut rows: Vec<MenuRow<String>> =
        parts.iter().map(|part| MenuRow::Entry(Entry::new(format!("{UI_GEOMETRY}#{part}"), part.clone()).checked(shown.contains(part)))).collect();
    rows.push(separator());
    rows.push(item(app, "Show on all parts", UI_GEOMETRY_ALL, None, layer.geometry_mask.is_some(), false));
    Some(MenuRow::Submenu(tr("Geometry mask").into(), rows))
}

/// Layer menu ▸ Blending options: the displayed channel's mode and/or opacity for every channel of the layer, and
/// copy / paste of all channels' blending.
fn blending_options_rows(app: &TextureCraftApp, layer: &Layer) -> MenuRow<String> {
    let project = &app.session.doc.project;
    let content = project.content_layer(layer.id).unwrap_or(layer);
    let shown = content.blend(app.ui.layer_channel).is_some();
    let can_paste = app.ui.blend_clipboard.is_some() && !content.channels.is_empty();
    MenuRow::Submenu(
        tr("Blending options").into(),
        vec![
            item(app, "Apply blending mode to all channels", &format!("{UI_BLEND_ALL}#mode"), None, shown, false),
            item(app, "Apply opacity to all channels", &format!("{UI_BLEND_ALL}#opacity"), None, shown, false),
            item(app, "Apply both to all channels", &format!("{UI_BLEND_ALL}#both"), None, shown, false),
            separator(),
            item(app, "Copy channel blending settings", UI_BLEND_COPY, None, true, false),
            item(app, "Paste channel blending settings", UI_BLEND_PASTE, None, can_paste, false),
        ],
    )
}

/// Mask management is available from the row and directly from the mask thumbnail.
fn mask_management(app: &TextureCraftApp, layer: &Layer) -> Vec<MenuRow<String>> {
    // An instance inherits its source mask until it has its own
    let project = &app.session.doc.project;
    let mask = project.layers.get(&project.mask_owner(layer.id)).and_then(|owner| owner.mask.as_ref());
    let (has_mask, mask_on) = (mask.is_some(), mask.is_some_and(|mask| mask.enabled));
    let mut rows = vec![
        item(app, "Toggle mask", "mask.toggle", Some("mask.toggle"), has_mask, mask_on),
        plain(app, "Invert mask background", "mask.invertBackground", has_mask),
        plain(app, "Invert mask", "mask.invert", has_mask),
        plain(app, "Clear mask", "mask.clear", has_mask),
        plain(app, "Remove mask", "mask.remove", has_mask),
    ];
    #[cfg(not(target_arch = "wasm32"))]
    {
        rows.push(item(app, "Create smart mask", UI_SMART_MASK, None, has_mask, false));
        rows.push(item(app, "Export mask to file...", UI_EXPORT_MASK, None, mask_on, false));
    }
    rows.push(plain(app, "Copy mask", "mask.copy", has_mask));
    rows.push(plain(app, "Paste mask", "mask.paste", app.session.mask_clipboard.is_some()));
    rows.push(item(app, "Copy mask to clipboard", UI_COPY_MASK_IMAGE, None, mask_on, false));
    rows
}

/// The menu of an effect row: clipboard, order and blending options.
fn effect_rows(app: &TextureCraftApp, row: &LayerRowKey<LayerKey>) -> Vec<MenuRow<String>> {
    let Some(found) = effect_row(app, row) else { return Vec::new() };
    // The row is selected before the paste runs, so a copied effect is all it needs
    let paste = texturecraft_engine::effect_clipboard::clipboard_effect(&app.session).is_some();
    let mut rows = vec![item(app, "Rename effect", UI_RENAME_EFFECT, None, true, false)];

    // The clipboard items show the layer clipboard's shortcuts, which act on a selected effect
    for (label, command, keys, enabled) in [
        ("Copy effect", "effect.copy", Some("layer.copy"), true),
        ("Cut effect", "effect.cut", Some("layer.cut"), true),
        ("Paste effect", "effect.paste", Some("layer.paste"), paste),
        ("Duplicate effect", "effect.duplicate", None, true),
        ("Remove effect", "effect.remove", None, true),
    ] {
        rows.push(item(app, label, command, keys, enabled, false));
    }

    // Rows list the stack top first and position 0 is its bottom, so up is one position higher
    rows.push(separator());
    let top = found.len - 1;
    let position = found.position;
    for (label, command, enabled) in [
        ("Move up", "effect.moveUp", position < top),
        ("Move down", "effect.moveDown", position > 0),
        ("Move to top", "effect.move#top", position < top),
        ("Move to bottom", "effect.move#bottom", position > 0),
    ] {
        rows.push(item(app, label, command, None, enabled, false));
    }

    // Blending options can apply across channels or effects
    rows.push(separator());
    let blends = found.effect.kind.blends();
    let copied = app.session.blending_clipboard.is_some();
    // Mask and Material views have no individual channel to propagate
    let every = blends && effect_channel(app, found.in_mask).is_some();
    rows.push(MenuRow::Submenu(
        tr("Blending options").into(),
        vec![
            item(app, "Use this blend mode on every channel", "effect.blending.modeToEveryChannel", None, every, false),
            item(app, "Use this opacity on every channel", "effect.blending.opacityToEveryChannel", None, every, false),
            item(app, "Use both on every channel", "effect.blending.bothToEveryChannel", None, every, false),
            separator(),
            item(app, "Copy channel blending", "effect.blending.copy", None, blends, false),
            item(app, "Paste channel blending", "effect.blending.paste", None, blends && copied, false),
        ],
    ));
    rows
}

/// Runs the pick `command` of the menu opened on `target`; `anchor` is the rect the menu opened on, under which the
/// bitmap picker opens. `ctx` puts a mask image on the system clipboard.
// PLAN: contract ly.A10 has no `ctx` parameter, but "Copy mask to clipboard" needs the egui context (`Context::copy_image`) and the app holds none; layers-w3's caller passes `ui.ctx()`
pub(crate) fn apply(app: &mut TextureCraftApp, ctx: &Context, target: &MenuTarget<LayerKey>, command: &str, anchor: Option<Rect>) {
    let row = match &target.row {
        Some(row) => row,
        None => return,
    };
    let (base, variant) = command.split_once('#').unwrap_or((command, ""));
    if let Some(found) = effect_row(app, row) {
        let at = (found.owner, found.effect.id.0, found.in_mask, found.len - 1);
        apply_to_effect(app, row, at, (base, variant));
        return;
    }
    let LayerRowKey::Layer(key) = row else { return };
    let id = key.0;
    let Some(layer) = app.session.doc.project.layers.get(&id).cloned() else { return };
    let menu = menu_of(target.part.as_ref());
    let force_mask = menu == Menu::Mask && has_mask(app, id);

    // Add effect and Add mask items
    let items = effect_items(app, Some(&layer), menu == Menu::Content, force_mask).into_iter().chain(mask_items(Some(&layer)));
    if let Some(add) = items.into_iter().find(|add| add.command == base) {
        if add.command == BITMAP_MASK {
            // The picker hangs under the row the menu opened on, at its width
            crate::layer_toolbar::open_bitmap_picker(app, id, anchor.unwrap_or(Rect::ZERO));
            return;
        }
        if force_mask {
            app.run("layer.select", json!({"layer": id.0, "target": "mask"}));
        }
        crate::layer_toolbar::run_on(app, id, add.command, add.params);
        return;
    }

    match base {
        UI_SOLO => toggle_solo(app, id, false),
        UI_SOLO_MASK => {
            let ignoring = app.session.solo.filter(|solo| solo.layer == id).is_some_and(|solo| solo.ignore_mask);
            app.run("view.solo", json!({"layer": id.0, "ignoreMask": !ignoring}));
        }
        UI_GEOMETRY => {
            let ts = app.session.doc.project.locate(id).map_or(app.session.ts(), |(ts, _, _)| ts);
            let parts = texturecraft_engine::set_cmds::parts(&app.session, ts);
            let shown = layer.geometry_mask.clone().unwrap_or_else(|| parts.clone());
            let next: Vec<&String> = parts.iter().filter(|part| if part.as_str() == variant { !shown.contains(part) } else { shown.contains(part) }).collect();
            let value = if next.len() == parts.len() { Value::Null } else { json!(next) };
            app.run("layer.set", json!({"layer": id.0, "geometryMask": value}));
        }
        UI_GEOMETRY_ALL => {
            app.run("layer.set", json!({"layer": id.0, "geometryMask": null}));
        }
        UI_BLEND_ALL => blend_all(app, &layer, variant),
        UI_BLEND_COPY => {
            let project = &app.session.doc.project;
            let content = project.content_layer(id).unwrap_or(&layer);
            let copied: Vec<(Channel, ChannelBlend)> = content.channels.iter().map(|(channel, blend)| (*channel, *blend)).collect();
            app.ui.blend_clipboard = Some(copied);
        }
        UI_BLEND_PASTE => {
            if let Some(saved) = app.ui.blend_clipboard.clone() {
                let channels: serde_json::Map<String, Value> = saved
                    .iter()
                    .map(|(channel, blend)| (channel.id().to_string(), json!({"mode": format!("{:?}", blend.mode), "opacity": blend.opacity})))
                    .collect();
                app.run("layer.blending.set", json!({"layer": id.0, "channels": channels}));
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        UI_SMART_MATERIAL => {
            let file = crate::library_dir().join(format!("{}.tcmat", texturecraft_engine::formats::sanitize_resource_name(&layer.name)));
            if let Some(saved) = app.run("material.save", json!({"layer": id.0, "path": file.display().to_string(), "name": layer.name})) {
                let path = saved.get("path").and_then(|path| path.as_str()).unwrap_or_default().to_string();
                app.toast(trf("Smart material saved to {path}", &[("path", &path)]), false);
                app.library = None;
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        UI_SMART_MASK => {
            app.run("layer.select", json!({"layer": id.0, "target": mask_target(menu)}));
            crate::smart_mask_menu::save(app, &layer, &crate::library_dir());
        }
        #[cfg(not(target_arch = "wasm32"))]
        UI_EXPORT_MASK => export_mask_file(app, &layer),
        UI_COPY_MASK_IMAGE => copy_mask(app, ctx, id),
        _ => {
            // Deleting, duplicating and grouping act on every selected row when the clicked one is among them
            let batch = matches!(base, "layer.remove" | "layer.duplicate" | "layer.group");
            if batch && target.on_selection && menu == Menu::Row {
                let layers: Vec<u64> = app.session.selected_layers().iter().map(|layer| layer.0).collect();
                app.run(base, json!({"layers": layers}));
                return;
            }
            let on_mask = base.starts_with("mask.");
            let select = if on_mask { json!({"layer": id.0, "target": mask_target(menu)}) } else { json!({"layer": id.0}) };
            app.run("layer.select", select);
            let params = match (base, variant) {
                ("layer.paste" | "layer.pasteInstance", _) => json!({}),
                ("effect.paste", _) if menu == Menu::Content => json!({"layer": id.0, "target": "content"}),
                ("effect.paste", _) => json!({}),
                ("layer.instantiateAll", "copy") => json!({"layer": id.0, "copy": true}),
                _ => json!({"layer": id.0}),
            };
            app.run(base, params);
        }
    }
}

/// The stack target mask commands act on: the mask from its thumbnail, the content from the row.
fn mask_target(menu: Menu) -> &'static str {
    if menu == Menu::Mask { "mask" } else { "content" }
}

/// Sends the displayed channel's blend mode, opacity or both to every channel of `layer` (`which`: mode, opacity, both).
fn blend_all(app: &mut TextureCraftApp, layer: &Layer, which: &str) {
    let project = &app.session.doc.project;
    let content = project.content_layer(layer.id).unwrap_or(layer);
    let Some(shown) = content.blend(app.ui.layer_channel) else { return };
    let mut params = json!({"layer": layer.id.0, "channel": "all"});
    if which != "opacity" {
        params["mode"] = json!(format!("{:?}", shown.mode));
    }
    if which != "mode" {
        params["opacity"] = json!(shown.opacity);
    }
    app.run("layer.blend", params);
}

/// Runs the pick of an effect row's menu on `effect` of layer `owner`.
/// `at` is the owner, the effect id, whether it is a mask effect and the top index of its stack.
fn apply_to_effect(app: &mut TextureCraftApp, row: &LayerRowKey<LayerKey>, at: (LayerId, u64, bool, usize), pick: (&str, &str)) {
    let ((owner, effect, in_mask, top), (base, variant)) = (at, pick);
    if base == UI_RENAME_EFFECT {
        app.layers_view.rename = Some(row.clone());
        return;
    }
    // A move acts on the effect it names and leaves the selection; the clipboard and blending picks anchor on it
    if !matches!(base, "effect.moveUp" | "effect.moveDown" | "effect.move") {
        app.run("layer.select", json!({"layer": owner.0, "target": effect}));
    }
    let params = match (base, variant) {
        ("effect.move", "top") => json!({"effect": effect, "index": top}),
        ("effect.move", _) => json!({"effect": effect, "index": 0}),
        (blending, _) if blending.starts_with("effect.blending.") => {
            json!({"effect": effect, "channel": effect_channel(app, in_mask).map(Channel::id)})
        }
        _ => json!({"effect": effect}),
    };
    app.run(base, params);
}

/// Ask for a file and write `layer`'s evaluated mask there as a 16-bit grayscale PNG (one file per UV tile for a tiled
/// set).
#[cfg(not(target_arch = "wasm32"))]
fn export_mask_file(app: &mut TextureCraftApp, layer: &Layer) {
    use craft::host::PickRequest;

    use crate::file_dialogs::Bound;
    let lid = layer.id.0;
    let name = format!("{}_mask.png", texturecraft_engine::formats::export::sanitize_file_stem(&layer.name));
    app.ask_file(PickRequest::save("mask.export").filter(tr("PNG image"), &["png"]).file_name(name), Bound::Project, move |app, paths| {
        let Some(path) = paths.first() else { return };
        let Some(done) = app.run("mask.export", json!({"layer": lid, "path": path.display().to_string()})) else { return };
        let files = done.get("files").and_then(Value::as_array).map(|files| files.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "));
        app.toast(trf("Saved {path}", &[("path", &files.unwrap_or_default())]), false);
    });
}

/// Put the evaluated mask of layer `id` on the system clipboard as an 8-bit grayscale image (the whole texture set; a
/// UV-tiled set copies its tile atlas).
fn copy_mask(app: &mut TextureCraftApp, ctx: &Context, id: LayerId) {
    match app.session.mask_bitmaps(id, false) {
        Ok(bitmaps) => {
            let Some(bitmap) = bitmaps.first() else { return };
            ctx.copy_image(egui::ColorImage::from_gray([bitmap.width as usize, bitmap.height as usize], &bitmap.gray8()));
            app.toast(tr("Mask copied to the clipboard"), false);
        }
        Err(e) => app.toast(e.to_string(), true),
    }
}
