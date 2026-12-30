use std::collections::BTreeMap;
use std::ops::RangeInclusive;

use serde_json::Value;
use texturecraft_engine::Session;
use texturecraft_engine::bake::settings_patch;
use texturecraft_engine::core::{BakeSettings, BakedMap};

/// A selection's check states (`None` when mixed) and the maps this interaction explicitly sets
pub(super) struct BakeMapChecks {
    states: BTreeMap<BakedMap, Option<bool>>,
    updates: BTreeMap<BakedMap, bool>,
}

impl BakeMapChecks {
    pub(super) fn new(session: &Session, active: &BakeSettings, range: Option<&RangeInclusive<usize>>) -> Self {
        let sets = &session.doc.project.texture_sets;
        let states = BakedMap::ALL
            .into_iter()
            .map(|map| {
                let enabled = active.maps.is_enabled(map);
                let uniform = range.is_none_or(|range| range.clone().all(|index| sets.get(index).is_some_and(|set| set.bake.maps.is_enabled(map) == enabled)));
                (map, uniform.then_some(enabled))
            })
            .collect();

        Self { states, updates: BTreeMap::new() }
    }

    pub(super) fn state(&self, map: BakedMap) -> Option<bool> {
        self.updates.get(&map).copied().or_else(|| self.states.get(&map).copied().flatten())
    }

    pub(super) fn set(&mut self, map: BakedMap, enabled: bool) {
        if self.state(map) != Some(enabled) {
            self.updates.insert(map, enabled);
        }
    }

    pub(super) fn set_all(&mut self, enabled: bool) {
        for map in BakedMap::ALL {
            self.set(map, enabled);
        }
    }

    /// Encode even a checked value equal to the active set's, since another selected set may differ
    pub(super) fn patch(&self) -> Option<Value> {
        if self.updates.is_empty() {
            return None;
        }

        let mut before = BakeSettings::default();
        let mut after = before.clone();
        for (&map, &enabled) in &self.updates {
            before.maps.set_enabled(map, !enabled);
            after.maps.set_enabled(map, enabled);
        }

        Some(settings_patch(&before, &after))
    }
}
