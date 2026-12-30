use std::collections::VecDeque;

use craft::host::queue::Priority;
use texturecraft_engine::{EngineError, HighPolyLoad};

use crate::TextureCraftApp;
use crate::i18n::{tr, trf};
use crate::jobs::{self, Taken};

/// High poly files loading on a worker thread, one after the other, so a large mesh does not freeze the app.
/// The file being read is the app's `high_poly_jobs` job under `project`.
pub struct HighPolyJob {
    /// The file being loaded
    pub current: String,
    /// The files still to load, in order
    pub queue: VecDeque<String>,
    /// The project the files are for: they are dropped once another project is open
    project: u64,
}

impl HighPolyJob {
    /// The names of the files being loaded and waiting, without their folders
    pub fn file_names(&self) -> impl Iterator<Item = &str> {
        std::iter::once(&self.current).chain(&self.queue).map(|path| std::path::Path::new(path).file_name().and_then(|name| name.to_str()).unwrap_or(path))
    }
}

impl TextureCraftApp {
    /// Add the mesh files at `paths` as high polys, read and parsed on a worker thread
    pub fn load_high_polys(&mut self, paths: impl IntoIterator<Item = String>) {
        let mut paths: VecDeque<String> = paths.into_iter().collect();
        match &mut self.high_poly_job {
            Some(job) if job.project == self.session.project_id => job.queue.append(&mut paths),
            _ => self.load_next_high_poly(paths),
        }
    }

    /// Start loading the first of `queue`, on top of the high polys the session has now
    fn load_next_high_poly(&mut self, mut queue: VecDeque<String>) {
        self.high_poly_job = queue.pop_front().map(|current| {
            let meshes = self.session.doc.bake_meshes.high_poly_inputs();
            let path = current.clone();
            let project = self.session.project_id;
            self.high_poly_jobs.submit(project, Priority::VISIBLE, move |_| HighPolyLoad::read(&meshes, &path));
            HighPolyJob { current, queue, project }
        });
    }

    /// Add a loaded high poly to the session (once no paint stroke is running) and start on the next file; drop them all once another project is open.
    /// The queue's wake repaints when a file finishes, so nothing polls on a timer.
    pub(crate) fn poll_high_poly_job(&mut self) {
        let Some(job) = &self.high_poly_job else { return };

        if job.project != self.session.project_id {
            jobs::drop_key(&self.high_poly_jobs, &job.project);
            self.high_poly_job = None;
            self.toast(tr("The project changed while the high polys loaded, so they were not added"), true);
            return;
        }

        // An unfinished stroke can restore its starting document: the result waits in the queue
        if self.session.stroke_active() {
            return;
        }

        let loaded = match jobs::take(&self.high_poly_jobs, &job.project) {
            Taken::Running => return,
            Taken::Done(loaded) => loaded,
            Taken::Lost => Err(EngineError::Other(tr("The mesh loading worker stopped").into())),
        };
        let Some(job) = self.high_poly_job.take() else { return };

        if let Err(error) = loaded.and_then(|load| self.session.apply_high_poly_load(load)) {
            self.toast(trf("Couldn't import {name}: {error}", &[("name", &job.current), ("error", &error.to_string())]), true);
        }

        self.load_next_high_poly(job.queue);
    }
}
