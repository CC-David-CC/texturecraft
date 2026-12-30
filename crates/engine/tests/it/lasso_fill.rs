//! The lasso fill command: a freehand loop fills its inside with the brush's colour, respects masks and is one undo step

use serde_json::{Value, json};
use texturecraft_engine::core::LayerId;
use texturecraft_engine::geom::glam::Vec2;
use texturecraft_engine::geom::primitives;
use texturecraft_engine::{Session, execute};

use crate::red_paint::{red_at, red_session, red_uv, set_red};

fn session() -> Session {
    red_session(primitives::sphere(1.0, 48, 24))
}

#[test]
fn lasso_fill_covers_the_loop_in_the_2d_view_and_undoes_in_one_step() {
    let mut s = session();
    let steps = s.history_labels().len();
    assert!(!red_uv(&s, 0.5, 0.5), "the loop starts unpainted");

    let result = execute(&mut s, "tool.lassoFill", &json!({"uvPoints": [[0.3, 0.3], [0.7, 0.3], [0.7, 0.7], [0.3, 0.7]]})).unwrap();

    assert!(result["filledTiles"].as_u64().unwrap() > 0);
    s.update();
    assert!(red_uv(&s, 0.5, 0.5) && red_uv(&s, 0.35, 0.65));
    assert!(!red_uv(&s, 0.2, 0.5) && !red_uv(&s, 0.5, 0.85));
    assert_eq!(s.history_labels().len(), steps + 1, "one undo step");
    assert_eq!(s.undo_label(), Some("Lasso fill"));

    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    s.update();
    assert!(!red_uv(&s, 0.5, 0.5), "undo restores the texture");
}

#[test]
fn lasso_fill_on_the_surface_fills_the_visible_loop_only() {
    let mut s = session();

    assert!(!red_at(&s, 200.0, 200.0), "the visible surface starts unpainted");

    let result = execute(&mut s, "tool.lassoFill", &json!({"points": [[160, 160], [240, 160], [240, 240], [160, 240]], "viewport": [400, 400]})).unwrap();

    assert!(result["filledTiles"].as_u64().unwrap() > 0);
    s.update();
    assert!(red_at(&s, 200.0, 200.0));
    assert!(!red_at(&s, 200.0, 125.0) && !red_at(&s, 275.0, 200.0));
    s.camera.yaw = std::f32::consts::PI;
    assert!(!red_at(&s, 200.0, 200.0), "the far side, hidden from the camera, stays clean");
}

#[test]
fn lasso_fill_respects_a_layer_mask() {
    let mut s = session();
    let layer = execute(&mut s, "layer.add.paint", &Value::Null).unwrap()["layer"].clone();
    execute(&mut s, "mask.add.black", &Value::Null).unwrap();
    let effect = execute(&mut s, "effect.add.paint", &json!({"target": "mask"})).unwrap()["effect"].as_u64().unwrap();
    let mask_values = |s: &Session| {
        let mask = &s.doc.pixels.masks[&LayerId(effect)];
        (mask.get(128, 128)[0], mask.get(38, 38)[0])
    };

    // Reveal the square in the black mask, then fill the wider loop on the layer's content
    execute(&mut s, "layer.select", &json!({"layer": layer, "target": effect})).unwrap();
    execute(&mut s, "tool.material", &json!({"maskValue": 1.0})).unwrap();
    execute(&mut s, "tool.lassoFill", &json!({"uvPoints": [[0.3, 0.3], [0.7, 0.3], [0.7, 0.7], [0.3, 0.7]]})).unwrap();
    let before = mask_values(&s);
    assert_eq!(before, (u16::MAX, 0), "only the inner square was painted in the mask");
    execute(&mut s, "layer.select", &json!({"layer": layer})).unwrap();
    set_red(&mut s);
    execute(&mut s, "tool.lassoFill", &json!({"uvPoints": [[0.1, 0.1], [0.9, 0.1], [0.9, 0.9], [0.1, 0.9]]})).unwrap();
    s.update();

    assert!(red_uv(&s, 0.5, 0.5), "the loop shows where the mask is white");
    assert!(!red_uv(&s, 0.15, 0.15), "the part of the loop under the black mask stays hidden");
    assert_eq!(mask_values(&s), before, "filling content does not edit the mask");

    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    s.update();
    assert!(!red_uv(&s, 0.5, 0.5), "undo removes the content fill");
    assert_eq!(mask_values(&s), before, "undo leaves the prior mask fill");
}

#[test]
fn a_lasso_fill_needs_three_points_and_changes_nothing_otherwise() {
    let mut s = session();
    let steps = s.history_labels();

    assert!(execute(&mut s, "tool.lassoFill", &json!({"uvPoints": [[0.2, 0.2], [0.8, 0.8]]})).is_err());
    assert!(execute(&mut s, "tool.lassoFill", &json!({})).is_err());
    assert_eq!(s.history_labels(), steps);
}

#[test]
fn lasso_fill_cannot_interleave_with_an_active_brush_stroke() {
    let mut s = session();
    execute(&mut s, "tool.paint", &Value::Null).unwrap();
    let history = s.history_labels();
    // A stroke beginning off-mesh is live even though it has not made a dab.
    assert!(!s.begin_stroke(Vec2::splat(-100.0), s.viewport, 1.0).unwrap());
    assert!(s.stroke_active());

    let result = execute(&mut s, "tool.lassoFill", &json!({"uvPoints": [[0.3, 0.3], [0.7, 0.3], [0.7, 0.7], [0.3, 0.7]]}));

    assert!(result.unwrap_err().to_string().contains("active brush stroke"));
    assert!(s.stroke_active(), "the existing stroke was not ended or cancelled");
    assert_eq!(s.history_labels(), history, "the rejected fill created no history");
    s.update();
    assert!(!red_uv(&s, 0.5, 0.5));
    s.end_stroke().unwrap();
}

#[test]
fn lasso_fill_does_not_edit_the_temporary_quick_mask() {
    let mut s = session();
    let state = execute(&mut s, "viewport.quickMask.toggleEdit", &Value::Null).unwrap();
    assert_eq!(state["editing"], json!(true));
    let history = s.history_labels();
    let before = s.quick_mask_image(0, (256, 256)).allocated_count();

    let result = execute(&mut s, "tool.lassoFill", &json!({"uvPoints": [[0.3, 0.3], [0.7, 0.3], [0.7, 0.7], [0.3, 0.7]]}));

    assert!(result.unwrap_err().to_string().contains("Quick Mask"));
    assert_eq!(s.quick_mask_image(0, (256, 256)).allocated_count(), before);
    assert_eq!(s.history_labels(), history, "the rejected fill created no history");
    s.update();
    assert!(!red_uv(&s, 0.5, 0.5));
}
