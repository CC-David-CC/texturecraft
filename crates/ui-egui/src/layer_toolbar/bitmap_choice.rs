/// What the bitmap picker offers: Import..., an image resource, a library alpha
#[derive(Clone, Debug, PartialEq, Eq, Hash, craft::ui::contract::MemoProps)]
pub(super) enum BitmapChoice {
    Import,
    Image(String),
    Alpha(&'static str),
}
