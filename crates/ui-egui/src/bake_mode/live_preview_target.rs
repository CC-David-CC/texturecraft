use texturecraft_engine::core::BakedMap;

/// One map of one texture set, as the map preview shows it; the preview queue's key
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct LivePreviewTarget {
    pub(crate) set: usize,
    pub(crate) map: BakedMap,
}
