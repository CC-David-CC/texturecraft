//! Polygon fill drag transitions preserve already painted targets

use serde_json::json;
use texturecraft_engine::core::Channel;
use texturecraft_engine::geom::glam::{Vec2, Vec3, Vec4};
use texturecraft_engine::geom::{Mesh, SubMesh, primitives};
use texturecraft_engine::{FillMode, Session, execute};

fn crossing_tile_session(smaller_tile: u32) -> Session {
    let mesh = Mesh {
        positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y, 2.0 * Vec3::X, 3.0 * Vec3::X, 2.0 * Vec3::X + Vec3::Y],
        uvs: [[0.8, 0.2], [1.2, 0.2], [0.8, 0.8], [1.6, 0.6], [1.9, 0.6], [1.6, 0.9]].map(Vec2::from_array).to_vec(),
        indices: (0..6).collect(),
        normals: vec![Vec3::Z; 6],
        tangents: vec![Vec4::X; 6],
        submeshes: vec![SubMesh { name: "Adjacent tiles".into(), material: 0, start: 0, count: 6 }],
        materials: vec!["Default".into()],
        ..Mesh::default()
    };
    let mut session = Session::new_project("Crossing", mesh, "builtin:test", None, 256).unwrap();
    execute(&mut session, "textureSet.tile.resolution", &json!({"tile": smaller_tile, "resolution": 128})).unwrap();
    session.tool.fill_mode = FillMode::Triangle;
    session
}

#[test]
fn a_uv_view_click_fills_the_displayed_triangle_across_the_tile_border() {
    let mut session = crossing_tile_session(1001);
    let layer = session.selected_layer().unwrap();

    let filled = session.polygon_fill_view_uv(Vec2::new(0.55, 0.25)).expect("the click is inside the triangle shown across the tile border");

    let image = session.doc.pixels.layer(layer, Channel::BaseColor).unwrap();
    assert_eq!(filled, 1);
    assert!(image.get((0.275 * 512.0) as u32, (0.125 * 256.0) as u32)[3] > 0);
    assert_eq!(image.get((0.82 * 512.0) as u32, (0.65 * 256.0) as u32)[3], 0);
}

#[test]
fn a_uv_view_click_outside_the_displayed_triangle_does_not_fill_it() {
    let mut session = crossing_tile_session(1002);
    let layer = session.selected_layer().unwrap();
    let history = session.history_labels().len();

    let result = session.polygon_fill_view_uv(Vec2::new(0.62, 0.5));

    assert!(result.is_err(), "the background click must miss");
    assert!(session.doc.pixels.layer(layer, Channel::BaseColor).is_none());
    assert_eq!(session.history_labels().len(), history);
    assert_eq!(session.polygon_fill_uv(Vec2::new(0.56, 0.25)).unwrap(), 1, "packed coordinates still select the triangle");
}

#[test]
fn a_uv_view_click_near_a_shared_edge_fills_the_triangle_under_the_pointer() {
    // A generated quad in tile 1001 and a separate triangle in tile 1002
    let uvs = [[0.0, 0.0], [1.0, 0.0], [0.0, 0.9], [1.0, 0.9], [1.6, 0.6], [1.9, 0.6], [1.6, 0.9]].map(Vec2::from_array);
    let positions = uvs.iter().map(|uv| uv.extend(0.0)).collect();
    let mesh = Mesh::from_parts(positions, None, uvs.to_vec(), vec![0, 1, 2, 1, 3, 2, 4, 5, 6], "Default").unwrap();
    let mut session = Session::new_project("Shared edge", mesh, "builtin:test", None, 256).unwrap();
    execute(&mut session, "textureSet.tile.resolution", &json!({"tile": 1001, "resolution": 128})).unwrap();
    session.tool.fill_mode = FillMode::Triangle;
    let layer = session.selected_layer().unwrap();

    // The pointer falls just above the diagonal and the texel center falls just below it
    let filled = session.polygon_fill_view_uv(Vec2::new(0.125, 0.6748)).expect("the shared edge is selectable");

    let image = session.doc.pixels.layer(layer, Channel::BaseColor).unwrap();
    assert_eq!(filled, 1);
    assert!(image.get(32, 32)[3] > 0, "the triangle under the pointer is painted");
    assert_eq!(image.get(96, 96)[3], 0, "the neighboring triangle stays unpainted");
}

#[test]
fn changing_layers_during_a_box_drag_preserves_the_first_fill() {
    let mut session = Session::new_project("t", primitives::plane(2.0, 4), "test", None, 128).unwrap();
    let first = session.selected_layer().unwrap();
    execute(&mut session, "layer.add.paint", &json!({})).unwrap();
    let second = session.selected_layer().unwrap();
    execute(&mut session, "layer.select", &json!({"layer": first.0})).unwrap();
    let history = session.history_labels().len();

    session.drag_polygon_fill_box_uv(Vec2::ZERO, Vec2::ONE).unwrap();
    execute(&mut session, "layer.select", &json!({"layer": second.0})).unwrap();
    session.drag_polygon_fill_box_uv(Vec2::ZERO, Vec2::new(0.4, 1.0)).unwrap();
    session.end_polygon_fill_box();

    assert!(session.doc.pixels.layer(first, Channel::BaseColor).is_some(), "the first layer keeps its fill");
    assert!(session.doc.pixels.layer(second, Channel::BaseColor).is_some(), "the new target receives the next fill");
    assert_eq!(session.history_labels().len(), history + 2, "each target has its own undo step");
    session.undo().unwrap();
    assert!(session.doc.pixels.layer(first, Channel::BaseColor).is_some());
    assert!(session.doc.pixels.layer(second, Channel::BaseColor).is_none());
}

#[test]
fn changing_from_content_to_mask_during_a_box_drag_preserves_content() {
    let mut session = Session::new_project("t", primitives::plane(2.0, 4), "test", None, 128).unwrap();
    let layer = session.selected_layer().unwrap();
    execute(&mut session, "mask.add.black", &json!({})).unwrap();
    execute(&mut session, "layer.select", &json!({"layer": layer.0, "target": "content"})).unwrap();
    let history = session.history_labels().len();

    session.drag_polygon_fill_box_uv(Vec2::ZERO, Vec2::ONE).unwrap();
    execute(&mut session, "layer.select", &json!({"layer": layer.0, "target": "mask"})).unwrap();
    session.drag_polygon_fill_box_uv(Vec2::ZERO, Vec2::new(0.4, 1.0)).unwrap();
    session.end_polygon_fill_box();

    assert!(session.doc.pixels.layer(layer, Channel::BaseColor).is_some(), "switching to the mask keeps the content fill");
    assert_eq!(session.history_labels().len(), history + 2);
    session.undo().unwrap();
    assert!(session.doc.pixels.layer(layer, Channel::BaseColor).is_some());
    assert!(session.doc.project.layer(layer).unwrap().mask.as_ref().unwrap().effects.is_empty());
}

#[test]
#[ignore = "release performance measurement"]
fn benchmark_live_box_fill() {
    use std::hint::black_box;
    use std::time::Instant;

    for (name, mesh) in [("ball", primitives::material_ball().unwrap()), ("sphere", primitives::sphere(1.0, 512, 256))] {
        let triangles = mesh.triangle_count();
        let mut session = Session::new_project("benchmark", mesh, "test", None, 1024).unwrap();
        let viewport = Vec2::new(1920.0, 1080.0);
        let start = Instant::now();
        session.drag_polygon_fill_box(viewport * 0.4, viewport * 0.6, viewport).unwrap();
        let first_ms = start.elapsed().as_secs_f64() * 1000.0;
        let mut times = Vec::new();
        for step in 1..=12 {
            let radius = 0.1 + step as f32 * 0.02;
            let start = Instant::now();
            black_box(session.drag_polygon_fill_box(viewport * (0.5 - radius), viewport * (0.5 + radius), viewport).unwrap());
            times.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        let (corner, opposite) = (viewport * 0.16, viewport * 0.84);
        session.drag_polygon_fill_box(corner, opposite, viewport).unwrap();
        let start = Instant::now();
        for _ in 0..1000 {
            black_box(session.drag_polygon_fill_box(corner, opposite, viewport).unwrap());
        }
        let unchanged_us = start.elapsed().as_secs_f64() * 1000.0;
        session.end_polygon_fill_box();
        let start = Instant::now();
        session.update();
        let composite_ms = start.elapsed().as_secs_f64() * 1000.0;
        times.sort_by(f64::total_cmp);
        let memory = session.memory();
        eprintln!(
            "{name}: {triangles} triangles, first={first_ms:.3} ms, growing median={:.3} ms max={:.3} ms, unchanged mean={unchanged_us:.3} us, composite={composite_ms:.3} ms, pixels={} bytes composites={} bytes cache={} bytes",
            times[6], times[11], memory.pixels, memory.composites, memory.cache
        );
    }
}
