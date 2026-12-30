//! The dialog that picks texture sets: which ones share settings, or which ones a copy goes to

use craft::behavior::Mixed;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, FieldLayout, Props as _, Show as _, ShowContainer as _};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::{Shade, Text};
use craft::ui::form::{Field, FieldGroup};
use craft::ui::patterns::form_dialogs::FormDialog;
use egui::Ui;
use serde_json::{Value, json};
use texturecraft_engine::bake::settings_patch;
use texturecraft_engine::core::{BakeSettings, BakeSyncGroup, BakedMap, Project};

use super::common_settings::antialiasing_label;
use super::set_picker_purpose::SetPickerPurpose;
use super::set_picker_row::SetPickerRow;
use crate::TextureCraftApp;
use crate::i18n::{baked_map_label, tr, trf};

/// An open picker: what it is for, and per texture set whether it is ticked.
///
/// It holds the project as it was when it opened: the note of an unticked set names what a sync would
/// take from the set it joins, which depends on which sets are ticked, so the rows are worked out again each pass.
pub(crate) struct SetPicker {
    purpose: SetPickerPurpose,
    chosen: Vec<bool>,
    mesh_id: u64,
    active: usize,
    project: Project,
    /// Whether the dialog is open: bound to the form's open state, so the host's dialog closes with it
    open: bool,
}

/// Opens the picker for `purpose`, unless one is open; a sync picker starts with the sets sharing the group ticked, a copy picker with none.
pub(crate) fn open(app: &mut TextureCraftApp, ctx: &egui::Context, purpose: SetPickerPurpose) {
    let project = app.session.doc.project.clone();
    let chosen = project
        .texture_sets
        .iter()
        .map(|set| match purpose {
            SetPickerPurpose::Sync(group) => set.bake.sync.shares(group),
            SetPickerPurpose::Copy { .. } => false,
        })
        .collect();
    let picker = SetPicker { purpose, chosen, mesh_id: app.session.mesh_id, active: app.session.ts(), project, open: true };
    // A second open while one is showing keeps the first
    let _ = app.framework_dialogs.open_unless_open_in(ctx, picker);
}

/// Answers the picker closed in the last pass (OK runs its command) and closes an open picker whose
/// mesh, active set or set count is no longer the one it was opened for.
pub(crate) fn poll(app: &mut TextureCraftApp, ctx: &egui::Context) {
    if let Some(DialogResult::Ok((purpose, active, ticked))) = app.framework_dialogs.take::<SetPicker>() {
        apply(app, purpose, active, ticked);
    }
    let stale = app
        .framework_dialogs
        .get_mut::<SetPicker>()
        .is_some_and(|picker| picker.mesh_id != app.session.mesh_id || picker.active != app.session.ts() || picker.chosen.len() != app.session.set_count());
    if stale {
        app.framework_dialogs.cancel::<SetPicker>(ctx);
        let _ = app.framework_dialogs.take::<SetPicker>();
    }
}

impl SetPicker {
    /// The listed sets
    fn rows(&self, project: &Project, active: usize) -> Vec<SetPickerRow> {
        let chosen: Vec<usize> = self.chosen.iter().enumerate().filter(|(_, chosen)| **chosen).map(|(index, _)| index).collect();
        project
            .texture_sets
            .iter()
            .enumerate()
            // A copy goes from the active set, so it isn't listed
            .filter(|(index, _)| matches!(self.purpose, SetPickerPurpose::Sync(_)) || *index != active)
            .map(|(index, set)| {
                let note = match self.purpose {
                    // Include this row when predicting its sync source
                    SetPickerPurpose::Sync(group) if !set.bake.sync.shares(group) => {
                        let mut members = chosen.clone();
                        if let Err(slot) = members.binary_search(&index) {
                            members.insert(slot, index);
                        }
                        project
                            .bake_sync_source(group, &members, active)
                            .filter(|source| *source != index)
                            .and_then(|source| project.texture_sets.get(source))
                            .and_then(|source| differing_values(&set.bake, &source.bake, group))
                    }
                    _ => None,
                };
                SetPickerRow { index, name: set.name.clone(), note }
            })
            .collect()
    }

    fn title(&self) -> String {
        match self.purpose {
            SetPickerPurpose::Sync(group) => trf("{settings} Sync", &[("settings", &group_label(group))]),
            SetPickerPurpose::Copy { what: "checked", .. } => tr("Apply Checked to More Texture Sets").to_owned(),
            SetPickerPurpose::Copy { what: "check", map: Some(map) } => trf("Check {map} for More Texture Sets", &[("map", &tr(baked_map_label(map)))]),
            SetPickerPurpose::Copy { map: Some(map), .. } => trf("Apply {map} Settings to More Texture Sets", &[("map", &tr(baked_map_label(map)))]),
            SetPickerPurpose::Copy { .. } => tr("Sync All Settings to More Texture Sets").to_owned(),
        }
    }

    /// The master check and one check per listed set
    fn list(&mut self, ui: &mut Ui, ticks: &mut [bool]) {
        // The notes follow the ticks of this pass
        self.chosen.clear();
        self.chosen.extend_from_slice(ticks);
        let rows = self.rows(&self.project, self.active);
        let ticked = rows.iter().filter(|row| ticks.get(row.index).copied().unwrap_or(false)).count();
        let all_ticked = ticked == rows.len();
        let label = if all_ticked { tr("Deselect All") } else { tr("Select All") };
        let before = if ticked == 0 {
            Mixed::Same(false)
        } else if all_ticked {
            Mixed::Same(true)
        } else {
            Mixed::Mixed
        };
        let mut all = before;
        Checkbox::new(Bind::bound_mixed(&mut all)).label(label.to_owned()).show(ui);
        if all != before
            && let Mixed::Same(on) = all
        {
            for row in &rows {
                if let Some(tick) = ticks.get_mut(row.index) {
                    *tick = on;
                }
            }
        }
        FieldGroup::new(tr("Texture Sets").to_owned()).show(ui, |ui, _| {
            for row in &rows {
                let Some(tick) = ticks.get_mut(row.index) else { continue };
                // The check comes first, then the name, then the note dim at the line's end
                // PLAN: the indent under Select All waits on the framework's Field child level (decision 20, controls-w1)
                let mut field = Field::new(row.name.clone()).id_salt(row.index).layout(FieldLayout::After);
                if let Some(note) = &row.note {
                    let note = note.clone();
                    field = field.trailing(move |ui, _| {
                        Text::new(note.clone()).shade(Shade::Muted).show(ui);
                    });
                }
                field.show(ui, |ui, _| {
                    Checkbox::new(Bind::bound(&mut *tick)).show(ui);
                });
            }
        });
    }
}

/// Runs the picker's command on the ticked sets: the sync takes exactly them, a copy goes from `active` to them
fn apply(app: &mut TextureCraftApp, purpose: SetPickerPurpose, active: usize, ticked: Vec<usize>) {
    match purpose {
        SetPickerPurpose::Sync(group) => {
            app.run("bake.sync", json!({ "group": group_id(group), "ts": ticked }));
        }
        SetPickerPurpose::Copy { what, map } if !ticked.is_empty() => {
            app.run("bake.copy", json!({ "what": what, "map": map.map(BakedMap::id), "from": active, "ts": ticked }));
        }
        SetPickerPurpose::Copy { .. } => {}
    }
}

impl StackDialog for SetPicker {
    /// The purpose and the active set the picker opened for, with the ticked sets: the dialog is gone when `poll` takes its result
    type Result = (SetPickerPurpose, usize, Vec<usize>);

    fn id(&self) -> DialogId {
        dialog_id("bake.setPicker")
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<Self::Result>> {
        let mut ticks = self.chosen.clone();
        let mut open = self.open;
        let title = self.title();
        let shown = FormDialog::new(title, Bind::bound(&mut ticks)).opened(Bind::bound(&mut open)).show(ui, |ui, _, value| {
            self.list(ui, value);
            true
        });
        self.chosen = ticks;
        self.open = open;
        match (shown.accepted, shown.closed) {
            (Some(accepted), _) => {
                let ticked = accepted.iter().enumerate().filter(|(_, on)| **on).map(|(index, _)| index).collect();
                Some(DialogResult::Ok((self.purpose, self.active, ticked)))
            }
            (None, Some(_)) => Some(DialogResult::Cancel),
            (None, None) => None,
        }
    }
}

/// The group as the `bake.sync` command names it
pub(super) fn group_id(group: BakeSyncGroup) -> &'static str {
    match group {
        BakeSyncGroup::Common => "common",
        BakeSyncGroup::Map(map) => map.id(),
    }
}

fn group_label(group: BakeSyncGroup) -> String {
    match group {
        BakeSyncGroup::Common => tr("Common Settings").to_owned(),
        BakeSyncGroup::Map(map) => trf("{map} Settings", &[("map", &tr(baked_map_label(map)))]),
    }
}

/// What `set` holds in `group` that differs from `source`, dim beside it: output size and antialiasing by value, the rest counted
fn differing_values(set: &BakeSettings, source: &BakeSettings, group: BakeSyncGroup) -> Option<String> {
    let mut taken = set.clone();
    taken.copy_group(source, group);
    let mut patch = settings_patch(set, &taken);
    let mut values = Vec::new();
    if let Some(common) = patch.get_mut("common").and_then(Value::as_object_mut) {
        let resolution = common.remove("resolution").is_some();
        let height = common.remove("resolution_height").is_some();
        if resolution || height {
            values.push(match set.common.output_size() {
                (width, height) if width == height => width.to_string(),
                (width, height) => format!("{width} × {height}"),
            });
        }
        if common.remove("antialiasing").is_some() {
            values.push(tr(antialiasing_label(set.common.antialiasing)).to_owned());
        }
    }
    let rest = leaf_count(&patch);
    match (values.is_empty(), rest) {
        (true, 0) => None,
        (true, 1) => Some(tr("1 differing setting").to_owned()),
        (true, count) => Some(trf("{count} differing settings", &[("count", &count.to_string())])),
        (false, 0) => Some(values.join(" · ")),
        (false, count) => Some(trf("{values} · {count} more", &[("values", &values.join(" · ")), ("count", &count.to_string())])),
    }
}

/// How many plain values a settings patch changes
fn leaf_count(patch: &Value) -> usize {
    match patch {
        Value::Object(fields) => fields.values().map(leaf_count).sum(),
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use texturecraft_engine::core::{BakeAntialiasing, BakeResolution, BakeSettings, BakeSyncGroup, BakedMap};

    use super::{SetPicker, SetPickerPurpose, differing_values};

    #[test]
    fn a_set_shows_its_own_size_and_antialiasing_and_counts_the_rest() {
        let source = BakeSettings::default();
        let mut set = BakeSettings::default();
        set.common.resolution = BakeResolution::R1024;
        set.common.antialiasing = BakeAntialiasing::Subsampling4x4;
        set.common.dilation = 8;
        set.high_poly.ignore_backface = !source.high_poly.ignore_backface;

        let note = differing_values(&set, &source, BakeSyncGroup::Common);

        assert_eq!(note.as_deref(), Some("1024 · Subsampling 4x4 · 2 more"));
    }

    #[test]
    fn a_set_matching_the_group_shows_nothing_and_other_groups_are_not_compared() {
        let source = BakeSettings::default();
        let mut set = BakeSettings::default();
        set.common.is_enabled = false;
        set.maps.ao.parameters.rays.rays = 16;

        assert_eq!(differing_values(&set, &source, BakeSyncGroup::Common), None);
        assert_eq!(differing_values(&set, &source, BakeSyncGroup::Map(BakedMap::AmbientOcclusion)).as_deref(), Some("1 differing setting"));
    }

    #[test]
    fn the_note_compares_with_the_set_the_sync_will_take_settings_from() {
        let ao = BakeSyncGroup::Map(BakedMap::AmbientOcclusion);
        let mut project = texturecraft_engine::sample_session(256, 64).unwrap().doc.project;
        let third = project.texture_sets[1].clone();
        project.texture_sets.push(third);
        for (index, set) in project.texture_sets.iter_mut().enumerate() {
            set.bake = BakeSettings::default();
            set.bake.sync.set_shares(ao, index == 0);
        }
        project.texture_sets[1].bake.maps.ao.parameters.rays.rays = 16;

        // Set 0 leaves the group and sets 1 and 2 join with set 1 active: set 2 takes set 1's values, not set 0's
        let picker =
            SetPicker { purpose: SetPickerPurpose::Sync(ao), chosen: vec![false, true, true], mesh_id: 0, active: 1, project: project.clone(), open: true };
        let rows = picker.rows(&project, 1);
        let note = |index: usize| rows.iter().find(|row| row.index == index).and_then(|row| row.note.clone());

        assert_eq!(note(2).as_deref(), Some("1 differing setting"));
        assert_eq!(note(1), None, "the source itself has nothing to take");
    }
}
