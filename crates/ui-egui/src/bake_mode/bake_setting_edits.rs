use std::ops::RangeInclusive;

use serde::Serialize;
use serde_json::{Map, Value, json};
use texturecraft_engine::Session;
use texturecraft_engine::bake::BakeDistanceLimits;
use texturecraft_engine::core::BakeSettings;

/// Explicit edits in a range, including choices that already match the active texture set
pub(super) struct BakeSettingEdits {
    pub(super) distance_limits: BakeDistanceLimits,
    pub(super) others: Vec<Value>,
    pub(super) patch: Map<String, Value>,
    pub(super) position_one_axis: Option<bool>,
    pub(super) output_size_linked: Option<bool>,
}

impl BakeSettingEdits {
    pub(super) fn new(session: &Session) -> Self {
        Self { distance_limits: session.bake_distance_limits(), others: Vec::new(), patch: Map::new(), position_one_axis: None, output_size_linked: None }
    }

    /// Capture only the settings that the panel will compare
    pub(super) fn capture_other_sets(&mut self, session: &Session, range: Option<&RangeInclusive<usize>>, model: impl FnMut(&BakeSettings) -> Value) {
        let active = session.ts();
        self.others = range
            .into_iter()
            .flat_map(|range| range.clone())
            .filter(|&index| index != active)
            .filter_map(|index| session.doc.project.texture_sets.get(index))
            .map(|texture_set| &texture_set.bake)
            .map(model)
            .collect();
    }

    /// Whether the edits reach other texture sets than the active one
    pub(super) fn in_range(&self) -> bool {
        !self.others.is_empty()
    }

    /// Whether another selected set holds something else than `value` at `field`
    pub(super) fn is_mixed(&self, field: &str, value: impl Serialize) -> bool {
        if self.others.is_empty() {
            return false;
        }

        let value = json!(value);
        self.any_other(field, |other| other != &value)
    }

    /// Whether `differs` holds for another selected set's value at `field`; a set without the field differs
    pub(super) fn any_other(&self, field: &str, differs: impl Fn(&Value) -> bool) -> bool {
        self.others.iter().any(|other| field.split('.').try_fold(other, |model, key| model.get(key)).is_none_or(&differs))
    }

    /// Explicitly applying the same value still needs a patch when another selected set differs; `prefix` is where
    /// `field` sits in the settings patch
    pub(super) fn set(&mut self, prefix: &str, field: &str, value: impl Serialize) {
        if self.others.is_empty() {
            return;
        }

        let parts: Vec<_> = prefix.split('.').filter(|part| !part.is_empty()).chain(field.split('.')).map(str::to_owned).collect();
        let Some((leaf, parents)) = parts.split_last() else { return };

        let mut group = &mut self.patch;
        for parent in parents {
            let Some(nested) = group.entry(parent.clone()).or_insert_with(|| json!({})).as_object_mut() else { return };

            group = nested;
        }
        group.insert(leaf.clone(), json!(value));
    }

    pub(super) fn has_edits(&self) -> bool {
        !self.patch.is_empty() || self.position_one_axis.is_some() || self.output_size_linked.is_some()
    }

    pub(super) fn apply(self, patch: &mut Value) {
        if let Some(fields) = patch.as_object_mut() {
            merge_fields(fields, self.patch);
        }
    }
}

fn merge_fields(base: &mut Map<String, Value>, patch: Map<String, Value>) {
    for (name, value) in patch {
        match (base.get_mut(&name), value) {
            (Some(Value::Object(base)), Value::Object(patch)) => merge_fields(base, patch),
            (_, value) => {
                base.insert(name, value);
            }
        }
    }
}
