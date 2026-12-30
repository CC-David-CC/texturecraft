//! What a finished bake tells: how many maps it made, how long it took and which sets failed.

use crate::i18n::{tr, trf};

/// The tally of the bake running now (the clock is the app's frame time, in seconds)
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BakeReport {
    pub started_at_seconds: f64,
    /// Maps stored into texture sets so far
    pub map_count: usize,
    /// Number of texture sets whose bake failed
    pub failed_set_count: usize,
    /// A rebake the app started by itself (Auto-rebake): only a failure makes a toast
    pub auto_rebake: bool,
}

impl BakeReport {
    pub fn started(now_seconds: f64) -> Self {
        BakeReport { started_at_seconds: now_seconds, ..Default::default() }
    }

    /// The toast text, the Log line and whether the toast is an error (some set failed)
    pub fn summary(&self, now_seconds: f64) -> (String, String, bool) {
        let time = duration_text((now_seconds - self.started_at_seconds).max(0.0));

        let line = if self.failed_set_count == 0 {
            format!("Bake finished: {} maps in {time}", self.map_count)
        } else {
            format!("Bake finished: {} maps in {time}, {} failed", self.map_count, self.failed_set_count)
        };
        let text = if self.failed_set_count == 0 {
            trf("Baked {maps} maps in {time}", &[("maps", &self.map_count), ("time", &time)])
        } else {
            let failed = self.failed_set_count;
            format!(
                "{} {}",
                trf("Baked {maps} maps in {time}, {failed} failed.", &[("maps", &self.map_count), ("time", &time), ("failed", &failed)]),
                tr("Failures are listed in the Log.")
            )
        };

        (text, line, self.failed_set_count > 0)
    }
}

/// "850 ms", "12.3 s" or "2 min 5 s"
fn duration_text(seconds: f64) -> String {
    if seconds < 1.0 {
        format!("{} ms", (seconds * 1000.0).round() as u32)
    } else if seconds < 60.0 {
        format!("{seconds:.1} s")
    } else {
        let whole = seconds.round() as u64;
        format!("{} min {} s", whole / 60, whole % 60)
    }
}
