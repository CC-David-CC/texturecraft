//! What the brush Alpha slot's picker offers

use craft::ui::contract::MemoProps;

/// One tile of the Alpha slot's picker: a built-in shape (held by its `BrushAlpha::label()`, which the paint crate's type cannot be hashed or keyed by), a library alpha, an image resource, or importing one
#[derive(Clone, Debug, PartialEq, Eq, Hash, MemoProps)]
pub(crate) enum AlphaChoice {
    Shape(&'static str),
    Library(&'static str),
    Image(String),
    Import,
}
