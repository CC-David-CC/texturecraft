//! The shelf's refresh popover: read the Assets panel and the project's images again every few minutes, or now by hand

use craft::ui::buttons::Button;
use craft::ui::choice::Switch;
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft::ui::form::{Field, Help};
use craft::ui::popover::Popover;
use craft::ui::runtime::frame;
use craft::ui::sections::Section;
use craft::ui::text::NumberField;
use egui::{Context, Id, Response, Ui};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::TextureCraftApp;
use crate::i18n::{n_, tr};
use crate::project_form::NOT_AVAILABLE;

// PLAN: assumed `frame::clock(ctx) -> f64`, `Popover::opened_by(&Response)` and `Props::description(impl Into<String>)`; the unavailable switch is a disabled `Switch` with the reason as its description, because ct.A2's signature names no switch form.

/// Least and most minutes between automatic updates
const MIN_MINUTES: u32 = 1;
const MAX_MINUTES: u32 = 24 * 60;

/// How soon (seconds) a run that waited for a stroke tries again
const STROKE_RETRY: f64 = 0.25;

const SKIP_MISMATCH: &str = n_("Skip assets when their parameters mismatch");

/// Which automatic updates are on and how often they run
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShelfUpdates {
    /// Read the user's saved assets again
    pub assets: bool,
    /// Read the project's images again from the files they were imported from when a file changed
    pub resources: bool,
    pub minutes: u32,
}

impl Default for ShelfUpdates {
    fn default() -> Self {
        ShelfUpdates { assets: false, resources: false, minutes: MIN_MINUTES }
    }
}

/// When the automatic updates last ran, on the frame clock
fn last_run_id() -> Id {
    Id::unique("shelf_updates_last_run")
}

/// Runs the automatic updates once their minutes have passed since the last run, and wakes the app for the next one
pub(crate) fn tick(app: &mut TextureCraftApp, ctx: &Context) {
    let failures_id = Id::unique("shelf_updates_reported_failures");
    ctx.data_mut(|data| {
        let owner = data.get_temp_mut_or(failures_id, app.session.project_id);
        if *owner != app.session.project_id {
            *owner = app.session.project_id;
            data.remove::<Vec<String>>(failures_id);
        }
    });

    let updates = app.ui.shelf_updates;
    if !updates.assets && !updates.resources {
        ctx.data_mut(|data| data.remove::<f64>(last_run_id()));
        return;
    }

    // An update during a stroke would land in the stroke's undo step: it waits for the stroke to end
    if app.session.stroke_active() {
        frame::request_repaint_after(ctx, STROKE_RETRY);
        return;
    }

    let now = frame::clock(ctx);
    let every = f64::from(updates.minutes.clamp(MIN_MINUTES, MAX_MINUTES)) * 60.0;
    let last = ctx.data_mut(|data| *data.get_temp_mut_or(last_run_id(), now));
    if now - last < every {
        frame::request_repaint_after(ctx, every - (now - last));
        return;
    }

    ctx.data_mut(|data| data.insert_temp(last_run_id(), now));
    if updates.assets {
        refresh_assets(app);
    }
    if updates.resources {
        update_resources(app, ctx, failures_id);
    }
    frame::request_repaint_after(ctx, every);
}

/// Read the user's saved assets from disk again and redraw their thumbnails
pub(crate) fn refresh_assets(app: &mut TextureCraftApp) {
    app.library = None;

    #[cfg(not(target_arch = "wasm32"))]
    for warning in app.session.load_brush_presets(crate::user_dir("brushes")) {
        app.toast(warning, true);
    }

    app.thumbs.refresh_saved_files();
}

/// Reads the project's changed image files again; a file that is gone or can't be read says why once, until it reads again
fn update_resources(app: &mut TextureCraftApp, ctx: &Context, failures_id: Id) {
    let Some(status) = app.run("resource.status", json!({})) else { return };
    let rows = status["resources"].as_array().into_iter().flatten();
    let mut failures: Vec<(String, String)> = rows.filter(|row| row["status"] == "missing").map(|row| (text(&row["name"]), text(&row["error"]))).collect();
    if status["outdated"].as_u64().is_some_and(|outdated| outdated > 0)
        && let Some(result) = app.run("resource.update", json!({}))
    {
        failures.extend(result["failed"].as_array().into_iter().flatten().map(|failure| (text(&failure["name"]), text(&failure["error"]))));
    }

    let mut reported: Vec<String> = ctx.data_mut(|data| data.remove_temp(failures_id)).unwrap_or_default();
    reported.retain(|name| failures.iter().any(|(failed, _)| failed == name));
    for (name, error) in failures {
        if !reported.contains(&name) {
            app.toast(format!("{name}: {error}"), true);
            reported.push(name);
        }
    }
    if !reported.is_empty() {
        ctx.data_mut(|data| data.insert_temp(failures_id, reported));
    }
}

/// Reads the files of `names` (every changed image when None) again through the Resources Updater, which says what happened
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn update_from_files(app: &mut TextureCraftApp, names: Option<Vec<String>>) {
    crate::resources_updater::update(app, names);
}

/// The browser reads no files: the command's refusal says so
#[cfg(target_arch = "wasm32")]
pub(crate) fn update_from_files(app: &mut TextureCraftApp, names: Option<Vec<String>>) {
    app.run("resource.update", names.map_or_else(|| json!({}), |names| json!({ "names": names })));
}

/// A string field of a command's result, empty when it has none
fn text(value: &serde_json::Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// The update settings and the two manual updates, in a popover hanging from `opener` while `open`
pub(crate) fn popover(app: &mut TextureCraftApp, ui: &mut Ui, opener: &Response, open: &mut bool) {
    let mut updates = app.ui.shelf_updates;
    let (mut assets_now, mut resources_now) = (false, false);
    Popover::new(tr("Refresh"), Bind::bound(open)).opened_by(opener).show(ui, |ui, _| {
        Section::fixed(tr("Automatic updates")).show(ui, |ui, _| {
            Field::new(tr("Assets panel"))
                .help(Help::Text(tr("Reads your saved assets from disk again every few minutes, so new and changed ones show here.").into()))
                .show(ui, |ui, _| {
                    Switch::new(Bind::bound(&mut updates.assets)).show(ui);
                });
            Field::new(tr("Resources used in project"))
                .help(Help::Text(
                    tr("Every few minutes, reads again the images whose files changed since this project imported them. Each update is one undo step.").into(),
                ))
                .show(ui, |ui, _| {
                    Switch::new(Bind::bound(&mut updates.resources)).show(ui);
                });
            Field::new(tr("Update every")).help(Help::Text(tr("How often the automatic updates above run.").into())).show(ui, |ui, _| {
                let mut minutes = Some(f64::from(updates.minutes));
                NumberField::new(tr("Update every"), Bind::bound(&mut minutes))
                    .range(f64::from(MIN_MINUTES)..=f64::from(MAX_MINUTES))
                    .step(1.0)
                    .unit(tr("min"))
                    .show(ui);
                if let Some(minutes) = minutes {
                    updates.minutes = (minutes.round() as u32).clamp(MIN_MINUTES, MAX_MINUTES);
                }
            });
        });
        Section::fixed(tr("Advanced settings")).show(ui, |ui, _| {
            Field::new(tr(SKIP_MISMATCH))
                .help(Help::Text(
                    tr("For assets with parameters: an update whose parameters were renamed or removed would change your texturing, so it is skipped. TextureCraft doesn't update assets with parameters from their files yet, so there is nothing to skip.").into(),
                ))
                .show(ui, |ui, _| {
                    Switch::new(Bind::given(false)).enabled(false).description(tr(NOT_AVAILABLE)).show(ui);
                });
        });
        Section::fixed(tr("Manual")).show(ui, |ui, _| {
            assets_now = Button::new(tr("Update Assets panel")).show(ui).clicked();
            resources_now = Button::new(tr("Update resources used in project")).show(ui).clicked();
        });
    });

    app.ui.shelf_updates = updates;
    if assets_now {
        refresh_assets(app);
    }
    if resources_now {
        update_from_files(app, None);
    }
}
