//! Properties of a color selection effect: its ID Mask slot with the output value, hardness, tolerance, background, and the ID colors it selects

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher as _};

use craft::behavior::{EditEvents, IconId};
use craft::color_ui::ui::TrackRamp;
use craft::theme::Srgba;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::Text;
use craft::ui::form::{Field, SliderField, SliderFieldLayout};
use craft::ui::list::{ListRow, RowEvent, ThumbSize, TrailingFace, TrailingPart};
use craft::ui::pickers::Select;
use craft::ui::primitives::{FacePaint, IconSpec};
use craft::ui::sections::Section;
use craft::ui::value_drag::TrackFace;
use egui::{Color32, Ui};
use serde_json::json;
use texturecraft_engine::Session;
use texturecraft_engine::core::{ColorSelection, LayerId, SelectionBackground};

use crate::TextureCraftApp;
use crate::edit_merge::merged;
use crate::i18n::{tr, trf};
use crate::id_color_pick::IdColorPick;
use crate::picker_group::PickerGroup;
use crate::picker_tab::PickerTab;
use crate::resource_picker;
use crate::resource_picker_item::ResourcePickerItem;
use crate::shelf::{Asset, ShelfDrag};
use crate::shelf_drop::{AssetZone, slot_takes};
use crate::thumbs::AppThumbKey;

/// The part number of a color row's remove button
const REMOVE_PART: u16 = 0;

/// What a color row asked for in one pass
enum RowAction {
    Repick,
    Remove,
}

/// The ID Mask slot, the output value, hardness, tolerance and background, then the Colors section: Pick color and one row per ID color. Every edit goes through `effect.set` or `effect.colorSelection.pick`
pub(crate) fn color_selection_properties(app: &mut TextureCraftApp, ui: &mut Ui, effect: LayerId, selection: &ColorSelection) {
    let id = effect.0;
    let picking = app.picking_id_color.filter(|pick| pick.effect == effect);
    let mut has_id_map = false;

    Section::fixed(tr("Color selection")).id_salt(("color_selection_properties", id)).show(ui, |ui, _| {
        has_id_map = id_mask_slot(app, ui, effect, selection);

        // A pick waiting on a map that is gone (its image cleared, no baked ID map) ends, as its disabled Pick color shows
        if !has_id_map && picking.is_some() {
            IdColorPick::end(app);
        }

        // The track runs through the grays the output value writes; they are the mask's data, not theme colours
        let ramp = TrackRamp::new(vec![Srgba::rgb(0.0, 0.0, 0.0), Srgba::rgb(1.0, 1.0, 1.0)], false);
        let mut inverted = false;
        let mut output_edits = Vec::new();
        Field::new(tr("Output value"))
            .trailing(|ui, _| {
                // PLAN: assumed catalog icon id "invert"
                if IconButton::new(IconId::new("invert")).label(tr("Invert")).show(ui).clicks > 0 {
                    inverted = true;
                }
            })
            .show(ui, |ui, _| {
                // The enclosing field paints the label; the inline slider and its number field carry it as their name
                let out = SliderField::new(tr("Output value"), Bind::given(f64::from(selection.output)), 0.0..=1.0)
                    .layout(SliderFieldLayout::Inline)
                    .step(0.01)
                    .track_face(TrackFace::new(ramp.clone()))
                    .show(ui);
                output_edits = merged_edits(ui.ctx(), &out.edit.events);
            });
        for (output, merge) in output_edits {
            app.run("effect.set", json!({"effect": id, "output": output, "merge": merge}));
        }
        if inverted {
            app.run("effect.set", json!({"effect": id, "output": 1.0 - selection.output}));
        }

        slider(app, ui, id, "hardness", tr("Hardness"), selection.hardness);
        slider(app, ui, id, "tolerance", tr("Tolerance"), selection.tolerance);

        let entries: Vec<Entry<SelectionBackground>> = SelectionBackground::ALL
            .iter()
            .map(|background| {
                // A transparent background has alpha 0 so the framework's checker shows
                let swatch = background.value().map_or(Srgba::new(0.0, 0.0, 0.0, 0.0), |gray| Srgba::new(gray, gray, gray, 1.0));
                Entry::new(*background, tr(background.label())).swatch(swatch)
            })
            .collect();
        let out = Select::new(tr("Background Color"), Bind::given(selection.background), &entries).show(ui);
        for (picked, _) in merged_edits(ui.ctx(), &out.events) {
            app.run("effect.set", json!({"effect": id, "background": picked.id()}));
        }
    });

    let count = selection.colors.len().to_string();
    Section::new(tr("Colors"))
        .id_salt(("color_selection_colors", id))
        .controls(move |ui, _| {
            Text::new(count.clone()).show(ui);
        })
        .show(ui, |ui, _| {
            let adding = picking.is_some_and(|pick| pick.index.is_none());
            if Button::new(tr("Pick color")).enabled(has_id_map).selected(adding).show(ui).clicks > 0 {
                toggle_pick(app, effect, None, adding);
            }
            for (index, color) in selection.colors.iter().enumerate() {
                let repicking = picking.is_some_and(|pick| pick.index == Some(index));
                match color_row(ui, *color, repicking) {
                    Some(RowAction::Repick) if has_id_map => toggle_pick(app, effect, Some(index), repicking),
                    Some(RowAction::Remove) => {
                        // Removing a row changes the indices of pending replacements
                        IdColorPick::end(app);
                        let remaining: Vec<[f32; 3]> = selection.colors.iter().enumerate().filter(|(kept, _)| *kept != index).map(|(_, kept)| *kept).collect();
                        app.run("effect.set", json!({"effect": id, "colors": remaining}));
                    }
                    Some(RowAction::Repick) | None => {}
                }
            }
        });
}

/// A 0..=1 slider that sends `key` to `effect.set`
fn slider(app: &mut TextureCraftApp, ui: &mut Ui, id: u64, key: &str, label: &str, value: f32) {
    let out = SliderField::new(label.to_owned(), Bind::given(f64::from(value)), 0.0..=1.0).step(0.01).show(ui);
    for (value, merge) in merged_edits(ui.ctx(), &out.edit.events) {
        app.run("effect.set", json!({"effect": id, (key): value, "merge": merge}));
    }
}

/// The values of a pass's edit events with their command `merge` flags
pub(crate) fn merged_edits<T: craft::behavior::Value>(ctx: &egui::Context, events: &EditEvents<T>) -> Vec<(T, bool)> {
    merged(ctx, events.iter().as_slice())
}

/// One ID color's row: its well (a press repicks it), its values and its remove part
fn color_row(ui: &mut Ui, color: [f32; 3], repicking: bool) -> Option<RowAction> {
    let [red, green, blue] = display_bytes(color);
    let name = format!("{} R {red} G {green} B {blue}", tr("Pick color"));
    let remove = trf("Remove R {r} G {g} B {b}", &[("r", &red.to_string()), ("g", &green.to_string()), ("b", &blue.to_string())]);
    let out = ListRow::new(name)
        .selected(repicking)
        // The well is the ID colour as stored: data, which no theme token names
        .thumb(ThumbSize::Small, move |cx, rect| {
            cx.painter.rect_filled(rect, 0.0, Color32::from_rgb(red, green, blue));
        })
        .trailing(format!("{red} {green} {blue}"))
        .trailing_part(TrailingPart::new(REMOVE_PART), TrailingFace::Icon(IconSpec::svg(IconId::new("close"))), remove)
        .show(ui);
    match out.event {
        Some(RowEvent::ThumbClicked { .. }) => Some(RowAction::Repick),
        Some(RowEvent::Trailing { part, .. }) if part == TrailingPart::new(REMOVE_PART) => Some(RowAction::Remove),
        _ => None,
    }
}

/// The ID Mask slot: a Card picker over the project's textures, its clear part and an image dropped on it; whether an ID map is there to pick colors from
fn id_mask_slot(app: &mut TextureCraftApp, ui: &mut Ui, effect: LayerId, selection: &ColorSelection) -> bool {
    use craft::ui::sections::DropAction;

    let id = effect.0;
    let ctx = ui.ctx().clone();
    let set_index = app.session.doc.project.locate(effect_owner(app, effect)).map_or(app.session.ts(), |(set_index, _, _)| set_index);
    // With no image chosen the selection reads the set's baked ID mesh map, when the set has one
    let id_mesh_map = match &selection.id_map {
        None => app.session.baked(set_index).and_then(|baked| AppThumbKey::id_map(set_index, baked)),
        Some(_) => None,
    };
    let (line, has_id_map) = match (&selection.id_map, &id_mesh_map) {
        (Some(name), _) => (format!("{name} · {}", tr("texture")), app.session.images.contains_key(name)),
        (None, Some(_)) => (format!("{} · {}", tr("ID"), tr("mesh map")), true),
        (None, None) => (tr("None").to_owned(), false),
    };

    // The picker's ids are `Some(name)` for an image and `None` for Import..., so no image chosen is no current item
    let current = selection.id_map.clone().map(Some);
    let tabs = texture_tabs(&app.session);
    let clearable = selection.id_map.is_some();
    // With no image chosen the card shows the baked ID mesh map's picture, since the bound value `None` names no listed item
    // PLAN: assumed `Thumbs: Clone` (a cheap `Arc` handle, ruling #33) so the face painter can own it
    let face = id_mesh_map.map(|key| {
        let thumbs = app.thumbs.clone();
        let mut hash = DefaultHasher::new();
        ("id mask face", set_index).hash(&mut hash);
        FacePaint::new(hash.finish(), move |cx, rect| {
            thumbs.paint(cx, rect, &key);
        })
    });
    let shown = DropAction::<ShelfDrag>::new(slot_takes(AssetZone::ImageSlot)).show(ui, |ui, _| {
        resource_picker::show(ui, tr("ID Mask"), Bind::given(current.clone()), &tabs, &app.thumbs, |picker| {
            // With no image chosen the card names what the selection reads (the ID mesh map, or none) in its name's place
            let picker = picker.field(craft::ui::patterns::presets::PickerField::Card);
            let picker = if clearable { picker.detail(line.clone()) } else { picker.placeholder(line.clone()) };
            let picker = if clearable { picker.clear_part(tr("Clear")) } else { picker };
            match face.clone() {
                Some(face) => picker.value_face(face),
                None => picker,
            }
        })
    });
    let Some(out) = shown.inner else { return has_id_map };
    match out.picked {
        Some(None) => crate::menus::invoke(app, &ctx, "resource.import"),
        Some(Some(name)) if selection.id_map.as_ref() != Some(&name) => {
            app.run("effect.set", json!({"effect": id, "idMap": name}));
        }
        Some(Some(_)) | None => {}
    }
    if out.cleared {
        app.run("effect.set", json!({"effect": id, "idMap": null}));
    }
    if let Some(ShelfDrag { asset: Asset::Texture(name), .. }) = shown.output.dropped {
        app.run("effect.set", json!({"effect": id, "idMap": name}));
    }
    has_id_map
}

/// The layer whose mask holds `effect`
fn effect_owner(app: &TextureCraftApp, effect: LayerId) -> LayerId {
    app.session.doc.project.effect(effect).map_or(effect, |(owner, _)| owner)
}

fn toggle_pick(app: &mut TextureCraftApp, effect: LayerId, index: Option<usize>, running: bool) {
    if running {
        IdColorPick::end(app);
    } else {
        IdColorPick::start(app, effect, index);
    }
}

/// An ID color as the ID map view draws it: the stored value, unconverted, in 0–255
fn display_bytes(color: [f32; 3]) -> [u8; 3] {
    color.map(|value| (value.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// The ID Mask picker: the project's textures, Import... first; the id is the texture's name, none for Import...
fn texture_tabs(session: &Session) -> Vec<PickerTab<Option<String>>> {
    let textures = ResourcePickerItem::textures(session, None, |name| Some(name.to_owned()));
    // PLAN: `PickerTab::icon` takes a catalog `IconId` once assets-w8 lands (as.A19)
    vec![PickerTab { icon: IconId::new("layout_grid"), name: tr("Resources"), groups: vec![PickerGroup { header: Some(tr("Textures")), items: textures }] }]
}
