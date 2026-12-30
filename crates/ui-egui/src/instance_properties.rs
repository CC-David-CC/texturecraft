//! Properties of an instance: INSTANCE OF, the card of the layer it draws (a click goes to it), or a missing layer where the source is gone

use craft::layers::ui::thumbs::{LayerThumb, ThumbContents};
use craft::ui::contract::{Props as _, Show as _, ShowContainer as _};
use craft::ui::list::{ListRow, ThumbSize};
use craft::ui::sections::Section;
use egui::Ui;
use serde_json::json;
use texturecraft_engine::core::{Layer, LayerId, Project};

use crate::TextureCraftApp;
use crate::i18n::tr;
use crate::layers_panel::LayerKey;

/// The properties of instance `layer`: where it draws from
pub(crate) fn instance_properties(app: &mut TextureCraftApp, ui: &mut Ui, layer: &Layer) {
    let Some(source) = layer.instance_source() else { return };
    let project = &app.session.doc.project;
    let missing = !project.layers.contains_key(&source);
    let name = project.layers.get(&source).map_or_else(|| tr("Missing layer").to_string(), |source_layer| source_layer.name.clone());

    // A missing source has no texture set left; the instance's own names where it was
    let set = set_name(project, if missing { layer.id } else { source });
    // The picture shows the channel the Layers panel shows, as every layer picture does
    let key = LayerThumb::pixels(LayerKey(source), ThumbContents::EntireDocument);
    let shown = &*app;

    let mut clicked = false;
    Section::new(tr("Instance of")).id_salt(("instance_properties", layer.id.0)).show(ui, |ui, _| {
        let row = ListRow::new(name.clone()).detail(set.clone()).enabled(!missing).thumb(ThumbSize::Medium, |cx, rect| {
            if !missing {
                crate::layers_panel::thumbs::paint(shown, cx, rect, &key);
            }
        });
        clicked = row.show(ui).response.clicked();
    });
    if clicked {
        app.run("layer.select", json!({"layer": source.0, "target": "content"}));
    }
}

/// The name of the texture set holding `layer`, empty when none does
fn set_name(project: &Project, layer: LayerId) -> String {
    project.locate(layer).and_then(|(set_index, _, _)| project.texture_sets.get(set_index)).map(|texture_set| texture_set.name.clone()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use craft::layers::ui::thumbs::{LayerThumb, ThumbContents};
    use serde_json::json;
    use texturecraft_engine::core::LayerId;

    use crate::docking::Panel;
    use crate::layers_panel::LayerKey;
    use crate::layers_panel::thumbs::picture;

    /// The side the test asks the source's picture at
    const PICTURE_SIDE: f32 = 40.0;

    #[test]
    fn the_source_card_renders_its_picture_while_layers_is_closed() {
        // Long enough for the render worker on a busy machine
        const ATTEMPTS: usize = 500;
        const WAIT: Duration = Duration::from_millis(10);
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut harness = crate::frame_gizmo::tests::ball_app(false);
        let source = harness.state_mut().run("layer.add.fill", json!({})).unwrap()["layer"].as_u64().unwrap();
        let instance = harness.state_mut().run("layer.instance", json!({"layer": source})).unwrap()["layer"].as_u64().unwrap();
        harness.state_mut().run("layer.select", json!({"layer": instance, "target": "content"})).unwrap();
        harness.state_mut().ui.dock.close(Panel::Layers);
        let key = LayerThumb::pixels(LayerKey(LayerId(source)), ThumbContents::EntireDocument);
        let ctx = harness.ctx.clone();

        let rendered = (0..ATTEMPTS).any(|_| {
            harness.step();
            let fresh = picture(harness.state(), &ctx, key.clone(), PICTURE_SIDE).is_some();
            if !fresh {
                std::thread::sleep(WAIT);
            }
            fresh
        });

        assert!(!harness.state().ui.dock.is_open(Panel::Layers), "Layers stays closed");
        assert!(rendered, "the Instance card's source picture renders without the Layers panel");
    }
}
