//! The Filter effect's properties: a Filter section holding the channel pills (content only), the filter card and the filter's rows, an Attributes section, then the cards of the filter's image inputs

use craft::ui::contract::{Show as _, ShowContainer as _};
use craft::ui::display::Text;
use craft::ui::form::Field;
use craft::ui::runtime::env::Label;
use craft::ui::sections::Section;
use craft::ui::text::SelectableText;
use egui::Ui;
use serde_json::{Value, json};
use texturecraft_engine::core::{Channel, EffectKind, Filter, ImageInput, LayerId};
use texturecraft_engine::filter_lib::{FilterDef, build, definition};

use crate::TextureCraftApp;
use crate::channel_pills::{PillPick, channel_pills, pill_name};
use crate::filter_rows::{self, FilterEdit};
use crate::i18n::tr;

/// Where TextureCraft's filters come from: the repository, without its scheme
const AUTHOR_URL: &str = "github.com/storytold/texturecraft";

/// The properties of filter effect `effect` (`filter`), with its channel pills when it sits on the layer content
pub(crate) fn filter_properties(app: &mut TextureCraftApp, ui: &mut Ui, effect: LayerId, filter: &Filter) {
    let on_mask = crate::filter_slot::is_on_mask(app, effect.0);
    let def = definition(filter);
    let defaults = def.and_then(defaults_of);
    let changed = defaults.as_ref().is_some_and(|defaults| defaults != filter);
    let empty = *filter == Filter::Empty;
    Section::new(tr("Filter")).show(ui, |ui, _| {
        if !on_mask {
            pills(app, ui, effect);
        }
        card(app, ui, effect, filter, changed);
        if !empty {
            filter_rows::rows(ui, &mut FilterEdit { app: &mut *app, effect: effect.0 }, filter);
            filter_rows::card(ui, tr("Attributes"), false, |ui| attributes(app, ui, def));
        }
    });
    if empty {
        return;
    }

    // Inputs every mode reads: their own cards after the filter's
    let mut edit = FilterEdit { app, effect: effect.0 };
    for input in ImageInput::of(filter).into_iter().filter(|input| !input.by_mode) {
        edit.input_slot(ui, input, false);
    }
    if let Filter::GradientDynamic { color, .. } = filter {
        filter_rows::gradient::source(ui, &mut edit, *color);
    }
}

/// The filter card of effect `effect`: runs the pick, the clear and the restore of defaults it reports
fn card(app: &mut TextureCraftApp, ui: &mut Ui, effect: LayerId, filter: &Filter, changed: bool) {
    let output = crate::filter_slot::picker(app, ui, effect.0, filter, changed);
    if output.cleared {
        app.run("effect.set", json!({"effect": effect.0, "filter": texturecraft_engine::mask_cmds::EMPTY_FILTER}));
    }
    if output.reset {
        app.run("effect.filter.restoreDefaults", json!({"effect": effect.0}));
    }
    let current = definition(filter).map(|def| def.id);
    if let Some(id) = output.picked.filter(|id| Some(*id) != current) {
        app.run("effect.set", json!({"effect": effect.0, "filter": id}));
    }
}

/// One pill per texture set channel, lit where filter effect `effect` works; Alt+click keeps only the clicked one
fn pills(app: &mut TextureCraftApp, ui: &mut Ui, effect: LayerId) {
    let off: Vec<Channel> = app.session.doc.project.effect(effect).map(|(_, found)| found.off_channels.iter().copied().collect()).unwrap_or_default();
    let channels = app.session.doc.project.texture_set(app.session.ts()).map(|texture_set| texture_set.channel_list()).unwrap_or_default();
    let names: Vec<Label> = channels.iter().map(|channel| Label::from(tr(pill_name(*channel)))).collect();
    let on: Vec<bool> = channels.iter().map(|channel| !off.contains(channel)).collect();
    let Some(PillPick { index, solo }) = channel_pills(ui, tr("Channels"), &names, &on, None, None) else { return };
    let Some(clicked) = channels.get(index) else { return };

    let switched: serde_json::Map<String, Value> = if solo {
        channels.iter().map(|channel| (channel.id().to_string(), json!(channel == clicked))).collect()
    } else {
        std::iter::once((clicked.id().to_string(), json!(!on.get(index).copied().unwrap_or(true)))).collect()
    };
    app.run("effect.set", json!({"effect": effect.0, "channels": switched}));
}

/// The filter's read-only Attributes (library entry `def`): what it does, who made it, the words it is found by and the size it works at
fn attributes(app: &TextureCraftApp, ui: &mut Ui, def: Option<&FilterDef>) {
    let about = def.and_then(|def| def.about());
    if let Some(about) = about {
        let description = tr(about.description);
        Field::new(tr("Description")).show(ui, |ui, _| {
            SelectableText::new(tr("Description"), description).multiline().show(ui);
        });
    }
    attribute(ui, tr("Category"), tr("Filter").to_owned());
    attribute(ui, tr("Author"), "TextureCraft".to_owned());
    attribute(ui, tr("Author URL"), AUTHOR_URL.to_owned());
    if let Some(about) = about {
        attribute(ui, tr("Tags"), about.tags.iter().map(|tag| tr(tag)).collect::<Vec<_>>().join(", "));
    }
    if let Ok(texture_set) = app.session.doc.project.texture_set(app.session.ts()) {
        attribute(ui, tr("Size"), format!("{} × {}", texture_set.resolution, texture_set.height()));
    }
}

/// A read-only row named `label` showing `text`, which it also reports as its value
fn attribute(ui: &mut Ui, label: &'static str, text: String) {
    Field::new(label).value(text.clone()).show(ui, |ui, _| {
        Text::new(text.clone()).show(ui);
    });
}

/// The library defaults of filter `def`
fn defaults_of(def: &FilterDef) -> Option<Filter> {
    match build(def.id, &Value::Null) {
        Ok(EffectKind::Filter(defaults)) => Some(defaults),
        _ => None,
    }
}
