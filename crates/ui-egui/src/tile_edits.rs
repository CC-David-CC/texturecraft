//! The edits one frame of the Tile Generator's controls makes

use serde_json::Value;

/// The edits one frame of the Tile Generator's controls makes: settings by command name, and whether they continue a drag
#[derive(Default)]
pub(crate) struct TileEdits {
    pub settings: serde_json::Map<String, Value>,
    pub merge: Option<bool>,
}

impl TileEdits {
    /// Records `value` for `key`; the pass's one command continues a drag only when every edit of it does
    pub(crate) fn set(&mut self, key: &str, value: Value, merge: bool) {
        self.settings.insert(key.to_string(), value);
        self.merge = Some(self.merge.unwrap_or(true) && merge);
    }
}
