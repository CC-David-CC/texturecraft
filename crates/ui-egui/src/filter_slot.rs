//! The filter card of a filter effect: the library's filters in a picker that swaps the effect's filter

use craft::behavior::IconId;
use craft::ui::contract::Bind;
use craft::ui::patterns::presets::{PickerField, PresetPickerOutput};
use egui::Ui;
use texturecraft_engine::core::{Filter, LayerId};
use texturecraft_engine::filter_lib::{definition, filter_effects};

use crate::TextureCraftApp;
use crate::i18n::tr;
use crate::picker_group::PickerGroup;
use crate::picker_tab::PickerTab;
use crate::resource_picker;
use crate::resource_picker_item::ResourcePickerItem;
use crate::tile_picture::TilePicture;

/// The filter card of filter effect `effect` (holding `filter`; its ⟲ live while `changed`): a card whose picker lists the library's filters, mask filters only on a mask. The host runs what the output reports (`picked`, `cleared`, `reset`)
pub(crate) fn picker(app: &mut TextureCraftApp, ui: &mut Ui, effect: u64, filter: &Filter, changed: bool) -> PresetPickerOutput<&'static str> {
    let on_mask = is_on_mask(app, effect);
    let current = definition(filter).map(|def| def.id);
    let empty = *filter == Filter::Empty;
    let mut items: Vec<ResourcePickerItem<&'static str>> = filter_effects()
        .iter()
        .filter(|def| def.mask || !on_mask)
        .map(|def| ResourcePickerItem { id: def.id, label: tr(def.label).to_owned(), caption: None, picture: TilePicture::Filter(def.id) })
        .collect();

    // One kind of resource: one grid in name order, no group captions
    items.sort_by_cached_key(|item| item.label.to_lowercase());
    let tabs = [PickerTab { icon: IconId::new("funnel"), name: tr("Filters"), groups: vec![PickerGroup { header: None, items }] }];

    // The card names what no tile shows: an empty filter, and a saved filter outside the catalog
    let (shown_name, detail) = match current {
        _ if empty => (Some(tr("Filter")), tr("None")),
        Some(_) => (None, tr("Filter")),
        None => (Some(tr(filter.label())), tr("Filter")),
    };

    // The one open state is `app.ui.filter_picker`: Add filter sets it for the effect it adds, and it holds while Properties is closed
    let open = app.ui.filter_picker == Some(effect);
    // The card is named after its filter, so it shares no name with the Filter section above it
    let card_name = if empty { tr("Filter effect") } else { tr(filter.label()) };
    let output = resource_picker::show(ui, card_name, Bind::given(current), &tabs, &app.thumbs, move |picker| {
        let picker = picker.field(PickerField::Card).opened(Bind::given(open)).detail(detail).reset_part(changed);
        let picker = match shown_name {
            Some(name) => picker.display_name(name),
            None => picker,
        };
        if empty { picker } else { picker.clear_part(tr("Clear")) }
    });
    if output.open {
        app.ui.filter_picker = Some(effect);
    } else if open {
        app.ui.filter_picker = None;
    }
    output
}

/// Whether filter effect `effect` sits in a mask rather than the layer content
pub(crate) fn is_on_mask(app: &TextureCraftApp, effect: u64) -> bool {
    let project = &app.session.doc.project;
    let owner = project.effect(LayerId(effect)).and_then(|(owner, _)| project.layers.get(&owner));
    owner.and_then(|layer| layer.mask.as_ref()).is_some_and(|mask| mask.effects.iter().any(|masked| masked.id.0 == effect))
}
