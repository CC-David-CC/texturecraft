//! A Filter effect's own rows: the family that draws a filter's parameters, and the rows every family shares

mod colour;
mod generic;
pub(crate) mod gradient;
mod light;
pub(crate) mod shape;
mod simple;
mod stylize;

use std::ops::RangeInclusive;

use craft::color_ui::ui::ColorPopoverKind;
use craft::ui::choice::{Segmented, Switch};
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _};
use craft::ui::form::{Field, FieldDecimals, SliderField, SliderFieldLayout};
use craft::ui::pickers::Select;
use craft::ui::runtime::env::{Label, UnitKind};
use craft::ui::sections::GroupBox;
use craft::ui::value_drag::{AngleDial, SliderFill};
use egui::Ui;
use serde_json::{Value, json};
use texturecraft_engine::core::{Filter, ImageInput, LayerId};
use texturecraft_engine::paint::FULL_TURN_DEGREES;

use crate::TextureCraftApp;
use crate::color_bar::color_bar;
use crate::edit_merge::last_edit;
use crate::fill_material_panel::source_card;
use crate::i18n::{tr, trf};
use crate::source_slot::SourceSlot;

/// What a filter's angle rows span, in degrees: one full turn of their dial
pub(crate) const DIAL_DEGREES: RangeInclusive<f32> = 0.0..=FULL_TURN_DEGREES;

/// One family's rows: draws them and returns `true` when `filter` is the family's, else draws nothing and returns `false`
type Family = fn(&mut Ui, &mut FilterEdit<'_>, &Filter) -> bool;

/// The families in the order [`rows`] tries them; `generic` takes every filter, so it comes last
const FAMILIES: [Family; 8] =
    [colour::rows, gradient::rows, light::rows, shape::rows, simple::rows, stylize::rows, crate::filter_transform_rows::rows, generic::rows];

/// The filter effect a sheet edits: every row's edit goes to it through `effect.set`
pub(crate) struct FilterEdit<'a> {
    /// The app the edits run on
    pub(crate) app: &'a mut TextureCraftApp,
    /// The filter effect's id
    pub(crate) effect: u64,
}

impl FilterEdit<'_> {
    /// Sets parameter `key` of the filter to `value`; `merge` folds it into the undo step the gesture opened
    pub(crate) fn set(&mut self, key: &str, value: Value, merge: bool) {
        let mut params = json!({"effect": self.effect, "merge": merge});
        params[key] = value;
        self.app.run("effect.set", params);
    }

    /// The colour bar of parameter `key` (`linear`, stored linear), its picker a window beside the panel; the bar routes its own eyedropper pick
    pub(crate) fn color(&mut self, ui: &mut Ui, key: &str, label: &str, linear: [f32; 3]) {
        if let Some(changed) = color_bar(self.app, ui, label, None, linear, ColorPopoverKind::Window) {
            self.set(key, json!(changed.color), changed.merge);
        }
    }

    /// The slot card of image input `input` (its row only, inside the card open now, when `in_card`): the source it reads, picked like a mask fill's
    pub(crate) fn input_slot(&mut self, ui: &mut Ui, input: ImageInput, in_card: bool) {
        let effect = LayerId(self.effect);
        let Some((reader, source)) = self.app.session.doc.project.effect(effect).map(|(owner, found)| (owner, found.input(&input))) else { return };
        source_card(self.app, ui, &source, &json!({"effect": self.effect}), SourceSlot::Input(input), reader, in_card);
    }
}

/// The rows of `filter`: the first family that owns it draws them
pub(crate) fn rows(ui: &mut Ui, edit: &mut FilterEdit<'_>, filter: &Filter) {
    for family in FAMILIES {
        if family(ui, edit, filter) {
            return;
        }
    }
}

/// How a choice row shows its options
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChoiceLook {
    /// Every option in view, one segment each: a few short options
    Segmented,
    /// The picked option, the others in a list it opens: many or long options
    Select,
}

/// `range` with reversed limits ordered
fn ordered(range: &RangeInclusive<f32>) -> RangeInclusive<f64> {
    let (start, end) = (f64::from(*range.start()), f64::from(*range.end()));
    start.min(end)..=start.max(end)
}

/// `range` ordered and widened to the stored `value`, so a value set outside the range still shows
fn span(range: &RangeInclusive<f32>, value: f32) -> RangeInclusive<f64> {
    let ordered = ordered(range);
    let value = f64::from(value);
    if value.is_finite() { ordered.start().min(value)..=ordered.end().max(value) } else { ordered }
}

/// The one slider of the filter rows, in `field`, filled as `fill` says; `look` adds the row's step, decimals and unit.
/// With `typed`, typing reaches that range past the track and the track stays `range` (the thumb rests at its nearer
/// end); without it the track widens to hold the stored value.
fn slider(
    ui: &mut Ui,
    field: Field<'_>,
    value: f32,
    range: &RangeInclusive<f32>,
    typed: Option<&RangeInclusive<f32>>,
    fill: SliderFill,
    look: impl Fn(SliderField<'_>) -> SliderField<'_>,
) -> Option<(f32, bool)> {
    let (track, typed) = match typed {
        Some(typed) => (ordered(range), Some(span(typed, value))),
        None => (span(range, value), None),
    };
    let mut edit = None;
    field.show(ui, |ui, _| {
        // The enclosing field shows the label and names the slider by it
        let mut control = SliderField::new(Label::Empty, Bind::given(f64::from(value)), track.clone()).layout(SliderFieldLayout::Inline).fill(fill);
        if let Some(typed) = &typed {
            control = control.typed_range(typed.clone());
        }
        let shown = look(control).show(ui);
        if let Some(found) = last_edit(ui.ctx(), &shown.edit.events) {
            edit = Some(found);
        }
    });
    edit.map(|(value, merge)| (value as f32, merge))
}

/// How a slider row's number reads beyond its track: the range typing reaches and the unit it shows
#[derive(Clone, Debug, Default)]
pub(crate) struct SliderNumber {
    /// The range typed values reach past the track; `None`: the track's range
    typed: Option<RangeInclusive<f32>>,
    /// The unit after the number; `None`: a bare number
    unit: Option<UnitKind>,
}

impl SliderNumber {
    /// Typed values reach `typed`, past the track
    pub(crate) fn typed(typed: RangeInclusive<f32>) -> Self {
        SliderNumber { typed: Some(typed), unit: None }
    }

    /// The number shows `unit`
    pub(crate) fn unit(unit: UnitKind) -> Self {
        SliderNumber { typed: None, unit: Some(unit) }
    }
}

/// A slider row in `field` over `range` showing `decimals` places and filled as `fill` says (the caller names the
/// origin: a row whose neutral value is not the track's start passes `SliderFill::From`); returns the edit and its undo-merge flag
pub(crate) fn slider_in(ui: &mut Ui, field: Field<'_>, value: f32, range: RangeInclusive<f32>, decimals: usize, fill: SliderFill) -> Option<(f32, bool)> {
    slider_ranged(ui, field, value, range, decimals, fill, SliderNumber::default())
}

/// [`slider_in`] whose number reads as `number` says: typing past the track, a unit
pub(crate) fn slider_ranged(
    ui: &mut Ui,
    field: Field<'_>,
    value: f32,
    range: RangeInclusive<f32>,
    decimals: usize,
    fill: SliderFill,
    number: SliderNumber,
) -> Option<(f32, bool)> {
    let places = i32::try_from(decimals).unwrap_or(0);
    let step = 10f64.powi(-places);
    let SliderNumber { typed, unit } = number;
    slider(ui, field, value, &range, typed.as_ref(), fill, |slider| {
        let slider = slider.step(step).field_decimals(FieldDecimals::Fixed(decimals));
        match unit {
            Some(unit) => slider.unit_kind(unit),
            None => slider,
        }
    })
}

/// A slider row named `label` over `range` showing `decimals` places and filled as `fill` says; `label` is shown as given, so pass it through `tr`
pub(crate) fn slider_row(ui: &mut Ui, label: &str, value: f32, range: RangeInclusive<f32>, decimals: usize, fill: SliderFill) -> Option<(f32, bool)> {
    slider_in(ui, Field::new(label.to_owned()), value, range, decimals, fill)
}

/// A slider row over whole numbers: the slider's own integer step rounds every proposal, so a drag that stays on `stored` opens no undo step; `label` is shown as given, so pass it through `tr`
pub(crate) fn whole_slider_row(ui: &mut Ui, label: &str, stored: f32, range: RangeInclusive<f32>) -> Option<(f32, bool)> {
    whole_slider(ui, label, stored, &range, None)
}

/// [`whole_slider_row`] whose typed values reach `typed` past the track
pub(crate) fn whole_slider_typed(ui: &mut Ui, label: &str, stored: f32, range: RangeInclusive<f32>, typed: RangeInclusive<f32>) -> Option<(f32, bool)> {
    whole_slider(ui, label, stored, &range, Some(&typed))
}

/// The whole-number slider row of [`whole_slider_row`] and [`whole_slider_typed`]
fn whole_slider(ui: &mut Ui, label: &str, stored: f32, range: &RangeInclusive<f32>, typed: Option<&RangeInclusive<f32>>) -> Option<(f32, bool)> {
    let field = Field::new(label.to_owned());
    slider(ui, field, stored, range, typed, SliderFill::Start, |slider| slider.step(1.0).pointer_model_step(1.0).field_decimals(FieldDecimals::Fixed(0)))
}

/// A foldable card titled `title` that holds `body`, open at first when `open`: the one grouping of a filter's rows
pub(crate) fn card(ui: &mut Ui, title: impl Into<Label>, open: bool, mut body: impl FnMut(&mut Ui)) {
    GroupBox::new(title, None).foldable(open).show(ui, |ui, _| body(ui));
}

/// An angle row named `label`: a slider over one turn and, at its end, a dial on the same angle; `label` is shown as given, so pass it through `tr`
pub(crate) fn angle_row(ui: &mut Ui, label: &str, degrees: f32) -> Option<(f32, bool)> {
    angle_in(ui, label, 0, degrees, DIAL_DEGREES)
}

/// An angle row named `label`, `level` child levels under the row it belongs to (0: a row of its own): a slider over
/// `range` in degrees and, at its end, a dial on the same angle; `label` is shown as given, so pass it through `tr`
pub(crate) fn angle_in(ui: &mut Ui, label: &str, level: u8, degrees: f32, range: RangeInclusive<f32>) -> Option<(f32, bool)> {
    let turn = span(&range, degrees);
    let dial_name = trf("{name} dial", &[("name", &label)]);
    let mut turned = None;
    let field = Field::new(label.to_owned()).level(level).trailing(|ui, _| {
        let shown = AngleDial::new(Bind::given(f64::from(degrees))).range(turn.clone()).label(dial_name.clone()).show(ui);
        if let Some(found) = last_edit(ui.ctx(), &shown.events) {
            turned = Some(found);
        }
    });
    // Whole degrees with the degree sign, as the old rows read ("45°")
    let slid =
        slider(ui, field, degrees, &range, None, SliderFill::Start, |slider| slider.unit_kind(UnitKind::Degrees).field_decimals(FieldDecimals::Fixed(0)));
    slid.or_else(|| turned.map(|(value, merge)| (value as f32, merge)))
}

/// A switch row named `label` (shown as given, so pass it through `tr`); returns the new state when it was flipped
pub(crate) fn toggle_row(ui: &mut Ui, label: &str, on: bool) -> Option<bool> {
    let mut flipped = None;
    Field::new(label.to_owned()).show(ui, |ui, _| {
        let shown = Switch::new(Bind::given(on)).show(ui);
        if let Some(value) = shown.events.value().copied().filter(|value| *value != on) {
            flipped = Some(value);
        }
    });
    flipped
}

/// A row named `label` (shown as given, so pass it through `tr`) choosing one of `all` (`current` now), each option named by `name` and shown as `look` says; returns the option picked
pub(crate) fn choice_row<T: Copy + PartialEq + Send + Sync + 'static>(
    ui: &mut Ui,
    label: &str,
    look: ChoiceLook,
    all: &[T],
    current: T,
    name: fn(T) -> &'static str,
) -> Option<T> {
    // PLAN: pp.A12 bounds `T: Copy + PartialEq`; `Segmented` and `Select` take `T: Value`, which also needs `Send + Sync + 'static`
    let entries: Vec<Entry<T>> = all.iter().map(|option| Entry::new(*option, tr(name(*option)))).collect();
    let label = Label::from(label.to_owned());
    let mut picked = None;
    Field::new(label.clone()).show(ui, |ui, _| {
        let shown = match look {
            ChoiceLook::Segmented => Segmented::new(label.clone(), Bind::given(current), &entries).show(ui),
            ChoiceLook::Select => Select::new(label.clone(), Bind::given(current), &entries).show(ui),
        };
        if let Some(value) = shown.events.value().copied().filter(|value| *value != current) {
            picked = Some(value);
        }
    });
    picked
}
