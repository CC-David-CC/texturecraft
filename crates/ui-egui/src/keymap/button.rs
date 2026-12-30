//! The pointer buttons of egui and of the shortcut model ([`craft::keymap::Button`]).

use craft::keymap::Button;
use egui::PointerButton;

/// The shortcut model's name of an egui pointer button.
pub(super) fn from_egui(button: PointerButton) -> Button {
    match button {
        PointerButton::Primary => Button::Primary,
        PointerButton::Secondary => Button::Secondary,
        PointerButton::Middle => Button::Middle,
        PointerButton::Extra1 => Button::Extra1,
        PointerButton::Extra2 => Button::Extra2,
    }
}

/// The egui pointer button of a shortcut model's button; none for a button egui has no name for.
pub(super) fn to_egui(button: Button) -> Option<PointerButton> {
    match button {
        Button::Primary => Some(PointerButton::Primary),
        Button::Secondary => Some(PointerButton::Secondary),
        Button::Middle => Some(PointerButton::Middle),
        Button::Extra1 => Some(PointerButton::Extra1),
        Button::Extra2 => Some(PointerButton::Extra2),
        _ => None,
    }
}
