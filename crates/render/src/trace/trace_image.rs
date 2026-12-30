use std::collections::TryReserveError;

use super::trace_effects;
use super::trace_pixel::TracePixel;
use super::{TraceDisplay, TraceEffects};

/// An already-denoised frame held after CPU tracing finishes so the post effects can still change.
pub struct TraceImage {
    pub(super) size: [u32; 2],
    pub(super) samples: u32,
    pub(super) pixels: Vec<TracePixel>,
    pub(super) display: TraceDisplay,
}

impl TraceImage {
    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    pub fn samples(&self) -> u32 {
        self.samples
    }

    /// Apply new effects to the same sampled image, producing opaque sRGB RGBA8 pixels.
    pub fn try_rgba8(&self, effects: TraceEffects) -> Result<Vec<u8>, TryReserveError> {
        trace_effects::encode(self.size, &TraceDisplay { effects, ..self.display }, |i| self.pixels[i])
    }
}
