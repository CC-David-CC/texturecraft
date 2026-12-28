//! Picking a layer on the mesh (R + click): the layers laying something down at a spot, top first, and selecting one of them

use serde_json::{Value, json};
use texturecraft_engine::core::{LayerId, LayerKind};
use texturecraft_engine::geom::glam::Vec2;
use texturecraft_engine::geom::primitives;
use texturecraft_engine::{Session, Solo, execute};

/// The middle of the sphere in the test viewport, where the lower paint layer is painted
const MIDDLE: [f32; 2] = [200.0, 200.0];

/// A spot on the sphere left of the middle, where only the upper paint layer is painted
const LEFT: [f32; 2] = [130.0, 200.0];

/// The test stack: (session, the fill at the bottom, a paint layer over the middle, a paint layer over the left spot above it)
fn stack() -> (Session, u64, u64, u64) {
    let mut s = Session::new_project("t", primitives::sphere(1.0, 48, 24), "builtin:sphere", None, 256).unwrap();
    s.viewport = Vec2::new(400.0, 400.0);
    s.camera.yaw = 0.0;
    s.camera.pitch = 0.0;
    let fill = id(execute(&mut s, "layer.add.fill", &json!({"color": [0.0, 0.0, 1.0]})).unwrap());
    let middle = id(execute(&mut s, "layer.add.paint", &Value::Null).unwrap());
    execute(&mut s, "tool.brush", &json!({"size": 20, "hardness": 100})).unwrap();
    execute(&mut s, "tool.stroke", &json!({"points": [[190, 200], [210, 200]]})).unwrap();
    let left = id(execute(&mut s, "layer.add.paint", &Value::Null).unwrap());
    execute(&mut s, "tool.stroke", &json!({"points": [[125, 200], [135, 200]]})).unwrap();
    s.update();
    (s, fill, middle, left)
}

fn id(reply: Value) -> u64 {
    reply["layer"].as_u64().unwrap()
}

fn click(s: &mut Session, [x, y]: [f32; 2]) -> Option<u64> {
    execute(s, "layer.pickAt", &json!({"x": x, "y": y})).ok().map(id)
}

/// The layers `layer.layersAt` lists at a spot, top first, each with the channels it changes there
fn layers_at(s: &mut Session, [x, y]: [f32; 2]) -> Vec<(u64, Vec<String>)> {
    let reply = execute(s, "layer.layersAt", &json!({"x": x, "y": y})).unwrap();
    let channels = |row: &Value| row["channels"].as_array().unwrap().iter().map(|channel| channel.as_str().unwrap().to_owned()).collect();
    reply["layers"].as_array().unwrap().iter().map(|row| (id(row.clone()), channels(row))).collect()
}

#[test]
fn a_spot_lists_the_layers_laying_something_there_top_first_and_a_pick_selects_the_one_asked_for() {
    let (mut s, fill, middle, left) = stack();
    execute(&mut s, "layer.blend", &json!({"layer": middle, "channel": "roughness", "opacity": 0.0})).unwrap();

    let listed = layers_at(&mut s, MIDDLE);
    let order: Vec<u64> = listed.iter().map(|(layer, _)| *layer).collect();
    assert_eq!(order, [middle, fill], "the layer painted elsewhere is left out; the top one comes first");
    assert!(
        !listed[0].1.contains(&"roughness".to_owned()) && listed[1].1.contains(&"roughness".to_owned()),
        "a channel at zero opacity is not among the ones the layer changes there"
    );

    assert_eq!(click(&mut s, MIDDLE), Some(middle), "a plain pick selects the top layer");
    assert_eq!(click(&mut s, MIDDLE), Some(middle), "the same spot again keeps the top layer");
    let picked = execute(&mut s, "layer.pickAt", &json!({"x": MIDDLE[0], "y": MIDDLE[1], "layer": fill})).map(id).ok();
    assert_eq!(picked, Some(fill), "a listed layer is selected when asked for");
    assert_eq!(s.selected_layer_id().map(|layer| layer.0), Some(fill));
    assert!(
        execute(&mut s, "layer.pickAt", &json!({"x": MIDDLE[0], "y": MIDDLE[1], "layer": left})).is_err(),
        "a layer not laying anything down there is refused"
    );
    assert_eq!(click(&mut s, LEFT), Some(left), "another spot picks its own top layer");
}

#[test]
fn hidden_layers_and_channels_out_of_view_lay_nothing_down() {
    let (mut s, fill, middle, _) = stack();
    execute(&mut s, "layer.blend", &json!({"layer": middle, "channel": "baseColor", "opacity": 0.0})).unwrap();
    execute(&mut s, "viewport.view", &json!({"mode": "baseColor"})).unwrap();
    assert_eq!(click(&mut s, MIDDLE), Some(fill), "in the base colour view the layer at zero base colour opacity shows nothing");

    execute(&mut s, "viewport.view", &json!({"mode": "material"})).unwrap();
    assert_eq!(click(&mut s, MIDDLE), Some(middle), "the material view counts its other channels");

    execute(&mut s, "layer.visible", &json!({"layer": middle, "visible": false})).unwrap();
    assert_eq!(click(&mut s, MIDDLE), Some(fill), "a hidden layer is skipped");
}

#[test]
fn a_pick_opens_the_collapsed_folders_holding_the_picked_layer() {
    let (mut s, _, middle, _) = stack();
    execute(&mut s, "layer.group", &json!({"layer": middle})).unwrap();
    let inner = s.selected_layer_id().unwrap();
    execute(&mut s, "layer.group", &json!({"layer": inner.0})).unwrap();
    let outer = s.selected_layer_id().unwrap();
    for folder in [inner, outer] {
        if let Some(LayerKind::Group { collapsed, .. }) = s.doc.project.layers.get_mut(&folder).map(|layer| &mut layer.kind) {
            *collapsed = true;
        }
    }

    assert_eq!(click(&mut s, MIDDLE), Some(middle));

    let open = |folder| matches!(s.doc.project.layers[&folder].kind, LayerKind::Group { collapsed: false, .. });
    assert!(open(inner) && open(outer), "both folders holding the picked layer are open");
}

/// Each height-combination mask compares with the layers below its own layer, not below another's
#[test]
fn a_height_combination_mask_is_read_against_the_layers_below_its_own_layer() {
    let (mut s, ..) = stack();
    let add = |s: &mut Session, height: f32| id(execute(s, "layer.add.fill", &json!({"color": [1.0, 1.0, 1.0], "height": height})).unwrap());
    let base = add(&mut s, 0.0);
    let lower = add(&mut s, 0.3);
    execute(&mut s, "mask.add.heightCombination", &json!({"layer": lower})).unwrap();
    let raised = add(&mut s, 0.6);
    let upper = add(&mut s, 0.9);
    execute(&mut s, "mask.add.heightCombination", &json!({"layer": upper})).unwrap();
    for layer in [base, raised] {
        execute(&mut s, "layer.blend", &json!({"layer": layer, "channel": "height", "mode": "Normal"})).unwrap();
    }
    execute(&mut s, "layer.blend", &json!({"layer": raised, "channel": "baseColor", "enabled": false})).unwrap();
    s.update();

    let listed: Vec<u64> = layers_at(&mut s, MIDDLE).into_iter().map(|(layer, _)| layer).collect();

    assert!(listed.contains(&lower), "the lower combination shows over the base: {listed:?}");
    assert!(listed.contains(&upper), "and so does the upper one: {listed:?}");
}

#[test]
fn a_pick_of_something_that_is_not_a_layer_id_is_refused() {
    let (mut s, ..) = stack();
    let selected = s.selected_layer();

    let reply = execute(&mut s, "layer.pickAt", &json!({"x": MIDDLE[0], "y": MIDDLE[1], "layer": "fill"}));

    assert!(reply.is_err(), "not silently replaced by the top layer: {reply:?}");
    assert_eq!(s.selected_layer(), selected);
}

#[test]
fn a_soloed_layer_is_the_only_one_listed_and_picked() {
    let (mut s, fill, ..) = stack();
    s.set_solo(Some(Solo { layer: LayerId(fill), ignore_mask: false }));
    s.update();

    let order: Vec<u64> = layers_at(&mut s, MIDDLE).iter().map(|(layer, _)| *layer).collect();

    assert_eq!(order, [fill], "the layers solo hides are not on screen");
    assert_eq!(click(&mut s, MIDDLE), Some(fill));
}

#[test]
fn a_folder_instance_is_listed_once_and_picks_its_own_row() {
    let mut s = Session::new_project("t", primitives::material_ball().unwrap(), "builtin:material_ball", None, 128).unwrap();
    s.viewport = Vec2::splat(400.0);
    let folder = id(execute(&mut s, "layer.add.group", &Value::Null).unwrap());
    id(execute(&mut s, "layer.add.fill", &json!({"color": [0.5, 0.1, 0.1]})).unwrap());
    id(execute(&mut s, "layer.add.fill", &json!({"roughness": 0.25})).unwrap());
    let instance = id(execute(&mut s, "layer.instance", &json!({"layer": folder, "ts": 1})).unwrap());
    s.update();
    let point = (100..300)
        .step_by(10)
        .flat_map(|y| (100..300).step_by(10).map(move |x| [x as f32, y as f32]))
        .find(|point| {
            s.texel_under(Vec2::from(*point), s.viewport).is_some_and(|(ts, (x, y))| {
                let gbuf = &s.caches[ts].gbuf;
                ts == 1 && gbuf.surface(&s.mesh, (y * gbuf.width + x) as usize).is_some()
            })
        })
        .expect("a covered texel of the ball's second texture set");

    let listed = layers_at(&mut s, point);
    let picked = click(&mut s, point);

    assert_eq!(listed.iter().map(|(layer, _)| *layer).collect::<Vec<_>>(), [instance]);
    assert!(listed[0].1.iter().any(|channel| channel == "baseColor"));
    assert!(listed[0].1.iter().any(|channel| channel == "roughness"));
    assert_eq!(picked, Some(instance));
    assert_eq!(s.ts(), 1);
    assert_eq!(s.selected_layer(), Some(LayerId(instance)));
}

#[test]
fn a_layer_pick_passes_through_hidden_texture_sets() {
    let rear = primitives::sphere(1.0, 48, 24);
    let mut mesh = rear.clone();
    for position in &mut mesh.positions {
        position.z += 2.5;
    }

    mesh.append(&rear).unwrap();
    let mut s = Session::new_project("t", mesh, "builtin:sphere", None, 128).unwrap();
    s.viewport = Vec2::splat(400.0);
    s.camera.yaw = 0.0;
    s.camera.pitch = 0.0;
    let near = id(execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap());
    execute(&mut s, "textureSet.select", &json!({"ts": 1})).unwrap();
    let far = id(execute(&mut s, "layer.add.fill", &json!({"color": [0.0, 0.0, 1.0]})).unwrap());
    s.update();
    assert_eq!(click(&mut s, MIDDLE), Some(near), "the visible near sphere owns this pixel");

    execute(&mut s, "textureSet.visible", &json!({"ts": 0, "visible": false})).unwrap();
    let listed = layers_at(&mut s, MIDDLE);
    let picked = click(&mut s, MIDDLE);

    assert_eq!(listed.iter().map(|(layer, _)| *layer).collect::<Vec<_>>(), [far]);
    assert_eq!(picked, Some(far));
    assert_eq!(s.ts(), 1);
}
