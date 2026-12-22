//! Bake Mode presentation; persisted settings live in core and edits use engine commands

pub(crate) mod bake_bar; // PLAN: bake_bar.rs is written by bake-w2; the furniture reaches `bar`, `status`, `warnings_line` and `card` through this line
pub(crate) mod bake_checks;
mod bake_map_checks;
mod bake_paint_brush;
mod bake_paint_tool;
mod bake_set_selection;
mod bake_setting_edits;
pub(crate) mod bake_visualization_panel;
mod bake_visualization_toggles;
mod common_settings;
mod live_preview;
mod live_preview_target;
mod map_preview_fold;
mod preview_input;
mod running_preview;
pub use bake_paint_brush::BakePaintBrush;
pub(crate) use bake_set_selection::BakeSetSelection;
pub(crate) use live_preview::LivePreview;
// PLAN: assumed `pub(crate) struct BakeStroke` in viewport-w10's bake_paint_tool.rs (decision 44: bake-w4 re-exports it)
pub(crate) use bake_paint_tool::{BakePaintMap, BakePaintTool, BakeStroke};
pub use bake_visualization_toggles::BakeVisualizationToggles;
pub(crate) mod failed_maps_line;
mod map_settings;
mod map_thumbnails;
mod mesh_map_bakers;
pub(crate) use map_preview_fold::MapPreviewFold;
pub use map_thumbnails::MapThumbnails;
pub(crate) mod set_picker;
mod set_picker_purpose;
mod set_picker_row;

use std::cell::Cell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::RangeInclusive;

use bake_map_checks::BakeMapChecks;
use bake_setting_edits::BakeSettingEdits;
use craft::behavior::{EditEvent, EditEvents, IconId, Mixed, Value as EditValue};
use craft::ui::bars::BreadcrumbBar;
use craft::ui::buttons::IconButton;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, BodyCx, Entry, Props, Show as _, ShowContainer as _, Sizing, TooltipSpec};
use craft::ui::form::{Field, FieldDecimals, SliderField};
use craft::ui::layout_components::Row;
use craft::ui::pickers::Select;
use craft::ui::sections::{GroupBox, Panel};
use craft::ui::text::TextField;
use egui::Ui;
use serde::Serialize;
use serde_json::{Value, json};
use texturecraft_engine::Session;
use texturecraft_engine::bake::{BakeDistanceLimits, settings_patch};
use texturecraft_engine::core::{BakeSettings, BakeSyncGroup, BakedMap, CageType};

use crate::TextureCraftApp;
use crate::edit_merge;
use crate::i18n::tr;

/// Whether the high poly shows its matching error for `session`'s selected texture set: the automatic cage has no distances to fall short, as in the reference
pub(crate) fn matching_error_applies(session: &Session) -> bool {
    session.doc.project.texture_sets.get(session.ts()).is_none_or(|set| set.bake.cage.kind != CageType::Automatic)
}

/// What a pass of controls did to the live preview: a value moved, or a gesture ended
#[derive(Clone, Copy, Default)]
pub(super) struct Gesture {
    /// Some control reported an `Update`
    pub(super) updated: bool,
    /// Some control reported a `Commit` or `Cancel`
    pub(super) ended: bool,
}

/// The edits one pass of a settings panel's controls reported, and the rows' shared look.
/// Every settings row goes through here, so the merge rule, the live-preview hand-off and the greyed look each live once.
pub(super) struct Edits {
    /// Where the gestures' undo records live ([`edit_merge::merged`])
    ctx: egui::Context,
    /// The command `merge` flag of each value step of the pass
    merges: Vec<bool>,
    gesture: Gesture,
    /// While set, rows are disabled; the inner text is the reason their tooltip gives
    grey: Option<Option<&'static str>>,
    /// The texture sets a Shift pick selected besides the active one, if any
    selection: Option<RangeInclusive<usize>>,
    /// The other selected sets' settings and the fields edited explicitly for them
    explicit: BakeSettingEdits,
    /// Where the fields of the controls drawn now sit in the settings patch (`maps.ao.parameters`); empty for whole settings
    prefix: String,
    /// The selection the fields edit: when it changes, a value typed and not yet committed is discarded, so it never
    /// reaches the sets selected after it
    target: u64,
}

impl Edits {
    fn new(ctx: egui::Context, session: &Session, selection: Option<RangeInclusive<usize>>, target: u64) -> Self {
        Edits {
            ctx,
            merges: Vec::new(),
            gesture: Gesture::default(),
            grey: None,
            selection,
            explicit: BakeSettingEdits::new(session),
            prefix: String::new(),
            target,
        }
    }

    /// The Shift range of texture sets the edits go to, when there is one
    pub(super) fn selection(&self) -> Option<&RangeInclusive<usize>> {
        self.selection.as_ref()
    }

    /// Keeps `model` of each other selected set, so fields can show where the sets differ
    pub(super) fn capture_other_sets(&mut self, session: &Session, model: impl FnMut(&BakeSettings) -> Value) {
        self.explicit.capture_other_sets(session, self.selection.as_ref(), model);
    }

    /// Whether the edits reach other texture sets than the active one
    pub(super) fn in_range(&self) -> bool {
        self.explicit.in_range()
    }

    /// How far the panel's distances may reach on the loaded mesh
    pub(super) fn distance_limits(&self) -> BakeDistanceLimits {
        self.explicit.distance_limits
    }

    /// Runs `body` with its fields placed under `prefix` in the settings patch
    pub(super) fn prefixed<R>(&mut self, prefix: String, body: impl FnOnce(&mut Self) -> R) -> R {
        let before = std::mem::replace(&mut self.prefix, prefix);
        let result = body(self);
        self.prefix = before;
        result
    }

    /// Whether another selected set holds something else than `value` at `field`
    pub(super) fn is_mixed(&self, field: &str, value: impl Serialize) -> bool {
        self.explicit.is_mixed(field, value)
    }

    /// Whether `differs` holds for another selected set's value at `field`
    pub(super) fn any_other(&self, field: &str, differs: impl Fn(&Value) -> bool) -> bool {
        self.explicit.any_other(field, differs)
    }

    /// Sends `value` to every selected set, even those that already hold the active set's value
    pub(super) fn set(&mut self, field: &str, value: impl Serialize) {
        self.explicit.set(&self.prefix, field, value);
    }

    /// The Position map's mode was picked: each selected set keeps its own axis or takes X
    pub(super) fn set_position_mode(&mut self, one_axis: bool) {
        self.explicit.position_one_axis = Some(one_axis);
    }

    /// The output size lock was toggled: each selected set's height follows its width or keeps its own value
    pub(super) fn set_output_size_linked(&mut self, linked: bool) {
        self.explicit.output_size_linked = Some(linked);
    }

    /// `value` as a field shows it: mixed while the selected sets differ at `field`
    fn shown<T: Clone + Serialize>(&self, field: &str, value: &T) -> Mixed<T> {
        if self.is_mixed(field, value) { Mixed::Mixed } else { Mixed::Same(value.clone()) }
    }

    /// Takes the value of `events` the pass ends with, noting its merge flags and gesture kinds
    pub(super) fn record<T: EditValue>(&mut self, events: &EditEvents<T>) -> Option<T> {
        let list: Vec<EditEvent<T>> = events.iter().cloned().collect();
        for event in &list {
            match event {
                EditEvent::Update { .. } => self.gesture.updated = true,
                EditEvent::Commit { .. } | EditEvent::Cancel { .. } => self.gesture.ended = true,
                _ => {}
            }
        }
        let steps = edit_merge::merged(&self.ctx, &list);
        self.merges.extend(steps.iter().map(|(_, merge)| *merge));
        steps.into_iter().last().map(|(value, _)| value)
    }

    /// Adds the merge flags of controls drawn elsewhere (the bakers list)
    pub(super) fn flags(&mut self, flags: impl IntoIterator<Item = bool>) {
        self.merges.extend(flags);
    }

    /// Draws `body` greyed while `applies` is false; the reason shows as the rows' disabled tooltip
    pub(super) fn greyed<R>(&mut self, applies: bool, reason: Option<&'static str>, body: impl FnOnce(&mut Self) -> R) -> R {
        let before = self.grey;
        if !applies && before.is_none() {
            self.grey = Some(reason);
        }
        let result = body(self);
        self.grey = before;
        result
    }

    /// Settings that belong to the one above: boxed under it, greyed while it rules them out
    pub(super) fn dependent(&mut self, ui: &mut Ui, applies: bool, title: &'static str, mut body: impl FnMut(&mut Edits, &mut Ui)) {
        self.greyed(applies, None, |edits| {
            GroupBox::new(title, None).show(ui, |ui, _| body(&mut *edits, ui));
        });
    }

    /// `control` with the greyed look in force
    pub(super) fn dress<C: Props>(&self, control: C) -> C {
        match self.grey {
            None => control,
            Some(None) => control.enabled(false),
            Some(Some(reason)) => control.enabled(false).tooltip(TooltipSpec::new(reason).disabled_text(reason)),
        }
    }

    /// The setting at `field` as a drop-down over `options`; whether a pick set `value`
    pub(super) fn choice<T: EditValue + Serialize>(
        &mut self,
        ui: &mut Ui,
        field: &str,
        label: &'static str,
        value: &mut T,
        options: &[(T, &'static str)],
    ) -> bool {
        let shown = self.shown(field, &*value);
        if !self.pick(ui, label, shown, value, options) {
            return false;
        }
        self.set(field, value.clone());
        true
    }

    /// A drop-down over `options` showing `shown`, under its visible `label`; whether a pick set `value`
    pub(super) fn pick<T: EditValue>(&mut self, ui: &mut Ui, label: &'static str, shown: Mixed<T>, value: &mut T, options: &[(T, &'static str)]) -> bool {
        let entries: Vec<Entry<T>> = options.iter().map(|(option, name)| Entry::new(option.clone(), *name)).collect();
        let mut events = None;
        // The select names itself only to assistive tech: the field prints the label beside it
        let _ = Field::new(label).sizing(Sizing::FillWidth).enabled(self.grey.is_none()).show(ui, |ui, _| {
            events = Some(self.dress(Select::new(label, Bind::given(shown.clone()), &entries)).show(ui).events);
        });
        events.is_some_and(|events| self.take(&events, value))
    }

    /// The setting at `field` as a check box; whether the click set `value`. A mixed box turns on
    pub(super) fn check(&mut self, ui: &mut Ui, field: &str, label: &'static str, value: &mut bool) -> bool {
        let shown = self.shown(field, &*value);
        let events = self.dress(Checkbox::new(Bind::given(shown)).label(label)).show(ui).events;
        if !self.take(&events, value) {
            return false;
        }
        self.set(field, *value);
        true
    }

    /// The setting at `field` as a text field; whether an edit set `value`
    pub(super) fn text(&mut self, ui: &mut Ui, field: &str, label: &'static str, value: &mut String) -> bool {
        let events = self.dress(TextField::new(label, Bind::given(value.clone())).edit_target(self.target)).show(ui).events;
        if !self.take(&events, value) {
            return false;
        }
        self.set(field, value.clone());
        true
    }

    /// A chain toggle; whether the click changed `linked`
    pub(super) fn link(&mut self, ui: &mut Ui, label: &'static str, linked: &mut bool, enabled: bool) -> bool {
        let toggle = craft::ui::text::link_toggle(label, Bind::given(*linked)).enabled(enabled);
        let events = self.dress(toggle).show(ui).edit.events;
        self.take(&events, linked)
    }

    /// A slider with a number field over `range`, which widens to hold a shown value outside it; `decimals` is also its step
    pub(super) fn slider(
        &self,
        ui: &mut Ui,
        label: &'static str,
        shown: Mixed<f64>,
        range: RangeInclusive<f64>,
        decimals: usize,
        round_trip_f32: bool,
    ) -> EditEvents<f64> {
        let (low, high) = (range.start().min(*range.end()), range.start().max(*range.end()));
        let track = match &shown {
            Mixed::Same(value) => low.min(*value)..=high.max(*value),
            Mixed::Mixed => low..=high,
        };
        let step = 10f64.powi(-i32::try_from(decimals).unwrap_or(0));
        let field = SliderField::new(label, Bind::given(shown), track)
            .step(step)
            .field_decimals(FieldDecimals::Fixed(decimals))
            .round_trip_f32(round_trip_f32)
            // The app applies the value rounded to the field's decimals: the drag emits that value itself, so the
            // bound value matches what was emitted (an f32 field's step is not a track grid on its own)
            .pointer_model_step(step)
            .edit_target(self.target);
        self.dress(field).show(ui).edit.events
    }

    /// The decimal setting at `field`; whether an edit set `value`, rounded to `decimals` and kept in `range`
    pub(super) fn number(&mut self, ui: &mut Ui, field: &str, label: &'static str, value: &mut f32, range: RangeInclusive<f32>, decimals: usize) -> bool {
        let track = f64::from(*range.start())..=f64::from(*range.end());
        let shown = if self.is_mixed(field, *value) { Mixed::Mixed } else { Mixed::Same(f64::from(*value)) };
        let events = self.slider(ui, label, shown, track.clone(), decimals, true);
        let Some(picked) = self.record(&events) else { return false };
        *value = kept(picked, &track, decimals) as f32;
        self.set(field, *value);
        true
    }

    /// The whole-number setting at `field`; whether an edit set `value`, kept in `range`
    pub(super) fn integer(&mut self, ui: &mut Ui, field: &str, label: &'static str, value: &mut u32, range: RangeInclusive<u32>) -> bool {
        let track = f64::from(*range.start())..=f64::from(*range.end());
        let shown = if self.is_mixed(field, *value) { Mixed::Mixed } else { Mixed::Same(f64::from(*value)) };
        let events = self.slider(ui, label, shown, track.clone(), 0, false);
        let Some(picked) = self.record(&events) else { return false };
        *value = kept(picked, &track, 0) as u32;
        self.set(field, *value);
        true
    }

    fn take<T: EditValue>(&mut self, events: &EditEvents<T>, value: &mut T) -> bool {
        match self.record(events) {
            Some(picked) => {
                *value = picked;
                true
            }
            None => false,
        }
    }
}

/// `value` rounded to `decimals` places and kept in `range`, as a control's edits are, typed or dragged; unlike
/// `clamp`, a reversed or NaN range never panics
fn kept(value: f64, range: &RangeInclusive<f64>, decimals: usize) -> f64 {
    let scale = 10f64.powi(i32::try_from(decimals).unwrap_or(0));
    let (low, high) = (range.start().min(*range.end()), range.start().max(*range.end()));
    ((value * scale).round() / scale).max(low).min(high)
}

/// A crumb of the Mesh Map Settings strip: a texture set or a map
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Crumb {
    Set(usize),
    Map(BakedMap),
}

/// The Mesh Map Bakers panel: which maps bake and which one Mesh Map Settings shows
pub fn mesh_map_bakers_panel(app: &mut TextureCraftApp, ui: &mut Ui) {
    // Kept across body runs, as the settings are, so a rerun of the pass keeps the checks the first run edited
    let mut checks: Option<BakeMapChecks> = None;
    edit_settings(app, ui, tr("Mesh Map Bakers"), None, None, |app, ui, settings, edits| {
        let selection = edits.selection().cloned();
        let checks = checks.get_or_insert_with(|| BakeMapChecks::new(&app.session, settings, selection.as_ref()));
        edits.flags(mesh_map_bakers::show(app, ui, settings, checks, selection.as_ref()));
        checks.patch()
    });
}

/// The Mesh Map Settings panel: the breadcrumb, then the selected map's parameters
pub fn mesh_map_settings_panel(app: &mut TextureCraftApp, ui: &mut Ui) {
    let Some(texture_set) = app.session.doc.project.texture_sets.get(app.session.ts()) else { return };

    let selected = selected_map(app.ui.selected_baked_map, &texture_set.bake);
    let active = app.session.ts();
    let names: Vec<String> = app.session.doc.project.texture_sets.iter().map(|set| set.name.clone()).collect();

    let crumbs = [
        Entry::new(Crumb::Set(active), names.get(active).cloned().unwrap_or_default()),
        Entry::new(Crumb::Map(selected), tr(crate::i18n::baked_map_label(selected))),
    ];
    let menus = vec![
        names.iter().enumerate().map(|(index, name)| Entry::new(Crumb::Set(index), name.clone())).collect::<Vec<_>>(),
        BakedMap::ALL.into_iter().map(|map| Entry::new(Crumb::Map(map), tr(crate::i18n::baked_map_label(map)))).collect::<Vec<_>>(),
    ];
    let has_parameters = map_settings::has_parameters(selected);
    let picked = Cell::new(None::<Crumb>);
    let restore = Cell::new(false);

    // The strip holds copies only: the body owns the app
    let mut strip = |ui: &mut Ui, _: &mut BodyCx<'_>| {
        Row::new().show(ui, |ui, _| {
            if let Some(crumb) = BreadcrumbBar::with_menus(tr("Mesh map"), &crumbs, &menus).show(ui).picked {
                picked.set(Some(crumb));
            }
            if has_parameters && IconButton::new(IconId::new("clock-counter-clockwise")).label(tr("Restore Defaults")).show(ui).response.clicked() {
                restore.set(true);
            }
        });
    };
    let gesture = edit_settings(app, ui, tr("Mesh Map Settings"), Some(BakeSyncGroup::Map(selected)), Some(&mut strip), |app, ui, settings, edits| {
        if has_parameters {
            edits.capture_other_sets(&app.session, |settings| settings.maps.parameters_json(selected));
        }
        map_settings::show(ui, edits, selected, &mut settings.maps, restore.replace(false))
    });

    match picked.get() {
        Some(Crumb::Set(index)) => {
            app.run("textureSet.select", json!({ "ts": index }));
        }
        Some(Crumb::Map(map)) => app.ui.selected_baked_map = Some(map),
        None => {}
    }

    // Other changes reach the preview through its check of what its picture was made from
    if gesture.updated {
        live_preview::slider_dragged(app);
    }
    if gesture.ended {
        live_preview::gesture_ended(app);
    }
}

/// Once a frame: the map preview follows the selected map and takes its finished bakes
pub(crate) fn poll_live_preview(app: &mut TextureCraftApp) {
    live_preview::poll(app);
}

/// The Common Settings panel: output, high poly, cage and skew settings
pub fn common_settings_panel(app: &mut TextureCraftApp, ui: &mut Ui) {
    edit_settings(app, ui, tr("Bake Settings"), Some(BakeSyncGroup::Common), None, |app, ui, settings, edits| {
        edits.capture_other_sets(&app.session, common_settings::model);
        common_settings::show(app, ui, edits, settings)
    });
}

/// What the settings fields edit: the project, its mesh, its sets, the active set and the Shift range
fn draft_target(session: &Session, selection: Option<&RangeInclusive<usize>>) -> u64 {
    let mut hasher = DefaultHasher::new();
    (session.project_id, session.mesh_id, session.set_count(), session.ts(), selection).hash(&mut hasher);
    hasher.finish()
}

/// The map whose settings show: the chosen one, else the first enabled map, else Normal
pub(super) fn selected_map(selection: Option<BakedMap>, settings: &BakeSettings) -> BakedMap {
    selection.or_else(|| settings.maps.enabled().next()).unwrap_or(BakedMap::Normal)
}

/// The strip a settings panel draws above its sections (the Mesh Map Settings crumbs)
type SettingsStrip<'a> = &'a mut dyn FnMut(&mut Ui, &mut BodyCx<'_>);

/// Send changed fields and explicitly reset sections through the same undoable command, to the Shift range when there
/// is one, else to `sync_group`'s sets (or the active set without one). One drag is one undo step: the command's
/// `merge` is on only when every value step of the pass continues an open gesture. Returns what the pass's controls
/// did, for the live-preview hand-off.
fn edit_settings(
    app: &mut TextureCraftApp,
    ui: &mut Ui,
    title: &'static str,
    sync_group: Option<BakeSyncGroup>,
    strip: Option<SettingsStrip<'_>>,
    mut contents: impl FnMut(&mut TextureCraftApp, &mut Ui, &mut BakeSettings, &mut Edits) -> Option<Value>,
) -> Gesture {
    let set_index = app.session.ts();
    let Some(before) = app.session.doc.project.texture_sets.get(set_index).map(|texture_set| texture_set.bake.clone()) else { return Gesture::default() };
    let selection = BakeSetSelection::range(app.ui.texture_sets.bake_selection, &app.session);

    // Kept across body runs, so a rerun of the pass shows and extends what the first run edited
    let mut settings = before.clone();
    let target = draft_target(&app.session, selection.as_ref());
    let mut edits = Edits::new(ui.ctx().clone(), &app.session, selection.clone(), target);
    let mut reset: Option<Value> = None;

    let mut panel = Panel::new(title);
    if let Some(strip) = strip {
        panel = panel.strip(strip);
    }
    panel.show(ui, |ui, _| {
        if let Some(fields) = contents(app, ui, &mut settings, &mut edits) {
            reset = Some(fields);
        }
    });

    if settings == before && reset.is_none() && !edits.explicit.has_edits() {
        return edits.gesture;
    }

    let mut patch = settings_patch(&before, &settings);
    let Edits { explicit, merges, gesture, .. } = edits;
    let (position_one_axis, output_size_linked) = (explicit.position_one_axis, explicit.output_size_linked);
    explicit.apply(&mut patch);
    if let (Some(fields), Some(Value::Object(reset))) = (patch.as_object_mut(), reset) {
        fields.extend(reset);
    }

    // A reset or a key press has no value step: it opens its own undo step
    let merge = !merges.is_empty() && merges.iter().all(|merge| *merge);
    let mut params = json!({ "patch": patch, "merge": merge });
    if let Some(one_axis) = position_one_axis {
        params["positionOneAxis"] = json!(one_axis);
    }
    if let Some(linked) = output_size_linked {
        params["outputSizeLinked"] = json!(linked);
    }
    run_settings(app, selection.as_ref(), sync_group, params);
    gesture
}

/// Runs `bake.settings` with `params`: a Shift range edits exactly its sets, overriding the panel's sync group, which
/// otherwise names the sets; with neither the command edits the active set
pub(super) fn run_settings(app: &mut TextureCraftApp, selection: Option<&RangeInclusive<usize>>, sync_group: Option<BakeSyncGroup>, mut params: Value) -> bool {
    if let Some(range) = selection {
        params["ts"] = Value::Array(range.clone().map(Value::from).collect());
        params["exactTargets"] = Value::Bool(true);
    } else if let Some(group) = sync_group {
        params["ts"] = json!(app.session.doc.project.bake_synced_sets(app.session.ts(), group));
    }

    app.run("bake.settings", params).is_some()
}
