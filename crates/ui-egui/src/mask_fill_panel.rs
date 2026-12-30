//! A mask fill effect's Properties: the Fill and Symmetry sections a fill layer has, then its Grayscale section with its one source slot (its blending is on its row)

use craft::ui::contract::{Props as _, ShowContainer as _};
use craft::ui::sections::{JumpTabs, Section};
use egui::Ui;
use serde_json::json;
use texturecraft_engine::core::{Fill, LayerId};

use crate::TextureCraftApp;
use crate::fill_material_panel::source_card;
use crate::i18n::tr;
use crate::source_slot::SourceSlot;

/// Every section of mask fill effect `effect_id` in layer `layer_id`'s mask; nothing when the effect is no mask fill. `jumped` is the section a jump tab revealed this pass
pub(crate) fn mask_fill_properties(app: &mut TextureCraftApp, ui: &mut Ui, layer_id: LayerId, effect_id: LayerId, jumped: Option<&'static str>) {
    let Some((source, projection, sampling)) = crate::properties_panel::mask_fill_of(&app.session.doc.project, effect_id)
        .map(|(source, projection, sampling)| (source.clone(), projection.clone(), sampling))
    else {
        return;
    };

    let base = json!({"effect": effect_id.0});
    let placement = Fill { projection, sampling, ..Fill::default() };
    // PLAN: assumed `placement_sections(app, ui, fill, base, reader, jumped: Option<&'static str>)` (decision 13; properties-w5 keys its sections "fill" and "symmetry")
    crate::fill_panel::placement_sections(app, ui, &placement, &base, layer_id, jumped);

    // The title is the key of the page's Grayscale tab
    let key = tr("Grayscale");
    JumpTabs::section(ui, &key, jumped.as_ref(), None, |ui| {
        Section::fixed(key).id_salt(("mask_fill_grayscale", effect_id.0)).show(ui, |ui, _| {
            source_card(app, ui, &source, &base, SourceSlot::Grayscale, layer_id, false);
        });
    });
}
