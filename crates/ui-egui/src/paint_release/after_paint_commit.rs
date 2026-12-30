use crate::uv_paint_point::UvPaintPoint;

/// What runs once a released stroke is recorded, and only then: a stroke whose commit fails changes none of it.
pub(crate) enum AfterPaintCommit {
    /// Nothing.
    None,
    /// An automation stroke ended: the profiler notes the stroke's end.
    Scripted,
    /// A 2D stroke ended here: the next Shift+click line starts from this point.
    UvAnchor(UvPaintPoint),
}
