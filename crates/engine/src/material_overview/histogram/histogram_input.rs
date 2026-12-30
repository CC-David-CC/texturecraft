use super::{Channel, CompareSource, ContentsOffset, StackKey};
use texturecraft_core::LevelsCurve;

/// What the selected stage reads, excluding its own remap and the stages above it.
#[derive(PartialEq)]
pub struct HistogramInput {
    pub(super) stack: StackKey,
    pub(super) placement: ContentsOffset,
    pub(super) compare: Option<(CompareSource, CompareSource, Channel, u32)>,
    pub(super) levels_components: Option<([LevelsCurve; 3], bool)>,
}
