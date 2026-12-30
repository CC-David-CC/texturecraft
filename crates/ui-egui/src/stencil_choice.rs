//! What the Stencil slot's picker offers

/// One tile of the Stencil slot's picker: an image resource, or importing one
#[derive(Clone, Debug, PartialEq, Eq, Hash, craft::ui::contract::MemoProps)]
pub(crate) enum StencilChoice {
    Image(String),
    Import,
}
