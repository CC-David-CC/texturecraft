use std::sync::Arc;
use texturecraft_texel::TileImage;

pub use crate::{orm_export_device::OrmExportDevice, orm_sources::OrmSources};

/// Authoritative document inputs for a same-size, linear RGB8 occlusion/roughness/metallic export.
pub struct OrmExport<'a> {
    pub width: u32,
    pub height: u32,
    /// Painted AO, roughness and metallic, in that order. Missing tiles take the channel default.
    pub channels: [Option<&'a TileImage>; 3],
    pub baked_ao: Option<&'a Arc<Vec<f32>>>,
    /// One source texel per output texel, including seam and island padding.
    pub sources: OrmSources<'a>,
    /// The RGB8 value beyond the padding distance, packed in the low three bytes.
    pub background: u32,
}
