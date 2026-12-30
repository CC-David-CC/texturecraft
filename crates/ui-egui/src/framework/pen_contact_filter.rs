use egui::{Context, Event, Plugin, RawInput};

use super::pen_contacts::is_pen;

/// Keeps Windows Ink from triggering egui's touchscreen behavior after the runtime tracks the contact.
pub(super) struct PenContactFilter;

impl Plugin for PenContactFilter {
    fn debug_name(&self) -> &'static str {
        "texturecraft.pen_contacts"
    }

    fn input_hook(&mut self, _: &Context, raw: &mut RawInput) {
        raw.events.retain(|event| !matches!(event, Event::Touch { id, .. } if is_pen(*id)));
    }
}
