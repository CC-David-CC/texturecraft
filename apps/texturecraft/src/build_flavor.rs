//! The build-time channel, which is distinct from a launch selector: no runtime environment can
//! promote a stable build into the Nightly one.

use std::ffi::OsString;

pub use craft::nightly::BuildFlavor;

/// `TEXTURECRAFT_BUILD_CHANNEL=nightly-v1` at compile time (`build.rs`).
pub const COMPILED: BuildFlavor = if cfg!(texturecraft_nightly_v1) { BuildFlavor::NightlyV1 } else { BuildFlavor::Stable };

/// The version this binary was built as: the prepared feed identity in a nightly build, else the
/// workspace version (`build.rs` bakes it so both flavors read it the same way).
pub const BUILT_VERSION: &str = env!("TEXTURECRAFT_VERSION");

/// A refused nightly start explains itself in a native dialog: a release Windows build has no
/// console, and a Dock launch on macOS has none either.
pub fn needs_native_error(flavor: BuildFlavor, desktop_session: bool) -> bool {
    desktop_session && flavor == BuildFlavor::NightlyV1
}

/// `--version` or `-V` alone; a file called `--version` after `--` is never a query.
pub fn version_query(args: &[OsString]) -> bool {
    matches!(args, [arg] if arg == "--version" || arg == "-V")
}

/// The line `--version` prints: `<App> <version> (nightly-v1)` in a nightly build, exactly as the
/// Launcher and the release smoke test read it.
pub fn version(flavor: BuildFlavor) -> String {
    match flavor {
        BuildFlavor::Stable => format!("TextureCraft {BUILT_VERSION}"),
        BuildFlavor::NightlyV1 => format!("TextureCraft {BUILT_VERSION} (nightly-v1)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_nightly_desktop_refusal_requests_a_native_dialog() {
        assert!(needs_native_error(BuildFlavor::NightlyV1, true));
        assert!(!needs_native_error(BuildFlavor::NightlyV1, false));
        assert!(!needs_native_error(BuildFlavor::Stable, true));
        assert!(!needs_native_error(BuildFlavor::Stable, false));
    }

    #[test]
    fn the_nightly_version_line_is_exact_and_says_its_channel() {
        let nightly = version(BuildFlavor::NightlyV1);
        assert!(nightly.starts_with("TextureCraft "), "{nightly}");
        assert!(nightly.ends_with(" (nightly-v1)"), "{nightly}");
        assert_eq!(nightly, format!("TextureCraft {} (nightly-v1)", BUILT_VERSION));
        assert_eq!(version(BuildFlavor::Stable), format!("TextureCraft {BUILT_VERSION}"));
    }

    #[test]
    fn only_a_bare_version_flag_is_a_query() {
        assert!(version_query(&["--version".into()]));
        assert!(version_query(&["-V".into()]));
        assert!(!version_query(&["--".into(), "--version".into()]));
        assert!(!version_query(&["--version".into(), "--version".into()]));
        assert!(!version_query(&[]));
    }
}
