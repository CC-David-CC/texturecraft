use serde::{Deserialize, Serialize};
use texturecraft_geom::glam::Vec2;
use texturecraft_paint::UvStamp;

use super::valid_sample;

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct RecordedUvDab(pub(super) [f32; 6], pub(super) u32);

impl RecordedUvDab {
    pub(super) fn stamp(&self) -> UvStamp {
        let [u, v, radius, angle, flow, hardness] = self.0;
        UvStamp { clip: None, center: Vec2::new(u, v), radius, angle, flow, hardness, seed: self.1, source: None }
    }

    pub(super) fn valid(&self) -> bool {
        let [u, v, radius, angle, flow, hardness] = self.0;
        valid_sample([u, v, 1.0]) && angle.is_finite() && [radius, flow, hardness].into_iter().all(|value| (0.0..=1.0).contains(&value))
    }
}
