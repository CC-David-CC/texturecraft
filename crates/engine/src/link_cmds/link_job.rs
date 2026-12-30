use std::sync::{Arc, atomic::AtomicBool};

use super::{CookReservation, CookedMaterial, EngineError, Result};
use serde_json::{Map, Value};
use texturecraft_core::LayerId;

#[cfg(not(target_arch = "wasm32"))]
use {
    super::{CookedMap, LinkMemoryBudget, MaterialInterface, cook_report::CookReport, materialcraft_tool, quiet},
    std::path::Path,
    texturecraft_core::{BakedMap, Channel},
};

/// A re-cook of a linked layer, to run anywhere (a worker thread) and hand back to
/// [`crate::Session::apply_link_cook`].
#[derive(Clone, Debug)]
pub struct LinkJob {
    pub layer: LayerId,
    pub package: Arc<Vec<u8>>,
    /// The source package extension (`mcmat`, `mcraft` or `sbs`).
    pub source_ext: &'static str,
    /// The named graph in a linked material; direct package imports use its default.
    pub graph: Option<String>,
    /// Pixels across: the layer's picked resolution (default: the texture set's)
    pub size: u32,
    /// Every parameter's value, by id, in MaterialCraft's typed form.
    pub values: Map<String, Value>,
    /// Graph inputs matched to mesh maps and encoded one at a time in the worker.
    pub input_identifiers: Vec<String>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) baked: Option<texturecraft_compose::BakedMaps>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) budget: LinkMemoryBudget,
}

#[cfg(not(target_arch = "wasm32"))]
fn io(error: impl std::fmt::Display) -> EngineError {
    EngineError::Other(error.to_string())
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let metadata = std::fs::symlink_metadata(path).map_err(io)?;
    if !metadata.is_file() || metadata.len() > limit {
        return Err(io(format!("invalid or oversized cook output: {}", path.display())));
    }

    #[cfg(unix)]
    let mut file = {
        use rustix::fs::{Mode, OFlags, open};

        // The generated output must stay a regular file between inspection and open
        let descriptor = open(path, OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty()).map_err(io)?;
        std::fs::File::from(descriptor)
    };

    #[cfg(not(unix))]
    let mut file = std::fs::File::open(path).map_err(io)?;
    if !file.metadata().map_err(io)?.is_file() {
        return Err(io(format!("invalid cook output: {}", path.display())));
    }

    // Output that changes length while it is read is an error, not part of it
    let bytes = texturecraft_formats::read_whole(&mut file, metadata.len(), path).map_err(io)?;

    if bytes.len() as u64 > limit {
        return Err(io("cook output exceeds the remaining budget"));
    }

    Ok(bytes)
}

#[cfg(not(target_arch = "wasm32"))]
const CANCEL_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(20);

/// Longest one MaterialCraft cook may run: a cook takes about a second at 2K, so a cook still
/// running after this has hung. It is then stopped, its process ended and reaped, and its work
/// folder removed, and the cook fails with an error that says so.
#[cfg(not(target_arch = "wasm32"))]
pub const COOK_DEADLINE: std::time::Duration = std::time::Duration::from_secs(300);

/// The cook processes running now, and whether the app is closing: every cook then stops
#[cfg(not(target_arch = "wasm32"))]
static RUNNING_COOKS: (std::sync::Mutex<usize>, std::sync::Condvar) = (std::sync::Mutex::new(0), std::sync::Condvar::new());
#[cfg(not(target_arch = "wasm32"))]
static APP_CLOSING: AtomicBool = AtomicBool::new(false);

/// Stop every MaterialCraft cook, now and later, and return once their processes are ended and
/// reaped: for the app to call as it closes, so no cook outlives it.
#[cfg(not(target_arch = "wasm32"))]
pub fn stop_running_cooks() {
    APP_CLOSING.store(true, std::sync::atomic::Ordering::Relaxed);
    let (count, done) = &RUNNING_COOKS;
    let mut running = count.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    while *running > 0 {
        running = done.wait(running).unwrap_or_else(std::sync::PoisonError::into_inner);
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod running_cook;
#[cfg(not(target_arch = "wasm32"))]
use running_cook::RunningCook;

/// The error of a cook stopped by its caller or by the app closing
#[cfg(not(target_arch = "wasm32"))]
const COOK_CANCELED: &str = "MaterialCraft cook canceled";

/// Whether the cook's caller canceled it or the app is closing
#[cfg(not(target_arch = "wasm32"))]
fn cook_canceled(canceled: &AtomicBool) -> bool {
    use std::sync::atomic::Ordering;

    canceled.load(Ordering::Relaxed) || APP_CLOSING.load(Ordering::Relaxed)
}

/// Why a running cook must stop now, if it must
#[cfg(not(target_arch = "wasm32"))]
fn stop_reason(canceled: &AtomicBool, started: std::time::Instant, deadline: std::time::Duration) -> Option<String> {
    if cook_canceled(canceled) {
        Some(COOK_CANCELED.into())
    } else if started.elapsed() >= deadline {
        Some(format!("MaterialCraft cook did not finish within {deadline:?}, so it was stopped"))
    } else {
        None
    }
}

#[cfg(windows)]
#[path = "windows_cook.rs"]
mod windows_cook;

#[cfg(not(target_arch = "wasm32"))]
fn invoke(command: std::process::Command, dir: &Path, budget: LinkMemoryBudget, canceled: &AtomicBool, deadline: std::time::Duration) -> Result<Vec<u8>> {
    const MAX_DIAGNOSTIC_BYTES: u64 = 1 << 20;
    const MAX_REPORT_BYTES: u64 = 8 << 20;
    if cook_canceled(canceled) {
        return Err(io(COOK_CANCELED));
    }

    let stdout = dir.join("reply.json");
    let stderr = dir.join("diagnostic.txt");
    let child_allowance = budget.child_allowance();
    let (success, status) = run_bounded(&command, &stdout, &stderr, child_allowance, canceled, deadline)?;
    if !success {
        let diagnostic = read_bounded(&stderr, MAX_DIAGNOSTIC_BYTES.min(budget.remaining()))?;
        return Err(io(format!(
            "MaterialCraft cook failed ({status}, {child_allowance} bytes of RAM available within the configured cap): {}",
            String::from_utf8_lossy(&diagnostic).trim()
        )));
    }

    read_bounded(&stdout, MAX_REPORT_BYTES.min(budget.remaining()))
}

#[cfg(windows)]
use windows_cook::run_bounded;

#[cfg(not(any(target_arch = "wasm32", windows)))]
fn run_bounded(
    command: &std::process::Command,
    stdout: &Path,
    stderr: &Path,
    remaining_bytes: u64,
    canceled: &AtomicBool,
    deadline: std::time::Duration,
) -> Result<(bool, String)> {
    let mut command = bounded_cook_command(command, remaining_bytes)?;
    let _running = RunningCook::start()?;
    let started = std::time::Instant::now();
    let mut child = command
        .stdout(std::fs::File::create(stdout).map_err(io)?)
        .stderr(std::fs::File::create(stderr).map_err(io)?)
        .spawn()
        .map_err(|error| io(format!("could not start the MaterialCraft cook: {error}. Install MaterialCraft next to TextureCraft or in a sibling MaterialCraft folder, or set MATERIALCRAFT_CLI")))?;

    loop {
        if let Some(reason) = stop_reason(canceled, started, deadline) {
            let _ = child.kill();
            child.wait().map_err(io)?;
            return Err(io(reason));
        }

        match child.try_wait() {
            Ok(Some(status)) => return Ok((status.success(), status.to_string())),
            Ok(None) => std::thread::sleep(CANCEL_POLL_INTERVAL),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io(error));
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn bounded_cook_command(command: &std::process::Command, remaining_bytes: u64) -> Result<std::process::Command> {
    // Cap address space before exec so a large allocation cannot race the parent
    let mut limited = quiet(Path::new("prlimit"));
    limited.arg(format!("--as={remaining_bytes}")).arg("--").arg(command.get_program()).args(command.get_args());
    Ok(limited)
}

#[cfg(any(target_os = "macos", target_os = "freebsd"))]
fn bounded_cook_command(command: &std::process::Command, remaining_bytes: u64) -> Result<std::process::Command> {
    #[cfg(target_os = "macos")]
    const SHELL: &str = "/bin/bash";
    #[cfg(target_os = "freebsd")]
    const SHELL: &str = "/bin/sh";

    // The shell applies the process limit before replacing itself with MaterialCraft
    let mut limited = quiet(Path::new(SHELL));
    limited
        .env_remove("BASH_ENV")
        .env_remove("ENV")
        .args(["-c", r#"ulimit -v "$1" || exit 1; shift; exec -- "$@""#, "texturecraft-cook"])
        .arg((remaining_bytes / 1024).to_string())
        .arg(command.get_program())
        .args(command.get_args());
    Ok(limited)
}

#[cfg(not(any(target_arch = "wasm32", target_os = "linux", target_os = "macos", target_os = "freebsd", windows)))]
fn bounded_cook_command(_: &std::process::Command, remaining_bytes: u64) -> Result<std::process::Command> {
    Err(io(format!("This platform cannot enforce the configured MaterialCraft RAM allowance ({remaining_bytes} bytes remaining)")))
}

#[cfg(not(target_arch = "wasm32"))]
fn channel_for_usage(usage: &str) -> Option<Channel> {
    if usage == "diffuse" {
        return Some(Channel::BaseColor);
    }

    Channel::ALL.into_iter().find(|channel| channel.id() == usage)
}

#[cfg(not(target_arch = "wasm32"))]
impl LinkJob {
    pub(super) fn run_reserved(&self, reservation: CookReservation, canceled: &AtomicBool) -> Result<CookedMaterial> {
        let mut budget = self.budget;
        let pixels = u64::from(self.size) * u64::from(self.size);
        budget.check(CookedMap::decoded_bytes(pixels))?;

        let cli = materialcraft_tool("materialcraft-cli", "MATERIALCRAFT_CLI");

        // Declared before the work folder, so it drops after it: closing waits until the folder is removed
        let _running = RunningCook::start()?;

        // Cooked maps can take gigabytes: they go to the cache folder, not the system's temporary folder
        let temp = tempfile::Builder::new().prefix("texturecraft-material-").tempdir_in(crate::work_folder::work_folder()).map_err(io)?;
        let dir = temp.path();
        let ext = match self.source_ext {
            "mcmat" | "sbs" | "mcraft" => self.source_ext,
            _ => return Err(io("unknown linked source format")),
        };

        let source = dir.join(format!("source.{ext}"));
        std::fs::write(&source, &*self.package).map_err(io)?;

        let out = dir.join("maps");
        let mut export = quiet(&cli);
        export.arg("export").arg(&source).arg(&out).args(["--profile", "maps", "--size"]).arg(format!("{}x{}", self.size, self.size));
        if self.source_ext != "mcmat"
            && let Some(graph) = &self.graph
        {
            export.arg("--graph-path").arg(graph);
        }

        for (id, value) in &self.values {
            export.arg("--set").arg(format!("{id}={value}"));
        }

        if let Some(bakes) = self.baked.as_ref().filter(|bakes| !bakes.maps.is_empty()) {
            let mut identifiers = self.input_identifiers.clone();
            if self.layer == LayerId(0) {
                let mut inspect = quiet(&cli);
                if ext == "mcmat" {
                    inspect.arg("info").arg(&source);
                } else {
                    inspect.arg("run").arg(&source).arg("material.info");
                }

                let interface: MaterialInterface = serde_json::from_slice(&invoke(inspect, dir, budget, canceled, COOK_DEADLINE)?).map_err(io)?;
                identifiers = interface.inputs.into_iter().map(|input| input.identifier).collect();
            }

            for (index, identifier) in identifiers.iter().enumerate() {
                let Some((map, data)) = BakedMap::parse(identifier).and_then(|map| Some((map, bakes.maps.get(&map)?))) else {
                    continue;
                };

                let temporary_bytes = texturecraft_formats::mcmat::mesh_map_png_working_bytes(bakes.resolution, bakes.height(map), map.components());
                budget.check(temporary_bytes)?;
                budget.check_available(temporary_bytes)?;
                if cook_canceled(canceled) {
                    return Err(io(COOK_CANCELED));
                }

                let file = dir.join(format!("input{index}.png"));
                let output = std::fs::File::create(&file).map_err(io)?;
                texturecraft_formats::mcmat::write_mesh_map_png(output, bakes.resolution, map.components(), data).map_err(io)?;
                export.arg("--input").arg(format!("{identifier}={}", file.display()));
            }
        }

        let reply: CookReport = serde_json::from_slice(&invoke(export, dir, budget, canceled, COOK_DEADLINE)?).map_err(io)?;
        let mut maps = Vec::<CookedMap>::new();
        let mut size = 0;
        let has_base_color = reply.maps.iter().any(|map| map.usage == Channel::BaseColor.id());
        for map in reply.maps.into_iter().rev() {
            if cook_canceled(canceled) {
                return Err(io(COOK_CANCELED));
            }

            let Some(channel) = channel_for_usage(&map.usage) else { continue };

            if (map.usage == "diffuse" && has_base_color) || maps.iter().any(|map| map.channel == channel) {
                continue;
            }

            let path = Path::new(&map.file);
            if path.file_name().and_then(|p| p.to_str()) != Some(&map.file) || map.file.contains(['\\', ':']) {
                return Err(io("invalid map filename in MaterialCraft's export report"));
            }

            let [width, height] = map.size;
            let texels = u64::from(width) * u64::from(height);
            if width == 0 || height == 0 || width > self.size || height > self.size {
                return Err(io(format!("{} map dimensions {width}x{height} exceed the requested {} px bake", map.usage, self.size)));
            }

            let file = out.join(path);
            let metadata = std::fs::symlink_metadata(&file).map_err(io)?;
            let temporary_bytes = metadata.len().saturating_add(CookedMap::decoder_peak_bytes(texels));
            budget.check(temporary_bytes)?;
            budget.check_available(metadata.len())?;
            let bytes = read_bounded(&file, metadata.len())?;
            let decoded = CookedMap::decode(channel, bytes, map.size, &mut budget)?;
            size = size.max(width).max(height);
            maps.push(decoded);
        }

        if maps.is_empty() {
            return Err(io("MaterialCraft returned no paintable map usages"));
        }

        Ok(CookedMaterial::new(reply.material, maps, size).with_reservation(reservation))
    }
}

#[cfg(target_arch = "wasm32")]
impl LinkJob {
    pub(super) fn run_reserved(&self, _: CookReservation, _: &AtomicBool) -> Result<CookedMaterial> {
        Err(EngineError::Other("cooking a procedural material requires materialcraft-cli on a desktop".into()))
    }
}

impl LinkJob {
    /// Cook the material. The cook stops with an error once `canceled` is set or the app is closing.
    pub fn run(&self, canceled: &AtomicBool) -> Result<CookedMaterial> {
        self.run_reserved(CookReservation::for_cook().map_err(|error| EngineError::Other(error.to_string()))?, canceled)
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// A cook that writes its process id to `pid` and then hangs
    fn hanging_cook(pid: &Path) -> std::process::Command {
        let mut command = std::process::Command::new("sh");
        command.arg("-c").arg(format!("echo $$ > '{}'; exec sleep 60", pid.display()));
        command
    }

    /// The cook's process is gone: ended and reaped, not left as a zombie
    fn assert_reaped(pid: &Path) {
        let pid = std::fs::read_to_string(pid).unwrap();
        assert!(!Path::new("/proc").join(pid.trim()).exists(), "the cook process {} is still there", pid.trim());
    }

    #[test]
    fn a_cook_that_starts_once_the_app_is_closing_is_refused_before_it_runs() {
        let closing = AtomicBool::new(true);

        let error = RunningCook::start_unless(&closing).err().map(|error| error.to_string()).unwrap_or_default();

        assert!(error.contains("canceled"), "a refused cook says so: {error}");
    }

    /// One test for both stops, in this order: once the app closes, every later cook stops as well
    #[test]
    fn a_hanging_cook_is_ended_at_its_deadline_and_every_cook_when_the_app_closes() {
        let dir = tempfile::tempdir().unwrap();
        let budget = LinkMemoryBudget::new(8 << 30);
        let pid = dir.path().join("deadline.pid");

        let started = Instant::now();
        let error = invoke(hanging_cook(&pid), dir.path(), budget, &AtomicBool::new(false), Duration::from_millis(300)).unwrap_err().to_string();

        assert!(error.contains("did not finish within 300ms"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(30), "the cook ran past its deadline");
        assert_reaped(&pid);

        let pid = dir.path().join("closing.pid");
        let (worker_dir, worker_pid) = (dir.path().to_path_buf(), pid.clone());
        let worker = std::thread::spawn(move || invoke(hanging_cook(&worker_pid), &worker_dir, budget, &AtomicBool::new(false), COOK_DEADLINE));
        while std::fs::read_to_string(&pid).map_or(true, |text| !text.ends_with('\n')) {
            assert!(!worker.is_finished(), "the cook did not start");
            std::thread::sleep(Duration::from_millis(10));
        }

        stop_running_cooks();

        assert_reaped(&pid);
        let error = worker.join().unwrap().unwrap_err().to_string();

        assert!(error.contains("canceled"), "{error}");
    }
}
