//! The 3D camera's navigation: which pointer chord moves the camera which way, the drag speeds, and the wheel and
//! touch rules. The viewport tool holds a press's `NavMove` for the whole press (`Gesture::Navigate`), so a drag keeps
//! the move its press chose whatever modifiers change on the way. The 2D view navigates through its own canvas view.

use craft::behavior::{CancelReason, PointerButton, Wheel};
use craft::keymap::Mods;
use craft::ui::canvas::{CanvasTool, ToolAction, ToolContext, ToolPath, ToolPointer};
use craft::ui::primitives::Draw;
use egui::{Pos2, Rect, Vec2};

use super::view_3d::{orbit, snapped_orbit, turn_environment};
use crate::TextureCraftApp;
use crate::keymap::{Bindings, Mouse};

/// Camera turn per point of a drag (radians)
pub(crate) const ORBIT_RADIANS_PER_POINT: f32 = 0.008;

/// Camera zoom per point of a zoom drag
pub(crate) const DRAG_ZOOM_PER_POINT: f32 = 0.01;

/// Camera zoom per point of mouse wheel
const WHEEL_ZOOM_PER_POINT: f32 = 0.0025;

/// Environment light turn per point of an environment drag (degrees)
const LIGHT_DEGREES_PER_POINT: f32 = 0.5;

/// Smallest viewport the camera projects into, so a collapsed view keeps a usable aspect (points)
pub(super) const MIN_CAMERA_VIEWPORT: f32 = 16.0;

/// How one press's drag moves the 3D camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum NavMove {
    /// Slide the camera across the view (the translate bindings, the plain middle drag).
    Pan,
    /// Turn the camera about its target (the rotate binding, right drag).
    Orbit,
    /// Turn the camera in 90° steps (the snap rotate binding). `raw` is the drag's own yaw and pitch, which follow the
    /// pointer while the camera shows the nearest step; it starts from the camera at the press's first move.
    // PLAN: the contract's `SnappedOrbit { yaw, pitch }` cannot be filled by `chord`, which has no camera to start from; the raw angles are an `Option` taken from the camera on the first move, as `orbit_snap.get_or_insert` did
    SnappedOrbit {
        /// The drag's unsnapped yaw and pitch (radians); `None` until the pointer first moves.
        raw: Option<(f32, f32)>,
    },
    /// Move the camera nearer or farther (the zoom binding).
    Zoom,
    /// Turn the viewport environment (the environment binding).
    TurnEnvironment,
}

/// The move a press of `button` with `mods` held starts under the user's mouse bindings, or `None` when the press is not
/// a navigation chord. A press arrives as the default button of the gesture it is bound to (`Bindings::route_buttons`),
/// so the gesture is read from the button and the bindings together, in production's order: a pan binding, then
/// the snapped turn before the plain one on the left button; the zoom before the environment turn before the orbit on
/// the right one. On macOS the middle button zooms and never pans.
pub(crate) fn chord(bindings: &Bindings, button: PointerButton, mods: Mods) -> Option<NavMove> {
    let platform = bindings.platform();
    let mac = platform.is_mac();
    let held = mods.to_egui(platform);
    let active = |gesture| bindings.mouse(gesture, held);
    let pan = bindings.pan_button(held);
    match button {
        PointerButton::Middle if mac => active(Mouse::Zoom).then_some(NavMove::Zoom),
        PointerButton::Middle => (pan == Some(egui::PointerButton::Middle) || mods.is_none()).then_some(NavMove::Pan),
        PointerButton::Primary if pan == Some(egui::PointerButton::Primary) => Some(NavMove::Pan),
        PointerButton::Primary if active(Mouse::SnapRotate) => Some(NavMove::SnappedOrbit { raw: None }),
        PointerButton::Primary if active(Mouse::Rotate) => Some(NavMove::Orbit),
        PointerButton::Secondary if active(Mouse::Zoom) && !mac => Some(NavMove::Zoom),
        PointerButton::Secondary if active(Mouse::Environment) => Some(NavMove::TurnEnvironment),
        PointerButton::Secondary => Some(NavMove::Orbit),
        _ => None,
    }
}

/// Moves the camera by a drag of `delta` points in the 3D view `rect`, the way `mv` moves it. A press that has not
/// moved changes nothing: a click with a snapping chord leaves the camera off its steps where it was.
pub(crate) fn drag(app: &mut TextureCraftApp, mv: &mut NavMove, delta: Vec2, rect: Rect) {
    if delta == Vec2::ZERO {
        return;
    }

    // Navigating takes over from a glide in progress, which would put the camera back
    app.camera_glide = None;
    let size = rect.size();
    match mv {
        NavMove::Pan => app.session.camera.pan(delta.x / size.y, delta.y / size.y),
        NavMove::Orbit => orbit(app, delta),
        NavMove::SnappedOrbit { raw } => snapped_orbit(app, raw, delta),
        NavMove::Zoom => app.session.camera.zoom(app.ui.prefs.drag_zoom_in(delta) * DRAG_ZOOM_PER_POINT),
        NavMove::TurnEnvironment => turn_environment(&mut app.session, delta.x * LIGHT_DEGREES_PER_POINT),
    }
}

/// Moves the camera by a wheel share over the 3D view `rect`; true when the camera used it. The host offers a pass
/// only its own share (`ToolPass` carries this pass's wheel), so a second pass of a frame gets none and moves nothing.
///
/// A wheel under the zoom modifier reaches the view as `zoom` with `zoom_lines` set and never as `scroll`
/// (`runtime/egui/input.rs`, `zoom_wheel_lines`): that is the Ctrl+wheel, which sizes the brush (`brush_adjust::wheel`,
/// asked first) and leaves the camera alone. A `zoom` without lines is a trackpad pinch. The vertical scroll zooms,
/// with Shift the horizontal one too, as egui turns a Shift+wheel into a horizontal scroll. Three touch fingers pan,
/// fewer orbit, and their spread zooms; a second finger during a stroke cancels the stroke through the host's
/// `PressCancel::Gesture`, so this leaves strokes alone.
pub(crate) fn wheel(app: &mut TextureCraftApp, wheel: &Wheel, rect: Rect) -> bool {
    let mut used = false;
    let touch = wheel.touch_fingers > 0;

    // A trackpad pinch; a touch's spread arrives as `touch_zoom` instead
    let pinch = wheel.zoom;
    if !touch && wheel.zoom_lines == Vec2::ZERO && pinch.is_finite() && pinch > 0.0 && pinch != 1.0 {
        app.camera_glide = None;
        app.session.camera.zoom(pinch.ln());
        used = true;
    }

    let scroll = if wheel.mods.shift { wheel.scroll.x + wheel.scroll.y } else { wheel.scroll.y };
    if scroll.is_finite() && scroll != 0.0 {
        app.camera_glide = None;
        app.session.camera.zoom(scroll * WHEEL_ZOOM_PER_POINT * app.ui.prefs.wheel_zoom_scale());
        used = true;
    }

    if touch {
        app.camera_glide = None;
        let moved = wheel.touch_pan;
        if wheel.touch_fingers >= 3 {
            let height = rect.height();
            app.session.camera.pan(moved.x / height, moved.y / height);
        } else {
            orbit(app, moved);
        }
        if wheel.touch_zoom.is_finite() && wheel.touch_zoom > 0.0 {
            app.session.camera.zoom(wheel.touch_zoom.ln());
        }
        used = true;
    }

    used
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::f32::consts::FRAC_PI_2;

    use egui::{Event, Modifiers, PointerButton, Pos2, vec2};
    use egui_kittest::Harness;
    use serde_json::json;

    use crate::TextureCraftApp;

    /// What a chord's drag changed
    #[derive(Debug, PartialEq)]
    enum Moved {
        /// The camera turned about its target, off the 90° steps
        Orbit,
        /// The camera turned onto a 90° step in yaw and pitch
        QuarterTurn,
        /// The camera's target moved; its turn and distance stayed
        Pan,
        /// The camera's distance changed; its turn and target stayed
        Zoom,
        /// The environment turned; the camera stayed
        Environment,
    }

    /// Drag with `button` and `modifiers` from `from` by `by` in a few moves.
    fn drag(h: &mut Harness<'_, TextureCraftApp>, button: PointerButton, modifiers: Modifiers, from: Pos2, by: egui::Vec2) {
        h.event(Event::ModifiersChanged(modifiers));
        h.hover_at(from);
        h.event(Event::PointerButton { pos: from, button, pressed: true, modifiers });
        h.run_steps(2);
        for k in 1..=4 {
            h.hover_at(from + by * (k as f32 / 4.0));
            h.run_steps(1);
        }
        h.event(Event::PointerButton { pos: from + by, button, pressed: false, modifiers });
        h.event(Event::ModifiersChanged(Modifiers::NONE));
        h.run_steps(3);
    }

    #[test]
    fn each_navigation_chord_moves_the_camera_its_way_and_paints_nothing() {
        // App creation and frames both set the shared UI language
        let _language_guard = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);

        let session = texturecraft_engine::sample_session(256, 64).unwrap();
        let mut h = Harness::builder()
            .with_size(egui::vec2(1600.0, 960.0))
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|cc| TextureCraftApp::new(cc, session));
        h.run_steps(4);

        // Chords match their modifiers exactly: a drag with a modifier set no gesture is bound to (Alt and Shift on the
        // right button) is the plain orbit, as in production
        let chords = [
            (PointerButton::Middle, Modifiers::NONE, Moved::Pan),
            (PointerButton::Primary, Modifiers::CTRL | Modifiers::ALT, Moved::Pan),
            (PointerButton::Primary, Modifiers::ALT | Modifiers::SHIFT, Moved::QuarterTurn),
            (PointerButton::Primary, Modifiers::ALT, Moved::Orbit),
            (PointerButton::Secondary, Modifiers::ALT | Modifiers::SHIFT, Moved::Orbit),
            (PointerButton::Secondary, Modifiers::ALT, Moved::Zoom),
            (PointerButton::Secondary, Modifiers::SHIFT, Moved::Environment),
            (PointerButton::Secondary, Modifiers::NONE, Moved::Orbit),
        ];
        let on_step = |angle: f32| ((angle / FRAC_PI_2).round() * FRAC_PI_2 - angle).abs() < 1e-5;
        for (button, modifiers, expected) in chords {
            h.state_mut().run("camera.set", json!({"yaw": 17, "pitch": 11}));
            h.run_steps(2);
            let app = h.state();
            let (camera, environment) = (app.session.camera, app.session.doc.project.display.env_rotation);
            let history = (app.session.can_undo(), app.session.undo_label().map(str::to_owned));
            let center = app.viewport_rect.center();

            drag(&mut h, button, modifiers, center, vec2(-200.0, 20.0));

            let app = h.state();
            let after = app.session.camera;
            let turned = after.yaw != camera.yaw || after.pitch != camera.pitch;
            let (target_moved, distance_moved) = (after.target != camera.target, after.distance != camera.distance);
            let moved = if app.session.doc.project.display.env_rotation != environment {
                (after == camera).then_some(Moved::Environment)
            } else if turned && !target_moved && !distance_moved {
                Some(if on_step(after.yaw) && on_step(after.pitch) { Moved::QuarterTurn } else { Moved::Orbit })
            } else if !turned && target_moved && !distance_moved {
                Some(Moved::Pan)
            } else if !turned && !target_moved && distance_moved {
                Some(Moved::Zoom)
            } else {
                None
            };
            assert_eq!(moved, Some(expected), "{button:?} with {modifiers:?}: {camera:?} to {after:?}");
            assert_eq!((app.session.can_undo(), app.session.undo_label().map(str::to_owned)), history, "{button:?} with {modifiers:?} paints nothing");
        }
    }
}

/// The 3D view's Alt navigation as its tool host's Alt stand-in: the viewport tool leaves every Alt navigation press to
/// it, so the host knows the press only moves the view and a popup stays open over it, and an Alt drag beside a
/// popover asking about outside presses (the colour bar's) moves the camera too (`chord`, `drag`). The viewport tool
/// holds the app while the host runs, so the stand-in records its steps and [`apply`](Self::apply) moves the camera
/// after the host ran; the held move lives in the app (`ViewportToolState::alt_navigation`), across the passes of its
/// press.
pub(crate) struct AltNavigation {
    /// Whether it takes presses: not while a popup the app opened over the view is open, whose outside press only
    /// closes it, nor while the Move on model pad is held (as the viewport tool's own `takes` says)
    takes: bool,
    /// The move each Alt press starts under the bindings the pass began with: the host asks before the app is free to
    /// read them, so every Alt chord is resolved when the stand-in is built
    moves: Vec<(PointerButton, Mods, NavMove)>,
    steps: Vec<AltStep>,
}

/// One step of an Alt navigation press, in the order the host reported it.
enum AltStep {
    Press { button: PointerButton, mods: Mods, at: Pos2 },
    Move(Pos2),
    End,
}

impl AltNavigation {
    /// The stand-in for this pass of the 3D view of `app`
    pub(crate) fn new(app: &TextureCraftApp) -> Self {
        let mut moves = Vec::new();
        for button in [PointerButton::Primary, PointerButton::Middle, PointerButton::Secondary] {
            for bits in 0..8u8 {
                let mods = Mods { alt: true, cmd: bits & 1 != 0, ctrl: bits & 2 != 0, shift: bits & 4 != 0 };
                moves.extend(chord(&app.bindings, button, mods).map(|mv| (button, mods, mv)));
            }
        }
        AltNavigation { takes: !app.properties_popup.open && !crate::move_on_model::holding(app), moves, steps: Vec::new() }
    }

    fn chord(moves: &[(PointerButton, Mods, NavMove)], button: PointerButton, mods: Mods) -> Option<NavMove> {
        moves.iter().find(|(held, with, _)| *held == button && *with == mods).map(|(.., mv)| *mv)
    }

    /// Moves the camera of the 3D view `rect` by the steps the host gave the stand-in this pass.
    pub(crate) fn apply(self, app: &mut TextureCraftApp, rect: Rect) {
        let moves = self.moves;
        for step in self.steps {
            match step {
                AltStep::Press { button, mods, at } => app.viewport_tool.alt_navigation = Self::chord(&moves, button, mods).map(|mv| (mv, at)),
                AltStep::Move(at) => {
                    if let Some((mut mv, last)) = app.viewport_tool.alt_navigation.take() {
                        drag(app, &mut mv, at - last, rect);
                        app.viewport_tool.alt_navigation = Some((mv, at));
                    }
                }
                AltStep::End => app.viewport_tool.alt_navigation = None,
            }
        }
    }
}

impl CanvasTool for AltNavigation {
    fn takes(&self, button: PointerButton, mods: Mods) -> bool {
        self.takes && mods.alt && Self::chord(&self.moves, button, mods).is_some()
    }

    /// A camera chord pressed during a plain tool drag takes the drag over: the stroke ends where it is and the camera
    /// moves for the rest of the press, as production hands a tool drag to the camera
    fn takes_over(&self, button: PointerButton, mods: Mods) -> bool {
        self.takes(button, mods)
    }

    /// The Alt orbit, pan and zoom only move the camera, so a popup stays open over them (L-156c)
    fn view_only(&self) -> bool {
        true
    }

    fn press(&mut self, pointer: &ToolPointer, _: &mut ToolContext<'_>) -> ToolAction {
        self.steps.push(AltStep::Press { button: pointer.button, mods: pointer.mods, at: pointer.pos });
        ToolAction::Claimed
    }

    fn drag(&mut self, pointer: &ToolPointer, _: &mut ToolContext<'_>) {
        self.steps.push(AltStep::Move(pointer.pos));
    }

    fn release(&mut self, pointer: &ToolPointer, _: &mut ToolContext<'_>) {
        self.steps.push(AltStep::Move(pointer.pos));
        self.steps.push(AltStep::End);
    }

    /// The camera stays where the drag left it, as the viewport tool's own navigation does
    fn cancel(&mut self, _: CancelReason, _: &mut ToolContext<'_>) {
        self.steps.push(AltStep::End);
    }

    fn paint(&self, _: &Draw<'_>, _: &ToolContext<'_>) {}

    fn command_form(&self) -> ToolPath {
        ToolPath::Command("the camera.set and camera.orbit commands")
    }
}
