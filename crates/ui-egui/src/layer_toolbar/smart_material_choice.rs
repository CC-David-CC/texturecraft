//! A pick of the Layers toolbar's smart material picker

use std::path::PathBuf;

/// A built-in smart material by id, or one the user saved, by file
#[derive(Clone, Debug, PartialEq, Eq, Hash, craft::ui::contract::MemoProps)]
pub(super) enum SmartMaterialChoice {
    BuiltIn(&'static str),
    Saved(PathBuf),
}
