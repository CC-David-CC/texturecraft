//! Picking a 3D generator's point on the mesh: its crosshair button arms it, the next click in the 3D view sets the point, Esc or the button again cancels

use texturecraft_engine::StackTarget;
use texturecraft_engine::core::{EffectKind, GeneratorKind, LayerId};

use crate::TextureCraftApp;

/// Which point of which generator effect the next click in the 3D view sets
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GeneratorPointPick {
    pub(crate) effect: u64,
    /// `effect.generator.pickPoint`'s point: distance, start or end
    pub(crate) point: &'static str,
}

impl GeneratorPointPick {
    /// Whether a `kind` generator has the point this pick sets
    fn belongs_to(&self, kind: GeneratorKind) -> bool {
        matches!((kind, self.point), (GeneratorKind::ThreeDDistance, "distance") | (GeneratorKind::ThreeDLinearGradient, "start" | "end"))
    }

    // PLAN: `TextureCraftApp::generator_point_pick: Option<GeneratorPointPick>` is pp.A18, owned by hub-lib
    /// Arms `pick`, or disarms it when it is the one armed
    pub(crate) fn toggle(app: &mut TextureCraftApp, pick: GeneratorPointPick) {
        app.generator_point_pick = if app.generator_point_pick == Some(pick) { None } else { Some(pick) };
    }

    /// Drops the armed pick once its effect was deselected, deleted or swapped to a kind without that point
    pub(crate) fn end_when_stale(app: &mut TextureCraftApp) {
        let Some(pick) = app.generator_point_pick else { return };
        let session = &app.session;
        let has_point = match session.doc.project.effect(LayerId(pick.effect)).map(|(_, effect)| &effect.kind) {
            Some(EffectKind::Generator(generator)) => pick.belongs_to(generator.kind),
            _ => false,
        };
        if !(has_point && session.target == StackTarget::Effect(LayerId(pick.effect))) {
            app.generator_point_pick = None;
        }
    }
}
