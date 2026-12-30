//! The generator picker a generator's slot card opens: picking a kind swaps the generator to it

use craft::behavior::IconId;
use serde_json::json;
use texturecraft_engine::core::GeneratorKind;

use crate::TextureCraftApp;
use crate::i18n::tr;
use crate::picker_group::PickerGroup;
use crate::picker_tab::PickerTab;
use crate::resource_picker_item::ResourcePickerItem;
use crate::tile_picture::TilePicture;

/// The generator picker's one tab: every kind the picker offers, in name order, keyed by the kind's id
/// The picker's key needs `MemoProps` (as.A15), which neither the engine (below the UI) nor this crate (orphan rule) can give `GeneratorKind`; the kind's id is the key, as filter ids are
pub(crate) fn tabs() -> Vec<PickerTab<&'static str>> {
    let mut items: Vec<ResourcePickerItem<&'static str>> = GeneratorKind::ALL
        .into_iter()
        .filter(|kind| kind.in_picker())
        .map(|kind| ResourcePickerItem { id: kind.id(), label: tr(kind.label()).to_owned(), caption: None, picture: TilePicture::Generator(kind) })
        .collect();

    // One kind of resource: one grid in name order, no group captions
    items.sort_by_cached_key(|item| item.label.to_lowercase());
    vec![PickerTab { icon: IconId::new("sparkles"), name: tr("Generators"), groups: vec![PickerGroup { header: None, items }] }]
}

/// Swaps generator effect `effect` (a `current` generator) to the kind `picked` names, when it is another kind
pub(crate) fn pick_kind(app: &mut TextureCraftApp, effect: u64, current: GeneratorKind, picked: &str) {
    if picked != current.id() {
        app.run("effect.set", json!({"effect": effect, "generator": picked}));
    }
}
