//! A notice under a generator's kind for each mesh map it reads that is not baked or out of date, with a Bake action

use craft::behavior::IconId;
use craft::theme::variant::Tone;
use craft::ui::contract::{Props as _, Show as _};
use craft::ui::notices::{Notice, NoticeAction, NoticeIcon};
use craft::ui::primitives::IconSpec;
use egui::Ui;
use serde_json::json;
use texturecraft_engine::bake::settings_patch;
use texturecraft_engine::core::{BakeChange, BakedMap, Generator};

use crate::TextureCraftApp;
use crate::i18n::{bake_change_reason, baked_map_label, tr, trf};

/// The notice for each mesh map `generator` reads from the active texture set that is not baked or out of date
pub(super) fn bake_notes(app: &mut TextureCraftApp, ui: &mut Ui, generator: &Generator) {
    let texture_set = app.session.ts();
    for map in generator.baked_maps_read() {
        if generator.inputs.contains_key(map) {
            continue;
        }

        let baked = app.session.baked(texture_set).is_some_and(|baked| baked.maps.contains_key(map));
        let changes = if baked { app.session.bake_changes(texture_set, *map) } else { Vec::new() };
        if baked && changes.is_empty() {
            continue;
        }

        if note(app, ui, (texture_set, *map), &changes) {
            bake_map(app, texture_set, *map);
        }
    }
}

/// The notice for `map` of `texture_set`: not baked when `changes` is empty, else out of date because of them; whether its Bake was taken
fn note(app: &TextureCraftApp, ui: &mut Ui, (texture_set, map): (usize, BakedMap), changes: &[BakeChange]) -> bool {
    let name = tr(baked_map_label(map));
    let (text, title) = match changes.is_empty() {
        true => (trf("{map} map not baked", &[("map", &name)]), tr("Not baked")),
        false => (trf("{map} map out of date", &[("map", &name)]), tr("Out of date")),
    };
    let checked = app.session.doc.project.texture_sets.get(texture_set).is_some_and(|set| set.bake.maps.is_enabled(map));

    // A bake already running leaves the action disabled, and says why
    let mut bake = NoticeAction::new(tr("Bake")).tooltip(tr("Bake this texture set's mesh maps in the background"));
    if app.bake.is_some() {
        bake = bake.disabled_reason(tr("A bake is already running"));
    }

    // One quiet line; the title and reasons are its tooltip and its description, so a screen reader reads them with the message
    let reasons = reasons(changes, checked);
    let mut tip = vec![title];
    tip.extend(reasons.iter().copied());
    // PLAN: assumed `Notice::tooltip(text)` (the common tooltip prop) (L-146 decision 8)
    let shown = Notice::new(Tone::Warn, text)
        .id_salt(("bake_note", map.id()))
        .icon(NoticeIcon::Custom(IconSpec::svg(IconId::new(if changes.is_empty() { "warning" } else { "clock" }))))
        .tooltip(tip.join("\n"))
        .description(reasons.join(" "))
        .action(bake)
        .show(ui);
    shown.action == Some(0)
}

/// Why the notice shows: what changed since the bake, or what a missing map does to the generator
fn reasons(changes: &[BakeChange], checked: bool) -> Vec<&'static str> {
    if changes.is_empty() {
        let mut reasons = vec![tr("The generator reads a flat value until this map is baked.")];
        if !checked {
            reasons.push(tr("Bake turns this map on in the bake settings first."));
        }
        return reasons;
    }

    changes.iter().map(|change| tr(bake_change_reason(*change))).collect()
}

/// Bake `texture_set` in the background, turning `map` on in its bake settings first when it is off
fn bake_map(app: &mut TextureCraftApp, texture_set: usize, map: BakedMap) {
    let Some(before) = app.session.doc.project.texture_sets.get(texture_set).map(|set| set.bake.clone()) else { return };

    if !before.maps.is_enabled(map) {
        let mut after = before.clone();
        after.maps.set_enabled(map, true);
        app.run("bake.settings", json!({ "ts": texture_set, "patch": settings_patch(&before, &after) }));
    }

    app.start_bake(vec![texture_set]);
}
