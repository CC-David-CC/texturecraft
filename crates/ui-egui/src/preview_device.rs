//! The device the preview jobs composite shelf and orb material previews on, set by the app each frame (None: GPU
//! compositing off or no GPU, the previews composite on the CPU), and where their GPU errors reach the user.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError, RwLock, Weak};

use texturecraft_engine::composite_device::CompositeDevice;

use crate::notices::Notices;

type Device = Option<Arc<dyn CompositeDevice>>;

/// The preview GPU errors and notice texts told since a preview device changed
static REPORTED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// The window's notices, which preview errors are posted to from any thread
static NOTICES: Mutex<Option<Notices>> = Mutex::new(None);

/// One app's preview device; clones share it. It holds the device weakly: the app's GPU link owns it.
#[derive(Clone, Default)]
pub(crate) struct PreviewDevice(Arc<RwLock<Option<Weak<dyn CompositeDevice>>>>);

impl PreviewDevice {
    /// Composite the next previews on `device`, and post their errors to `notices`
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn set(&self, device: Device, notices: &Notices) {
        *NOTICES.lock().unwrap_or_else(PoisonError::into_inner) = Some(notices.clone());

        let mut registered = self.0.write().unwrap_or_else(PoisonError::into_inner);
        let next = device.as_ref().map(Arc::downgrade);
        let same = match (&*registered, &next) {
            (Some(current), Some(next)) => current.ptr_eq(next),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }

        *registered = next;
        REPORTED.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }

    /// The device previews composite on now
    pub(crate) fn current(&self) -> Device {
        self.0.read().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(Weak::upgrade)
    }
}

/// Tell the user the GPU error of preview `id`, once per distinct error: when the device fails, every preview
/// reports the same error. True when it was new.
pub(crate) fn report_error(id: &str, error: &str) -> bool {
    let new = REPORTED.lock().unwrap_or_else(PoisonError::into_inner).insert(error.to_string());
    if new {
        show_error(format!("The preview of {id} failed on the GPU: {error}"));
    }
    new
}

/// Log a preview failure and post it as an error notice: no preview falls back to the CPU, so the user learns why it
/// stays empty.
pub(crate) fn show_error(message: impl AsRef<str>) {
    let message = message.as_ref();
    let text = crate::i18n::trf("GPU error: {error}", &[("error", &message)]);
    log::error!("{message}");
    if let Some(notices) = NOTICES.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
        notices.post_error(text);
    }
}

/// The errors told and the notices they reach are process-wide: the tests that report errors or change a preview
/// device run one at a time
#[cfg(test)]
pub(crate) static TEST_DEVICE_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use std::sync::{Arc, PoisonError};

    use texturecraft_engine::compose::{DisplayKind, ThumbImage, ThumbOutput};
    use texturecraft_engine::composite_device::{CompositeDevice, CompositeJob, DisplayMaps};
    use texturecraft_engine::gpu_failure::GpuFailure;

    const MARKER: &str = "assets-w6 preview test";

    /// A device the tests install; it never composites.
    struct TestDevice;

    impl CompositeDevice for TestDevice {
        fn display_maps(&self, _: &CompositeJob, _: &[DisplayKind]) -> Result<DisplayMaps, GpuFailure> {
            Err(GpuFailure::Device("test preview device".into()))
        }

        fn thumbnail(&self, _: &CompositeJob, _: ThumbOutput) -> Result<ThumbImage, GpuFailure> {
            Err(GpuFailure::Device("test preview device".into()))
        }
    }

    /// One GPU error from several previews is one notice; another error is another
    #[test]
    fn a_preview_gpu_error_reaches_the_ui() {
        let _only = super::TEST_DEVICE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        // PLAN: assumed `Notices::default()` and `Notices::shown(&self)` with `Debug` items (chrome-w5, L-44)
        let notices = crate::notices::Notices::default();
        super::PreviewDevice::default().set(None, &notices);
        let ours = || format!("{:?}", notices.shown()).matches(MARKER).count();

        assert!(super::report_error("material:a", &format!("{MARKER}: adapter lost")));
        let first = ours();
        assert!(!super::report_error("material:b", &format!("{MARKER}: adapter lost")));
        assert_eq!(ours(), first, "the same error from another preview adds no notice");
        assert!(super::report_error("material:b", &format!("{MARKER}: out of memory")));

        assert!(first > 0 && ours() > first, "another error is another notice");
    }

    /// A GPU error already told for one device is told again once the app switches devices (the
    /// layer pictures render on the new device and fail the same way); each device tells it once
    #[test]
    fn a_device_change_reports_the_same_error_again() {
        let _only = super::TEST_DEVICE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let notices = crate::notices::Notices::default();
        let preview = super::PreviewDevice::default();
        let error = format!("{MARKER}: the device was lost");
        let ours = || format!("{:?}", notices.shown()).matches(MARKER).count();
        let devices: [Arc<dyn CompositeDevice>; 2] = [Arc::new(TestDevice), Arc::new(TestDevice)];
        let mut told = Vec::new();

        for device in &devices {
            preview.set(Some(Arc::clone(device)), &notices);
            let before = ours();
            let new = super::report_error("a layer thumbnail", &error);
            told.push(new && ours() > before);

            assert!(!super::report_error("another layer thumbnail", &error), "one device tells the same error once");
        }

        assert!(told.iter().all(|told| *told), "each device tells its error with a notice: {told:?}");
    }
}
