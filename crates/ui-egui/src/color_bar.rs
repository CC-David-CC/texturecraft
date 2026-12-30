//! The one colour bar: a wide well showing a colour the project stores linear, with its own eyedropper beside it, which
//! opens the colour picker (beside the panel or hanging from the bar), with the project's swatches under the picker and
//! its eyedropper routed through the app's one screen pick

use craft::behavior::{EditEvent, IconId};
use craft::color_ui::ui::{ColorPicker, ColorPopover, ColorPopoverKind, PickedColor, ScreenPick, ScreenPickGesture, ShownSpace};
use craft::theme::Srgba;
use craft::ui::buttons::IconButton;
use craft::ui::choice::Swatch;
use craft::ui::contract::overlay::{Dismiss, Outside};
use craft::ui::contract::{Bind, FieldLayout, Props as _, Remember as _, SaveKey, Show as _, ShowContainer as _, Sizing};
use craft::ui::form::Field;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::runtime::env::Label;
use craft::ui::runtime::overlay::CloseReason;
use craft::ui::runtime::pointer;
use egui::{Id, Ui};
use serde_json::json;
use std::hash::Hash;

use crate::TextureCraftApp;
use crate::edit_merge::merged;
use crate::i18n::tr;

/// The picker window's size, one for every bar, kept in this run and the next
const PICKER_SIZE: SaveKey = SaveKey::new("texturecraft.color_picker_size");

/// What a bar keeps for the session: whether its picker is open
#[derive(Clone, Default)]
struct BarSession {
    open: bool,
}

/// What the bar changed this pass
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ColorEdit {
    /// The colour, linear
    pub color: [f32; 3],
    /// Whether it continues the undo step the bar's last change opened; `false` opens a step
    pub merge: bool,
    /// Whether the gesture ended with this change (a release, a typed code, a swatch, a pick): a host that does
    /// costly work per edit does it only then
    pub end: bool,
}

/// A change the Swatches row under the picker asks for
#[derive(Clone, Copy, Debug, PartialEq)]
enum SwatchEdit {
    /// A swatch was clicked: its colour (linear) becomes the bar's
    Apply([f32; 3]),
    /// Add swatch: keep the bar's colour (linear) as a project swatch
    Add([f32; 3]),
    /// A swatch's Remove (its context menu), by index
    Remove(usize),
}

/// What one run of the bar's body saw; the app is changed from it after the body, so a measuring run changes nothing
struct BarPass {
    /// The bar's persistent id: the owner of its eyedropper pick
    owner: Id,
    /// The picker's edits of this pass, as linear colours
    events: Vec<EditEvent<[f32; 3]>>,
    screen_pick: Option<ScreenPickGesture>,
    /// The bar's own eyedropper was pressed
    eyedropper: bool,
    space: Option<ShownSpace>,
    model: Option<&'static str>,
    swatch: Option<SwatchEdit>,
    /// The window closed while its eyedropper pick waited: the pick ends with it
    cancel_pick: bool,
}

/// The colour bar `label` over `linear` (the stored linear colour, shown encoded), with `description` as its hover
/// text: a click toggles its picker, which opens as `kind` says (`Window` beside the panel, titled `label`, with a Close
/// header and the size every bar shares; `Hanging` from the bar) and follows the stored colour while open. The eyedropper
/// beside the bar waits for a pick without opening the picker. The picker's space and model are the app's, one for every
/// picker. A press outside closes it and does nothing else (no stroke, no handle drag), except with Alt held (the
/// viewport's orbit, which keeps it open) or while its eyedropper pick waits (the press is the pick's);
/// Escape ends hex typing first, then a waiting pick, then the window, while Close closes it and ends the pick. The
/// Swatches row runs `swatch.add` and `swatch.remove` itself.
///
/// The change this pass: the colour, linear, whether it continues the undo step the bar's last change opened and
/// whether the gesture ended. A swatch click and a completed eyedropper pick are steps of their own
pub(crate) fn color_bar(
    app: &mut TextureCraftApp,
    ui: &mut Ui,
    label: &str,
    description: Option<&str>,
    linear: [f32; 3],
    kind: ColorPopoverKind,
) -> Option<ColorEdit> {
    let shown = Srgba::from_linear_rgb(linear);
    let label = Label::from(label.to_owned());
    let description = description.map(|text| Label::from(text.to_owned()));
    let swatches = app.session.doc.project.swatches.clone();
    let (armed, busy) = (app.screen_pick.armed(), app.screen_pick.busy());
    let space = app.picker_space;
    let setup = picker_setup(space, app.picker_model);
    let ctx = ui.ctx().clone();

    let body = Stack::new().fill_width().show(ui, |ui, cx| {
        let line = Row::new()
            .fill_width()
            .show(ui, |ui, _| {
                let mut well = Swatch::new(label.clone(), shown).id_salt(("color_bar", label.as_str())).sizing(Sizing::FillWidth);
                if let Some(description) = &description {
                    well = well.tooltip(description.clone());
                }
                let bar = well.show(ui);
                let waiting = armed == Some(ScreenPick::key(bar.response.id));
                let pick = tr("Pick color");
                let dropper = IconButton::new(IconId::new("eyedropper")).label(pick).tooltip(pick).selected(waiting).show(ui);
                (bar, waiting, dropper.clicked())
            })
            .inner;
        let (bar, waiting, eyedropper) = line?;
        let owner = bar.response.id;
        let session = cx.keep::<BarSession>();
        if bar.clicked {
            session.open = !session.open;
        }
        let was_open = session.open;
        let mut swatch = None;
        let out = ColorPopover::new(label.clone(), Bind::given(PickedColor::rgb(shown)))
            .anchor(&bar.response, Bind::bound(&mut session.open))
            .kind(kind)
            // The bar decides on an outside press itself: it asks, so the press that closes it reaches no canvas tool
            // or handle while navigation (an Alt orbit) still takes it; while its eyedropper pick waits it keeps, so
            // the press on the model is the pick's
            .dismiss(Dismiss::new().outside(if waiting { Outside::Keep } else { Outside::Ask }))
            .remember(PICKER_SIZE)
            .picker(|picker| setup(picker).eyedropper(true).eyedropper_busy(busy))
            .below(|ui| {
                if let Some(edit) = swatch_row(ui, &swatches, linear, space) {
                    swatch = Some(edit);
                }
            })
            .show(ui);

        // The pass's own modifiers, so a second pass of the frame reads what the first did
        let alt = pointer::mods(&ctx).alt;
        if out.pressed_outside && !alt && !waiting {
            session.open = false;
        }
        // Escape while the pick waits ends the pick and keeps the window; the next one closes it. Close ends both
        let closed = was_open && !session.open;
        let cancel_pick = closed && waiting;
        if cancel_pick && out.closed == Some(CloseReason::Escape) {
            session.open = true;
        }
        Some(BarPass {
            owner,
            events: out.events.map(|picked| picked.color.to_linear_rgb()).into_iter().collect(),
            screen_pick: out.screen_pick,
            eyedropper,
            space: out.space,
            model: out.model,
            swatch,
            cancel_pick,
        })
    });
    let pass = body.inner.flatten()?;

    if let Some(space) = pass.space {
        app.picker_space = space;
    }
    if let Some(model) = pass.model {
        app.picker_model = Some(model);
    }
    if pass.cancel_pick {
        app.screen_pick.cancel();
    }
    if pass.eyedropper {
        // A second press while the pick waits ends it (`ScreenPick::arm`)
        app.screen_pick.arm(pass.owner);
    }
    let mut sampled = None;
    match pass.screen_pick {
        // A second click while the pick waits ends it (`ScreenPick::arm`)
        Some(ScreenPickGesture::Clicked) => app.screen_pick.arm(pass.owner),
        // A held drag's per-pass samples are not edits: the release's colour is the one step
        Some(gesture @ ScreenPickGesture::Released { .. }) => sampled = app.screen_pick.hold(&ctx, pass.owner, gesture),
        Some(gesture) => {
            let _ = app.screen_pick.hold(&ctx, pass.owner, gesture);
        }
        None => {}
    }
    let mut applied = None;
    match pass.swatch {
        Some(SwatchEdit::Apply(color)) => applied = Some(color),
        Some(SwatchEdit::Add(color)) => {
            app.run("swatch.add", json!({"color": color}));
        }
        Some(SwatchEdit::Remove(index)) => {
            app.run("swatch.remove", json!({"index": index}));
        }
        None => {}
    }

    let committed = pass.events.iter().any(|event| matches!(event, EditEvent::Commit { .. } | EditEvent::Set { .. }));
    let cancelled = pass.events.iter().any(|event| matches!(event, EditEvent::Cancel { .. }));
    // A cancel back to the stored colour has nothing to undo
    let mut result = one_step(&merged(&ctx, &pass.events)).filter(|(color, _)| *color != linear || committed).map(|(color, merge)| ColorEdit {
        color,
        merge,
        end: committed || cancelled,
    });
    for own_step in [applied, sampled.map(Srgba::to_linear_rgb), take_picked(app, pass.owner)].into_iter().flatten() {
        result = Some(ColorEdit { color: own_step, merge: false, end: true });
    }
    result
}

/// The picker's setup for the app's shown `space` and `model`, which every picker shares; the host writes back the
/// space and model a picker reports (`ColorPopoverOutput::space`, `::model`)
pub(crate) fn picker_setup(space: ShownSpace, model: Option<&'static str>) -> impl for<'b> Fn(ColorPicker<'b>) -> ColorPicker<'b> {
    move |picker| picker.space(Bind::given(space)).shown_model(Bind::given(model))
}

/// The colour `owner`'s eyedropper pick completed with, linear, once; `owner` is the bar's persistent id, the key its
/// pick was armed with
pub(crate) fn take_picked(app: &mut TextureCraftApp, owner: impl Hash) -> Option<[f32; 3]> {
    app.screen_pick.take(owner).map(Srgba::to_linear_rgb)
}

/// One pass's merged steps as one change: the last value, continuing the open step only when every step did. A pass
/// that opens a step and moves on within it is one new step holding its last value
fn one_step(steps: &[([f32; 3], bool)]) -> Option<([f32; 3], bool)> {
    let (last, _) = steps.last()?;
    Some((*last, steps.iter().all(|(_, merge)| *merge)))
}

/// A swatch's name: its colour's hex code as the picker shows it in `space`
fn swatch_name(color: [f32; 3], space: ShownSpace) -> String {
    let shown = match space {
        ShownSpace::Linear => Srgba::from_rgb_array(color),
        _ => Srgba::from_linear_rgb(color),
    };
    // `to_hex` is already `#rrggbb`, in lowercase; a swatch reads its code in capitals
    shown.to_rgba().to_hex().to_uppercase()
}

/// The Swatches row: the project's `swatches` (linear) as wells, wrapping, then Add swatch, which keeps `current`. The
/// change a click, Add swatch or a swatch's Remove asks for
fn swatch_row(ui: &mut Ui, swatches: &[[f32; 3]], current: [f32; 3], space: ShownSpace) -> Option<SwatchEdit> {
    let mut edit = None;
    Field::new(tr("Swatches")).layout(FieldLayout::Above).show(ui, |ui, _| {
        Row::new().wrap(true).show(ui, |ui, _| {
            for (index, &color) in swatches.iter().enumerate() {
                let encoded = Srgba::from_linear_rgb(color);
                // The colour is in the id, so a swatch that moves or changes is another swatch and its open menu closes:
                // a Remove reaches only the index that still holds the colour its menu was opened on
                let well = Swatch::new(swatch_name(color, space), encoded).id_salt(("swatch", index, color.map(f32::to_bits))).show(ui);
                if well.clicked {
                    edit = Some(SwatchEdit::Apply(color));
                }
                let removed =
                    Menu::context(tr("Swatch menu"), &well.response).show(ui, |ui, _| MenuItem::new(tr("Remove swatch")).show(ui).ran).inner.unwrap_or(false);
                if removed {
                    edit = Some(SwatchEdit::Remove(index));
                }
            }
            if IconButton::new(IconId::new("plus")).label(tr("Add swatch")).tooltip(tr("Add swatch")).show(ui).clicked() {
                edit = Some(SwatchEdit::Add(current));
            }
        });
    });
    edit
}
