//! The status bar's cache readout, in its trailing group: the viewport's GPU input cache against its budget beside the
//! version and the GPU, with the exact sizes of the GPU, RAM and shader pipeline caches in its tooltip. It is a Tab
//! stop, so keyboard focus shows those details too, and they are its accessible description.

use std::time::Duration;

use craft::ui::contract::Show as _;
use craft::ui::display::Shade;
use craft::ui::runtime::frame;
use craft::ui::text::DetailText;
use egui::Ui;
use texturecraft_engine::compose::cache_budget;
use texturecraft_render::gpu_memory::GpuMemoryBudget;

use crate::TextureCraftApp;
use crate::i18n::{tr, trf};

const BYTES_PER_MIB: u64 = 1 << 20;
const BYTES_PER_GIB: u64 = 1 << 30;
const RAM_CACHE_RETRY: Duration = Duration::from_millis(100);

/// The readout: the GPU cache as a share of its budget (its size on Auto), then the version and the GPU, faint as the
/// rest of the bar's trailing text; its tooltip names each cache with its size and exact bytes.
pub(super) fn show(app: &TextureCraftApp, ui: &mut Ui) {
    let adapter = app.gpu.as_ref().map_or_else(|| tr("no GPU"), |gpu| gpu.adapter.as_str());
    let gpu_bytes = app.gpu.as_ref().and_then(crate::gpu::GpuLink::viewport_cache_bytes);
    let gpu_cap = GpuMemoryBudget::from_megabytes(app.ui.prefs.gpu_memory_budget_mb).chosen_bytes;
    let usage = gpu_bytes.map_or_else(|| "—".to_owned(), |bytes| compact(bytes, gpu_cap));
    let cache = trf("GPU cache: {usage}", &[("usage", &usage)]);
    let version = trf("Version: {version} ({gpu})", &[("version", &texturecraft_engine::VERSION), ("gpu", &adapter)]);

    DetailText::new(format!("{cache} | {version}"), details(app, ui, gpu_bytes, gpu_cap)).shade(Shade::Faint).show(ui);
}

/// The tooltip's lines: the viewport's GPU input cache, the RAM cache and, once written, the shader pipeline cache file.
/// A RAM ledger busy in another thread reads as unavailable and is read again shortly.
fn details(app: &TextureCraftApp, ui: &Ui, gpu_bytes: Option<u64>, gpu_cap: Option<u64>) -> String {
    let gpu_usage = gpu_bytes.map_or_else(|| tr("Unavailable").to_owned(), |bytes| usage_and_cap(bytes, gpu_cap));
    let gpu_detail = trf("Viewport GPU input cache: {usage}", &[("usage", &gpu_usage)]);
    let ram_usage = match cache_budget::ledger().try_held_and_cap_bytes() {
        Some((ram_bytes, ram_cap)) => usage_and_cap(ram_bytes as u64, ram_cap.map(|cap| cap as u64)),
        None => {
            frame::request_repaint_after(ui.ctx(), RAM_CACHE_RETRY.as_secs_f64());
            tr("Unavailable").to_owned()
        }
    };
    let ram_detail = trf("RAM cache: {usage}", &[("usage", &ram_usage)]);
    match app.gpu.as_ref().and_then(|gpu| gpu.compiles.persisted_cache_bytes()) {
        Some(bytes) => {
            let size = with_exact_bytes(detailed_size(bytes), exact_bytes(bytes));
            let disk_detail = trf("Shader pipeline cache file: {size}", &[("size", &size)]);
            format!("{gpu_detail}\n{ram_detail}\n{disk_detail}")
        }
        None => format!("{gpu_detail}\n{ram_detail}"),
    }
}

fn compact(bytes: u64, cap: Option<u64>) -> String {
    if let Some(cap) = cap {
        let cap = u128::from(cap);
        let percent = (u128::from(bytes) * 100 + cap / 2) / cap;
        return trf("{percent}%", &[("percent", &percent)]);
    }

    if bytes >= BYTES_PER_GIB {
        let size = format!("{:.1}", bytes as f64 / BYTES_PER_GIB as f64);
        trf("{size} GiB", &[("size", &size)])
    } else {
        trf("{size} MiB", &[("size", &bytes.div_ceil(BYTES_PER_MIB))])
    }
}

fn exact_bytes(bytes: u64) -> String {
    trf("{bytes} B", &[("bytes", &bytes)])
}

fn detailed_size(bytes: u64) -> String {
    let (unit, template) = if bytes >= BYTES_PER_GIB { (BYTES_PER_GIB, "{size} GiB") } else { (BYTES_PER_MIB, "{size} MiB") };
    let size = format!("{:.2}", bytes as f64 / unit as f64);
    trf(template, &[("size", &size)])
}

fn with_exact_bytes(size: String, bytes: String) -> String {
    trf("{size} ({bytes})", &[("size", &size), ("bytes", &bytes)])
}

fn usage_and_cap(bytes: u64, cap: Option<u64>) -> String {
    let ratio = |used: String, limit: String| trf("{used} / {limit}", &[("used", &used), ("limit", &limit)]);
    let size = ratio(detailed_size(bytes), cap.map_or_else(|| tr("Auto").to_owned(), detailed_size));
    let used_bytes = exact_bytes(bytes);
    let byte_detail = if let Some(cap) = cap { ratio(used_bytes, exact_bytes(cap)) } else { used_bytes };
    with_exact_bytes(size, byte_detail)
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::{NodeT, Queryable};

    use super::*;

    /// Steps past the framework's tooltip delay while the keyboard is on the readout
    const TOOLTIP_STEPS: usize = 6;

    #[test]
    fn the_status_uses_the_configured_gpu_cap_and_switches_to_size_on_auto() {
        const MIN_FOCUS_CONTRAST: f64 = 3.0;

        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);

        // Keep viewport work from competing with the GPU status driven by this fixture
        let session = texturecraft_engine::Session::closed().unwrap();
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1600.0, 960.0))
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|context| TextureCraftApp::new(context, session));
        let used = 3 * BYTES_PER_GIB / 2;
        let mut gpu = crate::gpu::tests::link_with_cache_bytes(used);
        gpu.adapter = "Test adapter (Vulkan)".into();
        harness.state_mut().gpu = Some(gpu);
        harness.state_mut().ui.prefs.language = "en".into();
        harness.state_mut().ui.prefs.brightness = crate::theme::Brightness::MediumLight;
        harness.state_mut().ui.prefs.accent = crate::theme::Accent::Green;
        harness.state_mut().ui.prefs.gpu_memory_budget_mb = 1024;
        harness.run_steps(2);

        let status = harness.get_by_label_contains("GPU cache: 150% | Version:");
        assert_eq!(status.accesskit_node().role(), egui::accesskit::Role::Label);
        assert!(status.accesskit_node().label().is_some_and(|text| text.contains("Test adapter (Vulkan)")));
        let description = status.accesskit_node().description().unwrap_or_default();
        assert!(description.contains(&format!("Viewport GPU input cache: 1.50 GiB / 1.00 GiB ({used} B / {BYTES_PER_GIB} B)")));
        assert!(description.contains("RAM cache:"));

        harness.state_mut().ui.prefs.gpu_memory_budget_mb = 0;
        harness.run_steps(2);

        let status = harness.get_by_label_contains("GPU cache: 1.5 GiB | Version:");
        assert!(status.accesskit_node().description().is_some_and(|text| text.contains(&format!("1.50 GiB / Auto ({used} B)"))));

        // A running task in the bar's body leaves the readout in place; nothing shows its details unasked
        harness.state_mut().session.log.info("test", "Compositing finished");
        crate::gpu::tests::set_gpu_composite_pending(harness.state().gpu.as_ref().unwrap(), true);
        harness.run_steps(2);

        assert!(harness.query_by_role_and_label(egui::accesskit::Role::ProgressIndicator, "GPU compositing").is_some());
        assert!(harness.query_by_label_contains("Viewport GPU input cache:").is_none());

        // Every focus stop has a node, so walking that many stops back reaches the readout
        let focus_stops = harness.query_all_by(|_| true).count();
        for _ in 0..=focus_stops {
            if harness.get_by_label_contains("GPU cache: 1.5 GiB | Version:").is_focused() {
                break;
            }

            // Bare Tab with no widget focused can be the application's Hide UI shortcut
            harness.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Tab);
            harness.step();
        }
        harness.run_steps(TOOLTIP_STEPS);

        let status = harness.get_by_label_contains("GPU cache: 1.5 GiB | Version:");
        assert!(status.is_focused());
        let center = status.rect().center();
        let (theme, mode) = crate::theme::Brightness::MediumLight.theme();
        let name = theme.as_str().trim_start_matches("craft.");
        let chrome = craft::ui::testing::style::tokens_named(name, mode, craft::theme::Contrast::Standard).color.surface.chrome;
        assert!(harness.output().shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Rect(rect) if
                rect.rect.center().distance(center) < 1.0
                    && rect.stroke.width > 0.0
                    && craft::theme::contrast_ratio(craft::theme::Rgba(rect.stroke.color.to_array()), chrome) >= MIN_FOCUS_CONTRAST)
        }));
        assert!(harness.get_by_label_contains("Viewport GPU input cache:").accesskit_node().label().is_some_and(|text| text.contains("1.50 GiB / Auto")));

        crate::gpu::tests::set_gpu_composite_pending(harness.state().gpu.as_ref().unwrap(), false);
        harness.run_steps(2);

        assert!(harness.query_by_label("GPU compositing").is_none());
        assert!(harness.get_by_label_contains("GPU cache: 1.5 GiB | Version:").is_focused());
        assert!(harness.query_by_label_contains("Viewport GPU input cache:").is_some());

        harness.key_press(egui::Key::Tab);
        harness.run_steps(2);

        assert!(!harness.get_by_label_contains("GPU cache: 1.5 GiB | Version:").is_focused());
    }
}
