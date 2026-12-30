//! The Log panel: the session's messages under a General and an Assets tab, one per channel

use std::collections::HashSet;

use craft::behavior::{DisplayOrder, ItemSource, SelectionChange};
use craft::keymap::CommandRef;
use craft::ui::buttons::IconButton;
use craft::ui::contract::{Bind, CollectionEvent, Props as _, Show as _, ShowCollection as _, ShowContainer as _, TooltipSpec, WordSetCx as _};
use craft::ui::display::Divider;
use craft::ui::list::{EventLevel, EventList, EventListLayout, EventLog, EventLogState, EventWords, ListRow, LogEvent};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::tabs::{Tab, TabKind, TabStrip};
use egui::Ui;
use texturecraft_engine::log::{LogEntry, LogLevel};

use crate::TextureCraftApp;
use crate::i18n::{tr, trf};
use crate::project_form::NOT_AVAILABLE;

mod log_channel;

pub use log_channel::LogChannel;

/// The tab strip's items: one tab per channel, keyed by the channel's name
struct Channels;

impl DisplayOrder<&'static str> for Channels {
    fn len(&self) -> usize {
        LogChannel::ALL.len()
    }

    fn key(&self, at: usize) -> &'static str {
        LogChannel::ALL[at].name()
    }
}

impl ItemSource<&'static str> for Channels {}

/// The channel a log entry belongs to: entries about assets go to the Assets tab
pub fn channel_of(entry: &LogEntry) -> LogChannel {
    if entry.is_asset() { LogChannel::Assets } else { LogChannel::General }
}

/// The list's level of a log level
fn level_of(level: LogLevel) -> EventLevel {
    match level {
        LogLevel::Info => EventLevel::Info,
        LogLevel::Warning => EventLevel::Warning,
        LogLevel::Error => EventLevel::Error,
    }
}

/// The events of one channel, oldest first, keyed by the log's occurrence ids so a selection survives new lines and removals
fn events_of(app: &TextureCraftApp, channel: LogChannel) -> Vec<LogEvent> {
    app.session
        .log
        .entries_after(0)
        .filter(|(_, entry)| channel_of(entry) == channel)
        .map(|(id, entry)| {
            let time_ms = u64::try_from(entry.time.timestamp_millis()).unwrap_or_default();
            LogEvent::new(id, level_of(entry.level), entry.source.clone(), entry.line(), time_ms)
        })
        .collect()
}

/// Remove the log entries `remove` says yes to, given each entry's occurrence id; the removed ids leave the selection
fn remove_entries(app: &mut TextureCraftApp, mut remove: impl FnMut(u64, &LogEntry) -> bool) {
    let decisions: Vec<(u64, bool)> = app.session.log.entries_after(0).map(|(id, entry)| (id, remove(id, entry))).collect();
    let removed: HashSet<u64> = decisions.iter().filter(|(_, dropped)| *dropped).map(|(id, _)| *id).collect();
    let mut at = 0;
    app.session.log.retain(|_| {
        let keep = decisions.get(at).is_none_or(|(_, dropped)| !dropped);
        at += 1;
        keep
    });

    let selection = &mut app.ui.log_selection;
    selection.items.retain(|id| !removed.contains(id));
    if selection.lead.is_some_and(|id| removed.contains(&id)) {
        selection.lead = None;
    }
    if selection.anchor.is_some_and(|id| removed.contains(&id)) {
        selection.anchor = None;
    }
}

/// The General and Assets tabs; a pick shows the channel and starts with no line selected
fn channel_tabs(app: &mut TextureCraftApp, ui: &mut Ui) {
    let out = TabStrip::new(tr("Log channel").to_owned())
        .kind(TabKind::Text)
        .shown(app.ui.log_channel.name())
        .show_items(ui, &Channels, &mut |name, _| Tab::new(tr(name).to_owned()));
    for event in out.response.events {
        if let CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } = event
            && let Some(name) = keys.into_iter().last()
            && let Some(channel) = LogChannel::ALL.into_iter().find(|channel| channel.name() == name)
            && channel != app.ui.log_channel
        {
            app.ui.log_channel = channel;
            app.ui.log_selection = Default::default();
        }
    }
}

/// The Assets tab's warnings filter, which is not available yet
fn warnings_filter(ui: &mut Ui) {
    let tip = TooltipSpec::new(tr("Warnings").to_owned()).disabled_text(tr(NOT_AVAILABLE).to_owned());
    IconButton::new(craft::behavior::IconId::new("warning")).label(tr("Warnings").to_owned()).enabled(false).tooltip(tip).show(ui);
}

/// The context menu of a line and of the list's empty space: Copy, then Clear (General) or Clear all and Clear selected (Assets)
fn menu_rows(app: &mut TextureCraftApp, ui: &mut Ui, shown: LogChannel) {
    MenuItem::command(CommandRef::new("edit.copy")).show(ui);
    Divider::horizontal().show(ui);
    match shown {
        LogChannel::General => {
            if MenuItem::new(tr("Clear").to_owned()).show(ui).ran {
                remove_entries(app, |_, entry| channel_of(entry) == LogChannel::General);
            }
        }
        LogChannel::Assets => {
            if MenuItem::new(tr("Clear all").to_owned()).show(ui).ran {
                remove_entries(app, |_, entry| channel_of(entry) == LogChannel::Assets);
            }
            let chosen: HashSet<u64> = app.ui.log_selection.items.iter().copied().collect();
            if MenuItem::new(tr("Clear selected").to_owned()).show(ui).ran {
                remove_entries(app, |id, entry| channel_of(entry) == LogChannel::Assets && chosen.contains(&id));
            }
        }
    }
}

/// The Log panel body (a dock tab or rail popup)
pub(crate) fn body(app: &mut TextureCraftApp, ui: &mut Ui) {
    channel_tabs(app, ui);
    let shown = app.ui.log_channel;
    if shown == LogChannel::Assets {
        warnings_filter(ui);
    }

    let events = events_of(app, shown);
    let log = EventLog::new(&events, &EventLogState::default()).oldest_first();
    let list = EventList::new(tr("Log lines").to_owned()).layout(EventListLayout::Console).selection(Bind::bound(&mut app.ui.log_selection)).show_items(
        ui,
        &log,
        &mut |_, icx| match log.event(icx.at) {
            Some(event) => event.console_row(&icx.words::<EventWords>(), icx.format()),
            None => ListRow::spacer(),
        },
    );
    Menu::context(tr("Log menu").to_owned(), &list.response).show(ui, |ui, _| menu_rows(app, ui, shown));
}

/// Render the session log as text, preserving each entry's occurrence time, severity and source.
pub(crate) fn log_text(entries: &[LogEntry]) -> String {
    use std::fmt::Write as _;

    const UTC_FORMAT: &str = "%Y-%m-%dT%H:%M:%S%.6fZ";
    let mut text = String::from("TextureCraft log, exported ");
    let _ = chrono::Utc::now().naive_utc().format(UTC_FORMAT).write_to(&mut text);
    text.push('\n');

    for entry in entries {
        let timestamp = entry.time.naive_utc().format(UTC_FORMAT);
        for line in entry.message.split('\n') {
            text.push('[');
            let _ = timestamp.write_to(&mut text);
            let _ = writeln!(text, "] {:5} [{}] {line}", entry.level.as_str(), entry.source);
        }
    }

    text
}

/// Open the current run's log in the desktop's text-file handler.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn show_log(app: &mut TextureCraftApp, ctx: &egui::Context) {
    let result = match app.session_log_file.as_mut() {
        Some(file) => file.sync(app.session.log_id, &app.session.log).map(|()| file.path.clone()).map_err(|error| error.to_string()),
        None => Err(tr("No session log file is available").to_owned()),
    };
    if let Err(error) = result.and_then(|path| app.reveal_in_folder(ctx, &path)) {
        app.toast(trf("Could not open the log: {error}", &[("error", &error)]), true);
    }
}

/// The browser has no file handler: the log is saved as a download instead.
#[cfg(target_arch = "wasm32")]
pub(crate) fn show_log(app: &mut TextureCraftApp, _: &egui::Context) {
    export_log(app);
}

/// Help ▸ Export log...: saves the whole log to a text file chosen in a save dialog.
pub(crate) fn export_log(app: &mut TextureCraftApp) {
    let text = log_text(app.session.log.entries());
    #[cfg(not(target_arch = "wasm32"))]
    let text = if let Some(file) = &mut app.session_log_file {
        match file.sync(app.session.log_id, &app.session.log).and_then(|()| file.text()) {
            Ok(lines) => format!("{}{lines}", log_text(&[])),
            Err(error) => {
                app.toast(trf("Could not export the log: {error}", &[("error", &error)]), true);
                return;
            }
        }
    } else {
        text
    };
    let backend = app.render_state.as_ref().map(|state| format!("{:?}", state.adapter.get_info().backend)).unwrap_or_else(|| "CPU".into());
    let name =
        format!("Log_TextureCraft_{}_{}_{}_{}.txt", env!("CARGO_PKG_VERSION"), chrono::Utc::now().format("%Y-%m-%d_%H-%M-%S"), std::env::consts::OS, backend);
    #[cfg(not(target_arch = "wasm32"))]
    {
        use crate::file_dialogs::Bound;
        let request = craft::host::PickRequest::save("log").filter(tr("Text file"), &["txt"]).file_name(&name);
        app.ask_file(request, Bound::App, move |app, paths| {
            let Some(path) = paths.first() else { return };
            match std::fs::write(path, &text) {
                Ok(()) => app.toast(trf("Exported the log to {path}", &[("path", &path.display().to_string())]), false),
                Err(e) => app.toast(trf("Could not export the log: {error}", &[("error", &e.to_string())]), true),
            }
        });
    }
    #[cfg(target_arch = "wasm32")]
    match crate::web_files::download(&name, text.as_bytes()) {
        Ok(()) => app.toast(tr("Exported the log"), false),
        Err(e) => app.toast(trf("Could not export the log: {error}", &[("error", &e)]), true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_text_keeps_distinct_recorded_times_and_levels() {
        let entries = [
            LogEntry {
                time: chrono::DateTime::from_timestamp(1_709_164_799, 0).unwrap(),
                source: "Importer".into(),
                level: LogLevel::Info,
                message: "Loaded".into(),
            },
            LogEntry {
                time: chrono::DateTime::from_timestamp(1_709_164_800, 0).unwrap(),
                source: "Library agent".into(),
                level: LogLevel::Warning,
                message: "Skipped".into(),
            },
        ];

        let text = log_text(&entries);

        assert_eq!(
            text.lines().skip(1).collect::<Vec<_>>(),
            ["[2024-02-28T23:59:59.000000Z] INFO  [Importer] Loaded", "[2024-02-29T00:00:00.000000Z] WARN  [Library agent] Skipped"]
        );
    }
}
