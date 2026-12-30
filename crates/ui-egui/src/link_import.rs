//! The first procedural bake can take as long as a re-cook. Keep the native UI responsive.
use std::path::PathBuf;

// PLAN: assumed crate::jobs path (bake-w6, bk.A1): `jobs::take(&AppJobs<K, R>, &K) -> Taken<R>`, `jobs::drop_key(&AppJobs<K, R>, &K)`; not in this tree until bake-w6 lands
use crate::jobs::{self, Taken};
// PLAN: assumed `crate::LinkKey`, `crate::LinkResult` and the field `TextureCraftApp::link_jobs: AppJobs<LinkKey, LinkResult>` (hub-lib, pp.A18); not in this tree until hub-lib lands
use crate::{LinkKey, LinkResult, TextureCraftApp};
use craft::host::queue::Priority;
use serde_json::{Value, json};
use texturecraft_engine::link_cmds::cook_link_file;
use texturecraft_engine::materials::Place;

/// An import cooking on `link_jobs` under [`LinkKey::Import`], and where its layer goes.
pub(super) struct LinkImport {
    project: u64,
    mesh: u64,
    set: usize,
    /// The set's size when the import started: a resize cancels it
    size: (u32, u32),
    place: Place,
}

impl TextureCraftApp {
    pub(super) fn start_link_import(&mut self, path: &str, params: &Value) -> Option<Value> {
        // At most one link job is live, so `link_jobs` holds no key but the import's while it cooks
        if !self.link_imports.is_empty() || !self.link_cooks.is_empty() {
            self.toast("Another MaterialCraft cook is still running", true);
            return None;
        }

        let set = self.session.ts();
        let texture_set = match self.session.doc.project.texture_set(set) {
            Ok(set) => set,
            Err(error) => {
                self.toast(error.to_string(), true);
                return None;
            }
        };

        // The artist can select a different layer while this import cooks
        let place = match Place::from_params(params) {
            Place::Selection => self.session.selected_layer().map_or_else(
                || texture_set.stack.last().map_or(Place::Index(0), |target| Place::Above(*target, false)),
                |target| Place::Above(target, self.session.doc.project.layer(target).is_ok_and(|layer| layer.is_group())),
            ),
            explicit => explicit,
        };
        let (resolution, size) = (texture_set.resolution, texture_set.size());
        let baked = self.session.baked(set).cloned();
        let path = PathBuf::from(path);
        let budget = self.session.link_memory_budget();
        self.link_jobs.submit(LinkKey::Import, Priority::VISIBLE, move |cancel| {
            // A pending installation only needs its source package and cooked outputs
            LinkResult::Import(
                cook_link_file(&path, resolution, baked, budget, cancel.flag()).map(|(source, cooked)| (source.package, source.source_ext, cooked)),
            )
        });
        self.link_imports.push(LinkImport { project: self.session.project_id, mesh: self.session.mesh_id, set, size, place });
        self.toast("Cooking MaterialCraft material", false);
        Some(json!({"pending":true}))
    }

    /// Install a finished import, or drop it when its target changed. The queue wakes the app when
    /// the cook delivers, and a stroke's release is input of its own, so neither wait needs a timer.
    pub(super) fn poll_link_imports(&mut self) {
        if self.link_imports.is_empty() || self.session.stroke_active() {
            return;
        }

        for mut job in std::mem::take(&mut self.link_imports) {
            if job.project != self.session.project_id
                || job.mesh != self.session.mesh_id
                || !self.session.doc.project.texture_set(job.set).is_ok_and(|set| set.size() == job.size)
            {
                jobs::drop_key(&self.link_jobs, &LinkKey::Import);
                self.toast("Material import canceled because the target texture set changed", true);
                continue;
            }

            if let Place::Above(target, _) | Place::Below(target) = job.place
                && self.session.doc.project.locate(target).is_none_or(|(set, _, _)| set != job.set)
            {
                jobs::drop_key(&self.link_jobs, &LinkKey::Import);
                self.toast("Material import canceled because the target layer changed", true);
                continue;
            }

            let result = match jobs::take(&self.link_jobs, &LinkKey::Import) {
                Taken::Running => {
                    self.link_imports.push(job);
                    continue;
                }
                Taken::Done(LinkResult::Import(result)) => result,
                // The import key only ever delivers an import result
                Taken::Done(LinkResult::Cook(_)) | Taken::Lost => Err(texturecraft_engine::EngineError::Other("the material import stopped".into())),
            };

            match result.and_then(|(package, source_ext, cooked)| {
                self.session.add_cooked_material_to_set(&cooked, package, source_ext, job.set, std::mem::replace(&mut job.place, Place::Selection))
            }) {
                Ok(_) => self.toast("Material imported", false),
                Err(error) => self.toast(error.to_string(), true),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;
    use texturecraft_engine::{Session, execute};

    #[test]
    fn pending_import_keeps_its_original_layer_position() {
        let Some(cli) = std::env::var_os("MATERIALCRAFT_CLI") else { return };
        let path = std::env::temp_dir().join(format!("texturecraft-pending-import-{}.mcraft", std::process::id()));
        let source = std::process::Command::new(cli).args(["new", "pbr"]).arg(&path).args(["--size", "32"]).output().unwrap();
        assert!(source.status.success());
        let session = Session::new_project("Paint", texturecraft_engine::geom::primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap();
        let context = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut app = TextureCraftApp::new(&context, session);
        execute(&mut app.session, "layer.add.paint", &json!({"name":"Drop target"})).unwrap();
        let target = app.session.selected_layer().unwrap();

        let pixels = Arc::new(vec![0.25; 128 * 128]);
        let replaced = Arc::downgrade(&pixels);
        let baked = texturecraft_engine::compose::BakedMaps { resolution: 128, maps: [(texturecraft_engine::core::BakedMap::Curvature, pixels)].into() };
        app.session.doc.baked.insert(0, baked);

        app.start_link_import(path.to_str().unwrap(), &Value::Null).unwrap();
        app.session.doc.baked.remove(&0);
        execute(&mut app.session, "layer.add.paint", &json!({"name":"Later selection"})).unwrap();
        let later = app.session.selected_layer().unwrap();
        assert!(app.link_jobs.finish(Duration::from_secs(60)), "the import cook did not finish");
        assert!(replaced.upgrade().is_none(), "a pending import retained replaced bake pixels");

        app.poll_link_imports();
        std::fs::remove_file(path).unwrap();

        let imported = app.session.selected_layer().unwrap();
        let stack = &app.session.doc.project.texture_sets[0].stack;
        assert!(stack.ends_with(&[target, imported, later]), "{stack:?}");
    }
}
