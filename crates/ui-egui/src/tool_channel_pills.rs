//! The tool material's channel pills: one pill per channel of the texture set, on while the tool paints it

use egui::Ui;
use serde_json::json;
use texturecraft_engine::core::Channel;

use craft::ui::runtime::env::Label;

use crate::TextureCraftApp;
use crate::channel_pills::{PillCaption, channel_pills, pill_name};
use crate::i18n::tr;

/// What a click and an Alt+click on a tool channel pill do, shown as each pill's hover text.
pub(crate) const SOLO_HINT: &str = "Click: turn this channel on or off. Alt+click: this channel only";

/// The pills over the texture set's channels, named `label` for assistive technology and drawn full width without a
/// visible label; a host that wants one passes `caption`. A pick turns its channel on or off for the tool's material,
/// and an Alt pick paints that channel only. Returns the channels the tool paints, in the texture set's channel order,
/// as they stand after this pass's pick.
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut Ui, label: impl Into<Label>, caption: Option<PillCaption>) -> Vec<Channel> {
    let channels = app.session.doc.project.texture_set(app.session.ts()).map(|set| set.channel_list()).unwrap_or_default();
    let names: Vec<Label> = channels.iter().map(|&channel| Label::from(tr(pill_name(channel)))).collect();
    let on: Vec<bool> = channels.iter().map(|channel| app.session.tool.enabled.contains(channel)).collect();

    if let Some(pick) = channel_pills(ui, label, &names, &on, caption, Some(Label::from(tr(SOLO_HINT))))
        && let (Some(channel), Some(&was_on)) = (channels.get(pick.index), on.get(pick.index))
    {
        app.run("tool.material", json!({"channel": channel.id(), "enabled": pick.solo || !was_on, "solo": pick.solo}));
    }

    channels.into_iter().filter(|channel| app.session.tool.enabled.contains(channel)).collect()
}
