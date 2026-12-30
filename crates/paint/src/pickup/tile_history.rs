use crate::StampSource;

#[derive(Clone, Debug)]
pub(super) struct TileHistory {
    pub(super) tile: [u32; 2],
    pub(super) source: Option<StampSource>,
    pub(super) center: [f32; 2],
}
