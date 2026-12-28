use crate::{InstallPaths, Manifest, install_files_complete, launch, provision, settings, ui};
use neon_core::config::{NeonConfig, UpdateChannel, sparse::SparseConfig};
use serde::Serialize;
use std::process::ExitCode;

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    LocalVerified,
    LocalAttention,
    Current,
    RepairNeeded,
    ConfigDrift,
    NewRelease,
    ReleaseChecksumMismatch,
    OlderRelease,
    UnverifiedBuild,
    RemoteUnavailable,
}

#[derive(Serialize)]
pub struct Report {
    pub status: State,
    pub manager_version: &'static str,
    pub channel: &'static str,
    pub installed: Option<String>,
    pub available: Option<String>,
    pub installed_checksum: Option<String>,
    pub available_checksum: Option<String>,
    pub managed_files_verified: bool,
    pub configuration_matches: bool,
    pub runtime_checked: bool,
    pub runtime_alternates: Vec<provision::RuntimeAlternate>,
    pub generated_receipt_pending: bool,
    pub quality_profiles_ready: bool,
    pub quality_profile: String,
    pub quality_profile_source: &'static str,
    pub remote_error: Option<String>,
}

fn verified_hash(raw: Option<&str>) -> Option<&str> {
    raw.filter(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn classify(
    installed: Option<&str>,
    installed_hash: Option<&str>,
    available_tag: &str,
    available_hash: &str,
    files: bool,
    config: bool,
) -> State {
    let Some(hash) = verified_hash(installed_hash) else {
        return State::UnverifiedBuild;
    };
    let Some(tag) = installed else {
        return State::UnverifiedBuild;
    };
    if tag == available_tag {
        return if !hash.eq_ignore_ascii_case(available_hash) {
            State::ReleaseChecksumMismatch
        } else if !files {
            State::RepairNeeded
        } else if !config {
            State::ConfigDrift
        } else {
            State::Current
        };
    }
    match provision::compare_release_tags(tag, available_tag) {
        Some(std::cmp::Ordering::Less) => State::NewRelease,
        Some(std::cmp::Ordering::Greater) => State::OlderRelease,
        _ => State::UnverifiedBuild,
    }
}

impl Report {
    pub fn title(&self) -> &'static str {
        if self.generated_receipt_pending
            && matches!(self.status, State::LocalAttention | State::RepairNeeded)
        {
            return "One more step to finish the update.";
        }
        if !self.runtime_alternates.is_empty() {
            match self.status {
                State::LocalVerified => {
                    return "Installed release verified; alternate runtime in use.";
                }
                State::Current => return "Release up to date; alternate runtime in use.",
                _ => {}
            }
        }
        match self.status {
            State::LocalVerified => "Installed release verified.",
            State::LocalAttention => "Neon needs attention.",
            State::Current => "You're up to date.",
            State::RepairNeeded => "You're on the latest release, but files need repair.",
            State::ConfigDrift => "You're on the latest release, but configuration is out of sync.",
            State::NewRelease => "Update available.",
            State::ReleaseChecksumMismatch => "Release checksum differs from your receipt.",
            State::OlderRelease => "The selected channel offers an older release.",
            State::UnverifiedBuild => "Installed release identity could not be verified.",
            State::RemoteUnavailable => "Couldn't check for updates.",
        }
    }
    fn text(&self, verbose: bool) -> String {
        let mut out = format!("{}\n", self.title());
        let installed = self.installed.as_deref().unwrap_or("unknown release");
        let identity_known = self.installed.is_some() && self.installed_checksum.is_some();
        let additional_profiles = self.installed.is_some() && !self.quality_profiles_ready;
        let alternate_runtime = !self.runtime_alternates.is_empty();
        if matches!(self.status, State::NewRelease | State::OlderRelease) {
            out.push_str(&format!(
                "Neon {installed} {} {} · {}\n",
                ui::glyph("→", "->"),
                self.available.as_deref().unwrap_or("unknown"),
                self.channel
            ));
        } else {
            out.push_str(&format!("Neon {installed} · {}\n", self.channel));
        }
        if !matches!(self.status, State::NewRelease | State::OlderRelease)
            && let Some(available) = &self.available
            && self.installed.as_ref() != Some(available)
        {
            out.push_str(&format!("Available: {available}\n"));
        }
        if let Some(available) = &self.available {
            out.push_str(&format!(
                "Release notes: https://github.com/EithonX/mpv-neon/releases/tag/{available}\n"
            ));
        }
        if self.managed_files_verified && self.configuration_matches {
            if self.status == State::ReleaseChecksumMismatch {
                out.push_str("Installed files match the local receipt.\n");
            } else {
                out.push_str("Managed files and configuration verified.\n");
            }
        } else {
            if self.generated_receipt_pending {
                out.push_str("Upgrade files match the verified installation.\n");
            } else if !self.managed_files_verified {
                out.push_str("Managed files are missing, modified or unverified.\n");
            }
            if !self.configuration_matches {
                out.push_str("Generated configuration is out of sync.\n");
            }
        }
        match self.status {
            State::Current | State::LocalVerified => {}
            State::NewRelease => {
                out.push_str("\nRun neon update to install the available build.\n")
            }
            State::OlderRelease => out.push_str("\nRun neon update to review the downgrade.\n"),
            State::ReleaseChecksumMismatch => out.push_str("\nUpdate and repair of this release are blocked. Verify the release with its maintainer.\n"),
            State::RemoteUnavailable => {
                out.push_str("\nRemote release unknown. ");
                if let Some(error) = &self.remote_error {
                    out.push_str(&ui::sanitize_text(error));
                }
                out.push('\n');
                if self.generated_receipt_pending {
                    out.push_str("Open Neon once to complete the local upgrade step.\n");
                } else if !identity_known || !self.managed_files_verified {
                    out.push_str("Run neon doctor to inspect local installation health.\n");
                } else if !self.configuration_matches {
                    out.push_str("Run neon apply to rebuild local configuration.\n");
                }
                out.push_str("Check again when online.\n");
            }
            State::ConfigDrift => {
                if additional_profiles || alternate_runtime {
                    out.push_str("\nRun neon update to rebuild configuration and review runtime and picture profiles.\n");
                } else {
                    out.push_str("\nRun neon apply to rebuild configuration.\n");
                }
            }
            _ if self.generated_receipt_pending => {
                if self.quality_profiles_ready && !alternate_runtime {
                    out.push_str("\nOpen Neon once to finish the upgrade.\n");
                } else if alternate_runtime {
                    out.push_str("\nRun neon update once more to finish setup and retry the preferred runtime.\n");
                } else {
                    out.push_str("\nRun neon update once more to finish setup and prepare all picture profiles.\n");
                }
            }
            State::UnverifiedBuild if !identity_known => {
                out.push_str("\nRun neon doctor to inspect the release receipt. Exact-release repair requires a valid installed tag and checksum. With verified ownership, neon update can review a known target; otherwise restore a verified backup or install into a new directory.\n")
            }
            _ if !self.managed_files_verified || self.status == State::UnverifiedBuild => {
                out.push_str("\nRun neon doctor to inspect installation health, or neon repair to restore the recorded release.\n")
            }
            _ if !self.configuration_matches => {
                out.push_str("\nRun neon apply to rebuild configuration.\n")
            }
            _ => {}
        }
        out.push_str(&format!(
            "Quality profile ceiling: {} ({})\n",
            self.quality_profile, self.quality_profile_source
        ));
        if self.available.is_none() && self.remote_error.is_none() {
            out.push_str("Remote release: not checked.\n");
        }
        out.push_str("Playback runtime: not checked (neon doctor).\n");
        if additional_profiles
            && !(self.generated_receipt_pending
                && !alternate_runtime
                && matches!(self.status, State::LocalAttention | State::RepairNeeded))
        {
            out.push_str("Additional picture profiles are not ready.\n");
        }
        if alternate_runtime {
            for alternate in &self.runtime_alternates {
                out.push_str(&alternate.detail());
                out.push('\n');
            }
        }
        if matches!(self.status, State::Current | State::LocalVerified) {
            if additional_profiles && alternate_runtime {
                out.push_str("Run neon update to prepare all picture profiles and retry the preferred runtime.\n");
            } else if additional_profiles {
                out.push_str("Run neon update to prepare them.\n");
            } else if alternate_runtime {
                out.push_str("Run neon update to retry the preferred runtime.\n");
            }
        }
        if verbose {
            out.push_str(&format!(
                "\nInstalled hash   {}\nAvailable hash   {}\n",
                self.installed_checksum
                    .as_deref()
                    .unwrap_or("missing or invalid"),
                self.available_checksum.as_deref().unwrap_or("unknown")
            ));
            if let Some(error) = &self.remote_error {
                out.push_str(&format!("Remote error     {}\n", ui::sanitize_text(error)));
            }
        }
        out
    }
}

fn quality_profile_source(calibration: &neon_core::workload::Calibration) -> &'static str {
    if let Some(profile) = &calibration.workload {
        if profile.invalid_base {
            "stored supplemental measurement; base stale"
        } else if profile.matrix_issue.is_some() {
            "stored base measurement; supplemental unavailable"
        } else {
            "stored measurement"
        }
    } else if calibration.tier.is_some() {
        "stored tier only; no workload qualification"
    } else {
        "unmeasured estimate"
    }
}

fn same_receipt(
    paths: &InstallPaths,
    initial: &Option<provision::Versions>,
) -> Result<bool, String> {
    Ok(&provision::Versions::read_receipt(paths)? == initial)
}

pub fn report(paths: &InstallPaths, remote: bool) -> Result<Report, String> {
    if crate::atomic::has_transaction_journal(&paths.root_dir) {
        return Err("An update is incomplete. Recover with neon update.".into());
    }
    settings::check_missing_config(paths)?;
    let original = settings::read(&paths.neon_toml_path())?;
    let inputs = launch::UpdateInputs::capture(&paths.config_dir)?;
    let (cfg, measurements) =
        NeonConfig::from_install_with_measurements(&original, &paths.config_dir).map_err(|e| {
            format!(
                "Invalid preferences at {}: {e}. Run neon config edit or neon doctor.",
                paths.neon_toml_path().display()
            )
        })?;
    let sparse = SparseConfig::from_toml_str(&original).map_err(|e| e.to_string())?;
    let receipt = provision::Versions::read_receipt(paths)?;
    let empty = provision::Versions::default();
    let versions = receipt.as_ref().unwrap_or(&empty);
    let channel = match cfg.updates.channel {
        UpdateChannel::Stable => "stable",
        UpdateChannel::Beta => "beta",
    };
    let manifest =
        Manifest::from_json_str(provision::EMBEDDED_MANIFEST).map_err(|e| e.to_string())?;
    let structurally_complete = install_files_complete(paths);
    let files = structurally_complete && versions.intact(paths, &manifest, cfg.effective_tier());
    let generated_receipt_pending = !files
        && structurally_complete
        && provision::pending_generated_adapter_receipts(
            paths,
            &manifest,
            cfg.effective_tier(),
            versions,
        );
    let quality_profiles_ready = versions.all_profile_shaders_ready(paths, &manifest);
    let config = launch::generated_matches(paths, &cfg)?;
    let identity_verified =
        versions.release_tag().is_some() && verified_hash(versions.source("neon")).is_some();
    let mut report = Report {
        status: if !identity_verified {
            State::UnverifiedBuild
        } else if files && config {
            State::LocalVerified
        } else {
            State::LocalAttention
        },
        manager_version: crate::BUILD_TAG,
        channel,
        installed: versions.release_tag().map(str::to_owned),
        available: None,
        installed_checksum: verified_hash(versions.source("neon")).map(str::to_owned),
        available_checksum: None,
        managed_files_verified: files,
        configuration_matches: config,
        runtime_checked: false,
        runtime_alternates: provision::runtime_alternates(
            versions,
            paths,
            &manifest,
            crate::hardware::detect_avx2(),
        ),
        generated_receipt_pending,
        quality_profiles_ready,
        quality_profile: cfg.effective_tier().as_str().to_owned(),
        quality_profile_source: if cfg.hardware.tier != neon_core::config::TierSetting::Auto {
            "manual"
        } else if sparse.schema_version == 1 {
            "legacy settings; no workload qualification"
        } else {
            quality_profile_source(&measurements.ac)
        },
        remote_error: None,
    };
    if remote {
        let release = provision::resolve_release(cfg.updates.channel);
        ui::clear_live();
        match release {
            Ok(release) => {
                report.status = classify(
                    report.installed.as_deref(),
                    report.installed_checksum.as_deref(),
                    &release.tag,
                    &release.expected_hash,
                    files,
                    config,
                );
                report.available = Some(release.tag);
                report.available_checksum = Some(release.expected_hash);
            }
            Err(error) => {
                report.status = State::RemoteUnavailable;
                report.remote_error = Some(error);
            }
        }
    }
    if crate::atomic::has_transaction_journal(&paths.root_dir)
        || !same_receipt(paths, &receipt)?
        || settings::read(&paths.neon_toml_path())? != original
        || launch::UpdateInputs::capture(&paths.config_dir)? != inputs
    {
        return Err("Installation changed during inspection. Try again.".into());
    }
    Ok(report)
}

fn exit_code(report: &Report) -> ExitCode {
    if report.managed_files_verified
        && report.configuration_matches
        && !matches!(
            report.status,
            State::RemoteUnavailable | State::UnverifiedBuild | State::ReleaseChecksumMismatch
        )
    {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

pub fn run(paths: &InstallPaths, remote: bool, json: bool) -> Result<ExitCode, String> {
    let report = report(paths, remote)?;
    let code = exit_code(&report);
    if json {
        #[derive(Serialize)]
        struct CliReport<'a> {
            #[serde(flatten)]
            report: &'a Report,
            install_root: String,
            release_notes_url: Option<String>,
        }
        let text = serde_json::to_string_pretty(&CliReport {
            install_root: paths.root_dir.to_string_lossy().into_owned(),
            release_notes_url: report
                .available
                .as_ref()
                .map(|tag| format!("https://github.com/EithonX/mpv-neon/releases/tag/{tag}")),
            report: &report,
        })
        .map_err(|e| e.to_string())?;
        ui::print_text(&format!("{text}\n"));
    } else {
        ui::print_text(&format!(
            "{}Manager: {}\nInstallation: {}\n",
            report.text(ui::verbose()),
            report.manager_version,
            ui::single_line(&paths.root_dir.to_string_lossy())
        ));
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compare_stable_and_beta_order() {
        assert_eq!(
            provision::compare_release_tags("v0.1.0-beta.10", "v0.1.0"),
            Some(std::cmp::Ordering::Less)
        );
        assert_eq!(
            provision::compare_release_tags("v0.1.0-beta.10", "v0.1.0-beta.9"),
            Some(std::cmp::Ordering::Greater)
        );
        assert_eq!(provision::compare_release_tags("nope", "v0.1.0"), None);
    }
    #[test]
    fn release_and_local_integrity_are_independent() {
        let hash = "a".repeat(64);
        let other = "b".repeat(64);
        let test = |tag, receipt, available, expected, files, config| {
            classify(tag, receipt, available, expected, files, config)
        };
        assert_eq!(
            test(
                Some("v0.1.0-beta.10"),
                Some(&hash),
                "v0.1.0-beta.10",
                &hash,
                true,
                true
            ),
            State::Current
        );
        assert_eq!(
            test(
                Some("v0.1.0-beta.10"),
                Some(&hash),
                "v0.1.0-beta.10",
                &hash,
                false,
                true
            ),
            State::RepairNeeded
        );
        assert_eq!(
            test(
                Some("v0.1.0-beta.10"),
                Some(&hash),
                "v0.1.0-beta.10",
                &hash,
                true,
                false
            ),
            State::ConfigDrift
        );
        assert_eq!(
            test(
                Some("v0.1.0-beta.10"),
                Some(&hash),
                "v0.1.0-beta.10",
                &other,
                true,
                true
            ),
            State::ReleaseChecksumMismatch
        );
        assert_eq!(
            test(
                Some("v0.1.0-beta.10"),
                Some(&hash),
                "v0.1.0",
                &other,
                true,
                true
            ),
            State::NewRelease
        );
        assert_eq!(
            test(
                Some("v0.1.0"),
                Some(&hash),
                "v0.1.0-beta.10",
                &other,
                true,
                true
            ),
            State::OlderRelease
        );
        assert_eq!(
            test(None, None, "v0.1.0", &other, true, true),
            State::UnverifiedBuild
        );
        assert_eq!(
            test(None, Some(&hash), "v0.1.0", &hash, true, true),
            State::UnverifiedBuild
        );
        assert_eq!(
            test(
                Some("v0.1.0-beta.10"),
                Some(&hash),
                "v0.1.0",
                &hash,
                true,
                true
            ),
            State::NewRelease
        );
    }

    #[test]
    fn same_tag_checksum_mismatch_is_a_warning_and_nonzero_exit_even_when_local_files_match() {
        let mut report = Report {
            status: State::ReleaseChecksumMismatch,
            manager_version: "test",
            channel: "beta",
            installed: Some("v0.1.0-beta.10".into()),
            available: Some("v0.1.0-beta.10".into()),
            installed_checksum: Some("a".repeat(64)),
            available_checksum: Some("b".repeat(64)),
            managed_files_verified: true,
            configuration_matches: true,
            runtime_checked: false,
            runtime_alternates: Vec::new(),
            generated_receipt_pending: false,
            quality_profiles_ready: true,
            quality_profile: "lite".into(),
            quality_profile_source: "manual",
            remote_error: None,
        };
        assert_eq!(exit_code(&report), ExitCode::FAILURE);
        let text = report.text(false);
        assert!(text.contains("Release checksum differs from your receipt"));
        assert!(text.contains("Update and repair of this release are blocked"));
        assert!(!text.contains("Run neon update"));
        assert!(!text.contains("Installation verified"));
        report.quality_profiles_ready = false;
        let text = report.text(false);
        assert!(text.contains("Additional picture profiles are not ready."));
        assert!(!text.contains("Run neon update"));
        report.status = State::RemoteUnavailable;
        assert!(!report.text(false).contains("Run neon update"));
        report.status = State::Current;
        let text = report.text(false);
        assert!(text.starts_with("You're up to date."));
        assert_eq!(text.matches("Run neon update").count(), 1);
        report.status = State::RepairNeeded;
        report.generated_receipt_pending = true;
        report.managed_files_verified = false;
        let text = report.text(false);
        assert!(text.starts_with("One more step to finish the update."));
        assert_eq!(text.matches("Run neon update").count(), 1);
        assert!(!text.contains("need repair"));
        report.quality_profiles_ready = true;
        assert!(report.text(false).contains("Open Neon once"));
        report.generated_receipt_pending = false;
        report.managed_files_verified = true;
        report.status = State::LocalVerified;
        let text = report.text(false);
        assert!(text.contains("Installed release verified."));
        assert!(text.contains("Playback runtime: not checked (neon doctor)."));
        assert!(!text.contains("Neon is ready."));
        assert_eq!(
            serde_json::to_value(&report).unwrap()["runtime_checked"],
            false
        );
        report.runtime_alternates.push(provision::RuntimeAlternate {
            component: "mpv.exe".into(),
            selected_version: "v1".into(),
            preferred_version: "v2".into(),
        });
        assert!(report.text(false).contains("alternate runtime in use"));
        assert!(
            report
                .text(false)
                .contains("mpv.exe: verified alternate v1 (preferred v2)")
        );
        assert!(report.text(false).contains("Run neon update to retry"));
        report.quality_profiles_ready = false;
        let text = report.text(false);
        assert_eq!(text.matches("Run neon update").count(), 1);
        assert!(text.contains("prepare all picture profiles and retry the preferred runtime"));
        report.status = State::NewRelease;
        assert_eq!(report.text(false).matches("Run neon update").count(), 1);
        report.status = State::RemoteUnavailable;
        assert!(!report.text(false).contains("Run neon update"));
        assert_eq!(
            serde_json::to_value(&report).unwrap()["runtime_alternates"][0]["selected_version"],
            "v1"
        );
        report.status = State::ReleaseChecksumMismatch;
        assert!(!report.text(false).contains("Run neon update"));

        report.status = State::UnverifiedBuild;
        report.installed = None;
        report.installed_checksum = None;
        report.managed_files_verified = false;
        report.available = Some("v0.2.0-beta.1".into());
        let text = report.text(false);
        assert!(text.contains("Available: v0.2.0-beta.1"));
        assert!(text.contains(
            "Release notes: https://github.com/EithonX/mpv-neon/releases/tag/v0.2.0-beta.1"
        ));
        assert!(text.contains("Exact-release repair requires a valid installed tag and checksum"));
        assert!(!text.contains("neon repair to restore"));
        assert!(text.contains("Playback runtime: not checked"));

        report.status = State::RemoteUnavailable;
        report.available = None;
        report.remote_error = Some("Connection failed".into());
        let text = report.text(false);
        assert!(text.contains("Remote release unknown"));
        assert!(text.contains("Run neon doctor"));
        assert!(text.contains("Check again when online"));
        assert!(!text.contains("Release notes:"));
        assert!(!text.contains("You're up to date"));
    }

    #[test]
    fn profile_source_distinguishes_unmeasured_and_stored_tiers() {
        use neon_core::config::HardwareTier;
        use neon_core::workload::Calibration;
        assert_eq!(
            quality_profile_source(&Calibration::default()),
            "unmeasured estimate"
        );
        let legacy = Calibration {
            workload: None,
            tier: Some(HardwareTier::High),
        };
        assert_eq!(
            quality_profile_source(&legacy),
            "stored tier only; no workload qualification"
        );
        let mut workload: neon_core::workload::Workload =
            serde_json::from_value(serde_json::json!({
                "cinema":"high", "fast":"lite", "width":1920, "height":1080,
                "api":"d3d11", "shaders":"fixture"
            }))
            .unwrap();
        workload.matrix_issue = Some("stale".into());
        let calibration = Calibration {
            workload: Some(workload.clone()),
            tier: Some(HardwareTier::High),
        };
        assert_eq!(
            quality_profile_source(&calibration),
            "stored base measurement; supplemental unavailable"
        );
        workload.invalid_base = true;
        let calibration = Calibration {
            workload: Some(workload),
            tier: Some(HardwareTier::High),
        };
        assert_eq!(
            quality_profile_source(&calibration),
            "stored supplemental measurement; base stale"
        );
    }

    #[test]
    fn inspection_detects_receipt_replacement_and_corruption() {
        let root = std::env::temp_dir().join(format!("neon-check-receipt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let receipt = paths.config_dir.join("installed-versions.json");
        assert!(same_receipt(&paths, &None).unwrap());
        std::fs::write(&receipt, "{broken").unwrap();
        assert!(same_receipt(&paths, &None).is_err());
        std::fs::write(&receipt, r#"{"files":{}}"#).unwrap();
        assert!(!same_receipt(&paths, &None).unwrap());
        let initial = provision::Versions::read_receipt(&paths).unwrap();
        assert!(same_receipt(&paths, &initial).unwrap());
        std::fs::remove_file(receipt).unwrap();
        assert!(!same_receipt(&paths, &initial).unwrap());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn hash_validation_rejects_legacy_or_malformed_values() {
        assert!(verified_hash(Some("legacy")).is_none());
        assert!(verified_hash(Some(&"f".repeat(64))).is_some());
    }
}
