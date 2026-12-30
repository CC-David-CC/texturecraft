use std::sync::atomic::{AtomicBool, Ordering};
use texturecraft_compose::{EffectHistogram, StackKey, ThumbOutput, ThumbPlan, ThumbTarget};
use texturecraft_core::{Channel, ChannelKind, CompareSource, ContentsOffset, EffectKind, LayerId, LayerKind, Project};

use super::{CompositeDevice, CompositeJob, GpuFailure, OverviewSnapshot, Session};

mod histogram_input;
pub use histogram_input::HistogramInput;

mod histogram_request;
pub use histogram_request::HistogramRequest;

mod panel_histogram;
pub use panel_histogram::PanelHistogram;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use texturecraft_geom::primitives;

    #[test]
    fn only_a_visible_levels_input_changes_the_panel_histogram() {
        let mut s = Session::new_project("Histogram", primitives::plane(1.0, 1), "builtin:plane", None, 512).unwrap();
        let lower = crate::execute(&mut s, "layer.add.fill", &json!({})).unwrap()["layer"].as_u64().unwrap();
        let owner = crate::execute(&mut s, "layer.add.fill", &json!({})).unwrap()["layer"].as_u64().unwrap();
        crate::execute(&mut s, "mask.add.black", &json!({})).unwrap();
        let source = crate::execute(&mut s, "effect.add.generator", &json!({"generator":"position"})).unwrap()["effect"].as_u64().unwrap();
        let levels = crate::execute(&mut s, "effect.add.levels", &json!({"target":"mask"})).unwrap()["effect"].as_u64().unwrap();
        let request = HistogramRequest::Levels(LayerId(levels), Channel::BaseColor);
        let (initial, _) = request.snapshot(&s).unwrap();
        crate::execute(&mut s, "effect.set", &json!({"effect":levels,"gamma":1.5})).unwrap();
        crate::execute(&mut s, "layer.visible", &json!({"layer":lower,"visible":false})).unwrap();
        let (same_input, snapshot) = request.snapshot_if_changed(&s, Some(&initial)).unwrap();

        assert!(same_input == initial && snapshot.is_none());
        crate::execute(&mut s, "effect.set", &json!({"effect":source,"offset":0.45})).unwrap();
        let (changed_input, snapshot) = request.snapshot_if_changed(&s, Some(&initial)).unwrap();

        assert!(changed_input != initial && snapshot.is_some());
        for (command, id, field) in [("effect.set", levels, "visible"), ("layer.visible", owner, "visible"), ("mask.toggle", owner, "enabled")] {
            let param = if command == "effect.set" { "effect" } else { "layer" };
            crate::execute(&mut s, command, &json!({(param):id,(field):false})).unwrap();
            assert!(request.snapshot(&s).is_none());
            crate::execute(&mut s, command, &json!({(param):id,(field):true})).unwrap();
            assert!(request.snapshot(&s).is_some());
        }
        crate::execute(&mut s, "layer.visible", &json!({"layer":owner,"visible":false})).unwrap();
        crate::execute(&mut s, "view.solo", &json!({"layer":owner})).unwrap();

        assert!(request.snapshot(&s).is_some(), "solo shows a layer even when its eye is off");
        crate::execute(&mut s, "view.solo", &json!({"layer":owner,"ignoreMask":true})).unwrap();

        assert!(request.snapshot(&s).is_none(), "solo's ignored mask has no histogram");
    }

    #[test]
    fn combined_levels_histogram_tracks_component_curves_and_clamp() {
        let mut session = Session::new_project("Levels color", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        crate::execute(&mut session, "layer.add.fill", &json!({"color": [0.24, 0.24, 0.24]})).unwrap();
        let effect = crate::execute(&mut session, "effect.add.levels", &json!({"target": "content"})).unwrap()["effect"].as_u64().unwrap();
        let raw = HistogramRequest::Levels(LayerId(effect), Channel::BaseColor);
        let combined = HistogramRequest::CombinedLevels(LayerId(effect), Channel::BaseColor);
        let (raw_input, raw_snapshot) = raw.snapshot(&session).unwrap();
        let (identity_input, identity_snapshot) = combined.snapshot(&session).unwrap();
        let count = |request: HistogramRequest, snapshot: &OverviewSnapshot| {
            let Some(PanelHistogram::Levels(counts)) = request.count(snapshot, None, &AtomicBool::new(false)).unwrap() else {
                panic!("expected Levels counts")
            };

            counts
        };

        assert_eq!(count(raw, &raw_snapshot), count(combined, &identity_snapshot), "identity curves keep every input value");

        crate::execute(&mut session, "effect.set", &json!({"effect": effect, "clamp": true, "rgb": {"red": {"inLow": 0.5, "outLow": 0.64}}})).unwrap();
        let (clamped_input, snapshot) = combined.snapshot_if_changed(&session, Some(&identity_input)).unwrap();

        assert!(clamped_input != identity_input);
        assert!(raw.snapshot_if_changed(&session, Some(&raw_input)).unwrap().1.is_none(), "component tabs retain the raw input");

        let clamped = count(combined, &snapshot.unwrap());
        let occupied = |counts: &[u32]| counts.iter().enumerate().filter_map(|(bin, &count)| (count != 0).then_some(bin)).collect::<Vec<_>>();
        assert_eq!(occupied(&clamped.all), [15, 40]);
        assert_eq!(occupied(&clamped.components[0]), [40]);
        assert_eq!(occupied(&clamped.luminance), [23], "luminance is counted after transforming each RGB sample");

        crate::execute(&mut session, "effect.set", &json!({"effect": effect, "inHigh": 0.125})).unwrap();
        assert!(combined.snapshot_if_changed(&session, Some(&clamped_input)).unwrap().1.is_none(), "combined handles do not change their own input");

        crate::execute(&mut session, "effect.set", &json!({"effect": effect, "clamp": false})).unwrap();
        let (open_input, snapshot) = combined.snapshot_if_changed(&session, Some(&clamped_input)).unwrap();

        assert!(open_input != clamped_input);
        let open = count(combined, &snapshot.unwrap());
        assert_eq!(occupied(&open.all), [15, 28]);
        assert_eq!(occupied(&open.luminance), [19]);
    }
}
