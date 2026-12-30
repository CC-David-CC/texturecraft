//! The app's one host [`Jobs`]: background file and preview work runs on named threads inside the file-work pool, so
//! it keeps off the UI's rayon pool and follows the user's thread setting.

use craft::host::Jobs;

/// Runs each job on a thread of its own, inside `run_file_work`.
pub(crate) struct FileWorkJobs;

impl Jobs for FileWorkJobs {
    fn spawn(&self, name: &str, job: Box<dyn FnOnce() + Send>) {
        let spawned = std::thread::Builder::new().name(name.to_owned()).spawn(move || texturecraft_engine::formats::file_work::run_file_work(job));

        // A job that cannot start is dropped: its picture or result never arrives, and the log says why
        if let Err(error) = spawned {
            log::warn!("could not start background work {name}: {error}");
        }
    }
}
