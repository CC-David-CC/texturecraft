use texturecraft_geom::glam::Vec3;

use super::{TraceDisplay, tonemap};

/// Denoised mesh radiance, mesh coverage and scene-linear environment radiance at one pixel.
#[derive(Clone, Copy)]
pub(super) struct TracePixel {
    pub scene: Vec3,
    pub coverage: f32,
    pub environment: Vec3,
}

impl TracePixel {
    pub(super) fn premultiplied(self, env_opacity: f32) -> Vec3 {
        self.scene * self.coverage + self.environment * ((1.0 - self.coverage) * env_opacity)
    }

    pub(super) fn shade(self, display: &TraceDisplay, backdrop: Vec3, glow: Vec3) -> Vec3 {
        let studio = backdrop + tonemap(glow, display);
        let background = if self.coverage < 1.0 { studio.lerp(tonemap(self.environment + glow, display), display.env_opacity.clamp(0.0, 1.0)) } else { studio };

        background.lerp(tonemap(self.scene + glow, display), self.coverage)
    }
}
