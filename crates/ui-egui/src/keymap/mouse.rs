//! The viewports' mouse gestures: catalog commands of kind Gesture, bound to clicks like any other shortcut.

use super::button::from_egui;
use crate::i18n::tr;
use craft::keymap::{Button, Click, CommandDef, CommandKind, CommandRef, Mods, Platform, Scope};
use egui::PointerButton::{self, Middle, Primary, Secondary};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Mouse {
    Tool,
    Context,
    Rotate,
    SnapRotate,
    Translate,
    Zoom,
    Environment,
    Focus,
    TextureSet,
    Line,
    SnapLine,
    Size,
    Flow,
    StencilRotate,
    StencilSnap,
    StencilScale,
    StencilMove,
}

use Mouse::*;

impl Mouse {
    pub(super) const ALL: [Self; 17] = [
        Tool,
        Context,
        Rotate,
        SnapRotate,
        Translate,
        Zoom,
        Environment,
        Focus,
        TextureSet,
        Line,
        SnapLine,
        Size,
        Flow,
        StencilRotate,
        StencilSnap,
        StencilScale,
        StencilMove,
    ];

    pub(super) fn spec(self, platform: Platform) -> (&'static str, &'static str, PointerButton, Mods) {
        let mac = platform.is_mac();
        let pan = Mods { alt: true, ..Mods::CMD };
        match self {
            Rotate => ("mouse.rotate", "Camera rotate", Primary, Mods::ALT),
            SnapRotate => ("mouse.snapRotate", "Camera snap rotate", Primary, Mods { shift: true, ..if mac { Mods::CMD } else { Mods::ALT } }),
            Translate if mac => ("mouse.translate", "Camera translate", Primary, pan),
            Translate => ("mouse.translate", "Camera translate", Middle, Mods::ALT),
            Tool => ("mouse.tool", "Use tool", Primary, Mods::NONE),
            Context => ("mouse.context", "Context menu", Secondary, Mods::NONE),
            StencilRotate => ("mouse.stencil.rotate", "Rotate the stencil", Primary, Mods::NONE),
            StencilSnap => ("mouse.stencil.snap", "Snap stencil rotation", Primary, Mods::SHIFT),
            StencilMove => ("mouse.stencil.move", "Move the stencil", Middle, Mods::NONE),
            StencilScale => ("mouse.stencil.scale", "Scale the stencil", Secondary, Mods::NONE),
            Zoom if mac => ("mouse.zoom", "Camera zoom", Middle, Mods::NONE),
            Zoom => ("mouse.zoom", "Camera zoom", Secondary, Mods::ALT),
            Environment => ("mouse.environment", "Rotate environment", Secondary, Mods::SHIFT),
            Focus => ("mouse.focus", "Auto focus", Middle, Mods::CTRL),
            TextureSet => ("mouse.textureSet", "Select the texture set under the cursor", Secondary, pan),
            Line => ("mouse.line", "Paint a straight line", Primary, Mods::SHIFT),
            SnapLine => ("mouse.snapLine", "Draw snapped straight lines", Primary, Mods { shift: true, ..Mods::CTRL }),
            Size => ("mouse.size", "Adjust brush size and hardness", Secondary, Mods::CMD),
            Flow => ("mouse.flow", "Adjust brush flow and angle", Primary, Mods::CMD),
        }
    }

    pub(crate) fn stencil(self) -> bool {
        matches!(self, StencilRotate | StencilSnap | StencilMove | StencilScale)
    }

    /// The id of the gesture's command.
    pub(super) fn id(self) -> &'static str {
        self.spec(Platform::Windows).0
    }

    /// The gesture of the command `id`.
    pub(super) fn of(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.id() == id)
    }

    /// The clicks the gesture has before the user changes any. The stencil's follow the hold keys `stencil` (Shift
    /// added for the snapped turn).
    fn defaults(self, platform: Platform, stencil: &[craft::keymap::Chord]) -> Vec<Click> {
        let (_, _, button, mods) = self.spec(platform);
        let button = from_egui(button);
        if platform.is_mac() && matches!(self, Focus | StencilMove) {
            return Vec::new();
        }
        if self.stencil() {
            return stencil
                .iter()
                .filter_map(|hold| {
                    let mut held = hold.mods.effective(platform);
                    held.shift |= mods.shift;
                    let click = Click { mods: held, key: Some(hold.key), button };
                    click.fits().then_some(click)
                })
                .collect();
        }
        let mut defaults = vec![Click::new(mods.effective(platform), button)];
        if self == Translate && !platform.is_mac() {
            defaults.push(Click::new(Mods { alt: true, ..Mods::CMD }, Button::Primary));
        }
        defaults
    }

    /// The gesture as a catalog command, with its default clicks.
    pub(super) fn command(self, platform: Platform, stencil: &[craft::keymap::Chord]) -> CommandDef {
        let (id, label, ..) = self.spec(platform);
        let command = CommandDef::new(id, tr(label), Scope::app()).with_kind(CommandKind::Gesture);
        self.defaults(platform, stencil).into_iter().fold(command, |command, click| command.with_default(craft::keymap::Binding::new(click)))
    }

    /// The gesture's clicks in `map` as the dialog shows them, or "Unassigned".
    pub(super) fn describe(self, map: &craft::keymap::Keymap) -> String {
        let platform = map.platform();
        let clicks: Vec<String> = Self::resolve(map)[self as usize].iter().map(|click| click.display(platform)).collect();
        if clicks.is_empty() { tr("Unassigned").into() } else { clicks.join(", ") }
    }

    /// The clicks each gesture has in `map`, for the platform of the map.
    pub(super) fn resolve(map: &craft::keymap::Keymap) -> [Vec<Click>; Self::ALL.len()] {
        let platform = map.platform();
        Self::ALL.map(|action| {
            map.bindings(&CommandRef::new(action.id())).iter().filter_map(|binding| binding.trigger.as_click()).map(|click| click.effective(platform)).collect()
        })
    }
}
