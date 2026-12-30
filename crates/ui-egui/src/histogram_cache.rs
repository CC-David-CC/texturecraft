//! One sampled properties histogram in flight. Obsolete results never reach the panel.
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use texturecraft_engine::{HistogramInput, HistogramRequest, OverviewSnapshot, PanelHistogram, Session};

#[cfg(test)]
pub(crate) const HISTOGRAM_BUCKETS: usize = 64;

use crate::levels_display::LevelsDisplay;

mod histogram_job;
use histogram_job::HistogramJob;

mod histogram_stamp;
use histogram_stamp::HistogramStamp;

mod histograms;
pub(crate) use histograms::Histograms;

#[cfg(target_arch = "wasm32")]
mod histogram_schedule;
#[cfg(target_arch = "wasm32")]
use histogram_schedule::HistogramSchedule;

#[cfg(not(target_arch = "wasm32"))]
type HistogramSchedule = ();

#[cfg(not(target_arch = "wasm32"))]
fn schedule_count(count: impl FnOnce() + Send + 'static) -> Result<HistogramSchedule, String> {
    std::thread::Builder::new().name("texturecraft-histogram".into()).spawn(count).map(|_| ()).map_err(|error| error.to_string())
}

#[cfg(target_arch = "wasm32")]
fn schedule_count(count: impl FnOnce() + 'static) -> Result<HistogramSchedule, String> {
    HistogramSchedule::start(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use texturecraft_engine::{
        core::{Channel, LayerId},
        execute,
        geom::primitives,
    };

    #[test]
    fn auto_levels_can_request_and_reuse_counts_while_the_chart_is_scrolled_away() {
        let mut session = Session::new_project("Levels", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        execute(&mut session, "layer.add.fill", &json!({})).unwrap();
        execute(&mut session, "mask.add.black", &json!({})).unwrap();
        let levels = execute(&mut session, "effect.add.levels", &json!({"target":"mask"})).unwrap()["effect"].as_u64().unwrap();
        let request = HistogramRequest::Levels(LayerId(levels), Channel::BaseColor);
        let mut histograms = Histograms::default();
        let context = egui::Context::default();
        let clipped_frame = |histograms: &mut Histograms, session: &Session| {
            let mut ready = false;
            let mut output = context.run_ui(Default::default(), |ui| {
                ui.set_clip_rect(egui::Rect::NOTHING);
                ready = matches!(histograms.show(session, None, ui, request), Some(PanelHistogram::Levels(_)));
            });
            output.textures_delta.clear();
            ready
        };

        assert!(!clipped_frame(&mut histograms, &session));
        assert!(histograms.job.is_none());

        // A previous attempt reached the worker, which then reported a device error
        histograms.checked = Some(HistogramStamp::new(&session, request));
        histograms.input = request.snapshot(&session).map(|(input, _)| input);
        let (send, result) = mpsc::channel();
        #[cfg(not(target_arch = "wasm32"))]
        let schedule = ();
        #[cfg(target_arch = "wasm32")]
        let schedule = schedule_count(|| {}).unwrap();
        histograms.job = Some(HistogramJob::new(Arc::new(AtomicBool::new(false)), result, schedule));
        send.send(Err("transient histogram error".into())).unwrap();
        histograms.collect();

        histograms.request_auto(&session, request, LevelsDisplay::Luminance, (0.0, 1.0));
        let previous_revision = session.revision;
        execute(&mut session, "layer.add.fill", &json!({})).unwrap();

        assert_ne!(session.revision, previous_revision);
        assert!(request.snapshot(&session).is_some_and(|(input, _)| Some(&input) == histograms.input.as_ref()));

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !clipped_frame(&mut histograms, &session) {
            assert!(std::time::Instant::now() < deadline, "a clipped chart never supplied the requested Auto counts");
            std::thread::yield_now();
        }

        assert!(histograms.take_auto(LevelsDisplay::Luminance, (0.0, 1.0)));
        assert!(clipped_frame(&mut histograms, &session));
        assert!(!histograms.take_auto(LevelsDisplay::Luminance, (0.0, 1.0)));

        execute(&mut session, "effect.set", &json!({"effect":levels,"visible":false})).unwrap();

        assert!(!clipped_frame(&mut histograms, &session));
    }

    #[cfg(not(target_arch = "wasm32"))]
    mod delayed_auto {
        use super::*;
        use crate::TextureCraftApp;
        use egui::accesskit::Role;
        use egui_kittest::{Harness, kittest::Queryable};
        use serde_json::Value;
        use texturecraft_engine::{compose::EffectHistogram, core::EffectKind};

        fn check_delayed_auto(display: LevelsDisplay, mut params: Value, should_apply: bool) {
            let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut session = Session::new_project("Levels", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
            execute(&mut session, "layer.add.fill", &json!({})).unwrap();
            let added = execute(&mut session, "effect.add.levels", &json!({"target": "content", "rgb": {"red": {"outLow": 0.2}}})).unwrap();
            let effect = LayerId(added["effect"].as_u64().unwrap());
            let (owner, _) = session.doc.project.effect(effect).unwrap();
            execute(&mut session, "layer.select", &json!({"layer": owner.0, "target": effect.0})).unwrap();

            let mut harness = Harness::builder()
                .with_size(egui::vec2(1600.0, 960.0))
                .with_context_setup(crate::framework::install_headless)
                .build_eframe(|context| TextureCraftApp::new(context, session));
            harness.run_steps(4);
            let request = if display == LevelsDisplay::Red {
                harness.get_by_role_and_label(Role::RadioButton, "R, modified").click_accesskit();
                harness.run_steps(2);
                HistogramRequest::Levels(effect, Channel::BaseColor)
            } else {
                HistogramRequest::CombinedLevels(effect, Channel::BaseColor)
            };
            let input_bounds = |session: &Session| {
                let EffectKind::Levels(levels) = &session.doc.project.effect(effect).unwrap().1.kind else {
                    panic!("expected a Levels effect");
                };

                let curve = display.component().map_or_else(|| levels.combined(), |component| levels.rgb[component]);
                (curve.in_low, curve.in_high)
            };

            // Hold the worker result until the live effect has been edited
            let app = harness.state_mut();
            let (input, _) = request.snapshot(&app.session).unwrap();
            let (send, result) = mpsc::channel();
            app.histograms = Histograms::default();
            app.histograms.checked = Some(HistogramStamp::new(&app.session, request));
            app.histograms.input = Some(input);
            app.histograms.job = Some(HistogramJob::new(Arc::new(AtomicBool::new(false)), result, ()));
            harness.run_steps(1);

            harness.get_by_role_and_label(Role::Button, "Auto").click_accesskit();
            harness.run_steps(1);

            params["effect"] = json!(effect.0);
            let app = harness.state_mut();
            let revision = app.session.revision;
            execute(&mut app.session, "effect.set", &params).unwrap();
            let edited_bounds = input_bounds(&app.session);
            let (_, snapshot) = request.snapshot_if_changed(&app.session, app.histograms.input.as_ref()).unwrap();

            assert_ne!(app.session.revision, revision);
            assert!(snapshot.is_none(), "the edit must leave the sampled input valid");

            let mut histogram = EffectHistogram::new(HISTOGRAM_BUCKETS, true);
            histogram.add_color([0.25, 0.4, 0.6]);
            send.send(Ok(Some(PanelHistogram::Levels(histogram)))).unwrap();
            harness.run_steps(1);

            if should_apply {
                let (low, high) = input_bounds(&harness.state().session);
                assert!(low > edited_bounds.0 && high < edited_bounds.1, "Auto should fit the available counts");
            } else {
                assert_eq!(input_bounds(&harness.state().session), edited_bounds, "delayed Auto overwrote a newer edit");

                harness.get_by_role_and_label(Role::Button, "Auto").click_accesskit();
                harness.run_steps(1);

                let (low, high) = input_bounds(&harness.state().session);
                assert!(low > edited_bounds.0 && high < edited_bounds.1, "explicit retry should reuse the counts");
            }

            let session = &mut harness.state_mut().session;
            execute(session, "edit.undo", &Value::Null).unwrap();

            assert_eq!(input_bounds(session), edited_bounds);

            harness.run_steps(2);

            assert_eq!(input_bounds(&harness.state().session), edited_bounds, "the completed request should not reapply Auto after undo");
        }

        #[test]
        fn combined_auto_preserves_newer_input_bounds() {
            check_delayed_auto(LevelsDisplay::Colors, json!({"inHigh": 0.75}), false);
        }

        #[test]
        fn red_auto_preserves_newer_input_bounds() {
            check_delayed_auto(LevelsDisplay::Red, json!({"rgb": {"red": {"inHigh": 0.75}}}), false);
        }

        #[test]
        fn red_auto_accepts_an_unrelated_component_edit() {
            check_delayed_auto(LevelsDisplay::Red, json!({"rgb": {"blue": {"outLow": 0.3}}}), true);
        }

        #[test]
        fn combined_auto_accepts_an_edit_with_unchanged_input_bounds() {
            check_delayed_auto(LevelsDisplay::Colors, json!({"inHigh": 1.0}), true);
        }
    }

    #[test]
    fn changing_a_clipped_levels_input_invalidates_the_pending_auto_request() {
        let mut session = Session::new_project("Levels", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        execute(&mut session, "layer.add.fill", &json!({})).unwrap();
        execute(&mut session, "mask.add.black", &json!({})).unwrap();
        let levels = execute(&mut session, "effect.add.levels", &json!({"target":"mask"})).unwrap()["effect"].as_u64().unwrap();
        let request = HistogramRequest::Levels(LayerId(levels), Channel::BaseColor);
        let mut histograms = Histograms::default();
        histograms.request_auto(&session, request, LevelsDisplay::Luminance, (0.0, 1.0));

        execute(&mut session, "mask.invertBackground", &json!({})).unwrap();

        let context = egui::Context::default();
        let mut output = context.run_ui(Default::default(), |ui| {
            ui.set_clip_rect(egui::Rect::NOTHING);
            assert!(histograms.show(&session, None, ui, request).is_none());
        });
        output.textures_delta.clear();

        assert!(histograms.job.is_none(), "the changed input needs a fresh Auto request");
        assert!(!histograms.take_auto(LevelsDisplay::Luminance, (0.0, 1.0)));
    }
}
