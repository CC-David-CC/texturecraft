use std::collections::BTreeMap;

use texturecraft_engine::Session;
use texturecraft_engine::core::LayerId;

use crate::levels_display::LevelsDisplay;

/// Non-default Levels tabs belong to live content effects in the current project.
#[derive(Default)]
pub(crate) struct LevelsTabChoices {
    project_id: u64,
    revision: u64,
    choices: BTreeMap<LayerId, (LayerId, LevelsDisplay)>,
}

impl LevelsTabChoices {
    pub(crate) fn sync(&mut self, session: &Session) {
        if self.project_id != session.project_id {
            self.choices.clear();
            self.project_id = session.project_id;
        }

        if self.revision == session.revision {
            return;
        }

        self.revision = session.revision;

        // Check only the owning layer, even when Properties is hidden
        self.choices.retain(|effect_id, (owner, _)| {
            session.project().layers.get(owner).is_some_and(|layer| layer.content_effects.iter().any(|effect| effect.id == *effect_id))
        });
    }

    pub(crate) fn selected(&mut self, session: &Session, effect: LayerId) -> LevelsDisplay {
        // A menu can replace the project after the frame's logic pass
        self.sync(session);
        self.choices.get(&effect).map(|&(_, display)| display).unwrap_or_default()
    }

    pub(crate) fn remember(&mut self, owner: LayerId, effect: LayerId, display: LevelsDisplay) {
        if display == LevelsDisplay::default() {
            self.choices.remove(&effect);
        } else {
            self.choices.insert(effect, (owner, display));
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::TextureCraftApp;
    use egui::accesskit::{Role, Toggled};
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    use serde_json::json;
    use texturecraft_engine::{execute, geom::primitives};

    #[test]
    fn tab_choices_follow_live_effects_even_when_properties_is_hidden() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut session = Session::new_project("Levels", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        let layer = execute(&mut session, "layer.add.fill", &json!({})).unwrap()["layer"].as_u64().unwrap();
        let mut add = || execute(&mut session, "effect.add.levels", &json!({"target": "content"})).unwrap()["effect"].as_u64().unwrap();
        let (first, second) = (add(), add());
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1600.0, 960.0))
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|context| TextureCraftApp::new(context, session));
        harness.run_steps(4);

        for (effect, tab) in [(first, "R"), (second, "G")] {
            harness.state_mut().run("layer.select", json!({"layer": layer, "target": effect})).unwrap();
            harness.run_steps(2);

            harness.get_by_role_and_label(Role::RadioButton, tab).click_accesskit();
            harness.run_steps(2);
        }

        assert_eq!(harness.state().levels_tabs.choices.len(), 2);

        let ctx = harness.ctx.clone();
        crate::menus::invoke(harness.state_mut(), &ctx, "window.toggle_panels");
        harness.run_steps(2);
        harness.state_mut().run("effect.remove", json!({"effect": second})).unwrap();
        harness.run_steps(2);

        assert_eq!(harness.state().levels_tabs.choices.len(), 1, "only the first effect remains");

        crate::menus::invoke(harness.state_mut(), &ctx, "window.toggle_panels");
        harness.run_steps(2);
        harness.state_mut().run("layer.select", json!({"layer": layer, "target": first})).unwrap();
        harness.run_steps(2);

        assert_eq!(harness.get_by_role_and_label(Role::RadioButton, "R").accesskit_node().toggled(), Some(Toggled::True));

        harness.state_mut().run("project.new", json!({"mesh": "plane", "resolution": 128})).unwrap();
        harness.run_steps(2);

        assert!(harness.state().levels_tabs.choices.is_empty());
    }
}
