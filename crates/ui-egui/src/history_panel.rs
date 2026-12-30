//! The History panel: one row per undo step, the current one marked, a click goes back or forward to it

use craft::ui::patterns::panels::{HistoryEvent, HistoryKey, HistoryPanel, HistoryRow};
use egui::Ui;
use serde_json::json;

use crate::TextureCraftApp;
use crate::i18n::{tr, tr_history, trf};

/// The History panel body (a dock tab or rail popup)
pub(crate) fn body(app: &mut TextureCraftApp, ui: &mut Ui) {
    let done = app.session.iter_history_labels();
    let undone = app.session.iter_redo_labels();
    let (done_count, undone_count) = (done.len(), undone.len());

    // Row 0 is the opened project, rows 1..=done are the done steps, undone steps follow
    let rows: Vec<HistoryRow> = std::iter::once(HistoryRow::state(0, tr("Project opened").to_owned()))
        .chain(done.enumerate().map(|(at, label)| HistoryRow::state(at as u64 + 1, tr_history(label))))
        .chain(
            undone
                .enumerate()
                .map(|(at, label)| HistoryRow::state((done_count + at) as u64 + 1, trf("{action} (undone)", &[("action", &tr_history(label))])).redo(true)),
        )
        .collect();

    // The current row comes into view when a step is added, done or undone; steps added keeps a repeated step past the cap in the key
    let key = (app.session.steps_added(), done_count, undone_count);
    let current = HistoryKey::State(done_count as u64);
    // No row can be deleted: the engine has no command that drops one undo step.
    // PLAN: the row hint "Return to this step", the dim "Project opened" row and a no-row-menu option are framework hunks of chrome-w4 (decision 9); call them here once they land.
    let mut panel = HistoryPanel::new(&rows, Some(current)).can_delete(|_| false);
    if app.ui.history_follow != Some(key) {
        panel = panel.reveal(current);
    }
    app.ui.history_follow = Some(key);

    // A picked row goes back (or forward) to it: steps to undo, or to redo when negative
    let mut jump = 0i64;
    for event in panel.show(ui).events {
        if let HistoryEvent::Select(HistoryKey::State(row)) = event {
            let steps = done_count as i64 - row as i64;
            // Point history is consumed before the document rows shown here
            jump = if steps >= 0 { app.session.history_undo_steps(steps as usize) as i64 } else { -(app.session.history_redo_steps((-steps) as usize) as i64) };
        }
    }

    if jump > 0 {
        app.run("edit.undo", json!({ "steps": jump }));
    } else if jump < 0 {
        app.run("edit.redo", json!({ "steps": -jump }));
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use serde_json::json;

    use crate::TextureCraftApp;

    /// The History panel runs each step name through the translator (skipped when this build
    /// embeds no catalog that translates "Remove layer"; `i18n` tests cover the template matching)
    #[test]
    fn history_rows_are_shown_in_the_interface_language() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(code) = crate::i18n::LANGUAGES.iter().map(|l| l.code).find(|code| {
            crate::i18n::set_language(code);
            *code != "en" && crate::i18n::tr("Remove layer") != "Remove layer"
        }) else {
            crate::i18n::set_language("en");
            return;
        };

        let translated = crate::i18n::tr("Remove layer").to_string();
        let session = texturecraft_engine::sample_session(256, 64).unwrap();
        let mut h = Harness::builder()
            .with_size(egui::vec2(1600.0, 960.0))
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|cc| TextureCraftApp::new(cc, session));
        {
            let app = h.state_mut();
            let layer = app.session.selected_layer().unwrap();
            texturecraft_engine::execute(&mut app.session, "layer.remove", &json!({"layer": layer.0})).unwrap();
            // History sits in the icon column: it shows in its flyout, as Window ▸ History opens it
            crate::docking::open_panel(app, crate::docking::Panel::History);
            app.ui.prefs.language = code.into();
        }
        h.run_steps(4);
        let shown = h.query_all_by_label(&translated).count();
        let untranslated = h.query_all_by_label("Remove layer").count();
        h.state_mut().ui.prefs.language = "en".into();
        h.run_steps(4);
        assert!(shown > 0 && untranslated == 0, "{code}: translated rows {shown}, English rows {untranslated}");
        assert!(h.query_all_by_label("Remove layer").count() > 0);
    }
}
