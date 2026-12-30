use super::{BTreeSet, LayerId};

#[derive(Default, PartialEq)]
pub(super) struct PaintChanges {
    pub(super) content: BTreeSet<LayerId>,
    pub(super) masks: BTreeSet<LayerId>,
}

impl PaintChanges {
    pub(super) fn is_empty(&self) -> bool {
        self.content.is_empty() && self.masks.is_empty()
    }
}
