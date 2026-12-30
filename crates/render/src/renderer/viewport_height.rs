use texturecraft_core::{HeightToNormalMethod, TextureSet};

use super::Shade;
use crate::BufferInit;

/// Height settings for one material in the 3D viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewportHeight {
    pub strength: f32,
    pub y_factor: f32,
    pub in_normal: bool,
    pub method: HeightToNormalMethod,
}

impl From<&TextureSet> for ViewportHeight {
    fn from(set: &TextureSet) -> Self {
        Self { strength: set.atlas_height_strength(), y_factor: set.atlas_height_y_factor(), in_normal: set.height_in_normal(), method: set.height_to_normal }
    }
}

impl ViewportHeight {
    pub(super) fn from_shade(shade: &Shade) -> Self {
        Self { strength: shade.height_strength, y_factor: shade.height_y_factor, in_normal: shade.height_in_normal, method: shade.height_to_normal }
    }

    pub(super) fn uniform(self, device: &wgpu::Device) -> wgpu::Buffer {
        let raw = [self.strength, self.y_factor, f32::from(u8::from(self.in_normal)), f32::from(u8::from(self.method == HeightToNormalMethod::Smooth))];
        device.buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("tc_viewport_height"),
            contents: bytemuck::bytes_of(&raw),
            usage: wgpu::BufferUsages::UNIFORM,
        })
    }
}
