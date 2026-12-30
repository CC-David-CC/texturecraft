//! An output map's channel swatches: each a drop slot for the map panes' rows, with a click menu (clear, separate
//! R, G and B), a right-click menu (invert, constants, layout) and a tip that previews the file the output writes.
//! A map dropped on a swatch waits in `pending` while the menu that asks which part of it to read is open.

use std::cell::Cell;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::sync::Arc;

use craft::ui::choice::{CellMarks, Swatch, SwatchFill};
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _, Trigger};
use craft::ui::display::{Divider, Picture, PictureSize, Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::{ThumbAspect, ThumbSize};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::sections::DropAction;
use craft::ui::style::TypeRole;
use craft::ui::text::NumberField;
use egui::{Response, Ui};
use texturecraft_engine::formats::{Dest, MapSpec, SourceRef};

use super::{
    CLEARED_ALPHA, CLEARED_VALUE, CONSTANT_DRAG_SPEED, CONSTANTS, ChannelTarget, Layout, MapPreviews, PendingDrop, PlannedOutput, apply_pick, bar_of,
    clear_channel, map_lists, preview_lines, rgb_collapsed, rgb_one_map, set_constant, set_layout, source_choices, source_color, source_of, split_or_collapse,
    swatch_targets, swatch_tooltip, target_label,
};
use crate::i18n::{tr, trf};
use crate::project_form::NOT_AVAILABLE;

/// The decimals of a constant's value field, as its menu row shows it.
const CONSTANT_DECIMALS: usize = 2;

/// The salt of the preview pictures' keys, so they never meet another picture's key in the store.
const PREVIEW_KEY_SALT: &str = "texturecraft.export.map_preview";

/// What the strip reads besides the map: the file its output writes in the current texture set.
#[derive(Clone, Copy)]
pub(super) struct StripCx<'a> {
    /// The planned file of this output; `None` when it writes nothing here.
    pub(super) planned: Option<&'a PlannedOutput>,
}

/// What one pass of the strip did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct StripEdit {
    /// The map changed: a menu row ran or a drop's part was picked.
    pub(super) changed: bool,
    /// A swatch's tip showed this pass, so this output's preview pictures are wanted.
    pub(super) wanted_preview: bool,
}

/// A change a swatch's menu or drop slot asked for, applied after the strip shows, so no menu body writes the map
/// it is still reading.
#[derive(Clone, Debug, PartialEq)]
enum Action {
    Clear(ChannelTarget),
    /// Separate R, G and B toggled, with whether the swatches showed them split.
    Split(bool),
    Invert(ChannelTarget),
    Constant(ChannelTarget, f32),
    Layout(Layout),
    Dropped(ChannelTarget, SourceRef),
}

/// The strip's body result: the actions asked for and each shown target's drop slot.
#[derive(Default)]
struct StripRun {
    actions: Vec<Action>,
    slots: Vec<(ChannelTarget, Response)>,
}

/// The channel swatches of output map `index` (`map`), each in a drop slot that takes a map pane row's
/// `SourceRef`. `split` is the card's "Separate R, G and B" state; `pending` is the drop waiting for its part,
/// which the strip sets on a drop, keeps while its menu is open and clears on any close of that menu.
///
/// A frame's second pass applies only its own input: a drop and a menu row are each reported in the one pass that
/// took them (`DropAction::update`, `MenuItem`'s `ran`), so a rerun pass changes nothing.
pub(super) fn strip(
    ui: &mut Ui,
    cx: StripCx<'_>,
    map: &mut MapSpec,
    split: &mut bool,
    pending: &mut Option<PendingDrop>,
    previews: &MapPreviews,
    index: usize,
) -> StripEdit {
    let wanted = Cell::new(false);
    let shows_split = *split || !rgb_collapsed(map);
    // The body writes into `run` whichever run of the row it is: a run whose recording the row then replays returns
    // no inner value, and the menu rows and drops it took are reported in that run only. `ran` tells a pass whose
    // row did not run at all (its last run replayed) from one whose row no longer shows a swatch.
    let mut run = StripRun::default();
    let mut ran = false;
    {
        let map: &MapSpec = map;
        let targets = swatch_targets(map, *split);
        let _ = Row::new().id_salt(("export_swatches", index)).show(ui, |ui, _| {
            ran = true;
            // Each run lays the swatches out again: its slots replace an earlier run's
            run.slots.clear();
            for (slot, target) in targets.iter().copied().enumerate() {
                let Some(source) = source_of(map, target).cloned() else { continue };
                swatch(ui, &SwatchCx { cx, map, previews, index, slot, target, source, shows_split, wanted: &wanted }, &mut run);
            }
        });
    }

    let mut edit = StripEdit::default();
    for action in run.actions {
        match action {
            Action::Clear(target) => {
                clear_channel(map, target);
                edit.changed = true;
            }
            Action::Split(showed_split) => edit.changed |= split_or_collapse(map, split, showed_split),
            Action::Invert(target) => {
                let on = inverted(map, target);
                map.inverted.retain(|dest| !target.dests().contains(dest));
                if !on {
                    map.inverted.extend_from_slice(target.dests());
                }
                edit.changed = true;
            }
            Action::Constant(target, value) => {
                set_constant(map, target, value);
                edit.changed = true;
            }
            Action::Layout(layout) => {
                if layout != Layout::of(map) {
                    set_layout(map, layout);
                    edit.changed = true;
                }
            }
            Action::Dropped(target, source) => *pending = Some(PendingDrop { map: index, target, source }),
        }
    }

    // PLAN: a `pending.map` past the template's maps cannot be seen from one map's strip; outputs-w7's apply block,
    // which shows every strip, clears it as `source_channel_popup` did.
    if ran {
        edit.changed |= pending_menu(ui, map, pending, index, &run.slots);
    }
    edit.wanted_preview = wanted.get();
    edit
}

/// What one swatch shows.
struct SwatchCx<'s, 'a> {
    cx: StripCx<'a>,
    map: &'s MapSpec,
    previews: &'s MapPreviews,
    index: usize,
    slot: usize,
    target: ChannelTarget,
    source: SourceRef,
    shows_split: bool,
    wanted: &'s Cell<bool>,
}

/// Whether every channel the swatch writes is inverted.
fn inverted(map: &MapSpec, target: ChannelTarget) -> bool {
    target.dests().iter().all(|dest| map.inverted.contains(dest))
}

/// One swatch in its drop slot, then its click and right-click menus; their asks go to `run`.
fn swatch(ui: &mut Ui, shown: &SwatchCx<'_, '_>, run: &mut StripRun) {
    let (map, target, slot, source) = (shown.map, shown.target, shown.slot, &shown.source);
    let label = target_label(target);
    let inverted = inverted(map, target);
    let tooltip = swatch_tooltip(map, source, target, inverted);
    // The caption leads the accessible name ("R, Roughness, gray value"), and the inverted state is its mark's description
    let constant = matches!(source, SourceRef::Constant(_));
    // A constant has no map colour: its well is empty, and its value is the tip's.
    let fill = source_color(source).map_or(SwatchFill::Empty, SwatchFill::from);
    let bar = if constant { None } else { bar_of(target) };

    let rgb = matches!(target, ChannelTarget::Rgb | ChannelTarget::One(Dest::R | Dest::G | Dest::B));
    // The menus open from the swatch inside its slot, so an open menu is the slot's layer and the slot runs while it
    // has the focus; their rows write what they ask into `actions` in the run that took the click, which a replayed
    // run's missing inner value cannot drop.
    let actions = &mut run.actions;
    let slot_shown = DropAction::<SourceRef>::new(|_| true).id_salt(("export_swatch_slot", slot)).show(ui, |ui, _| {
        let mut well =
            Swatch::with_fill(tooltip.clone(), fill.clone()).caption(label).marks(CellMarks::default().inverted(inverted)).id_salt(("export_swatch", slot));
        if let Some(channel) = bar {
            well = well.bar(channel);
        }
        // The tip runs only while it shows: that is the "hovered" signal the preview pictures follow. A disabled
        // swatch (a built-in template) still shows it (`tooltip::run` counts the pointer over a disabled root).
        let well = well.show_with_tip(ui, |ui| {
            shown.wanted.set(true);
            tip(ui, shown, &tooltip, inverted);
        });

        let _ = Menu::new(tr("Channel")).id_salt(("export_swatch_menu", slot)).opened_by(&well.response, Trigger::Click).show(ui, |ui, _| {
            if MenuItem::new(tr("Clear channel")).show(ui).ran {
                actions.push(Action::Clear(target));
            }
            if rgb {
                // Collapsing would drop maps that R, G and B read differently.
                let mut row = MenuItem::new(tr("Separate R, G and B")).check(shown.shows_split);
                if shown.shows_split && !rgb_one_map(map) {
                    row = row.disabled_reason(tr("R, G and B can only be joined when they read the same map and are inverted alike"));
                }
                if row.show(ui).ran {
                    actions.push(Action::Split(shown.shows_split));
                }
            }
        });
        let _ = Menu::context(tr("Channel options"), &well.response).id_salt(("export_swatch_extras", slot)).show(ui, |ui, _| {
            if let Some(asked) = extras_menu(ui, map, target) {
                actions.push(asked);
            }
        });
    });
    if let Some(dropped) = slot_shown.output.dropped.clone() {
        run.actions.push(Action::Dropped(target, dropped));
    }
    run.slots.push((target, slot_shown.output.response.clone()));
}

/// TextureCraft's own swatch tools on the right click: invert, the constants, the constant's value and the output
/// map's channel layout.
fn extras_menu(ui: &mut Ui, map: &MapSpec, target: ChannelTarget) -> Option<Action> {
    let mut asked = None;
    let on = inverted(map, target);
    if MenuItem::new(tr("Invert")).check(on).tooltip(tr("Write 1 minus the value in this channel")).show(ui).ran {
        asked = Some(Action::Invert(target));
    }
    Divider::horizontal().show(ui);
    for (label, value) in CONSTANTS {
        if MenuItem::new(tr(label)).show(ui).ran {
            asked = Some(Action::Constant(target, value));
        }
    }
    if let Some(SourceRef::Constant(value)) = source_of(map, target) {
        let before = f64::from(*value);
        let mut edited = Some(before);
        let field =
            NumberField::new(tr("Constant value"), Bind::bound(&mut edited)).range(0.0..=1.0).step(CONSTANT_DRAG_SPEED).fixed_decimals(CONSTANT_DECIMALS);
        // The field's edit keeps the menu open (`MenuFieldRow` runs nothing).
        let _ = Menu::field_row(ui, tr("Value"), field);
        if let Some(edited) = edited.filter(|edited| *edited != before) {
            asked = Some(Action::Constant(target, edited.clamp(0.0, 1.0) as f32));
        }
    }
    Divider::horizontal().show(ui);
    let current = Layout::of(map);
    let _ = Menu::submenu_row(ui, tr("Layout"), |ui, _| {
        for layout in Layout::ALL {
            if MenuItem::new(tr(layout.label())).radio_mark(layout == current).show(ui).ran && layout != current {
                asked = Some(Action::Layout(layout));
            }
        }
    });
    asked
}

/// The swatch's tip: what it reads, "Inverted" when it is, then the file its output writes with, once the previews
/// hold them, the file's picture and each channel's picture, letter and source.
fn tip(ui: &mut Ui, shown: &SwatchCx<'_, '_>, tooltip: &str, inverted: bool) {
    Stack::new().show(ui, |ui, _| {
        Text::new(tooltip.to_owned()).show(ui);
        if inverted {
            Text::new(tr("Inverted")).show(ui);
        }
        Divider::horizontal().show(ui);
        let (title, details) = preview_lines(shown.cx.planned);
        // A planned file is the tip's title; why the output writes nothing reads as a note.
        if shown.cx.planned.is_some() {
            Text::new(title).role(TypeRole::BodyStrong).show(ui);
            pictures(ui, shown);
        } else {
            Text::new(title).shade(Shade::Muted).show(ui);
        }
        if let Some(details) = details {
            Text::new(details).shade(Shade::Muted).show(ui);
        }
    });
}

/// The key of output map `index`'s picture in `slot` (0 the file, then each channel after it).
fn picture_key(index: usize, slot: usize) -> u64 {
    let mut hasher = DefaultHasher::new();
    PREVIEW_KEY_SALT.hash(&mut hasher);
    (index, slot).hash(&mut hasher);
    hasher.finish()
}

/// The file's picture with each channel's grey picture, letter and source beside it; nothing until the previews
/// hold this output's pictures.
fn pictures(ui: &mut Ui, shown: &SwatchCx<'_, '_>) {
    let Some(pictures) = shown.previews.pictures.get(&shown.index) else { return };
    let (map, index) = (shown.map, shown.index);
    let revision = shown.previews.revision();
    // The pictures' aspect is height over width; a picture's is width over height.
    let aspect = ThumbAspect::from_ratio(1.0 / pictures.aspect);
    // Each picture is named for a screen reader: an unnamed one is decorative and leaves the tip without its images
    let file_name = shown.cx.planned.map(|planned| planned.file.clone()).unwrap_or_default();
    Row::new().id_salt(("export_preview", index)).show(ui, |ui, _| {
        let file = Arc::clone(&pictures.file);
        Picture::new(trf("Preview of {file}", &[("file", &file_name)]), picture_key(index, 0), move || (*file).clone())
            .revision(revision)
            .aspect(aspect)
            .extent(PictureSize::Thumb(ThumbSize::Large))
            .show(ui);
        if pictures.channels.is_empty() {
            return;
        }
        Stack::new().show(ui, |ui, _| {
            for (at, (dest, image)) in pictures.channels.iter().enumerate() {
                let target = ChannelTarget::One(*dest);
                // R, G and B read the gray swatch's source when the map has one.
                let gray = ChannelTarget::One(Dest::L);
                let source_target = match dest {
                    Dest::R | Dest::G | Dest::B if source_of(map, gray).is_some() => gray,
                    _ => target,
                };
                let fallback = SourceRef::Constant(if *dest == Dest::A { CLEARED_ALPHA } else { CLEARED_VALUE });
                let source = source_of(map, source_target).unwrap_or(&fallback);
                let line = swatch_tooltip(map, source, source_target, source_target.dests().iter().any(|dest| map.inverted.contains(dest)));
                Row::new().id_salt(("export_preview_channel", at)).show(ui, |ui, _| {
                    let image = Arc::clone(image);
                    Picture::new(trf("Preview of channel {channel}", &[("channel", &target_label(target))]), picture_key(index, at + 1), move || {
                        (*image).clone()
                    })
                    .revision(revision)
                    .aspect(aspect)
                    .extent(PictureSize::Thumb(ThumbSize::Small))
                    .show(ui);
                    Text::new(target_label(target)).role(TypeRole::BodyStrong).show(ui);
                    Text::new(line.clone()).shade(Shade::Muted).show(ui);
                });
            }
        });
    });
}

/// The menu that asks which part of a map dropped on this strip's swatch to read, hanging from that swatch's drop
/// slot. A pick fills the swatch; any close clears `pending`, as does a drop whose swatch this strip no longer shows.
/// True when the map changed.
fn pending_menu(ui: &mut Ui, map: &mut MapSpec, pending: &mut Option<PendingDrop>, index: usize, slots: &[(ChannelTarget, Response)]) -> bool {
    let Some(waiting) = pending.clone().filter(|waiting| waiting.map == index) else { return false };
    let Some((_, slot)) = slots.iter().find(|(target, _)| *target == waiting.target) else {
        *pending = None;
        return false;
    };

    let name = map_lists::name_of(&waiting.source).map_or_else(String::new, |name| tr(name).to_string());
    let question = trf("Which part of {map}?", &[("map", &name)]);
    // PLAN: the heading repeats the menu's name (M15); it keeps the question the old popup showed above its rows.
    let mut entries = vec![Entry::heading(question.clone())];
    entries.extend(source_choices(&waiting.source, waiting.target).into_iter().map(|(label, pick)| match pick {
        Some(_) => Entry::new(pick, tr(label)),
        None => Entry::new(pick, tr(label)).disabled_reason(tr(NOT_AVAILABLE)),
    }));

    let mut open = true;
    let shown = Menu::new(question).id_salt(("export_source_menu", index)).opened_by(slot, Trigger::Manual).open(Bind::bound(&mut open)).pick(ui, &entries);
    if shown.picked.is_some() || shown.closed.is_some() || !open {
        *pending = None;
    }
    let Some(Some(pick)) = shown.picked else { return false };

    apply_pick(map, waiting.target, &waiting.source, pick);
    true
}
