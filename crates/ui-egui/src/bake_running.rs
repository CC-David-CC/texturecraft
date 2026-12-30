//! Quitting or replacing the project during a bake asks Stop Bake / Keep Baking (the default); an automatic rebake stops without asking

use craft::ui::dialog::{DialogId, DialogResult, PromptChoice, StackDialog as _, StandardPrompt};

use crate::TextureCraftApp;
use crate::i18n::{n_, tr};
use crate::state::Unsaved;

/// Tells the bake-running question apart from the app's other standard prompts on the dialog host
const PROMPT: &str = "bake-running";

/// Why an agent or the control channel may not replace the open project now
pub(crate) const BAKE_RUNNING: &str = "a bake is running, which this would stop: cancel it first (ui.bake.cancel), or ask the person";

pub(crate) const EXIT_PENDING: &str = n_("Answer the project exit prompt before starting another bake");

/// Whether the current project is waiting for a decision about leaving.
pub(crate) fn exit_pending(app: &TextureCraftApp) -> bool {
    app.prompt_project_id == app.session.project_id && (app.ui.windows.bake_running.is_some() || app.ui.windows.unsaved.is_some())
}

/// Whether a bake the person started runs; an automatic rebake is not one
pub(crate) fn holds_project(app: &TextureCraftApp) -> bool {
    app.bake.as_ref().is_some_and(|job| job.rebake.is_none())
}

/// Stop an automatic rebake, then hold `then` behind the question when a bake the person started runs; false when it can go ahead now
pub(crate) fn ask_to_stop(app: &mut TextureCraftApp, then: &Unsaved) -> bool {
    crate::auto_rebake::stop(app);
    if app.bake.is_none() {
        return false;
    }

    app.ui.windows.bake_running = Some(then.clone());
    true
}

/// The host's id of the question, from its kind and instance
fn prompt_id() -> DialogId {
    StandardPrompt::custom(String::new()).instance(PROMPT).id()
}

/// Closes the question on the dialog host, as closed from outside: the project it named was replaced
pub(crate) fn close_prompt(app: &mut TextureCraftApp) {
    app.framework_dialogs.close_by_id(prompt_id());
}

/// The question, while one waits; Stop cancels the bake and goes on to the unsaved-changes question or the action. It
/// runs after the dialog host, so an answer acts in the pass that gives it; a question it opens shows from the next
/// pass, which it asks for.
pub(crate) fn show(app: &mut TextureCraftApp, ctx: &egui::Context) {
    // A question the host closed from outside (automation's cancel, a replaced project) answers Keep Baking
    let answer = app.framework_dialogs.take_by_id::<StandardPrompt>(prompt_id()).map(|result| match result {
        DialogResult::Ok(answer) => answer.choice,
        _ => PromptChoice::Cancel,
    });
    let Some(pending) = app.ui.windows.bake_running.clone() else {
        // The wait ended elsewhere: the question goes with it
        close_prompt(app);
        return;
    };

    // A bake that ended while asked no longer holds anything up
    if app.bake.is_none() {
        app.ui.windows.bake_running = None;
        close_prompt(app);
        go_on(app, ctx, pending);
        return;
    }

    match answer {
        Some(PromptChoice::Proceed) => {
            app.ui.windows.bake_running = None;
            app.cancel_bake_for_leaving();
            go_on(app, ctx, pending);
            return;
        }
        Some(_) => {
            app.ui.windows.bake_running = None;
            #[cfg(not(target_arch = "wasm32"))]
            if pending == Unsaved::Quit {
                app.cancel_close_after_save();
            }
            return;
        }
        None => {}
    }

    if app.framework_dialogs.get_by_id::<StandardPrompt>(prompt_id()).is_none() {
        let (body, stop) = wording(&pending);
        let prompt = StandardPrompt::custom(tr(body).to_owned())
            .instance(PROMPT)
            .title(tr("Bake Running").to_owned())
            .button(PromptChoice::Proceed, tr(stop).to_owned())
            .button(PromptChoice::Cancel, tr("Keep Baking").to_owned())
            .default_choice(PromptChoice::Cancel);
        app.framework_dialogs.open(prompt);
        ctx.request_repaint();
    }
}

/// With the bake gone, `then` asks about unsaved changes or happens
fn go_on(app: &mut TextureCraftApp, ctx: &egui::Context, then: Unsaved) {
    if !crate::windows::ask_to_save(app, then.clone()) {
        crate::windows::go_ahead(app, ctx, then, false);
    }
}

/// The dialog's line and its Stop button for what waits
fn wording(pending: &Unsaved) -> (&'static str, &'static str) {
    match pending {
        Unsaved::Quit => (n_("Quitting stops the bake."), n_("Stop Bake and Quit")),
        Unsaved::CreateProject(_) => (n_("Creating a project stops the bake."), n_("Stop Bake and Create")),
        Unsaved::Command(id) if id == "file.close" => (n_("Closing the project stops the bake."), n_("Stop Bake and Close")),
        _ => (n_("Opening a project stops the bake."), n_("Stop Bake and Open")),
    }
}
