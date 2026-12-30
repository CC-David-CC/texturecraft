//! The window runtime needs pen contacts for release recovery. Egui itself sees only the pen's pointer events.

use egui::{Event, PointerButton, Pos2, RawInput, TouchDeviceId, TouchId, TouchPhase, ViewportId};

/// Winit's Windows touch IDs come from 32-bit pointer IDs. The extra bit preserves the pen's identity while
/// TextureCraft queues input and lets craft-tablet read pressure without stripping these contact events early.
const PEN_TOUCH_ID_BIT: u64 = 1 << 63;

#[derive(Default)]
pub struct PenContacts {
    previous_pen_id: Option<u32>,
    active_contact: Option<(TouchDeviceId, TouchId, Pos2)>,
}

impl PenContacts {
    /// Marks Windows Ink contacts while the native reader still knows which pointer came from the pen.
    #[cfg(windows)]
    pub fn mark_input(&mut self, raw: &mut RawInput) {
        self.mark(raw, craft::tablet::windows_ink::pen_pointer_id());
    }

    fn mark(&mut self, raw: &mut RawInput, current_pen_id: Option<u32>) {
        if raw.viewport_id != ViewportId::ROOT {
            return;
        }

        let mut focused = raw.focused && raw.viewports.get(&ViewportId::ROOT).and_then(|viewport| viewport.focused) != Some(false);
        let mut index = 0;
        while index < raw.events.len() {
            let event = &mut raw.events[index];
            index += 1;

            // The native pointer ID can change before the active contact's final event arrives
            if let Event::Touch { device_id, id, phase, .. } = event {
                let marked_id = TouchId(id.0 | PEN_TOUCH_ID_BIT);
                let is_active =
                    *phase != TouchPhase::Start && self.active_contact.is_some_and(|(device, contact_id, _)| (device, contact_id) == (*device_id, marked_id));
                if is_active || current_pen_id.or(self.previous_pen_id).is_some_and(|pen_id| id.0 == u64::from(pen_id)) {
                    *id = marked_id;
                }
            }

            match event {
                Event::WindowFocused(gained) => {
                    focused = *gained;
                    if !focused {
                        // A new stroke can start after focus returns in this same batch
                        self.previous_pen_id = None;
                        if let Some(cancel) = self.cancel_contact() {
                            raw.events.insert(index, cancel);
                            index += 1;
                        }
                    }
                }
                Event::Touch { device_id, id, pos, phase: TouchPhase::Start, .. } if is_pen(*id) && self.active_contact.is_none() => {
                    self.active_contact = Some((*device_id, *id, *pos));
                }
                Event::Touch { device_id, id, pos, phase: TouchPhase::Move, .. } => {
                    if let Some((active_device, active_id, last_pos)) = &mut self.active_contact
                        && (*active_device, *active_id) == (*device_id, *id)
                    {
                        *last_pos = *pos;
                    }
                }
                Event::Touch { device_id, id, phase: TouchPhase::End | TouchPhase::Cancel, .. }
                    if self.active_contact.is_some_and(|(device, contact_id, _)| (device, contact_id) == (*device_id, *id)) =>
                {
                    self.active_contact = None;
                }
                Event::PointerButton { button: PointerButton::Primary, pressed: false, .. } => self.active_contact = None,
                _ => {}
            }
        }

        // A focus snapshot can be the only indication that the window lost focus
        self.previous_pen_id = if focused { current_pen_id } else { None };
        if !focused && let Some(cancel) = self.cancel_contact() {
            raw.events.push(cancel);
        }
    }

    fn cancel_contact(&mut self) -> Option<Event> {
        let (device_id, id, pos) = self.active_contact.take()?;
        Some(Event::Touch { device_id, id, phase: TouchPhase::Cancel, pos, force: None })
    }
}

pub(crate) fn is_pen(id: TouchId) -> bool {
    id.0 & PEN_TOUCH_ID_BIT != 0
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use craft::host::target::{Caps, Os, ShellInfo};
    use craft::ui::runtime::{
        InstallSpec,
        env::RootEnv,
        frame::{FrameInput, set_input},
    };
    use craft::window::system::{FakeSystem, HeldButtons};
    use egui::{Modifiers, PointerButton, TouchDeviceId, TouchPhase, pos2};
    use egui_kittest::Harness;

    use super::*;
    use crate::framework::pen_contact_filter::PenContactFilter;

    fn windows_input() -> impl FnMut(RawInput, Option<u32>) -> (bool, bool, bool) {
        let system = Arc::new(FakeSystem::new());
        system.set_buttons_held(Some(HeldButtons::NONE));
        let shell = ShellInfo::default().os(Os::Windows).caps(Caps::native(Os::Windows));
        let mut harness = Harness::builder()
            .with_context_setup(move |ctx| {
                craft::ui::runtime::install(ctx, InstallSpec::new(shell, system)).unwrap();
                ctx.add_plugin(PenContactFilter);
            })
            .build_ui_state(
                |ui, state| {
                    *state = ui.input(|input| (input.pointer.primary_down(), input.pointer.primary_released(), input.has_touch_screen()));
                },
                (false, false, false),
            );

        let mut contacts = PenContacts::default();
        move |mut raw, current_pen_id| {
            contacts.mark(&mut raw, current_pen_id);
            raw.screen_rect = harness.input().screen_rect;
            *harness.input_mut() = raw;
            set_input(&harness.ctx, FrameInput::new(RootEnv::default()));
            harness.step();
            *harness.state()
        }
    }

    fn touch(id: u32, phase: TouchPhase, pos: Pos2) -> Event {
        Event::Touch { device_id: TouchDeviceId(1), id: TouchId(u64::from(id)), phase, pos, force: Some(0.5) }
    }

    fn primary_button(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
    }

    fn input(events: Vec<Event>) -> RawInput {
        RawInput { events, ..Default::default() }
    }

    #[test]
    fn queued_pen_cancel_is_kept_after_the_native_pointer_id_disappears() {
        let mut frame = windows_input();
        let pos = pos2(20.0, 20.0);
        let pen_id = 7;

        let start = input(vec![touch(pen_id, TouchPhase::Start, pos), Event::PointerMoved(pos), primary_button(pos, true)]);
        assert_eq!(frame(start, Some(pen_id)), (true, false, false));
        assert_eq!(frame(RawInput::default(), None), (true, false, false));
        assert_eq!(frame(input(vec![touch(pen_id, TouchPhase::Cancel, pos), Event::PointerGone]), None), (false, true, false));
    }

    #[test]
    fn a_second_pen_contact_cannot_take_over_focus_loss_recovery() {
        let mut frame = windows_input();
        let pos = pos2(20.0, 20.0);
        let pointer_pen = 7;
        let second_pen = 8;

        let start = input(vec![touch(pointer_pen, TouchPhase::Start, pos), Event::PointerMoved(pos), primary_button(pos, true)]);
        assert_eq!(frame(start, Some(pointer_pen)), (true, false, false));
        assert_eq!(frame(input(vec![touch(second_pen, TouchPhase::Start, pos)]), Some(second_pen)), (true, false, false));

        assert_eq!(frame(input(vec![Event::WindowFocused(false)]), None), (false, true, false));
    }

    #[test]
    fn queued_pen_lift_stays_hidden_when_a_different_pen_is_in_range() {
        let mut frame = windows_input();
        let pos = pos2(20.0, 20.0);
        let previous_pen_id = 7;
        let next_pen_id = 8;

        let start = input(vec![touch(previous_pen_id, TouchPhase::Start, pos), Event::PointerMoved(pos), primary_button(pos, true)]);
        assert_eq!(frame(start, Some(previous_pen_id)), (true, false, false));

        let end = input(vec![touch(previous_pen_id, TouchPhase::End, pos), primary_button(pos, false), Event::PointerGone]);
        assert_eq!(frame(end, Some(next_pen_id)), (false, true, false));
    }

    #[test]
    fn refocus_before_pen_down_in_one_frame_keeps_the_new_stroke_pressed() {
        let mut frame = windows_input();
        let start_pos = pos2(20.0, 20.0);
        let moved_pos = pos2(40.0, 20.0);
        let pen_id = 7;
        frame(RawInput::default(), Some(pen_id));

        let start = input(vec![
            Event::WindowFocused(false),
            Event::WindowFocused(true),
            touch(pen_id, TouchPhase::Start, start_pos),
            Event::PointerMoved(start_pos),
            primary_button(start_pos, true),
        ]);
        assert_eq!(frame(start, Some(pen_id)), (true, false, false));
        assert_eq!(frame(input(vec![touch(pen_id, TouchPhase::Move, moved_pos), Event::PointerMoved(moved_pos)]), Some(pen_id)), (true, false, false));
        assert_eq!(frame(input(vec![touch(pen_id, TouchPhase::End, moved_pos), primary_button(moved_pos, false)]), Some(pen_id)), (false, true, false));
    }

    fn assert_focus_loss_ends_contact(lost_focus: RawInput) {
        let mut frame = windows_input();
        let pos = pos2(20.0, 20.0);
        let pen_id = 7;
        let start = || input(vec![touch(pen_id, TouchPhase::Start, pos), Event::PointerMoved(pos), primary_button(pos, true)]);
        assert!(frame(start(), Some(pen_id)).0);

        // The release can be lost when another window takes focus
        assert_eq!(frame(lost_focus, None), (false, true, false));
        assert!(!frame(input(vec![Event::PointerMoved(pos)]), None).0);

        // A new pen stroke and mouse release recovery must both remain usable
        assert!(frame(start(), Some(pen_id)).0);
        assert!(frame(input(vec![primary_button(pos, false)]), None).1);
        assert!(frame(input(vec![primary_button(pos, true)]), None).0);
        assert!(frame(RawInput::default(), None).1);
    }

    #[test]
    fn focus_loss_event_ends_contact() {
        assert_focus_loss_ends_contact(input(vec![Event::WindowFocused(false)]));
    }

    #[test]
    fn raw_focus_snapshot_ends_contact() {
        assert_focus_loss_ends_contact(RawInput { focused: false, ..Default::default() });
    }

    #[test]
    fn viewport_focus_snapshot_ends_contact() {
        let mut lost_focus = RawInput::default();
        lost_focus.viewports.get_mut(&ViewportId::ROOT).unwrap().focused = Some(false);

        assert_focus_loss_ends_contact(lost_focus);
    }

    #[test]
    fn windows_ink_stays_pressed_until_lift_without_enabling_touchscreen_behavior() {
        let mut frame = windows_input();
        let start_pos = pos2(20.0, 20.0);
        let moved_pos = pos2(40.0, 20.0);
        let pen_id = 7;

        let start = input(vec![touch(pen_id, TouchPhase::Start, start_pos), Event::PointerMoved(start_pos), primary_button(start_pos, true)]);
        assert_eq!(frame(start, Some(pen_id)), (true, false, false));
        assert_eq!(frame(input(vec![touch(pen_id, TouchPhase::Move, moved_pos), Event::PointerMoved(moved_pos)]), Some(pen_id)), (true, false, false));

        // The driver can report the pen leaving before the queued lift reaches the UI
        let end = input(vec![touch(pen_id, TouchPhase::End, moved_pos), primary_button(moved_pos, false), Event::PointerGone]);
        assert_eq!(frame(end, None), (false, true, false));
        assert_eq!(frame(input(vec![Event::PointerMoved(start_pos), primary_button(start_pos, true)]), None), (true, false, false));
        assert_eq!(frame(input(vec![Event::PointerMoved(moved_pos)]), None), (false, true, false));
        assert!(frame(input(vec![touch(pen_id, TouchPhase::Start, start_pos)]), None).2);
    }

    #[test]
    fn paint_release_admits_pen_motion_and_queues_finger_motion() {
        let project_id = 1;
        let (mut release, _worker) = crate::paint_release::tests::held(project_id, 1);
        let ctx = egui::Context::default();
        let mut contacts = PenContacts::default();
        let pos = pos2(40.0, 20.0);
        let pen_id = 7;
        let finger_id = 8;

        let mut pen_motion = input(vec![touch(pen_id, TouchPhase::Move, pos), Event::PointerMoved(pos)]);
        contacts.mark(&mut pen_motion, Some(pen_id));
        release.order_input(&mut pen_motion, &ctx, project_id);
        assert!(matches!(pen_motion.events.as_slice(), [Event::Touch { id, .. }, Event::PointerMoved(_)] if is_pen(*id)));

        let mut finger_motion = input(vec![touch(finger_id, TouchPhase::Move, pos), Event::PointerMoved(pos)]);
        contacts.mark(&mut finger_motion, Some(pen_id));
        release.order_input(&mut finger_motion, &ctx, project_id);
        assert!(finger_motion.events.is_empty());
    }
}
