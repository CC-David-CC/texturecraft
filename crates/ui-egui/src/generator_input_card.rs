//! A generator's image input as a slot card: what it reads, a picker to replace it with a value, an anchor point or an image, and the way back

use std::hash::{DefaultHasher, Hash, Hasher};

use craft::behavior::IconId;
use craft::ui::buttons::IconButton;
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft::ui::form::SliderField;
use craft::ui::patterns::presets::PickerField;
use craft::ui::primitives::FacePaint;
use craft::ui::sections::DropAction;
use egui::{Color32, Ui};
use serde_json::json;
use texturecraft_engine::core::{LayerId, Source};

use crate::TextureCraftApp;
use crate::dock::{anchor_label, project_effect_anchors_below};
use crate::edit_merge::merged;
use crate::fill_material_panel::{replaces_source, source_choice, source_tabs};
use crate::generator_input_slot::GeneratorInputSlot;
use crate::i18n::{baked_map_label, tr, trf};
use crate::resource_picker;
use crate::shelf::{Asset, ShelfDrag};
use crate::shelf_drop::{AssetZone, slot_takes};
use crate::source_choice::{SourceChoice, representative_tile};
use crate::texture_set_settings::mesh_map_color;

/// The slot card of input `slot` of generator effect `id` on `layer`, holding `source`
pub(crate) fn input_card(app: &mut TextureCraftApp, ui: &mut Ui, (layer, id): (LayerId, u64), slot: GeneratorInputSlot, source: Option<&Source>) {
    let input = slot.id();
    let image_name = match source {
        Some(Source::Image { name, .. }) => Some(name),
        Some(Source::ImageTiles { tiles, .. }) => representative_tile(tiles, |name| app.session.images.contains_key(name)),
        _ => None,
    };
    let line = match (source, slot) {
        (None, GeneratorInputSlot::Map(map)) => trf("Mesh map: {map}", &[("map", &tr(baked_map_label(map)))]),
        (None, _) => tr("Empty").to_string(),
        (Some(Source::Uniform(_)), _) => tr("Uniform value").to_string(),
        (Some(Source::Image { .. } | Source::ImageTiles { .. }), _) => trf("Image: {name}", &[("name", &image_name.map_or("", String::as_str))]),
        (Some(Source::Anchor { anchor, channel, .. }), _) => anchor_label(app, *anchor, *channel),
        (Some(Source::Procedural { .. }), _) => tr("Procedural").to_string(),
    };

    // A mesh map input reading its baked map shows the map's data colour; an unbaked one keeps the empty well
    let face = match (source, slot) {
        (None, GeneratorInputSlot::Map(map)) if app.session.doc.baked.get(&app.session.ts()).is_some_and(|baked| baked.maps.contains_key(&map)) => {
            let channel = mesh_map_color(map);
            let mut key = DefaultHasher::new();
            ("mesh map face", map.id()).hash(&mut key);
            Some(FacePaint::new(key.finish(), move |cx, rect| {
                let color = cx.with_draw(|draw| draw.data_channel(channel));
                cx.painter.rect_filled(rect, 0.0, color);
            }))
        }
        _ => None,
    };

    // The Uniform tile shows the gray the slot holds, or the one a pick of it starts at
    let gray = match source {
        Some(Source::Uniform(value)) => value[0],
        _ => slot.neutral(),
    };
    let uniform = Color32::from_gray((gray.clamp(0.0, 1.0) * 255.0).round() as u8);
    let anchors = if slot.takes_anchor() { project_effect_anchors_below(&app.session.doc.project, layer, LayerId(id)) } else { Vec::new() };
    let mut tabs = source_tabs(&app.session, &anchors, uniform, false);

    // A generator's inputs read images, values and anchor points, never a procedural
    for tab in &mut tabs {
        for group in &mut tab.groups {
            group.items.retain(|item| !matches!(item.id, SourceChoice::Procedural(_)));
        }
        tab.groups.retain(|group| !group.items.is_empty());
    }
    tabs.retain(|tab| !tab.groups.is_empty());

    // A mesh map input goes back to its map with its reset part; an image slot empties with its clear part while it holds something
    let map_slot = matches!(slot, GeneratorInputSlot::Map(_));
    let current = source.map(|source| source_choice(&app.session, source));
    let mut shown = current.clone();
    let thumbs = &app.thumbs;
    let card = DropAction::<ShelfDrag>::new(slot_takes(AssetZone::ImageSlot)).show(ui, |ui, _| {
        resource_picker::show(ui, slot.title(), Bind::bound(&mut shown), &tabs, thumbs, |picker| {
            // A slot holding nothing names what it reads ("Empty", its mesh map) where a held source shows its name
            let picker = match source {
                Some(_) => picker.field(PickerField::Card).detail(line.clone()).reveal_current(current != Some(SourceChoice::Uniform)),
                None => picker.field(PickerField::Card).placeholder(line.clone()).reveal_current(current != Some(SourceChoice::Uniform)),
            };
            let picker = match (map_slot, source.is_some()) {
                (true, changed) => picker.reset_part(changed),
                (false, true) => picker.clear_part(tr("Clear")),
                (false, false) => picker,
            };
            match &face {
                Some(face) => picker.value_face(face.clone()),
                None => picker,
            }
        })
    });

    if let Some(ShelfDrag { asset: Asset::Texture(name), .. }) = card.output.dropped.as_ref() {
        app.run("effect.set", json!({"effect": id, "input": input, "inputImage": name}));
    }
    let Some(picker) = card.inner else { return };
    if picker.cleared || picker.reset {
        app.run("effect.set", json!({"effect": id, "input": input, "inputBaked": true}));
    }
    match picker.picked.filter(|choice| match (source, &current) {
        (Some(source), Some(current)) => replaces_source(source, current, choice),
        _ => current.is_none(),
    }) {
        Some(SourceChoice::Uniform) => {
            app.run("effect.set", json!({"effect": id, "input": input, "inputValue": slot.neutral()}));
        }
        Some(SourceChoice::Image(name)) => {
            app.run("effect.set", json!({"effect": id, "input": input, "inputImage": name}));
        }
        Some(SourceChoice::Anchor(anchor)) => {
            app.run("effect.set", json!({"effect": id, "input": input, "inputAnchor": anchor.0}));
        }
        Some(SourceChoice::Import) => {
            let ctx = ui.ctx().clone();
            crate::menus::invoke(app, &ctx, "resource.import");
        }
        Some(SourceChoice::Procedural(_) | SourceChoice::Alpha(_)) | None => {}
    }

    if let Some(Source::Uniform(value)) = source {
        let current = value[0];
        let mut value = f64::from(current);
        let edit = SliderField::new(tr("Value"), Bind::bound(&mut value), 0.0..=1.0).show(ui);
        // PLAN: assumed catalog icon id "invert"
        if IconButton::new(IconId::new("invert")).label(tr("Invert")).show(ui).clicks > 0 {
            app.run("effect.set", json!({"effect": id, "input": input, "inputValue": 1.0 - current}));
        }
        let events: Vec<_> = edit.edit.events.iter().cloned().collect();
        for (value, merge) in merged(ui.ctx(), &events) {
            app.run("effect.set", json!({"effect": id, "input": input, "inputValue": value as f32, "merge": merge}));
        }
    }
}
