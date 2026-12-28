//! A layer's mask copied and pasted on a layer of another texture set, through engine commands.

use serde_json::{Value, json};
use texturecraft_engine::core::{EffectKind, LayerId, MaskBackground};
use texturecraft_engine::geom::primitives;
use texturecraft_engine::{Session, execute};
use texturecraft_texel::TileImage;

fn layer(s: &mut Session) -> LayerId {
    LayerId(execute(s, "layer.add.fill", &Value::Null).unwrap()["layer"].as_u64().unwrap())
}

#[test]
fn a_pasted_mask_replaces_the_mask_of_a_layer_in_another_set_with_its_paint_and_undoes_in_one_step() {
    // Two texture sets, the second at half the size
    let mut s = Session::new_project("t", primitives::material_ball().unwrap(), "builtin:material_ball", None, 256).unwrap();
    execute(&mut s, "textureSet.resolution", &json!({"ts": 1, "resolution": 128})).unwrap();

    let source = layer(&mut s);
    execute(&mut s, "mask.add.black", &json!({"layer": source.0})).unwrap();
    let paint = LayerId(execute(&mut s, "effect.add.paint", &json!({"layer": source.0, "target": "mask"})).unwrap()["effect"].as_u64().unwrap());
    let mut pixels = TileImage::new(256, 256, 2);
    for (x, y) in (8..12).flat_map(|x| (10..14).map(move |y| (x, y))) {
        pixels.set(x, y, &[40000, 65535]);
    }
    s.doc.pixels.masks.insert(paint, pixels);
    execute(&mut s, "mask.copy", &json!({"layer": source.0})).unwrap();

    execute(&mut s, "textureSet.select", &json!({"ts": 1})).unwrap();
    let target = layer(&mut s);
    execute(&mut s, "mask.add.white", &json!({"layer": target.0})).unwrap();
    let steps = s.history_labels().len();
    execute(&mut s, "mask.paste", &json!({"layer": target.0})).unwrap();

    let mask = s.doc.project.layer(target).unwrap().mask.clone().unwrap();
    assert_eq!(mask.background, MaskBackground::Black, "the copied mask replaces the white one");
    let [pasted] = mask.effects.as_slice() else { panic!("{:?}", mask.effects) };
    assert!(matches!(pasted.kind, EffectKind::Paint) && pasted.id != paint, "the paint effect is a new one");
    let image = &s.doc.pixels.masks[&pasted.id];
    assert_eq!(image.width(), 128, "the paint fits the set it lands in");
    assert!((4..8).flat_map(|x| (5..9).map(move |y| (x, y))).any(|(x, y)| image.get(x, y)[1] > 0), "the painted texels come along");
    assert!(s.doc.project.layer(source).unwrap().mask.is_some(), "copying leaves the source mask");
    assert_eq!(s.history_labels().len(), steps + 1);

    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    let mask = s.doc.project.layer(target).unwrap().mask.clone().unwrap();
    assert_eq!((mask.background, mask.effects.len()), (MaskBackground::White, 0), "one undo puts the white mask back");
}

#[test]
fn a_mask_reading_an_image_the_session_lacks_is_refused_without_a_change() {
    let mut s = Session::new_project("t", primitives::material_ball().unwrap(), "builtin:material_ball", None, 256).unwrap();
    let source = layer(&mut s);
    execute(&mut s, "mask.add.bitmap", &json!({"layer": source.0, "alpha": "scratches"})).unwrap();
    execute(&mut s, "mask.copy", &json!({"layer": source.0})).unwrap();
    let target = layer(&mut s);

    // As in another project, where the copied mask's image was never imported
    let alpha = texturecraft_engine::paint::alphas::find("scratches").unwrap();
    s.images.remove(&texturecraft_engine::fill_alpha::resource_name(alpha));
    let pasted = execute(&mut s, "mask.paste", &json!({"layer": target.0}));

    assert!(pasted.is_err_and(|error| error.to_string().contains("import it first")));
    assert!(s.doc.project.layer(target).unwrap().mask.is_none());
}

#[test]
fn a_pasted_mask_checks_the_anchor_read_by_a_filter_input() {
    let mut session = Session::new_project("t", primitives::material_ball().unwrap(), "builtin:material_ball", None, 128).unwrap();
    let below_anchor = layer(&mut session);
    let anchor_layer = layer(&mut session);
    let anchor = execute(&mut session, "effect.add.anchor", &json!({"layer": anchor_layer.0})).unwrap()["effect"].clone();
    let source = layer(&mut session);
    execute(&mut session, "mask.add.white", &json!({"layer": source.0})).unwrap();
    let bevel = execute(&mut session, "effect.add.filter", &json!({"layer": source.0, "target": "mask", "filter": "bevelSmooth"})).unwrap()["effect"].clone();
    execute(&mut session, "layer.fill.set", &json!({"effect": bevel, "input": "distanceMap", "anchor": anchor})).unwrap();
    let above_anchor = layer(&mut session);
    execute(&mut session, "mask.copy", &json!({"layer": source.0})).unwrap();
    let history_before = session.history_labels().len();

    let refused = execute(&mut session, "mask.paste", &json!({"layer": below_anchor.0}));

    assert!(refused.is_err_and(|error| error.to_string().contains("anchor point must be on a layer below")));
    assert!(session.doc.project.layer(below_anchor).unwrap().mask.is_none());
    assert_eq!(session.history_labels().len(), history_before);

    execute(&mut session, "mask.paste", &json!({"layer": above_anchor.0})).unwrap();

    let pasted = session.doc.project.layer(above_anchor).unwrap().mask.as_ref().unwrap();
    assert_eq!(pasted.effects[0].inputs["distanceMap"].anchor().unwrap().0, anchor.as_u64().unwrap());
}
