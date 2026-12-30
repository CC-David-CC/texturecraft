//! Properties of an anchor point: its name, typed in place, and the References band with what reads it (a click selects that)

use craft::behavior::IconId;
use craft::behavior::codec::{Codec, NotAValue};
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::Text;
use craft::ui::form::Field;
use craft::ui::list::ListRow;
use craft::ui::primitives::IconSpec;
use craft::ui::sections::Section;
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::json;
use texturecraft_engine::core::{EffectKind, LayerId, LayerKind, Project};

use crate::TextureCraftApp;
use crate::i18n::{n_, tr};
// PLAN: assumed `crate::layers_panel::menus::effect_icon(&EffectKind) -> IconId` (ly.A9, layers-w4)
use crate::layers_panel::menus::effect_icon;
use crate::reference::Reference;

/// An anchor point's name: trimmed text, never blank, so a blank draft is refused and the shown name stays
#[derive(Clone)]
struct AnchorName;

impl Codec for AnchorName {
    type Value = String;

    fn format(&self, value: &String) -> String {
        value.clone()
    }

    fn parse(&self, text: &str, _start: &String) -> Result<String, NotAValue> {
        let trimmed = text.trim();
        if trimmed.is_empty() { Err(NotAValue) } else { Ok(trimmed.to_owned()) }
    }
}

/// The properties of anchor point `anchor` named `name`; renaming goes through `effect.set`, a reference's click through `layer.select`
pub(crate) fn anchor_properties(app: &mut TextureCraftApp, ui: &mut Ui, anchor: LayerId, name: &str) {
    let references = references(&app.session.doc.project, anchor);

    // The field's id is keyed by the anchor, so a draft never carries over to another anchor
    Section::fixed(tr("Anchor point")).id_salt(("anchor_properties", anchor.0)).show(ui, |ui, _| {
        Field::new(tr("Anchor point name")).show(ui, |ui, _| {
            let out = TextField::with_codec(tr("Anchor point name"), Bind::given(name.to_owned()), AnchorName).id_salt(("anchor_name", anchor.0)).show(ui);
            // Enter or a blur ends the typing in one `Set`; a gesture that ran over passes ends in a `Commit`
            if let Some(after) = out.events.committed()
                && after != name
            {
                app.run("effect.set", json!({"effect": anchor.0, "name": after}));
            }
        });
    });

    // The count says when nothing reads it
    let count = references.len().to_string();
    Section::new(tr("References"))
        .id_salt(("anchor_references", anchor.0))
        .controls(move |ui, _| {
            Text::new(count.clone()).show(ui);
        })
        .show(ui, |ui, _| {
            // The rows are few and each is its own press target, so they are shown in turn
            for reference in &references {
                // The kind is drawn at the trailing end, so the name a screen reader reads ends with it too
                let kind = tr(reference.kind);
                let row = ListRow::new(reference.name.clone())
                    .accessible_name(format!("{} {kind}", reference.name))
                    .icon(IconSpec::svg(reference.icon.clone()))
                    .trailing(kind);
                if row.show(ui).response.clicked() {
                    let target = reference.effect.map_or_else(|| json!("content"), |effect| json!(effect.0));
                    app.run("layer.select", json!({"layer": reference.layer.0, "target": target}));
                }
            }
        });
}

/// What reads `anchor`, bottom to top
fn references(project: &Project, anchor: LayerId) -> Vec<Reference> {
    project
        .anchor_readers(anchor)
        .into_iter()
        .filter_map(|(layer_id, effect)| {
            let layer = project.layers.get(&layer_id)?;
            let mut name = layer.name.clone();
            let (kind, icon) = match effect {
                None if matches!(layer.kind, LayerKind::Fill(_)) => (n_("Fill"), IconId::new("paint_bucket")),
                None => return None,
                Some(effect_id) => {
                    let in_mask = layer.mask.iter().flat_map(|mask| &mask.effects).find(|effect| effect.id == effect_id);
                    let (found, in_content) = if let Some(mask_effect) = in_mask {
                        (mask_effect, false)
                    } else {
                        (layer.content_effects.iter().find(|effect| effect.id == effect_id)?, true)
                    };

                    if found.name != found.kind.name() {
                        name.push_str(" / ");
                        name.push_str(&found.name);
                    }

                    match &found.kind {
                        EffectKind::Fill { .. } | EffectKind::Material(_) if in_content => (n_("Fill"), IconId::new("paint_bucket")),
                        EffectKind::Fill { .. } => (n_("Mask fill"), IconId::new("paint_bucket")),
                        other => (other.name(), effect_icon(other)),
                    }
                }
            };
            Some(Reference { layer: layer_id, name, kind, icon, effect })
        })
        .collect()
}
