use super::{Binding, CommandRef};

/// Viewport modes that last while their key is down. These never run a command on release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hold {
    PickLayer,
    Stencil,
    CloneSource,
    IgnoreStencil,
    Resume,
}

impl Hold {
    pub(super) const ALL: [Self; 5] = [Self::PickLayer, Self::Stencil, Self::CloneSource, Self::IgnoreStencil, Self::Resume];

    pub(super) fn binding(self) -> Binding {
        let (id, label, default) = match self {
            Self::PickLayer => ("ui.pickLayer", "Hold and click to pick a layer", None),
            Self::Stencil => ("ui.hold.stencil", "Transform stencil", Some("S")),
            Self::CloneSource => ("ui.hold.clone", "Set clone source", Some("V")),
            Self::IgnoreStencil => ("ui.hold.ignoreStencil", "Ignore stencil mask", Some("N")),
            Self::Resume => ("ui.hold.resume", "Resume previous stroke", Some("A")),
        };
        Binding { id, group: "Viewport", label, default }
    }

    /// The chord the hold has before the user changes it.
    pub(super) fn default_chord(self, platform: craft::keymap::Platform) -> Option<craft::keymap::Chord> {
        super::default_for(&self.binding(), platform).and_then(super::parse)
    }

    pub(super) fn keys(map: &craft::keymap::Keymap) -> [Vec<craft::keymap::Chord>; Self::ALL.len()] {
        Self::ALL.map(|action| map.bindings(&CommandRef::new(action.binding().id)).iter().filter_map(|binding| binding.trigger.chord()).collect())
    }
}
