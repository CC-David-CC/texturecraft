//! The Launcher's nightly-v1 bootstrap and direct-launch self-isolation, backed by `craft-nightly`.
//!
//! Selected before logging, updates, fonts or saved state. Stable launches keep their arguments and
//! directory policy unchanged, and no environment is mutated: the profile is a value this process
//! reads, not a variable it exports.

use std::ffi::OsString;

pub use craft::nightly::{BuildFlavor, Launch, Profile, ProfileError, StartupOptions};

pub fn current() -> &'static Profile {
    craft::nightly::current().unwrap_or(&Profile::Stable)
}

/// Parse startup arguments for `flavor`, validate and prepare the isolated nightly profile root
/// (self-isolating into `craft::nightly::canonical_profile_root("texturecraft")` on direct nightly
/// launches, or using the explicit `--launch-profile nightly-v1 --profile-root <dir>` pair), and
/// install the resolved [`Profile`] into the process-wide `OnceLock`.
pub fn prepare(flavor: BuildFlavor, args: Vec<OsString>) -> Result<Launch, ProfileError> {
    let spec = crate::profile_root::spec();
    craft::nightly::prepare_launch(flavor, &spec, args, &StartupOptions::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    fn absolute() -> &'static str {
        if cfg!(windows) { r"C:\NightlyData\profiles\texturecraft" } else { "/nightly-data/profiles/texturecraft" }
    }

    #[test]
    fn stable_arguments_are_unchanged_and_nightly_flags_are_refused() {
        let spec = crate::profile_root::spec();
        for argv in [args(&[]), args(&["model.glb"]), args(&["--gpu", "nvidia"]), args(&["--", "--launch-profile", "model.glb"])] {
            let launch = craft::nightly::parse_startup(BuildFlavor::Stable, &spec, argv.clone(), &StartupOptions::new()).unwrap();
            assert_eq!(launch.profile, Profile::Stable);
            assert_eq!(launch.passthrough_args, argv);
        }

        let nightly_flags = args(&["--launch-profile", craft::nightly::NIGHTLY_V1_CONTRACT, "--profile-root", absolute(), "--"]);
        let err = craft::nightly::parse_startup(BuildFlavor::Stable, &spec, nightly_flags, &StartupOptions::new()).unwrap_err();
        assert!(matches!(err, ProfileError::NightlyFlagsInStableBuild));
    }

    #[test]
    fn direct_nightly_launch_self_isolates_to_canonical_root_and_preserves_args() {
        let spec = crate::profile_root::spec();
        let expected_root = craft::nightly::canonical_profile_root(crate::profile_root::APP_ID).expect("canonical profile root");
        let argv = args(&["model.glb", "--gpu", "nvidia"]);

        let launch = craft::nightly::parse_startup(BuildFlavor::NightlyV1, &spec, argv.clone(), &StartupOptions::new()).unwrap();
        assert_eq!(launch.profile, Profile::NightlyV1(expected_root));
        assert!(launch.profile.is_nightly());
        assert_eq!(launch.passthrough_args, argv);
        assert!(!launch.is_version_query());
    }

    #[test]
    fn explicit_launcher_flags_override_canonical_root_and_preserve_files() {
        let spec = crate::profile_root::spec();
        let argv = args(&[
            craft::nightly::LAUNCH_PROFILE_FLAG,
            craft::nightly::NIGHTLY_V1_CONTRACT,
            craft::nightly::PROFILE_ROOT_FLAG,
            absolute(),
            "--",
            "--profile-root",
            "model with spaces.glb",
        ]);

        let launch = craft::nightly::parse_startup(BuildFlavor::NightlyV1, &spec, argv, &StartupOptions::new()).unwrap();
        assert_eq!(launch.profile, Profile::NightlyV1(PathBuf::from(absolute())));
        assert_eq!(launch.passthrough_args, args(&["--profile-root", "model with spaces.glb"]));
    }

    #[test]
    fn invalid_profile_arguments_are_refused() {
        let spec = crate::profile_root::spec();
        for argv in [
            args(&["--launch-profile", craft::nightly::NIGHTLY_V1_CONTRACT]),
            args(&["--profile-root", absolute()]),
            args(&["--launch-profile", "future-v2", "--profile-root", absolute(), "--"]),
            args(&[
                "--launch-profile",
                craft::nightly::NIGHTLY_V1_CONTRACT,
                "--launch-profile",
                craft::nightly::NIGHTLY_V1_CONTRACT,
                "--profile-root",
                absolute(),
                "--",
            ]),
            args(&["--launch-profile", craft::nightly::NIGHTLY_V1_CONTRACT, "--profile-root", absolute(), "--profile-root", absolute(), "--"]),
            args(&["--launch-profile", craft::nightly::NIGHTLY_V1_CONTRACT, "--profile-root", "", "--"]),
            args(&["--gpu", "nvidia", "--launch-profile", craft::nightly::NIGHTLY_V1_CONTRACT, "--profile-root", absolute()]),
        ] {
            assert!(craft::nightly::parse_startup(BuildFlavor::NightlyV1, &spec, argv.clone(), &StartupOptions::new()).is_err(), "{argv:?}");
        }
    }

    #[test]
    fn version_queries_are_recognized_plain_and_via_launcher() {
        let spec = crate::profile_root::spec();
        for flag in ["--version", "-V"] {
            let plain = craft::nightly::parse_startup(BuildFlavor::NightlyV1, &spec, args(&[flag]), &StartupOptions::new()).unwrap();
            assert!(plain.is_version_query(), "plain {flag}");

            for header in [
                ["--launch-profile", craft::nightly::NIGHTLY_V1_CONTRACT, "--profile-root", absolute()],
                ["--profile-root", absolute(), "--launch-profile", craft::nightly::NIGHTLY_V1_CONTRACT],
            ] {
                let mut query = args(&header);
                query.push(flag.into());
                assert!(
                    craft::nightly::parse_startup(BuildFlavor::NightlyV1, &spec, query, &StartupOptions::new()).unwrap().is_version_query(),
                    "launcher {flag}"
                );
                let mut gpu = args(&header);
                gpu.extend(args(&["--gpu", "nvidia", flag]));
                let launch = craft::nightly::parse_startup(BuildFlavor::NightlyV1, &spec, gpu, &StartupOptions::new()).unwrap();
                assert!(!launch.is_version_query());
                assert_eq!(launch.passthrough_args, args(&["--gpu", "nvidia", flag]));
            }
        }

        let file_named_version = craft::nightly::parse_startup(BuildFlavor::NightlyV1, &spec, args(&["--", "--version"]), &StartupOptions::new()).unwrap();
        assert!(!file_named_version.is_version_query());
    }
}
