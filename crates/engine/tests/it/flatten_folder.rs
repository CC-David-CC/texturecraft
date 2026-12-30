//! Flattening a folder: a new fill layer above it reads one image per channel and its mask is baked, so the stack looks the same with the folder hidden

use serde_json::{Value, json};
use texturecraft_engine::core::{LayerId, LayerKind};
use texturecraft_engine::geom::glam::Vec2;
use texturecraft_engine::geom::primitives;
use texturecraft_engine::{Session, StackTarget, execute};

/// The test project's texture size
const RESOLUTION: u32 = 256;

/// Largest difference a flattened texel may show (16-bit images, straight values recovered from premultiplied ones)
const TOLERANCE: f32 = 4e-3;

fn session() -> Session {
    let mut s = Session::new_project("t", primitives::sphere(1.0, 48, 24), "builtin:sphere", None, RESOLUTION).unwrap();
    s.viewport = Vec2::new(400.0, 400.0);
    s.camera.yaw = 0.0;
    s.camera.pitch = 0.0;
    s.update();
    s
}

fn id(reply: Value) -> u64 {
    reply["layer"].as_u64().unwrap()
}

fn stroke(s: &mut Session, size: u32, points: [[u32; 2]; 2]) {
    execute(s, "tool.brush", &json!({"size": size, "hardness": 40})).unwrap();
    execute(s, "tool.stroke", &json!({ "points": points })).unwrap();
}

/// Every channel's composited value at every texel
fn composite(s: &mut Session) -> Vec<[f32; 3]> {
    s.update();
    let channels = s.doc.project.texture_set(0).unwrap().channel_list();
    let composite = &s.caches[0].composite;
    channels.iter().flat_map(|c| (0..composite.height).flat_map(move |y| (0..composite.resolution).map(move |x| composite.value(*c, x, y)))).collect()
}

fn largest_difference(a: &[[f32; 3]], b: &[[f32; 3]]) -> f32 {
    // `f32::max` drops a NaN operand, so a broken composite would compare as equal
    assert!(a.iter().chain(b).flatten().all(|value| value.is_finite()), "the composite holds only finite values");
    a.iter().zip(b).flat_map(|(a, b)| a.iter().zip(b).map(|(a, b)| (a - b).abs())).fold(0.0, f32::max)
}

#[test]
fn a_flattened_folder_looks_the_same_as_the_folder_and_undoes_in_one_step() {
    let mut s = session();
    id(execute(&mut s, "layer.add.fill", &json!({"color": [0.0, 0.0, 1.0], "roughness": 0.2, "height": -0.3})).unwrap());
    let below = composite(&mut s);

    // A folder over it: a masked red fill and a soft roughness stroke, with a stroke in the folder's own mask
    let folder = id(execute(&mut s, "layer.add.group", &Value::Null).unwrap());
    id(execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.2, 0.0], "roughness": 0.9, "height": 0.4})).unwrap());
    s.target = StackTarget::Mask;
    stroke(&mut s, 30, [[170, 200], [230, 200]]);
    id(execute(&mut s, "layer.add.paint", &Value::Null).unwrap());
    execute(&mut s, "tool.material", &json!({"channel": "roughness", "value": 0.6})).unwrap();
    stroke(&mut s, 20, [[200, 160], [200, 240]]);
    execute(&mut s, "layer.select", &json!({"layer": folder})).unwrap();
    s.target = StackTarget::Mask;
    stroke(&mut s, 40, [[160, 215], [240, 215]]);
    let before = composite(&mut s);

    assert!(largest_difference(&before, &below) > 0.1, "the folder shows over the layer below");

    let flat = id(execute(&mut s, "layer.flatten", &json!({"layer": folder})).unwrap());
    let after = composite(&mut s);

    assert!(matches!(s.doc.project.layer(LayerId(flat)).unwrap().kind, LayerKind::Fill(_)), "the folder becomes a fill layer");
    assert!(!s.doc.project.layer(LayerId(folder)).unwrap().visible, "the folder is hidden under it");
    assert!(s.doc.project.layer(LayerId(flat)).unwrap().mask.is_some(), "the folder's mask is baked into the new layer");
    assert!(largest_difference(&after, &before) < TOLERANCE, "{}", largest_difference(&after, &before));

    let mut reopened = Session::from_project_bytes(&s.to_project_bytes().unwrap()).unwrap();

    assert!(largest_difference(&composite(&mut reopened), &before) < TOLERANCE, "the baked images keep their coverage when reopened");

    execute(&mut s, "edit.undo", &Value::Null).unwrap();

    assert!(s.doc.project.layer(LayerId(flat)).is_err(), "one undo step removes the flattened layer");
    assert!(s.doc.project.layer(LayerId(folder)).unwrap().visible, "and shows the folder again");
}

#[test]
fn a_flattened_folder_bakes_a_mask_that_reads_the_layers_below() {
    let mut s = session();
    id(execute(&mut s, "layer.add.fill", &json!({"color": [0.0, 0.0, 1.0], "height": -0.3})).unwrap());
    id(execute(&mut s, "layer.add.paint", &Value::Null).unwrap());
    execute(&mut s, "tool.material", &json!({"channel": "height", "value": 0.6})).unwrap();
    stroke(&mut s, 40, [[160, 200], [240, 200]]);
    let folder = id(execute(&mut s, "layer.add.group", &Value::Null).unwrap());
    id(execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.2, 0.0], "height": 0.2})).unwrap());
    execute(&mut s, "mask.add.heightCombination", &json!({"layer": folder})).unwrap();
    let before = composite(&mut s);

    id(execute(&mut s, "layer.flatten", &json!({"layer": folder})).unwrap());

    assert!(largest_difference(&composite(&mut s), &before) < TOLERANCE, "{}", largest_difference(&composite(&mut s), &before));
}

/// Inside a folder, layers blending with Multiply, Screen or Overlay over the layers below the folder hide each part of the stack by a different amount: the flattened layer still shows what they did
#[test]
fn a_flattened_folder_looks_the_same_when_its_layers_blend_with_the_layers_below_it() {
    for mode in ["multiply", "screen", "overlay"] {
        let mut s = session();
        id(execute(&mut s, "layer.add.fill", &json!({"color": [0.2, 0.5, 0.8], "roughness": 0.4})).unwrap());
        let folder = id(execute(&mut s, "layer.add.group", &Value::Null).unwrap());
        let inner = id(execute(&mut s, "layer.add.fill", &json!({"color": [0.9, 0.3, 0.1], "roughness": 0.7})).unwrap());
        for channel in ["baseColor", "roughness"] {
            execute(&mut s, "layer.blend", &json!({"layer": inner, "channel": channel, "mode": mode})).unwrap();
        }
        let before = composite(&mut s);

        execute(&mut s, "layer.flatten", &json!({"layer": folder})).unwrap();

        assert!(largest_difference(&composite(&mut s), &before) < TOLERANCE, "{mode}: {}", largest_difference(&composite(&mut s), &before));
    }
}

/// A hidden folder shows nothing, so the layer it flattens into is hidden too
#[test]
fn a_hidden_folder_flattens_into_a_hidden_layer() {
    let mut s = session();
    id(execute(&mut s, "layer.add.fill", &json!({"color": [0.0, 0.0, 1.0]})).unwrap());
    let folder = id(execute(&mut s, "layer.add.group", &Value::Null).unwrap());
    id(execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.2, 0.0]})).unwrap());
    execute(&mut s, "layer.visible", &json!({"layer": folder, "visible": false})).unwrap();
    let before = composite(&mut s);

    let flat = id(execute(&mut s, "layer.flatten", &json!({"layer": folder})).unwrap());

    assert!(!s.doc.project.layer(LayerId(flat)).unwrap().visible, "the new layer is hidden like the folder");
    assert!(largest_difference(&composite(&mut s), &before) < TOLERANCE, "the image does not change");
}

/// A generator whose micro height reads an anchor point bakes as the viewport shows it
#[test]
fn a_flattened_folder_keeps_a_generators_anchor_micro_height() {
    let mut s = texturecraft_engine::sample_session(128, 64).unwrap();
    let folder = id(execute(&mut s, "layer.add.group", &Value::Null).unwrap());
    let low = id(execute(&mut s, "layer.add.fill", &json!({"height": 1.0})).unwrap());
    execute(&mut s, "mask.add.black", &json!({"layer": low})).unwrap();
    execute(&mut s, "effect.add.fill", &json!({"layer": low, "procedural": "checker", "scale": 4.0})).unwrap();
    let anchor = execute(&mut s, "effect.add.anchor", &json!({"layer": low})).unwrap()["effect"].as_u64().unwrap();
    let top = id(execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 1.0, 1.0]})).unwrap());
    execute(&mut s, "mask.add.black", &json!({"layer": top})).unwrap();
    let generator = execute(&mut s, "effect.add.generator", &json!({"layer": top, "generator": "curvature"})).unwrap()["effect"].as_u64().unwrap();
    execute(&mut s, "effect.set", &json!({"effect": generator, "microAnchor": anchor, "microAmount": 1.0})).unwrap();
    let before = composite(&mut s);

    execute(&mut s, "layer.flatten", &json!({"layer": folder})).unwrap();

    assert!(largest_difference(&composite(&mut s), &before) < TOLERANCE, "{}", largest_difference(&composite(&mut s), &before));
}

/// A folder holding this one lays its Scale and Rotation on every fill inside it: the baked images stay where they were baked
#[test]
fn a_folder_flattened_inside_a_scaled_and_turned_folder_looks_the_same() {
    let mut s = session();
    id(execute(&mut s, "layer.add.fill", &json!({"color": [0.0, 0.0, 1.0]})).unwrap());
    let outer = id(execute(&mut s, "layer.add.group", &Value::Null).unwrap());
    let inner = id(execute(&mut s, "layer.add.group", &Value::Null).unwrap());
    id(execute(&mut s, "layer.add.paint", &Value::Null).unwrap());
    stroke(&mut s, 30, [[170, 190], [230, 210]]);
    execute(&mut s, "folder.contents.set", &json!({"layer": outer, "scale": 2.0, "rotation": 45.0})).unwrap();
    let before = composite(&mut s);

    execute(&mut s, "layer.flatten", &json!({"layer": inner})).unwrap();

    assert!(largest_difference(&composite(&mut s), &before) < TOLERANCE, "{}", largest_difference(&composite(&mut s), &before));
}

/// A fill reads one image again on every UV tile, so a folder of a set with several tiles is refused instead of baked wrong
#[test]
fn flattening_a_folder_over_several_uv_tiles_is_refused() {
    let mut s = Session::new_project("t", primitives::udim_plane().unwrap(), "builtin:udim_plane", None, 128).unwrap();
    let folder = id(execute(&mut s, "layer.add.group", &Value::Null).unwrap());
    let fill = id(execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.2, 0.0]})).unwrap());
    execute(&mut s, "mask.add.black", &json!({"layer": fill})).unwrap();
    execute(&mut s, "effect.add.fill", &json!({"layer": fill, "procedural": "checker", "scale": 3.0})).unwrap();
    assert!(s.doc.project.texture_sets[0].uv_tiles.len() > 1, "the plane spans two UV tiles");
    let before = composite(&mut s);
    let steps = s.history_labels().len();

    let flattened = execute(&mut s, "layer.flatten", &json!({"layer": folder}));

    if flattened.is_ok() {
        assert!(largest_difference(&composite(&mut s), &before) < TOLERANCE, "baked wrong by {}", largest_difference(&composite(&mut s), &before));
    }
    assert!(flattened.is_err(), "refused");
    assert_eq!(s.history_labels().len(), steps, "and nothing is changed");
}

/// A flatten that fails once its images are stored keeps none of their decoded pixels
#[test]
fn a_failed_folder_flatten_keeps_no_decoded_images() {
    let mut s = session();
    let folder = id(execute(&mut s, "layer.add.group", &Value::Null).unwrap());
    id(execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.2, 0.0]})).unwrap());
    let decoded = s.images.len();

    // The new layer gets a taken id, so placing it in the stack fails after its images are in
    s.doc.project.next_id = folder;
    let flattened = execute(&mut s, "layer.flatten", &json!({"layer": folder}));

    let error = flattened.unwrap_err().to_string();
    assert!(error.contains("already exists"), "failed placing the new layer: {error}");
    assert_eq!(s.images.len(), decoded);
}

/// A child reading an anchor point of the folder's own mask keeps what it read
#[test]
fn a_flattened_folder_keeps_what_a_child_reads_from_the_folder_mask() {
    let mut s = session();
    id(execute(&mut s, "layer.add.fill", &json!({"color": [0.0, 0.0, 1.0]})).unwrap());
    let folder = id(execute(&mut s, "layer.add.group", &Value::Null).unwrap());
    let child = id(execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.2, 0.0]})).unwrap());
    execute(&mut s, "mask.add.black", &json!({"layer": folder})).unwrap();
    execute(&mut s, "effect.add.fill", &json!({"layer": folder, "target": "mask", "value": 0.4})).unwrap();
    let anchor = execute(&mut s, "effect.add.anchor", &json!({"layer": folder, "target": "mask"})).unwrap()["effect"].as_u64().unwrap();
    execute(&mut s, "mask.add.black", &json!({"layer": child})).unwrap();
    execute(&mut s, "effect.add.fill", &json!({"layer": child, "target": "mask", "anchor": anchor})).unwrap();
    let before = composite(&mut s);

    execute(&mut s, "layer.flatten", &json!({"layer": folder})).unwrap();

    assert!(largest_difference(&composite(&mut s), &before) < TOLERANCE, "{}", largest_difference(&composite(&mut s), &before));
}

/// An instance of a folder draws at its source's channel opacity, so it flattens at it
#[test]
fn a_flattened_folder_instance_keeps_the_folders_opacity() {
    let mut s = session();
    let base = id(execute(&mut s, "layer.add.fill", &json!({"color": [0.0, 0.0, 1.0]})).unwrap());
    let folder = id(execute(&mut s, "layer.add.group", &Value::Null).unwrap());
    id(execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.2, 0.0]})).unwrap());
    execute(&mut s, "layer.blend", &json!({"layer": folder, "channel": "all", "opacity": 0.25})).unwrap();

    // With the folder selected the instance would go inside it
    execute(&mut s, "layer.select", &json!({"layer": base})).unwrap();
    let instance = id(execute(&mut s, "layer.instance", &json!({"layer": folder})).unwrap());
    execute(&mut s, "layer.move", &json!({"layer": instance, "above": folder})).unwrap();
    execute(&mut s, "layer.visible", &json!({"layer": folder, "visible": false})).unwrap();
    let before = composite(&mut s);

    execute(&mut s, "layer.flatten", &json!({"layer": instance})).unwrap();

    assert!(largest_difference(&composite(&mut s), &before) < TOLERANCE, "{}", largest_difference(&composite(&mut s), &before));
}

/// Hiding a folder takes its anchor points with it, so a layer outside reading one would change: refused, nothing touched
#[test]
fn flattening_a_folder_whose_anchor_point_is_read_outside_it_is_refused() {
    let mut s = session();
    let base = id(execute(&mut s, "layer.add.fill", &json!({"color": [0.0, 0.0, 1.0]})).unwrap());
    let folder = id(execute(&mut s, "layer.add.group", &Value::Null).unwrap());
    let child = id(execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.2, 0.0], "roughness": 0.0})).unwrap());
    let anchor = execute(&mut s, "effect.add.anchor", &json!({"layer": child})).unwrap()["effect"].as_u64().unwrap();
    execute(&mut s, "layer.select", &json!({"layer": base})).unwrap();
    let reader = id(execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 1.0, 1.0]})).unwrap());
    execute(&mut s, "layer.move", &json!({"layer": reader, "above": folder})).unwrap();
    execute(&mut s, "mask.add.black", &json!({"layer": reader})).unwrap();
    execute(&mut s, "effect.add.fill", &json!({"layer": reader, "target": "mask", "anchor": anchor, "anchorChannel": "roughness"})).unwrap();
    let project = s.doc.project.clone();

    assert!(execute(&mut s, "layer.flatten", &json!({"layer": folder})).is_err());
    assert_eq!(s.doc.project, project, "nothing was added or hidden");
}

/// An instance's own mask goes with the hidden instance, and an outside layer stays on screen when only an instance of it sits in the folder
#[test]
fn flattening_is_refused_for_anchor_points_read_through_instances() {
    let mut s = session();
    let base = id(execute(&mut s, "layer.add.fill", &json!({"color": [0.0, 0.0, 1.0]})).unwrap());
    let folder = id(execute(&mut s, "layer.add.group", &Value::Null).unwrap());
    let child = id(execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.2, 0.0]})).unwrap());
    execute(&mut s, "layer.select", &json!({"layer": base})).unwrap();
    let reader = id(execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 1.0, 1.0]})).unwrap());
    execute(&mut s, "mask.add.black", &json!({"layer": reader})).unwrap();
    let read = |s: &mut Session, anchor: u64| {
        execute(s, "effect.add.fill", &json!({"layer": reader, "target": "mask", "anchor": anchor})).unwrap();
    };
    let anchor = |s: &mut Session, layer: u64, target: &str| {
        execute(s, "effect.add.anchor", &json!({"layer": layer, "target": target})).unwrap()["effect"].as_u64().unwrap()
    };

    // The anchor point sits in the instance's own mask
    execute(&mut s, "layer.select", &json!({"layer": base})).unwrap();
    let instance = id(execute(&mut s, "layer.instance", &json!({"layer": folder})).unwrap());
    execute(&mut s, "layer.move", &json!({"layer": instance, "above": folder})).unwrap();
    execute(&mut s, "layer.move", &json!({"layer": reader, "above": instance})).unwrap();
    execute(&mut s, "mask.add.white", &json!({"layer": instance})).unwrap();
    let own = anchor(&mut s, instance, "mask");
    read(&mut s, own);

    assert!(execute(&mut s, "layer.flatten", &json!({"layer": instance})).is_err(), "the instance's own anchor point is read outside it");

    // The reader is also instanced inside the folder, and reads an anchor point there
    execute(&mut s, "layer.remove", &json!({"layer": instance})).unwrap();
    execute(&mut s, "layer.select", &json!({"layer": child})).unwrap();
    execute(&mut s, "layer.instance", &json!({"layer": reader})).unwrap();
    let inside = anchor(&mut s, child, "content");
    read(&mut s, inside);

    assert!(execute(&mut s, "layer.flatten", &json!({"layer": folder})).is_err(), "the instanced layer still reads from outside");
}

/// An instance above the folder draws a reader from inside it, without the anchor point that reader reads
#[test]
fn flattening_is_refused_when_an_instance_outside_draws_a_reader_from_inside() {
    let mut s = session();
    id(execute(&mut s, "layer.add.fill", &json!({"color": [0.0, 0.0, 1.0]})).unwrap());
    let folder = id(execute(&mut s, "layer.add.group", &Value::Null).unwrap());
    let child = id(execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.2, 0.0]})).unwrap());
    let anchor = execute(&mut s, "effect.add.anchor", &json!({"layer": child})).unwrap()["effect"].as_u64().unwrap();
    let reader = id(execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 1.0, 1.0]})).unwrap());
    execute(&mut s, "mask.add.black", &json!({"layer": reader})).unwrap();
    execute(&mut s, "effect.add.fill", &json!({"layer": reader, "target": "mask", "anchor": anchor})).unwrap();
    execute(&mut s, "layer.select", &json!({"layer": child})).unwrap();
    let instance = id(execute(&mut s, "layer.instance", &json!({"layer": reader})).unwrap());
    execute(&mut s, "layer.move", &json!({"layer": instance, "above": folder})).unwrap();
    let project = s.doc.project.clone();

    assert!(execute(&mut s, "layer.flatten", &json!({"layer": folder})).is_err());
    assert_eq!(s.doc.project, project, "nothing was added or hidden");
}

/// An instance with its own mask draws the folder's children without the folder's mask and its anchor points
#[test]
fn flattening_is_refused_when_a_masked_instance_draws_a_reader_of_the_folder_mask() {
    let mut s = session();
    let base = id(execute(&mut s, "layer.add.fill", &json!({"color": [0.0, 0.0, 1.0]})).unwrap());
    let folder = id(execute(&mut s, "layer.add.group", &Value::Null).unwrap());
    let child = id(execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.2, 0.0]})).unwrap());
    execute(&mut s, "mask.add.white", &json!({"layer": folder})).unwrap();
    let anchor = execute(&mut s, "effect.add.anchor", &json!({"layer": folder, "target": "mask"})).unwrap()["effect"].as_u64().unwrap();
    execute(&mut s, "mask.add.black", &json!({"layer": child})).unwrap();
    execute(&mut s, "effect.add.fill", &json!({"layer": child, "target": "mask", "anchor": anchor})).unwrap();
    execute(&mut s, "layer.select", &json!({"layer": base})).unwrap();
    let instance = id(execute(&mut s, "layer.instance", &json!({"layer": folder})).unwrap());
    execute(&mut s, "layer.move", &json!({"layer": instance, "above": folder})).unwrap();
    execute(&mut s, "mask.add.white", &json!({"layer": instance})).unwrap();

    assert!(execute(&mut s, "layer.flatten", &json!({"layer": folder})).is_err());
}

/// A mask comparing a channel the set no longer has reads the folder's layers holding only that channel, before and after
#[test]
fn a_flattened_folder_keeps_what_its_masks_compare_in_a_removed_channel() {
    let mut s = session();
    id(execute(&mut s, "layer.add.fill", &json!({"color": [0.0, 0.0, 1.0], "height": -0.3})).unwrap());
    let folder = id(execute(&mut s, "layer.add.group", &Value::Null).unwrap());
    id(execute(&mut s, "layer.add.paint", &Value::Null).unwrap());
    execute(&mut s, "tool.material", &json!({"channel": "height", "value": 0.6})).unwrap();
    stroke(&mut s, 40, [[160, 200], [240, 200]]);
    let top = id(execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.2, 0.0], "height": 0.2})).unwrap());
    execute(&mut s, "mask.add.heightCombination", &json!({"layer": top})).unwrap();
    execute(&mut s, "textureSet.channel.remove", &json!({"channel": "height"})).unwrap();
    let before = composite(&mut s);

    execute(&mut s, "layer.flatten", &json!({"layer": folder})).unwrap();

    assert!(largest_difference(&composite(&mut s), &before) < TOLERANCE, "{}", largest_difference(&composite(&mut s), &before));
}

/// Linear dodge can take a folder's result past what an image holds, which the folder's opacity then mixes back: refused, not clipped
#[test]
fn flattening_a_folder_adding_up_past_white_is_refused() {
    // The last folder's mask hides everything it adds, so nothing is clipped
    for (added, masked, overflows) in [(0.25, false, false), (0.75, false, true), (0.75, true, false)] {
        let mut s = session();
        id(execute(&mut s, "layer.add.fill", &json!({"color": [0.2, 0.2, 0.2], "roughness": 0.5})).unwrap());
        let folder = id(execute(&mut s, "layer.add.group", &Value::Null).unwrap());
        let inner = id(execute(&mut s, "layer.add.fill", &json!({"color": [0.1, 0.1, 0.1], "roughness": added})).unwrap());
        execute(&mut s, "layer.blend", &json!({"layer": inner, "channel": "roughness", "mode": "linearDodge"})).unwrap();
        execute(&mut s, "layer.blend", &json!({"layer": folder, "channel": "all", "opacity": 0.5})).unwrap();
        if masked {
            execute(&mut s, "mask.add.black", &json!({"layer": folder})).unwrap();
        }
        let before = composite(&mut s);
        let project = s.doc.project.clone();

        let flattened = execute(&mut s, "layer.flatten", &json!({"layer": folder}));

        if flattened.is_ok() {
            assert!(largest_difference(&composite(&mut s), &before) < TOLERANCE, "baked wrong by {}", largest_difference(&composite(&mut s), &before));
        }
        assert_eq!(flattened.is_err(), overflows, "added roughness {added}, masked {masked}: {flattened:?}");
        if overflows {
            assert_eq!(s.doc.project, project, "nothing was added or hidden");
        }
    }
}
