use egui::Event;

/// One frame's worth of what waits behind a commit, replayed in the order it came.
pub(super) enum InputFrame {
    /// Events, files, and the time of the frame that brought them. Held modifiers replay as
    /// their `ModifiersChanged` events, in order.
    Raw(Vec<Event>, Vec<egui::DroppedFileHandle>, Option<f64>),
    /// App-scope commands the runtime fired (a key in any of the app's windows, a menu row), run in order once replayed.
    #[cfg(not(target_arch = "wasm32"))]
    Fired(Vec<craft::ui::runtime::commands::Fired>),
}
