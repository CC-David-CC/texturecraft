use std::sync::{Arc, Weak};
use texturecraft_compose::orm_export::OrmExport;
use texturecraft_texel::TileIdentity;

use super::CHANNEL_COUNT;

pub(super) struct ResidentInputs {
    pub(super) size: (u32, u32),
    pub(super) channels: [Option<TileIdentity>; CHANNEL_COUNT],
    pub(super) bake: Option<Weak<Vec<f32>>>,
    pub(super) tiles: wgpu::Buffer,
    pub(super) occlusion: wgpu::Buffer,
}

impl ResidentInputs {
    pub(super) fn matches(&self, input: &OrmExport<'_>) -> bool {
        self.size == (input.width, input.height)
            && self.channels.iter().zip(input.channels).all(|(identity, image)| match (identity, image) {
                (Some(identity), Some(image)) => image.matches_identity(identity),
                (None, None) => true,
                _ => false,
            })
            && match (&self.bake, input.baked_ao) {
                (Some(saved), Some(bake)) => std::ptr::eq(saved.as_ptr(), Arc::as_ptr(bake)),
                (None, None) => true,
                _ => false,
            }
    }
}
