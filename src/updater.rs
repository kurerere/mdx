use std::collections::hash_map::RandomState;
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rune::{
    AppHandle, Color, Cursor, Curve, Easing, El, Family, LineCap, MotionIntent, ScrollSpec, Shape,
    Spring, SpringPair, TextStyle, Transition, Tx, col, el, icon, row, text,
};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Dialog, Kit, Markdown, MarkdownStyle, ScrollBar,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::State;
use crate::i18n::{
    changelog_updated_title, strings, update_available_tooltip, update_downloading_tooltip,
    update_error_message, update_ready_tooltip, update_restart_prompt, update_restarting_prompt,
    update_restarting_tooltip,
};
use crate::table::subtle_scrollbar_style;

pub const GITHUB_OWNER: &str = "kurerere";
pub const GITHUB_REPO: &str = "mdx";
pub const DEFAULT_LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/kurerere/mdx/releases/latest";

const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_UPDATE_REDIRECTS: usize = 5;
const TRUSTED_UPDATE_HOSTS: &[&str] = &[
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(33);
const CHECKSUM_ASSET_NAME: &str = "SHA256SUMS.txt";
const STAGING_LOCK_FILE: &str = ".lock";
const ORPHAN_STAGING_MAX_AGE: Duration = Duration::from_secs(600);
const MAX_STAGING_DIR_ATTEMPTS: usize = 32;
const MAX_UPDATE_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_EXTRACTED_BINARY_BYTES: u64 = 256 * 1024 * 1024;
const MAX_EXTRACTED_BUNDLE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_EXTRACTED_BUNDLE_FILE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 4096;
#[cfg(target_os = "windows")]
pub const WINDOWS_INNO_UNINSTALL_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{8E6B3C7A-4F2D-4A91-9B5E-7C1D2E3F4A5B}_is1";

static UPDATE_ARROW_ICON: rune::Icon = rune::Icon {
    name: "mdx-update-arrow",
    view: 16.0,
    body: r#"<path d="M8 12.2V3.8M4.3 7.4L8 3.7L11.7 7.4" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

static UPDATE_CHECK_ICON: rune::Icon = rune::Icon {
    name: "mdx-update-check",
    view: 16.0,
    body: r#"<path d="M4.2 8.3L6.8 10.9L11.9 5.5" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag: String,
    pub notes: String,
    pub html_url: String,
    pub asset_name: String,
    pub download_url: String,
    pub asset_size: Option<u64>,
    pub checksum_url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateDialogKind {
    ConfirmUpdate,
    Downloading,
    ConfirmRestart,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateError {
    Cancelled,
    Network { detail: String },
    InvalidUrl { detail: String },
    ChecksumMismatch { detail: String },
    ArchiveInvalid { detail: String },
    StagingFailed { detail: String },
    ResolveExecutable,
    InstallFailed { detail: String },
    RestartFailed { detail: String },
    Other { detail: String },
}

impl UpdateError {
    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::Cancelled | Self::ResolveExecutable => None,
            Self::Network { detail }
            | Self::InvalidUrl { detail }
            | Self::ChecksumMismatch { detail }
            | Self::ArchiveInvalid { detail }
            | Self::StagingFailed { detail }
            | Self::InstallFailed { detail }
            | Self::RestartFailed { detail }
            | Self::Other { detail } => {
                let trimmed = detail.trim();
                (!trimmed.is_empty()).then_some(trimmed)
            }
        }
    }

    pub fn from_download_error(detail: String) -> Self {
        let lower = detail.to_ascii_lowercase();
        if lower.contains("cancelled") {
            Self::Cancelled
        } else if lower.contains("refusing")
            || lower.contains("invalid current update url")
            || lower.contains("redirect")
            || lower.contains("location header")
        {
            Self::InvalidUrl { detail }
        } else if lower.contains("checksum")
            || lower.contains("sha-256")
            || lower.contains("sha256")
        {
            Self::ChecksumMismatch { detail }
        } else if lower.contains("download")
            || lower.contains("http ")
            || lower.contains("network")
            || lower.contains("timeout")
        {
            Self::Network { detail }
        } else if lower.contains("zip")
            || lower.contains("tar")
            || lower.contains("archive format")
            || lower.contains("unsafe archive")
            || lower.contains("not found in")
            || lower.contains("extracted binary")
            || lower.contains("exceeds maximum")
        {
            Self::ArchiveInvalid { detail }
        } else if lower.contains("staging")
            || lower.contains("archive file")
            || lower.contains("flushing archive")
            || lower.contains("finalizing archive")
            || lower.contains("writing archive")
            || lower.contains("rewinding archive")
        {
            Self::StagingFailed { detail }
        } else {
            Self::Other { detail }
        }
    }

    pub fn from_apply_error(detail: String) -> Self {
        let lower = detail.to_ascii_lowercase();
        if lower.contains("launching")
            || lower.contains("restart")
            || lower.contains("shellexecutew")
        {
            Self::RestartFailed { detail }
        } else if lower.contains("installing")
            || lower.contains("copy")
            || lower.contains("rename")
            || lower.contains("permission")
            || lower.contains("disk full")
            || lower.contains("create directory")
            || lower.contains("stat ")
            || lower.contains("executable")
            || lower.contains("bundle")
        {
            Self::InstallFailed { detail }
        } else {
            Self::Other { detail }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum UpdatePhase {
    #[default]
    Idle,
    Available(ReleaseInfo),
    Downloading {
        release: ReleaseInfo,
        downloaded: u64,
        total: Option<u64>,
    },
    Installing {
        release: ReleaseInfo,
    },
    ReadyToRestart {
        release: ReleaseInfo,
        staged_binary: PathBuf,
        staging_dir: PathBuf,
    },
    Restarting {
        release: ReleaseInfo,
    },
    Failed {
        release: ReleaseInfo,
        error: UpdateError,
    },
}

impl UpdatePhase {
    pub fn release(&self) -> Option<&ReleaseInfo> {
        match self {
            Self::Idle => None,
            Self::Available(r)
            | Self::Downloading { release: r, .. }
            | Self::Installing { release: r }
            | Self::ReadyToRestart { release: r, .. }
            | Self::Restarting { release: r }
            | Self::Failed { release: r, .. } => Some(r),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingChangelog {
    pub from_version: Option<String>,
    pub version: String,
    pub tag: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub html_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartupChangelogAction {
    None,
    ShowImmediate(PendingChangelog),
    FetchRemoteTag {
        from_version: String,
        version: String,
        tag: String,
    },
}

fn normalize_version(raw: &str) -> String {
    raw.trim().trim_start_matches(['v', 'V']).to_owned()
}

fn parse_semver(raw: &str) -> Option<semver::Version> {
    semver::Version::parse(&normalize_version(raw)).ok()
}

fn versions_match(a: &str, b: &str) -> bool {
    match (parse_semver(a), parse_semver(b)) {
        (Some(va), Some(vb)) => va == vb,
        _ => {
            let na = normalize_version(a);
            let nb = normalize_version(b);
            !na.is_empty() && na == nb
        }
    }
}

fn is_newer_version(prev: &str, current: &str) -> bool {
    matches!(
        (parse_semver(prev), parse_semver(current)),
        (Some(p), Some(c)) if c > p
    )
}

pub fn resolve_startup_changelog(
    current_version: &str,
    last_seen: Option<&str>,
    pending: Option<PendingChangelog>,
) -> StartupChangelogAction {
    if let Some(mut p) = pending
        && versions_match(&p.version, current_version)
    {
        if p.from_version.is_none() {
            p.from_version = last_seen
                .filter(|prev| !versions_match(prev, current_version))
                .map(normalize_version);
        }
        return StartupChangelogAction::ShowImmediate(p);
    }

    if let Some(prev) = last_seen
        && is_newer_version(prev, current_version)
    {
        let ver = normalize_version(current_version);
        return StartupChangelogAction::FetchRemoteTag {
            from_version: normalize_version(prev),
            version: ver.clone(),
            tag: format!("v{ver}"),
        };
    }

    StartupChangelogAction::None
}

struct PendingRestart {
    release: ReleaseInfo,
    prev_pending_changelog: Option<PendingChangelog>,
    rx: mpsc::Receiver<Result<(), String>>,
}

#[cfg(test)]
type RestartRunner = Arc<dyn Fn(&Path, &Path, &Path, &str) -> Result<(), String> + Send + Sync>;

#[derive(Default)]
pub struct UpdaterState {
    pub phase: UpdatePhase,
    pub dialog: Option<UpdateDialogKind>,
    pub error_details_open: bool,
    pub changelog: Option<PendingChangelog>,
    pub display_progress: f32,
    pub target_progress: f32,
    pub indeterminate_phase: f32,
    reduced_motion: AtomicBool,
    last_clock: Option<f64>,
    cancel_flag: Option<Arc<AtomicBool>>,
    staging_lock: Option<File>,
    pending_restart: Option<PendingRestart>,
    app_handle: Option<AppHandle<State>>,
    current_exe: Option<PathBuf>,
    #[cfg(test)]
    restart_runner: Option<RestartRunner>,
}

impl UpdaterState {
    pub fn set_reduced_motion(&self, reduced: bool) {
        self.reduced_motion.store(reduced, Ordering::Relaxed);
    }

    pub fn is_reduced_motion(&self) -> bool {
        self.reduced_motion.load(Ordering::Relaxed)
    }

    pub fn bind_runtime(&mut self, handle: AppHandle<State>, current_exe: Option<PathBuf>) {
        self.app_handle = Some(handle);
        self.current_exe = current_exe;
    }

    pub fn set_available(&mut self, release: ReleaseInfo) {
        self.phase = UpdatePhase::Available(release);
        self.display_progress = 0.0;
        self.target_progress = 0.0;
        self.indeterminate_phase = 0.0;
        self.last_clock = None;
    }

    pub fn on_check_result(&mut self, result: Result<Option<ReleaseInfo>, String>, tx: &mut Tx) {
        let Ok(Some(release)) = result else {
            return;
        };
        if !matches!(self.phase, UpdatePhase::Idle) {
            return;
        }
        tx.animated();
        self.set_available(release);
    }

    pub fn open_indicator_dialog(&mut self, tx: &mut Tx) {
        let kind = match &self.phase {
            UpdatePhase::Idle => return,
            UpdatePhase::Available(_) => UpdateDialogKind::ConfirmUpdate,
            UpdatePhase::Downloading { .. } | UpdatePhase::Installing { .. } => {
                UpdateDialogKind::Downloading
            }
            UpdatePhase::ReadyToRestart { .. } | UpdatePhase::Restarting { .. } => {
                UpdateDialogKind::ConfirmRestart
            }
            UpdatePhase::Failed { .. } => UpdateDialogKind::Error,
        };
        tx.animated();
        self.changelog = None;
        self.error_details_open = false;
        self.dialog = Some(kind);
    }

    pub fn close_dialog(&mut self, tx: &mut Tx) {
        tx.animated();
        self.dialog = None;
        self.error_details_open = false;
    }

    pub fn has_open_dialog(&self) -> bool {
        self.dialog.is_some() || self.changelog.is_some()
    }

    pub fn show_changelog(&mut self, changelog: PendingChangelog, tx: &mut Tx) {
        tx.animated();
        self.changelog = Some(changelog);
    }

    pub fn show_changelog_if_idle(&mut self, changelog: PendingChangelog, tx: &mut Tx) {
        if self.dialog.is_none() {
            self.show_changelog(changelog, tx);
        }
    }

    pub fn close_changelog(&mut self, tx: &mut Tx) {
        tx.animated();
        self.changelog = None;
    }

    pub fn start_download(&mut self, tx: &mut Tx) {
        if matches!(self.phase, UpdatePhase::Restarting { .. }) {
            return;
        }
        let Some(release) = self.phase.release().cloned() else {
            return;
        };
        if let Some(flag) = &self.cancel_flag {
            flag.store(true, Ordering::Relaxed);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(Arc::clone(&cancel));
        self.staging_lock = None;
        self.display_progress = 0.0;
        self.target_progress = 0.0;
        self.indeterminate_phase = 0.0;
        self.last_clock = Some(tx.clock());
        let total = release.asset_size;
        self.phase = UpdatePhase::Downloading {
            release: release.clone(),
            downloaded: 0,
            total,
        };
        self.dialog = None;
        tx.animated();
        tx.wake_after(Duration::ZERO);

        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let running_macos_bundle = cfg!(target_os = "macos")
            && self
                .current_exe
                .as_deref()
                .and_then(crate::default_editor::macos_app_bundle_dir)
                .is_some();

        std::thread::Builder::new()
            .name("mdx-updater".to_owned())
            .spawn(move || {
                let progress_handle = handle.clone();
                let installing_handle = handle.clone();
                let installing_release = release.clone();
                let mut last_emit = Instant::now() - PROGRESS_EMIT_INTERVAL;
                let mut last_pct: Option<u32> = None;

                let res = download_and_stage_update(
                    &release,
                    &cancel,
                    running_macos_bundle,
                    |downloaded, total_opt| {
                        let now = Instant::now();
                        let pct = total_opt
                            .filter(|&t| t > 0)
                            .map(|t| ((downloaded.saturating_mul(100)) / t).min(100) as u32);
                        let pct_changed = pct.is_some() && pct != last_pct;
                        let due = now.duration_since(last_emit) >= PROGRESS_EMIT_INTERVAL;
                        if !due && !pct_changed {
                            return;
                        }
                        last_emit = now;
                        if let Some(p) = pct {
                            last_pct = Some(p);
                        }
                        let rel_tag = release.tag.clone();
                        progress_handle.update_if(move |s, tx| {
                            let UpdatePhase::Downloading {
                                release: cur_rel,
                                downloaded: cur_dl,
                                total: cur_total,
                            } = &mut s.updater.phase
                            else {
                                return false;
                            };
                            if cur_rel.tag != rel_tag {
                                return false;
                            }
                            *cur_dl = downloaded;
                            if total_opt.is_some() {
                                *cur_total = total_opt;
                            }
                            if let Some(t) = *cur_total
                                && t > 0
                            {
                                let ratio = (downloaded as f64 / t as f64).clamp(0.0, 1.0) as f32;
                                s.updater.target_progress = ratio;
                                tx.wake_after(Duration::ZERO);
                            }
                            true
                        });
                    },
                    move || {
                        installing_handle.update(move |s, tx| {
                            if s.updater
                                .phase
                                .release()
                                .is_some_and(|r| r.tag == installing_release.tag)
                            {
                                tx.animated();
                                s.updater.phase = UpdatePhase::Installing {
                                    release: installing_release,
                                };
                                tx.wake_after(Duration::ZERO);
                            }
                        });
                    },
                );

                if cancel.load(Ordering::Relaxed) {
                    let rel_tag = release.tag.clone();
                    handle.update(move |s, tx| {
                        if s.updater.phase.release().is_some_and(|r| r.tag == rel_tag) {
                            tx.animated();
                            s.updater.cancel_flag = None;
                            s.updater.last_clock = None;
                            s.updater.display_progress = 0.0;
                            s.updater.target_progress = 0.0;
                            s.updater.phase = UpdatePhase::Available(release);
                            if s.updater.dialog == Some(UpdateDialogKind::Downloading) {
                                s.updater.dialog = None;
                            }
                        }
                    });
                    return;
                }

                match res {
                    Ok((staged_binary, staging_dir, lock_file)) => {
                        handle.update(move |s, tx| {
                            tx.animated();
                            s.updater.cancel_flag = None;
                            s.updater.staging_lock = Some(lock_file);
                            s.updater.last_clock = None;
                            s.updater.display_progress = 1.0;
                            s.updater.target_progress = 1.0;
                            s.updater.phase = UpdatePhase::ReadyToRestart {
                                release,
                                staged_binary,
                                staging_dir,
                            };
                            if s.updater.dialog == Some(UpdateDialogKind::Downloading) {
                                s.settings = None;
                                s.clear_overlay_focus(crate::app::OverlayKind::Settings);
                                s.reconcile_all_dirty_flags();
                                s.updater.dialog = Some(UpdateDialogKind::ConfirmRestart);
                            }
                        });
                    }
                    Err(message) => {
                        let error = UpdateError::from_download_error(message);
                        handle.update(move |s, tx| {
                            tx.animated();
                            s.updater.cancel_flag = None;
                            s.updater.staging_lock = None;
                            s.updater.last_clock = None;
                            s.updater.display_progress = 0.0;
                            s.updater.target_progress = 0.0;
                            s.updater.error_details_open = false;
                            s.updater.phase = UpdatePhase::Failed { release, error };
                            if s.updater.dialog == Some(UpdateDialogKind::Downloading) {
                                s.settings = None;
                                s.clear_overlay_focus(crate::app::OverlayKind::Settings);
                                s.updater.dialog = Some(UpdateDialogKind::Error);
                            }
                        });
                    }
                }
            })
            .ok();
    }

    pub fn cancel_download(&mut self, tx: &mut Tx) {
        if matches!(self.phase, UpdatePhase::Restarting { .. }) {
            return;
        }
        if let Some(flag) = &self.cancel_flag {
            flag.store(true, Ordering::Relaxed);
        }
        self.cancel_flag = None;
        self.staging_lock = None;
        self.last_clock = None;
        self.display_progress = 0.0;
        self.target_progress = 0.0;
        if let Some(release) = self.phase.release().cloned() {
            self.phase = UpdatePhase::Available(release);
        }
        self.dialog = None;
        tx.animated();
    }

    pub fn poll(&mut self, now: f64, reduced_motion: bool, tx: &mut Tx) -> bool {
        let active = matches!(
            self.phase,
            UpdatePhase::Downloading { .. }
                | UpdatePhase::Installing { .. }
                | UpdatePhase::Restarting { .. }
        );
        if !active {
            self.last_clock = None;
            return false;
        }
        if reduced_motion {
            self.last_clock = None;
            return match &self.phase {
                UpdatePhase::Downloading { total: Some(_), .. } => {
                    let target = self.target_progress.clamp(0.0, 1.0);
                    if self.display_progress != target {
                        self.display_progress = target;
                        true
                    } else {
                        false
                    }
                }
                UpdatePhase::Installing { .. } => {
                    if self.display_progress != 0.98 {
                        self.display_progress = 0.98;
                        true
                    } else {
                        false
                    }
                }
                UpdatePhase::Downloading { total: None, .. } | UpdatePhase::Restarting { .. } => {
                    false
                }
                _ => false,
            };
        }
        let dt = self
            .last_clock
            .map_or(1.0 / 60.0, |prev| (now - prev).clamp(0.0, 0.05)) as f32;
        self.last_clock = Some(now);

        match &self.phase {
            UpdatePhase::Downloading { total: Some(_), .. } => {
                let diff = self.target_progress - self.display_progress;
                if diff.abs() < 0.0008 {
                    if self.display_progress != self.target_progress {
                        self.display_progress = self.target_progress;
                        return true;
                    }
                    return false;
                }
                let alpha = 1.0 - (-dt * 14.0).exp();
                self.display_progress = (self.display_progress + diff * alpha).clamp(0.0, 1.0);
                tx.wake_after(Duration::ZERO);
                true
            }
            UpdatePhase::Downloading { total: None, .. }
            | UpdatePhase::Installing { .. }
            | UpdatePhase::Restarting { .. } => {
                self.indeterminate_phase =
                    (self.indeterminate_phase + dt * 4.2) % std::f32::consts::TAU;
                if matches!(self.phase, UpdatePhase::Installing { .. }) {
                    let diff = 0.98 - self.display_progress;
                    if diff.abs() > 0.001 {
                        let alpha = 1.0 - (-dt * 10.0).exp();
                        self.display_progress =
                            (self.display_progress + diff * alpha).clamp(0.0, 0.99);
                    }
                }
                tx.wake_after(Duration::ZERO);
                true
            }
            _ => false,
        }
    }

    #[cfg(test)]
    pub fn set_downloading_for_test(&mut self, release: ReleaseInfo, progress: f32) {
        let p = progress.clamp(0.0, 1.0);
        let total = release.asset_size.unwrap_or(10_000_000);
        let downloaded = ((total as f64) * f64::from(p)).round() as u64;
        self.phase = UpdatePhase::Downloading {
            release,
            downloaded,
            total: Some(total),
        };
        self.display_progress = p;
        self.target_progress = p;
    }

    #[cfg(test)]
    pub fn set_ready_for_test(&mut self, release: ReleaseInfo) {
        self.phase = UpdatePhase::ReadyToRestart {
            release,
            staged_binary: PathBuf::from("staged-mdx"),
            staging_dir: PathBuf::from("mdx-staging"),
        };
        self.display_progress = 1.0;
        self.target_progress = 1.0;
    }

    #[cfg(test)]
    pub fn set_restart_runner_for_test<F>(&mut self, runner: F)
    where
        F: Fn(&Path, &Path, &Path, &str) -> Result<(), String> + Send + Sync + 'static,
    {
        self.restart_runner = Some(Arc::new(runner));
    }

    #[cfg(test)]
    pub fn set_current_exe_for_test(&mut self, exe: PathBuf) {
        self.current_exe = Some(exe);
    }

    #[cfg(test)]
    pub fn set_staging_lock_for_test(&mut self, lock: File) {
        self.staging_lock = Some(lock);
    }

    #[cfg(test)]
    pub fn has_staging_lock_for_test(&self) -> bool {
        self.staging_lock.is_some()
    }
}

pub fn request_restart_for_update(s: &mut State, tx: &mut Tx) {
    if !matches!(s.updater.phase, UpdatePhase::ReadyToRestart { .. }) {
        return;
    }
    s.reconcile_all_dirty_flags();
    if !s
        .dirty_tabs_for(crate::app::UnsavedConfirmAction::RestartForUpdate)
        .is_empty()
    {
        let updater_focus = s.remove_overlay_focus(crate::app::OverlayKind::UpdaterDialog);
        s.open_unsaved_confirm(crate::app::UnsavedConfirmAction::RestartForUpdate);
        if let Some(entry) = updater_focus {
            s.push_overlay_focus(
                crate::app::OverlayKind::UnsavedConfirm,
                entry.trigger_key,
                entry.keyboard,
            );
        } else {
            s.push_overlay_focus(
                crate::app::OverlayKind::UnsavedConfirm,
                "update-indicator",
                true,
            );
        }
        tx.animated();
    } else {
        confirm_restart(s, tx);
    }
}

pub fn confirm_restart(s: &mut State, tx: &mut Tx) {
    let UpdatePhase::ReadyToRestart {
        release,
        staged_binary,
        staging_dir,
    } = s.updater.phase.clone()
    else {
        return;
    };
    let target_exe = match s
        .updater
        .current_exe
        .clone()
        .or_else(|| std::env::current_exe().ok())
    {
        Some(path) => path,
        None => {
            s.updater.staging_lock = None;
            s.updater.error_details_open = false;
            s.updater.phase = UpdatePhase::Failed {
                release,
                error: UpdateError::ResolveExecutable,
            };
            s.settings = None;
            s.clear_overlay_focus(crate::app::OverlayKind::Settings);
            s.updater.dialog = Some(UpdateDialogKind::Error);
            tx.animated();
            return;
        }
    };

    let pending = PendingChangelog {
        from_version: Some(current_app_version()),
        version: release.version.clone(),
        tag: release.tag.clone(),
        notes: release.notes.clone(),
        html_url: release.html_url.clone(),
    };
    let prev_pending = s.pending_changelog.replace(pending);
    s.persist_config();
    let config_flush = s.config_flush_handle();
    let doc_save_flush = s.doc_save_flush_handle();

    let worker_staging_lock = if !is_windows_installer_payload(&staged_binary) {
        // Move the staging dir lock onto the worker so it remains held while config flushes
        // and is released right before apply_update_and_relaunch deletes staging_dir.
        s.updater.staging_lock.take()
    } else {
        None
    };

    let (result_tx, result_rx) = mpsc::channel();
    let handle = s.updater.app_handle.clone();
    let version = release.version.clone();
    #[cfg(test)]
    let restart_runner = s.updater.restart_runner.clone();

    let spawn_res = std::thread::Builder::new()
        .name("mdx-update-restart".to_owned())
        .spawn(move || {
            doc_save_flush.flush();
            config_flush.flush();
            drop(worker_staging_lock);

            #[cfg(test)]
            let result = match restart_runner {
                Some(runner) => runner(&target_exe, &staged_binary, &staging_dir, &version),
                None => {
                    apply_update_and_relaunch(&target_exe, &staged_binary, &staging_dir, &version)
                }
            };
            #[cfg(not(test))]
            let result =
                apply_update_and_relaunch(&target_exe, &staged_binary, &staging_dir, &version);

            let _ = result_tx.send(result);
            if let Some(handle) = handle {
                handle.update(|s, tx| {
                    finish_pending_restart(s, tx);
                });
            }
        });

    match spawn_res {
        Ok(_) => {
            s.updater.pending_restart = Some(PendingRestart {
                release: release.clone(),
                prev_pending_changelog: prev_pending,
                rx: result_rx,
            });
            s.updater.last_clock = Some(tx.clock());
            s.updater.indeterminate_phase = 0.0;
            s.updater.phase = UpdatePhase::Restarting { release };
            tx.animated();
            tx.wake_after(Duration::ZERO);
        }
        Err(e) => {
            s.updater.staging_lock = None;
            s.pending_changelog = prev_pending;
            s.persist_config();
            s.updater.error_details_open = false;
            s.updater.phase = UpdatePhase::Failed {
                release,
                error: UpdateError::RestartFailed {
                    detail: format!("Failed to start update restart thread: {e}"),
                },
            };
            s.settings = None;
            s.clear_overlay_focus(crate::app::OverlayKind::Settings);
            s.updater.dialog = Some(UpdateDialogKind::Error);
            tx.animated();
        }
    }
}

pub fn finish_pending_restart(s: &mut State, tx: &mut Tx) -> bool {
    let outcome = {
        let Some(pending) = s.updater.pending_restart.as_ref() else {
            return false;
        };
        match pending.rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("Update restart worker exited unexpectedly".to_owned())
            }
        }
    };
    let Some(pending) = s.updater.pending_restart.take() else {
        return false;
    };
    match outcome {
        Ok(()) => {
            s.updater.dialog = None;
            tx.quit();
        }
        Err(message) => {
            s.updater.staging_lock = None;
            s.pending_changelog = pending.prev_pending_changelog;
            s.persist_config();
            s.updater.last_clock = None;
            s.updater.display_progress = 0.0;
            s.updater.target_progress = 0.0;
            s.updater.error_details_open = false;
            s.updater.phase = UpdatePhase::Failed {
                release: pending.release,
                error: UpdateError::from_apply_error(message),
            };
            s.settings = None;
            s.clear_overlay_focus(crate::app::OverlayKind::Settings);
            s.updater.dialog = Some(UpdateDialogKind::Error);
            tx.animated();
        }
    }
    true
}

pub fn poll_updater(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let finished = finish_pending_restart(s, tx);
    let reduced_motion = s.updater.is_reduced_motion();
    let animating = s.updater.poll(now, reduced_motion, tx);
    finished || animating
}

pub fn current_app_version() -> String {
    std::env::var("MDX_UPDATE_CURRENT_VERSION")
        .ok()
        .map(|s| s.trim().trim_start_matches(['v', 'V']).to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned())
}

pub fn spawn_startup_check(handle: AppHandle<State>) {
    if matches!(
        std::env::var("MDX_DISABLE_UPDATE_CHECK")
            .ok()
            .as_deref()
            .map(str::trim),
        Some("1" | "true" | "TRUE")
    ) {
        return;
    }

    std::thread::Builder::new()
        .name("mdx-update-check".to_owned())
        .spawn(move || {
            std::thread::sleep(Duration::from_millis(1200));
            let result = check_for_update();
            handle.update(move |s, tx| {
                s.updater.on_check_result(result, tx);
            });
        })
        .ok();
}

pub fn expected_asset_suffix_for(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("windows", "x86_64") => Some("-windows-x86_64.zip"),
        ("windows", "aarch64") => Some("-windows-aarch64.zip"),
        ("macos", "aarch64") => Some("-macos-aarch64.tar.gz"),
        ("macos", "x86_64") => Some("-macos-x86_64.tar.gz"),
        ("linux", "x86_64") => Some("-linux-x86_64.tar.gz"),
        ("linux", "aarch64") => Some("-linux-aarch64.tar.gz"),
        _ => None,
    }
}

pub fn expected_windows_installer_suffix_for(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("windows", "x86_64") => Some("-windows-x86_64-setup.exe"),
        ("windows", "aarch64") => Some("-windows-aarch64-setup.exe"),
        _ => None,
    }
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn paths_refer_to_same_dir(a: &Path, b: &Path) -> bool {
    fn normalize(path: &Path) -> String {
        let stripped = crate::default_editor::strip_verbatim_prefix(path);
        let raw = stripped.to_string_lossy();
        let trimmed = raw.trim().trim_end_matches(['/', '\\']);
        if cfg!(target_os = "windows") {
            trimmed.replace('/', "\\").to_ascii_lowercase()
        } else {
            trimmed.to_owned()
        }
    }
    let na = normalize(a);
    let nb = normalize(b);
    !na.is_empty() && na == nb
}

pub(crate) fn is_windows_installer_payload(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with("-setup.exe"))
}

#[cfg(target_os = "windows")]
fn should_use_windows_installer_update() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(parent) = exe.parent() else {
        return false;
    };
    let Ok(key) = windows_registry::LOCAL_MACHINE.open(WINDOWS_INNO_UNINSTALL_SUBKEY) else {
        return false;
    };
    let Ok(install_loc) = key.get_string("InstallLocation") else {
        return false;
    };
    paths_refer_to_same_dir(Path::new(&install_loc), parent)
}

#[cfg(not(target_os = "windows"))]
fn should_use_windows_installer_update() -> bool {
    false
}

#[derive(Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    size: Option<u64>,
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[cfg(test)]
pub fn parse_github_release(
    json: &str,
    current_version: &str,
    os: &str,
    arch: &str,
) -> Result<Option<ReleaseInfo>, String> {
    parse_github_release_with_mode(json, current_version, os, arch, false)
}

pub fn parse_github_release_with_mode(
    json: &str,
    current_version: &str,
    os: &str,
    arch: &str,
    prefer_windows_installer: bool,
) -> Result<Option<ReleaseInfo>, String> {
    let release: GithubRelease =
        serde_json::from_str(json).map_err(|e| format!("Invalid release JSON: {e}"))?;
    if release.draft || release.prerelease {
        return Ok(None);
    }

    let remote_raw = release.tag_name.trim().trim_start_matches(['v', 'V']);
    let current_raw = current_version.trim().trim_start_matches(['v', 'V']);
    let remote_ver = semver::Version::parse(remote_raw)
        .map_err(|e| format!("Invalid remote version `{}`: {e}", release.tag_name))?;
    let current_ver = semver::Version::parse(current_raw)
        .map_err(|e| format!("Invalid local version `{current_version}`: {e}"))?;
    if remote_ver <= current_ver {
        return Ok(None);
    }

    let installer_asset = if prefer_windows_installer {
        expected_windows_installer_suffix_for(os, arch).and_then(|suffix| {
            release
                .assets
                .iter()
                .find(|a| is_safe_asset_filename(&a.name) && a.name.ends_with(suffix))
        })
    } else {
        None
    };
    let asset = match installer_asset {
        Some(found) => found,
        None => {
            let Some(suffix) = expected_asset_suffix_for(os, arch) else {
                return Ok(None);
            };
            let Some(found) = release
                .assets
                .iter()
                .find(|a| is_safe_asset_filename(&a.name) && a.name.ends_with(suffix))
            else {
                return Ok(None);
            };
            found
        }
    };
    let checksum_url = release
        .assets
        .iter()
        .find(|a| a.name == CHECKSUM_ASSET_NAME)
        .map(|a| a.browser_download_url.clone());

    let html_url = if release.html_url.trim().is_empty() {
        format!(
            "https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/tag/{}",
            release.tag_name
        )
    } else {
        release.html_url
    };

    Ok(Some(ReleaseInfo {
        version: remote_ver.to_string(),
        tag: release.tag_name,
        notes: release.body.unwrap_or_default().trim().to_owned(),
        html_url,
        asset_name: asset.name.clone(),
        download_url: asset.browser_download_url.clone(),
        asset_size: asset.size,
        checksum_url,
    }))
}

pub fn parse_sha256sums(contents: &str, asset_name: &str) -> Option<String> {
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let hash = parts.next()?.trim();
        let file = parts
            .next()?
            .trim()
            .trim_start_matches('*')
            .trim_start_matches("./");
        if file == asset_name && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn http_agent(timeout: Duration, allow_http: bool) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .https_only(!allow_http)
        .max_redirects(0)
        .build();
    config.into()
}

pub fn parse_github_release_changelog(
    json: &str,
    from_version: Option<String>,
    expected_version: &str,
) -> Result<Option<PendingChangelog>, String> {
    let release: GithubRelease =
        serde_json::from_str(json).map_err(|e| format!("Invalid release JSON: {e}"))?;
    if release.draft {
        return Ok(None);
    }

    let notes = release.body.unwrap_or_default().trim().to_owned();
    if notes.is_empty() {
        return Ok(None);
    }

    let version = parse_semver(&release.tag_name)
        .map(|v| v.to_string())
        .unwrap_or_else(|| normalize_version(expected_version));
    let tag = if release.tag_name.trim().is_empty() {
        format!("v{version}")
    } else {
        release.tag_name
    };
    let html_url = if release.html_url.trim().is_empty() {
        format!("https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/tag/{tag}")
    } else {
        release.html_url
    };

    Ok(Some(PendingChangelog {
        from_version,
        version,
        tag,
        notes,
        html_url,
    }))
}

pub fn fetch_release_changelog_by_tag(
    from_version: Option<String>,
    version: &str,
    tag: &str,
) -> Result<Option<PendingChangelog>, String> {
    let custom_endpoint = std::env::var("MDX_RELEASE_TAG_ENDPOINT")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let allow_http = custom_endpoint.is_some();
    let url = custom_endpoint.unwrap_or_else(|| {
        format!("https://api.github.com/repos/{GITHUB_OWNER}/{GITHUB_REPO}/releases/tags/{tag}")
    });

    let app_ver = current_app_version();
    let user_agent = format!("mdx/{app_ver}");
    let agent = http_agent(CHECK_TIMEOUT, allow_http);
    let body = get_with_validated_redirects(
        &agent,
        &url,
        &[
            ("User-Agent", &user_agent),
            ("Accept", "application/vnd.github+json"),
        ],
        allow_http,
    )
    .map_err(|e| format!("Release notes fetch failed: {e}"))?
    .body_mut()
    .read_to_string()
    .map_err(|e| format!("Failed reading release notes response: {e}"))?;

    parse_github_release_changelog(&body, from_version, version)
}

pub fn spawn_changelog_fetch(
    handle: AppHandle<State>,
    from_version: String,
    version: String,
    tag: String,
) {
    if matches!(
        std::env::var("MDX_DISABLE_UPDATE_CHECK")
            .ok()
            .as_deref()
            .map(str::trim),
        Some("1" | "true" | "TRUE")
    ) {
        return;
    }

    std::thread::Builder::new()
        .name("mdx-changelog-fetch".to_owned())
        .spawn(move || {
            let Ok(Some(changelog)) =
                fetch_release_changelog_by_tag(Some(from_version), &version, &tag)
            else {
                return;
            };
            handle.update(move |s, tx| {
                s.updater.show_changelog_if_idle(changelog, tx);
            });
        })
        .ok();
}

pub fn check_for_update() -> Result<Option<ReleaseInfo>, String> {
    let custom_endpoint = std::env::var("MDX_UPDATE_ENDPOINT")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let allow_http = custom_endpoint.is_some();
    let url = custom_endpoint.unwrap_or_else(|| DEFAULT_LATEST_RELEASE_URL.to_owned());

    let version = current_app_version();
    let user_agent = format!("mdx/{version}");
    let agent = http_agent(CHECK_TIMEOUT, allow_http);
    let body = get_with_validated_redirects(
        &agent,
        &url,
        &[
            ("User-Agent", &user_agent),
            ("Accept", "application/vnd.github+json"),
        ],
        allow_http,
    )
    .map_err(|e| format!("Update check failed: {e}"))?
    .body_mut()
    .read_to_string()
    .map_err(|e| format!("Failed reading update response: {e}"))?;

    parse_github_release_with_mode(
        &body,
        &version,
        std::env::consts::OS,
        std::env::consts::ARCH,
        should_use_windows_installer_update(),
    )
}

fn allow_insecure_update_urls() -> bool {
    std::env::var("MDX_UPDATE_ENDPOINT")
        .ok()
        .is_some_and(|v| !v.trim().is_empty())
}

fn has_dot_or_encoded_dot_segment(path: &str) -> bool {
    path.split('/').any(|seg| {
        if seg == "." || seg == ".." {
            return true;
        }
        let lower = seg.to_ascii_lowercase();
        lower == "%2e" || lower == "%2e%2e" || lower == ".%2e" || lower == "%2e."
    })
}

pub(crate) fn validate_update_url(url: &str, allow_http_override: bool) -> Result<(), String> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.contains('\\') {
        return Err(format!("Refusing invalid update URL `{trimmed}`"));
    }
    let uri: ureq::http::Uri = trimmed
        .parse()
        .map_err(|e| format!("Refusing malformed update URL `{trimmed}`: {e}"))?;

    let scheme = uri
        .scheme_str()
        .ok_or_else(|| format!("Refusing update URL without scheme `{trimmed}`"))?;
    let is_https = scheme.eq_ignore_ascii_case("https");
    let is_http = scheme.eq_ignore_ascii_case("http");
    if !is_https && !(allow_http_override && is_http) {
        return Err(format!("Refusing non-HTTPS update URL `{trimmed}`"));
    }

    let authority = uri
        .authority()
        .ok_or_else(|| format!("Refusing update URL without host `{trimmed}`"))?;
    if authority.as_str().contains('@') {
        return Err(format!("Refusing update URL with userinfo `{trimmed}`"));
    }
    let host = authority.host();
    if host.is_empty() {
        return Err(format!("Refusing update URL with empty host `{trimmed}`"));
    }

    if !allow_http_override {
        if !matches!(authority.port_u16(), None | Some(443)) {
            return Err(format!(
                "Refusing update URL with non-default port `{trimmed}`"
            ));
        }

        let host_lower = host.to_ascii_lowercase();
        if !TRUSTED_UPDATE_HOSTS.contains(&host_lower.as_str()) {
            return Err(format!(
                "Refusing untrusted update host `{host}` in `{trimmed}`"
            ));
        }

        let path = uri.path();
        if host_lower == "github.com" {
            let required_prefix = format!("/{GITHUB_OWNER}/{GITHUB_REPO}/");
            if !path.starts_with(&required_prefix) || has_dot_or_encoded_dot_segment(path) {
                return Err(format!(
                    "Refusing GitHub update URL outside `{required_prefix}`: `{trimmed}`"
                ));
            }
        } else if host_lower == "api.github.com" {
            let required_prefix = format!("/repos/{GITHUB_OWNER}/{GITHUB_REPO}/");
            if !path.starts_with(&required_prefix) || has_dot_or_encoded_dot_segment(path) {
                return Err(format!(
                    "Refusing GitHub API update URL outside `{required_prefix}`: `{trimmed}`"
                ));
            }
        }
    }

    Ok(())
}

fn normalize_url_path(path: &str) -> String {
    let trailing_slash = path.ends_with('/') || path.ends_with("/.") || path.ends_with("/..");
    let mut segments: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    let mut normalized = format!("/{}", segments.join("/"));
    if trailing_slash && !normalized.ends_with('/') {
        normalized.push('/');
    }
    normalized
}

fn resolve_redirect_url(current_url: &str, location: &str) -> Result<String, String> {
    let raw_location = location.trim();
    let without_fragment = raw_location
        .split_once('#')
        .map_or(raw_location, |(before, _)| before)
        .trim();
    if without_fragment.is_empty() {
        return Err("Redirect response has empty Location header".to_owned());
    }

    let current_uri: ureq::http::Uri = current_url
        .trim()
        .parse()
        .map_err(|e| format!("Invalid current update URL `{current_url}`: {e}"))?;
    let current_scheme = current_uri
        .scheme_str()
        .ok_or_else(|| format!("Current update URL missing scheme `{current_url}`"))?;
    let current_authority = current_uri
        .authority()
        .ok_or_else(|| format!("Current update URL missing authority `{current_url}`"))?;

    if let Some(rest) = without_fragment.strip_prefix("//") {
        return Ok(format!("{current_scheme}://{rest}"));
    }

    if let Ok(parsed) = without_fragment.parse::<ureq::http::Uri>()
        && parsed.scheme().is_some()
    {
        return Ok(without_fragment.to_owned());
    }

    if without_fragment.starts_with('/') {
        return Ok(format!(
            "{current_scheme}://{current_authority}{without_fragment}"
        ));
    }

    if without_fragment.starts_with('?') {
        return Ok(format!(
            "{current_scheme}://{current_authority}{}{without_fragment}",
            current_uri.path()
        ));
    }

    let (rel_path, rel_query) = match without_fragment.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (without_fragment, None),
    };
    let current_path = current_uri.path();
    let base_dir = match current_path.rfind('/') {
        Some(idx) => &current_path[..=idx],
        None => "/",
    };
    let merged = normalize_url_path(&format!("{base_dir}{rel_path}"));
    match rel_query {
        Some(q) => Ok(format!(
            "{current_scheme}://{current_authority}{merged}?{q}"
        )),
        None => Ok(format!("{current_scheme}://{current_authority}{merged}")),
    }
}

fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn follow_validated_redirects_with<T>(
    initial_url: &str,
    allow_http_override: bool,
    mut send: impl FnMut(&str) -> Result<(u16, Option<String>, T), String>,
) -> Result<T, String> {
    let mut current_url = initial_url.trim().to_owned();
    validate_update_url(&current_url, allow_http_override)?;

    for _hop in 0..=MAX_UPDATE_REDIRECTS {
        let (status, location, payload) = send(&current_url)?;
        if !is_redirect_status(status) {
            return Ok(payload);
        }
        let location =
            location.ok_or_else(|| format!("Redirect ({status}) missing Location header"))?;
        let next_url = resolve_redirect_url(&current_url, &location)?;
        validate_update_url(&next_url, allow_http_override)?;
        current_url = next_url;
    }

    Err(format!(
        "Too many redirects while fetching update (max {MAX_UPDATE_REDIRECTS})"
    ))
}

fn get_with_validated_redirects(
    agent: &ureq::Agent,
    url: &str,
    headers: &[(&str, &str)],
    allow_http_override: bool,
) -> Result<ureq::http::Response<ureq::Body>, String> {
    follow_validated_redirects_with(url, allow_http_override, |target_url| {
        let mut req = agent.get(target_url);
        for &(name, value) in headers {
            req = req.header(name, value);
        }
        let response = req.call().map_err(|e| e.to_string())?;
        let status = response.status().as_u16();
        let location = if is_redirect_status(status) {
            match response.headers().get("location") {
                Some(val) => {
                    let s = val
                        .to_str()
                        .map_err(|e| format!("Invalid Location header encoding: {e}"))?;
                    Some(s.to_owned())
                }
                None => None,
            }
        } else {
            None
        };
        Ok((status, location, response))
    })
}

pub(crate) fn verify_sha256_manifest_with(
    checksum_url: Option<&str>,
    asset_name: &str,
    actual_hex: &str,
    allow_http_override: bool,
    fetch_sums: impl FnOnce(&str) -> Result<String, String>,
) -> Result<(), String> {
    let Some(url) = checksum_url.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(format!(
            "Missing {CHECKSUM_ASSET_NAME} checksum manifest for {asset_name}"
        ));
    };
    validate_update_url(url, allow_http_override)?;
    let sums_body = fetch_sums(url)?;
    let expected = parse_sha256sums(&sums_body, asset_name)
        .ok_or_else(|| format!("Checksum entry missing for {asset_name}"))?;
    if actual_hex != expected {
        return Err(format!(
            "Checksum mismatch for {asset_name}: expected {expected}, got {actual_hex}"
        ));
    }
    Ok(())
}

fn fallback_random_suffix() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let pid = std::process::id();

    let mut h1 = RandomState::new().build_hasher();
    h1.write_u64(seq);
    h1.write_u128(nanos);
    h1.write_u32(pid);

    let mut h2 = RandomState::new().build_hasher();
    h2.write_u128(nanos);
    h2.write_u64(seq.wrapping_add(1));
    h2.write_u32(pid);

    format!("{:016x}{:016x}", h1.finish(), h2.finish())
}

fn encode_lower_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn generate_staging_random_suffix() -> String {
    #[cfg(unix)]
    {
        let mut bytes = [0u8; 16];
        if File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut bytes))
            .is_ok()
        {
            return encode_lower_hex(&bytes);
        }
    }
    fallback_random_suffix()
}

fn create_staging_dir_with(
    temp_root: &Path,
    version: &str,
    pid: u32,
    mut next_suffix: impl FnMut() -> String,
) -> Result<PathBuf, String> {
    let builder = {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = DirBuilder::new();
            builder.mode(0o700);
            builder
        }
        #[cfg(not(unix))]
        {
            DirBuilder::new()
        }
    };

    for _ in 0..MAX_STAGING_DIR_ATTEMPTS {
        let suffix = next_suffix();
        let dir = temp_root.join(format!("mdx-update-{version}-{pid}-{suffix}"));
        match builder.create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Failed creating staging directory: {e}")),
        }
    }

    Err("Failed creating unique staging directory after multiple attempts".to_owned())
}

fn create_staging_dir_in(temp_root: &Path, version: &str, pid: u32) -> Result<PathBuf, String> {
    create_staging_dir_with(temp_root, version, pid, generate_staging_random_suffix)
}

fn acquire_staging_lock(staging_dir: &Path) -> Result<File, String> {
    let lock_path = staging_dir.join(STAGING_LOCK_FILE);
    let mut opts = OpenOptions::new();
    opts.create_new(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts
        .open(&lock_path)
        .map_err(|e| format!("Failed creating staging lock: {e}"))?;
    file.try_lock().map_err(|e| match e {
        TryLockError::WouldBlock => "Another update staging process holds this lock".to_owned(),
        TryLockError::Error(io_err) => format!("Failed locking staging directory: {io_err}"),
    })?;
    Ok(file)
}

struct DownloadStageConfig<'a> {
    allow_http: bool,
    temp_root: &'a Path,
    max_archive_bytes: u64,
}

fn validate_announced_download_size(
    header_total: Option<u64>,
    asset_size: Option<u64>,
    max_bytes: u64,
) -> Result<(), String> {
    if let Some(size) = header_total
        && size > max_bytes
    {
        return Err(format!(
            "Update download exceeds maximum allowed size ({size} > {max_bytes} bytes)"
        ));
    }
    if let Some(size) = asset_size
        && size > max_bytes
    {
        return Err(format!(
            "Update asset exceeds maximum allowed size ({size} > {max_bytes} bytes)"
        ));
    }
    Ok(())
}

fn stream_download_to_writer<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    hasher: &mut Sha256,
    cancel: &AtomicBool,
    total: Option<u64>,
    max_bytes: u64,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<u64, String> {
    let mut buf = [0u8; 32 * 1024];
    let mut downloaded = 0u64;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Update cancelled".to_owned());
        }
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Download read error: {e}"))?;
        if n == 0 {
            break;
        }
        let next_downloaded = downloaded.saturating_add(n as u64);
        if next_downloaded > max_bytes {
            return Err(format!(
                "Update download exceeds maximum allowed size ({max_bytes} bytes)"
            ));
        }
        writer
            .write_all(&buf[..n])
            .map_err(|e| format!("Failed writing archive: {e}"))?;
        hasher.update(&buf[..n]);
        downloaded = next_downloaded;
        on_progress(downloaded, total);
    }

    Ok(downloaded)
}

fn copy_bounded(
    reader: &mut impl Read,
    writer: &mut impl Write,
    limit: u64,
) -> Result<u64, String> {
    let mut limited = reader.take(limit.saturating_add(1));
    let copied = io::copy(&mut limited, writer).map_err(|e| format!("Bounded copy failed: {e}"))?;
    if copied > limit {
        return Err(format!(
            "Extracted data exceeds maximum allowed size ({limit} bytes)"
        ));
    }
    Ok(copied)
}

fn download_and_stage_update(
    release: &ReleaseInfo,
    cancel: &AtomicBool,
    macos_bundle_update: bool,
    on_progress: impl FnMut(u64, Option<u64>),
    on_installing: impl FnOnce(),
) -> Result<(PathBuf, PathBuf, File), String> {
    let temp_root = std::env::temp_dir();
    let config = DownloadStageConfig {
        allow_http: allow_insecure_update_urls(),
        temp_root: &temp_root,
        max_archive_bytes: MAX_UPDATE_ARCHIVE_BYTES,
    };
    download_and_stage_update_with_config(
        release,
        cancel,
        macos_bundle_update,
        &config,
        on_progress,
        on_installing,
    )
}

fn download_and_stage_update_with_config(
    release: &ReleaseInfo,
    cancel: &AtomicBool,
    macos_bundle_update: bool,
    config: &DownloadStageConfig<'_>,
    on_progress: impl FnMut(u64, Option<u64>),
    on_installing: impl FnOnce(),
) -> Result<(PathBuf, PathBuf, File), String> {
    if !is_safe_asset_filename(&release.asset_name) {
        return Err(format!(
            "Invalid release asset filename `{}`",
            release.asset_name
        ));
    }
    let allow_http = config.allow_http;
    validate_update_url(&release.download_url, allow_http)?;
    validate_announced_download_size(None, release.asset_size, config.max_archive_bytes)?;
    if release
        .checksum_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none()
    {
        return Err(format!(
            "Missing {CHECKSUM_ASSET_NAME} checksum manifest for {}",
            release.asset_name
        ));
    }

    let staging_dir =
        create_staging_dir_in(config.temp_root, &release.version, std::process::id())?;
    let lock_file = match acquire_staging_lock(&staging_dir) {
        Ok(lock) => lock,
        Err(err) => {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(err);
        }
    };

    let archive_path = staging_dir.join(&release.asset_name);
    let result = (|| -> Result<PathBuf, String> {
        let download_agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(DOWNLOAD_CONNECT_TIMEOUT))
            .timeout_global(Some(Duration::from_secs(600)))
            .https_only(!allow_http)
            .max_redirects(0)
            .build()
            .into();
        let user_agent = format!("mdx/{}", current_app_version());

        let mut response = get_with_validated_redirects(
            &download_agent,
            &release.download_url,
            &[("User-Agent", &user_agent)],
            allow_http,
        )
        .map_err(|e| format!("Download failed: {e}"))?;

        let header_total = response
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok());
        validate_announced_download_size(
            header_total,
            release.asset_size,
            config.max_archive_bytes,
        )?;
        let total = header_total.or(release.asset_size);

        let mut archive_opts = OpenOptions::new();
        archive_opts.create_new(true).read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            archive_opts.mode(0o600);
        }
        let file = archive_opts
            .open(&archive_path)
            .map_err(|e| format!("Failed creating archive file: {e}"))?;
        let mut writer = BufWriter::new(file);
        let mut hasher = Sha256::new();
        let mut reader = response.body_mut().as_reader();
        stream_download_to_writer(
            &mut reader,
            &mut writer,
            &mut hasher,
            cancel,
            total,
            config.max_archive_bytes,
            on_progress,
        )?;
        writer
            .flush()
            .map_err(|e| format!("Failed flushing archive: {e}"))?;
        let mut archive_file = writer
            .into_inner()
            .map_err(|e| format!("Failed finalizing archive writer: {}", e.error()))?;

        if cancel.load(Ordering::Relaxed) {
            return Err("Update cancelled".to_owned());
        }

        on_installing();

        let actual = encode_lower_hex(&hasher.finalize());
        verify_sha256_manifest_with(
            release.checksum_url.as_deref(),
            &release.asset_name,
            &actual,
            allow_http,
            |checksum_url| {
                let sums_agent = http_agent(CHECK_TIMEOUT, allow_http);
                get_with_validated_redirects(
                    &sums_agent,
                    checksum_url,
                    &[("User-Agent", &user_agent)],
                    allow_http,
                )
                .map_err(|e| format!("Failed downloading checksums: {e}"))?
                .body_mut()
                .read_to_string()
                .map_err(|e| format!("Failed reading checksums: {e}"))
            },
        )?;

        if cfg!(windows) && is_windows_installer_payload(&archive_path) {
            drop(archive_file);
            ensure_executable_metadata(&archive_path)?;
            return Ok(archive_path);
        }

        archive_file
            .seek(SeekFrom::Start(0))
            .map_err(|e| format!("Failed rewinding archive: {e}"))?;

        if cfg!(target_os = "macos") && macos_bundle_update {
            let staged_bundle = staging_dir.join("mdx.app");
            extract_macos_app_bundle_from_file(archive_file, &staged_bundle)?;
            let _ = fs::remove_file(&archive_path);
            return Ok(staged_bundle);
        }

        let staged_name = if cfg!(windows) {
            "staged-mdx.exe"
        } else {
            "staged-mdx"
        };
        let staged_path = staging_dir.join(staged_name);
        extract_binary_from_archive_file(
            archive_file,
            &release.asset_name,
            &staged_path,
            cfg!(windows),
        )?;
        let _ = fs::remove_file(&archive_path);
        Ok(staged_path)
    })();

    match result {
        Ok(staged) => Ok((staged, staging_dir, lock_file)),
        Err(err) => {
            drop(lock_file);
            let _ = fs::remove_dir_all(&staging_dir);
            Err(err)
        }
    }
}

#[cfg(test)]
fn extract_binary_from_archive(
    archive_path: &Path,
    dest_path: &Path,
    windows_binary: bool,
) -> Result<(), String> {
    let archive_name = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let file = File::open(archive_path).map_err(|e| format!("Open archive failed: {e}"))?;
    extract_binary_from_archive_file(file, archive_name, dest_path, windows_binary)
}

fn extract_binary_from_archive_file(
    archive_file: File,
    archive_name: &str,
    dest_path: &Path,
    windows_binary: bool,
) -> Result<(), String> {
    extract_binary_from_archive_file_with_limits(
        archive_file,
        archive_name,
        dest_path,
        windows_binary,
        MAX_ARCHIVE_ENTRIES,
        MAX_EXTRACTED_BINARY_BYTES,
    )
}

fn extract_binary_from_archive_file_with_limits(
    archive_file: File,
    archive_name: &str,
    dest_path: &Path,
    windows_binary: bool,
    max_entries: usize,
    max_binary_bytes: u64,
) -> Result<(), String> {
    let target_name = if windows_binary { "mdx.exe" } else { "mdx" };
    let file_name = archive_name.to_ascii_lowercase();

    if file_name.ends_with(".zip") {
        let mut archive =
            zip::ZipArchive::new(archive_file).map_err(|e| format!("Read zip failed: {e}"))?;
        if archive.len() > max_entries {
            return Err(format!(
                "Zip archive exceeds maximum allowed entry count ({max_entries})"
            ));
        }
        for idx in 0..archive.len() {
            let mut entry = archive
                .by_index(idx)
                .map_err(|e| format!("Read zip entry failed: {e}"))?;
            if entry.is_dir() {
                continue;
            }
            let Some(enclosed) = entry.enclosed_name() else {
                continue;
            };
            if is_safe_single_binary(&enclosed, target_name) {
                if entry.size() > max_binary_bytes {
                    return Err(format!(
                        "Binary `{target_name}` exceeds maximum allowed size ({max_binary_bytes} bytes)"
                    ));
                }
                let mut out = File::create(dest_path)
                    .map_err(|e| format!("Create staged binary failed: {e}"))?;
                if let Err(err) = copy_bounded(&mut entry, &mut out, max_binary_bytes) {
                    drop(out);
                    let _ = fs::remove_file(dest_path);
                    return Err(format!("Extract binary failed: {err}"));
                }
                out.flush()
                    .map_err(|e| format!("Flush staged binary failed: {e}"))?;
                ensure_executable_metadata(dest_path)?;
                return Ok(());
            }
        }
        Err(format!("Binary `{target_name}` not found in zip archive"))
    } else if file_name.ends_with(".tar.gz") || file_name.ends_with(".tgz") {
        let gz = flate2::read::GzDecoder::new(archive_file);
        let mut archive = tar::Archive::new(gz);
        let entries = archive
            .entries()
            .map_err(|e| format!("Read tar.gz entries failed: {e}"))?;
        let mut entry_count = 0usize;
        for entry_res in entries {
            entry_count += 1;
            if entry_count > max_entries {
                return Err(format!(
                    "Archive exceeds maximum allowed entry count ({max_entries})"
                ));
            }
            let mut entry = entry_res.map_err(|e| format!("Read tar entry failed: {e}"))?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let path = entry
                .path()
                .map_err(|e| format!("Read tar entry path failed: {e}"))?;
            if is_safe_single_binary(&path, target_name) {
                if entry
                    .header()
                    .size()
                    .ok()
                    .is_some_and(|size| size > max_binary_bytes)
                {
                    return Err(format!(
                        "Binary `{target_name}` exceeds maximum allowed size ({max_binary_bytes} bytes)"
                    ));
                }
                let mut out = File::create(dest_path)
                    .map_err(|e| format!("Create staged binary failed: {e}"))?;
                if let Err(err) = copy_bounded(&mut entry, &mut out, max_binary_bytes) {
                    drop(out);
                    let _ = fs::remove_file(dest_path);
                    return Err(format!("Extract binary failed: {err}"));
                }
                out.flush()
                    .map_err(|e| format!("Flush staged binary failed: {e}"))?;
                ensure_executable_metadata(dest_path)?;
                return Ok(());
            }
        }
        Err(format!(
            "Binary `{target_name}` not found in tar.gz archive"
        ))
    } else {
        Err(format!("Unsupported archive format: {archive_name}"))
    }
}

fn has_unsafe_path_component(path: &Path) -> bool {
    path.components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    })
}

fn is_safe_asset_filename(name: &str) -> bool {
    if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\\', '\0', ':']) {
        return false;
    }
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

fn is_safe_single_binary(path: &Path, target_name: &str) -> bool {
    if has_unsafe_path_component(path) {
        return false;
    }
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name == target_name)
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn safe_bundle_rel_path(path: &Path) -> Option<PathBuf> {
    if has_unsafe_path_component(path) {
        return None;
    }
    let mut parts = path
        .components()
        .filter(|c| !matches!(c, Component::CurDir));
    let first = parts.next()?;
    let Component::Normal(first_name) = first else {
        return None;
    };
    if first_name != "mdx.app" {
        return None;
    }
    let mut rel = PathBuf::new();
    for part in parts {
        if let Component::Normal(name) = part {
            rel.push(name);
        } else {
            return None;
        }
    }
    (!rel.as_os_str().is_empty()).then_some(rel)
}

#[cfg(test)]
fn extract_macos_app_bundle(archive_path: &Path, dest_app_dir: &Path) -> Result<(), String> {
    let file = File::open(archive_path).map_err(|e| format!("Open tar.gz failed: {e}"))?;
    extract_macos_app_bundle_from_file(file, dest_app_dir)
}

fn extract_macos_app_bundle_from_file(
    archive_file: File,
    dest_app_dir: &Path,
) -> Result<(), String> {
    extract_macos_app_bundle_from_file_with_limits(
        archive_file,
        dest_app_dir,
        MAX_ARCHIVE_ENTRIES,
        MAX_EXTRACTED_BUNDLE_FILE_BYTES,
        MAX_EXTRACTED_BUNDLE_BYTES,
    )
}

fn extract_macos_app_bundle_from_file_with_limits(
    archive_file: File,
    dest_app_dir: &Path,
    max_entries: usize,
    max_file_bytes: u64,
    max_bundle_bytes: u64,
) -> Result<(), String> {
    let gz = flate2::read::GzDecoder::new(archive_file);
    let mut archive = tar::Archive::new(gz);
    let entries = archive
        .entries()
        .map_err(|e| format!("Read tar.gz entries failed: {e}"))?;

    if dest_app_dir.exists() {
        let _ = fs::remove_dir_all(dest_app_dir);
    }
    fs::create_dir_all(dest_app_dir)
        .map_err(|e| format!("Create staged bundle directory failed: {e}"))?;

    let mut extracted_any = false;
    let mut entry_count = 0usize;
    let mut total_extracted_bytes = 0u64;
    for entry_res in entries {
        entry_count += 1;
        if entry_count > max_entries {
            return Err(format!(
                "App bundle archive exceeds maximum allowed entry count ({max_entries})"
            ));
        }
        let mut entry = entry_res.map_err(|e| format!("Read tar entry failed: {e}"))?;
        let entry_type = entry.header().entry_type();
        let path = entry
            .path()
            .map_err(|e| format!("Read tar entry path failed: {e}"))?
            .into_owned();
        if has_unsafe_path_component(&path) {
            return Err(format!("Unsafe archive entry path: {}", path.display()));
        }
        let Some(rel) = safe_bundle_rel_path(&path) else {
            continue;
        };
        if entry_type.is_symlink() || entry_type.is_hard_link() {
            return Err(format!(
                "Unsupported link entry in app bundle: {}",
                path.display()
            ));
        }
        let dest = dest_app_dir.join(&rel);
        if entry_type.is_dir() {
            fs::create_dir_all(&dest)
                .map_err(|e| format!("Create bundle directory failed: {e}"))?;
            continue;
        }
        if !entry_type.is_file() {
            continue;
        }
        let remaining_bundle_bytes = max_bundle_bytes.saturating_sub(total_extracted_bytes);
        let declared_size = entry.header().size().ok();
        if declared_size.is_some_and(|size| size > max_file_bytes) {
            return Err(format!(
                "Bundle file `{}` exceeds maximum allowed file size ({max_file_bytes} bytes)",
                path.display()
            ));
        }
        if declared_size.is_some_and(|size| size > remaining_bundle_bytes) {
            return Err(format!(
                "App bundle exceeds maximum allowed extracted size ({max_bundle_bytes} bytes)"
            ));
        }
        let file_limit = max_file_bytes.min(remaining_bundle_bytes);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Create bundle parent failed: {e}"))?;
        }
        let mut out = File::create(&dest).map_err(|e| format!("Create bundle file failed: {e}"))?;
        let copied = copy_bounded(&mut entry, &mut out, file_limit)
            .map_err(|e| format!("Extract bundle file failed: {e}"))?;
        total_extracted_bytes = total_extracted_bytes.saturating_add(copied);
        out.flush()
            .map_err(|e| format!("Flush bundle file failed: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = entry.header().mode().unwrap_or(0o644);
            let is_main_bin = rel == Path::new("Contents/MacOS/mdx");
            let target_mode = if is_main_bin || (mode & 0o100 != 0) {
                0o755
            } else {
                0o644
            };
            fs::set_permissions(&dest, fs::Permissions::from_mode(target_mode))
                .map_err(|e| format!("Set bundle file permissions failed: {e}"))?;
        }
        extracted_any = true;
    }

    if !extracted_any {
        return Err("`mdx.app` bundle not found in tar.gz archive".to_owned());
    }
    let main_bin = dest_app_dir.join("Contents").join("MacOS").join("mdx");
    ensure_executable_metadata(&main_bin)?;
    Ok(())
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub fn backup_bundle_path_for(target_bundle: &Path) -> PathBuf {
    let stem = target_bundle
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("mdx");
    target_bundle.with_file_name(format!("{stem}.old.app"))
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn sibling_tmp_bundle_path_for(target_bundle: &Path) -> PathBuf {
    target_bundle.with_file_name(".mdx-update-new.app")
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn copy_dir_all(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst)
        .map_err(|e| format!("Create directory {} failed: {e}", dst.display()))?;
    let entries =
        fs::read_dir(src).map_err(|e| format!("Read directory {} failed: {e}", src.display()))?;
    for entry_res in entries {
        let entry = entry_res.map_err(|e| format!("Read dir entry failed: {e}"))?;
        let file_type = entry
            .file_type()
            .map_err(|e| format!("Stat entry failed: {e}"))?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_all(&from, &to)?;
        } else if file_type.is_file() {
            fs::copy(&from, &to).map_err(|e| format!("Copy {} failed: {e}", from.display()))?;
            #[cfg(unix)]
            {
                let perms = fs::metadata(&from)
                    .map_err(|e| format!("Stat {} failed: {e}", from.display()))?
                    .permissions();
                fs::set_permissions(&to, perms)
                    .map_err(|e| format!("Set permissions on {} failed: {e}", to.display()))?;
            }
        }
    }
    Ok(())
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub fn swap_macos_app_bundle(target_bundle: &Path, staged_bundle: &Path) -> Result<(), String> {
    let parent = target_bundle
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| "Target app bundle has no parent directory".to_owned())?;
    let _ = parent;
    if !staged_bundle.is_dir() {
        return Err(format!(
            "Staged app bundle missing at {}",
            staged_bundle.display()
        ));
    }

    let sibling_tmp = sibling_tmp_bundle_path_for(target_bundle);
    if sibling_tmp.exists() {
        let _ = fs::remove_dir_all(&sibling_tmp);
    }
    copy_dir_all(staged_bundle, &sibling_tmp)?;

    let backup = backup_bundle_path_for(target_bundle);
    if backup.exists() {
        let _ = fs::remove_dir_all(&backup);
    }

    if target_bundle.exists() {
        fs::rename(target_bundle, &backup).map_err(|e| {
            let _ = fs::remove_dir_all(&sibling_tmp);
            format!("Failed moving active app bundle aside: {e}")
        })?;
    }

    if let Err(err) = fs::rename(&sibling_tmp, target_bundle) {
        if backup.exists() {
            let _ = fs::rename(&backup, target_bundle);
        }
        let _ = fs::remove_dir_all(&sibling_tmp);
        return Err(format!("Failed installing updated app bundle: {err}"));
    }

    Ok(())
}

fn ensure_executable_metadata(path: &Path) -> Result<(), String> {
    let meta = fs::metadata(path).map_err(|e| format!("Stat staged binary failed: {e}"))?;
    if meta.len() == 0 {
        return Err("Extracted binary is empty".to_owned());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = meta.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms)
            .map_err(|e| format!("Set executable permissions failed: {e}"))?;
    }
    Ok(())
}

pub fn backup_path_for(target_exe: &Path) -> PathBuf {
    let stem = target_exe
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("mdx");
    match target_exe.extension().and_then(|e| e.to_str()) {
        Some(ext) if !ext.is_empty() => target_exe.with_file_name(format!("{stem}.old.{ext}")),
        _ => target_exe.with_file_name(format!("{stem}.old")),
    }
}

pub fn swap_binary_files(target_exe: &Path, staged_binary: &Path) -> Result<(), String> {
    let parent = target_exe
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| "Target executable has no parent directory".to_owned())?;
    if !staged_binary.is_file() {
        return Err(format!(
            "Staged binary missing at {}",
            staged_binary.display()
        ));
    }

    let tmp_name = match target_exe.extension().and_then(|e| e.to_str()) {
        Some(ext) if !ext.is_empty() => format!(".mdx-update-new.{ext}"),
        _ => ".mdx-update-new".to_owned(),
    };
    let sibling_tmp = parent.join(tmp_name);
    let _ = fs::remove_file(&sibling_tmp);
    fs::copy(staged_binary, &sibling_tmp)
        .map_err(|e| format!("Failed copying update binary next to executable: {e}"))?;
    ensure_executable_metadata(&sibling_tmp)?;

    let backup = backup_path_for(target_exe);
    if backup.exists() {
        let _ = fs::remove_file(&backup);
    }

    if target_exe.exists() {
        fs::rename(target_exe, &backup).map_err(|e| {
            let _ = fs::remove_file(&sibling_tmp);
            format!("Failed moving active executable aside: {e}")
        })?;
    }

    if let Err(err) = fs::rename(&sibling_tmp, target_exe) {
        if backup.exists() {
            let _ = fs::rename(&backup, target_exe);
        }
        let _ = fs::remove_file(&sibling_tmp);
        return Err(format!("Failed installing updated executable: {err}"));
    }

    Ok(())
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn launch_windows_installer(installer_path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let op = wide("open");
    let clean_path = crate::default_editor::strip_verbatim_prefix(installer_path);
    let file: Vec<u16> = clean_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let params =
        wide("/SP- /SILENT /SUPPRESSMSGBOXES /NORESTART /CLOSEAPPLICATIONS /ALLUSERS /RELAUNCH");
    // SAFETY: `op`, `file`, and `params` are NUL-terminated UTF-16 strings outliving the synchronous call.
    let ret = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if (ret as isize) <= 32 {
        return Err(format!(
            "Failed launching Windows installer (ShellExecuteW code {})",
            ret as isize
        ));
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn sync_windows_uninstall_version(target_exe: &Path, new_version: &str) {
    let Some(parent) = target_exe.parent() else {
        return;
    };
    let Ok(key) = windows_registry::CURRENT_USER
        .options()
        .read()
        .write()
        .open(WINDOWS_INNO_UNINSTALL_SUBKEY)
    else {
        return;
    };
    let Ok(install_loc) = key.get_string("InstallLocation") else {
        return;
    };
    if paths_refer_to_same_dir(Path::new(&install_loc), parent) {
        let _ = key.set_string("DisplayVersion", new_version);
    }
}

fn apply_update_and_relaunch(
    target_exe: &Path,
    staged_binary: &Path,
    staging_dir: &Path,
    new_version: &str,
) -> Result<(), String> {
    let _ = new_version;
    #[cfg(target_os = "windows")]
    if is_windows_installer_payload(staged_binary) {
        launch_windows_installer(staged_binary)?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    if staged_binary
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        && let Some(bundle_dir) = crate::default_editor::macos_app_bundle_dir(target_exe)
    {
        swap_macos_app_bundle(&bundle_dir, staged_binary)?;
        let _ = fs::remove_dir_all(staging_dir);
        let _ = std::process::Command::new("codesign")
            .args(["--force", "--deep", "--sign", "-"])
            .arg(&bundle_dir)
            .status();
        return spawn_updated_executable(target_exe);
    }
    swap_binary_files(target_exe, staged_binary)?;
    let _ = fs::remove_dir_all(staging_dir);
    #[cfg(target_os = "windows")]
    sync_windows_uninstall_version(target_exe, new_version);
    #[cfg(target_os = "macos")]
    if let Some(bundle_dir) = crate::default_editor::macos_app_bundle_dir(target_exe) {
        let _ = std::process::Command::new("codesign")
            .args(["--force", "--deep", "--sign", "-"])
            .arg(&bundle_dir)
            .status();
    }
    spawn_updated_executable(target_exe)
}

fn spawn_updated_executable(target_exe: &Path) -> Result<(), String> {
    use std::process::{Command, Stdio};

    rune::release_instance();
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let pid = std::process::id().to_string();
    let mut cmd = Command::new(target_exe);
    cmd.args(&args)
        .env("RUNE_RELAUNCH_AFTER", &pid)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
        if cmd
            .creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB)
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
        let mut fallback = Command::new(target_exe);
        fallback
            .args(&args)
            .env("RUNE_RELAUNCH_AFTER", &pid)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(flags);
        fallback
            .spawn()
            .map(drop)
            .map_err(|e| format!("Failed launching updated app: {e}"))
    }

    #[cfg(not(target_os = "windows"))]
    {
        cmd.spawn()
            .map(drop)
            .map_err(|e| format!("Failed launching updated app: {e}"))
    }
}

fn is_staging_dir_for_pid(dir_name: &str, pid: u32) -> bool {
    let Some(rest) = dir_name.strip_prefix("mdx-update-") else {
        return false;
    };
    let Some((prefix, last)) = rest.rsplit_once('-') else {
        return false;
    };
    if last.parse::<u32>().ok() == Some(pid) {
        return true;
    }
    if !last.is_empty() && last.bytes().all(|b| b.is_ascii_hexdigit()) {
        return prefix
            .rsplit_once('-')
            .and_then(|(_, maybe_pid)| maybe_pid.parse::<u32>().ok())
            == Some(pid);
    }
    false
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn current_effective_uid() -> u32 {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: `geteuid` is a thread-safe POSIX syscall taking no arguments and always succeeding.
    unsafe { geteuid() }
}

fn open_existing_lock_nofollow(lock_path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        #[cfg(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd"
        ))]
        const O_NOFOLLOW: i32 = 0x0100;
        #[cfg(all(
            target_os = "linux",
            any(target_arch = "x86", target_arch = "x86_64", target_arch = "riscv64")
        ))]
        const O_NOFOLLOW: i32 = 0o400000;
        #[cfg(all(target_os = "linux", any(target_arch = "aarch64", target_arch = "arm")))]
        const O_NOFOLLOW: i32 = 0o100000;
        #[cfg(not(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            all(
                target_os = "linux",
                any(
                    target_arch = "x86",
                    target_arch = "x86_64",
                    target_arch = "riscv64",
                    target_arch = "aarch64",
                    target_arch = "arm"
                )
            )
        )))]
        const O_NOFOLLOW: i32 = 0;

        if O_NOFOLLOW != 0 {
            opts.custom_flags(O_NOFOLLOW);
        }
    }
    opts.open(lock_path)
}

fn cleanup_staging_dirs_in(temp_root: &Path, current_pid: u32, now: SystemTime) {
    let Ok(entries) = fs::read_dir(temp_root) else {
        return;
    };
    #[cfg(unix)]
    let current_uid = current_effective_uid();
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if !name.starts_with("mdx-update-") || is_staging_dir_for_pid(name, current_pid) {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() || !file_type.is_dir() {
            continue;
        }
        let path = entry.path();
        let Ok(dir_meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if dir_meta.file_type().is_symlink() || !dir_meta.file_type().is_dir() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if dir_meta.uid() != current_uid {
                continue;
            }
        }
        let lock_path = path.join(STAGING_LOCK_FILE);
        match fs::symlink_metadata(&lock_path) {
            Ok(lock_meta) => {
                if lock_meta.file_type().is_symlink() || !lock_meta.file_type().is_file() {
                    continue;
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if lock_meta.uid() != current_uid {
                        continue;
                    }
                }
                let Ok(lock_file) = open_existing_lock_nofollow(&lock_path) else {
                    continue;
                };
                if lock_file.try_lock().is_err() {
                    continue;
                }
                drop(lock_file);
                let _ = fs::remove_dir_all(&path);
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(_) => continue,
        }
        let is_stale = dir_meta
            .modified()
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age >= ORPHAN_STAGING_MAX_AGE);
        if is_stale {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

pub fn cleanup_old_binaries() {
    if let Ok(exe) = std::env::current_exe() {
        let backup = backup_path_for(&exe);
        if backup.exists() {
            let _ = fs::remove_file(&backup);
        }
        if let Some(parent) = exe.parent() {
            let tmp_name = match exe.extension().and_then(|e| e.to_str()) {
                Some(ext) if !ext.is_empty() => format!(".mdx-update-new.{ext}"),
                _ => ".mdx-update-new".to_owned(),
            };
            let sibling_tmp = parent.join(tmp_name);
            if sibling_tmp.exists() {
                let _ = fs::remove_file(&sibling_tmp);
            }
        }
        #[cfg(target_os = "macos")]
        if let Some(bundle_dir) = crate::default_editor::macos_app_bundle_dir(&exe) {
            let backup_bundle = backup_bundle_path_for(&bundle_dir);
            if backup_bundle.exists() {
                let _ = fs::remove_dir_all(&backup_bundle);
            }
            let tmp_bundle = sibling_tmp_bundle_path_for(&bundle_dir);
            if tmp_bundle.exists() {
                let _ = fs::remove_dir_all(&tmp_bundle);
            }
        }
    }

    cleanup_staging_dirs_in(&std::env::temp_dir(), std::process::id(), SystemTime::now());
}

pub fn spawn_startup_cleanup() {
    std::thread::Builder::new()
        .name("mdx-update-cleanup".to_owned())
        .spawn(cleanup_old_binaries)
        .ok();
}

fn hex_color(code: &str) -> Color {
    rune::color::hex(code).expect("valid hex color")
}

fn indicator_colors(phase: &UpdatePhase, k: &Kit) -> (Color, Color, Color, Color) {
    match phase {
        UpdatePhase::ReadyToRestart { .. } => {
            if k.dark {
                (
                    hex_color("#FACC15"),
                    hex_color("#FDE047"),
                    hex_color("#EAB308"),
                    hex_color("#141414"),
                )
            } else {
                (
                    hex_color("#B45309"),
                    hex_color("#9A4507"),
                    hex_color("#853B06"),
                    hex_color("#FFFFFF"),
                )
            }
        }
        _ => {
            let base = k.alpha(k.c.text_base, if k.dark { 0.13 } else { 0.09 });
            let hover = k.alpha(k.c.text_base, if k.dark { 0.21 } else { 0.15 });
            let press = k.alpha(k.c.text_base, if k.dark { 0.28 } else { 0.22 });
            (base, hover, press, k.c.text_base)
        }
    }
}

fn progress_ring_shape(
    progress: Option<f32>,
    indeterminate_phase: f32,
    size: f32,
    track_color: Color,
    arc_color: Color,
) -> Shape {
    let center = size * 0.5;
    let radius = center - 2.25;
    let track_steps = 48usize;
    let mut track_pts = Vec::with_capacity(track_steps);
    for i in 0..track_steps {
        let angle = (i as f32 / track_steps as f32) * std::f32::consts::TAU;
        track_pts.push([center + radius * angle.cos(), center + radius * angle.sin()]);
    }
    let mut shape = Shape::new().stroke_with(track_pts, true, 1.8, LineCap::Round, track_color);

    let (start, sweep) = match progress {
        Some(p) => (
            -std::f32::consts::FRAC_PI_2,
            p.clamp(0.0, 1.0) * std::f32::consts::TAU,
        ),
        None => (
            -std::f32::consts::FRAC_PI_2 + indeterminate_phase,
            std::f32::consts::FRAC_PI_2 * 1.15,
        ),
    };

    if sweep > 0.03 {
        let steps = ((sweep / std::f32::consts::TAU) * 48.0).ceil().max(4.0) as usize;
        let mut arc_pts = Vec::with_capacity(steps + 1);
        for i in 0..=steps {
            let angle = start + sweep * (i as f32 / steps as f32);
            arc_pts.push([center + radius * angle.cos(), center + radius * angle.sin()]);
        }
        shape = shape.stroke_with(arc_pts, false, 2.0, LineCap::Round, arc_color);
    }
    shape
}

fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    if bytes as f64 >= MIB {
        format!("{:.1} MB", bytes as f64 / MIB)
    } else if bytes as f64 >= KIB {
        format!("{:.0} KB", bytes as f64 / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub fn update_indicator(s: &State, k: &Kit, reduced_motion: bool) -> Option<El> {
    let release = s.updater.phase.release()?;
    let lang = s.appearance.language;
    let t = strings(lang);
    let pct = (s.updater.display_progress * 100.0)
        .round()
        .clamp(0.0, 99.0) as u32;

    let tooltip = match &s.updater.phase {
        UpdatePhase::Idle => return None,
        UpdatePhase::Available(_) => update_available_tooltip(lang, &release.version),
        UpdatePhase::Downloading { .. } | UpdatePhase::Installing { .. } => {
            update_downloading_tooltip(lang, pct)
        }
        UpdatePhase::ReadyToRestart { .. } => update_ready_tooltip(lang, &release.version),
        UpdatePhase::Restarting { .. } => update_restarting_tooltip(lang, &release.version),
        UpdatePhase::Failed { .. } => t.update_failed_title.to_owned(),
    };

    let (fill, hover, press, fg) = indicator_colors(&s.updater.phase, k);
    let indeterminate_phase = if reduced_motion {
        0.0
    } else {
        s.updater.indeterminate_phase
    };

    let badge_size = crate::ui::scaled_height(k, 26.0);
    let icon_size = k.text_size(14.0).round();
    let progress_style = crate::ui::scaled_text_style(k, 9.5, 650.0, 10.0);

    let inner = match &s.updater.phase {
        UpdatePhase::Idle => return None,
        UpdatePhase::Available(_) | UpdatePhase::Failed { .. } => row()
            .key("update-glyph-available")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .center()
            .transition(if reduced_motion {
                Transition::none()
            } else {
                Transition::scale(0.76)
                    .combined(Transition::opacity())
                    .springs(SpringPair {
                        enter: Spring::new(0.22, 0.05),
                        exit: Spring::new(0.14, 0.0),
                    })
            })
            .child(icon(&UPDATE_ARROW_ICON, icon_size).color(fg).a11y_hidden()),
        UpdatePhase::Downloading { total, .. } => {
            let ring_progress = total.map(|_| s.updater.display_progress);
            let track = k.alpha(fg, if k.dark { 0.24 } else { 0.18 });
            let shape =
                progress_ring_shape(ring_progress, indeterminate_phase, badge_size, track, fg);
            let mut ring_el = row()
                .key("update-glyph-progress")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .center()
                .shape(shape)
                .transition(if reduced_motion {
                    Transition::none()
                } else {
                    Transition::scale(0.84)
                        .combined(Transition::opacity())
                        .springs(SpringPair {
                            enter: Spring::new(0.22, 0.04),
                            exit: Spring::new(0.14, 0.0),
                        })
                });
            if ring_progress.is_some() {
                ring_el = ring_el.child(text(format!("{pct}")).font(progress_style).color(fg));
            }
            ring_el
        }
        UpdatePhase::Installing { .. } => {
            let track = k.alpha(fg, if k.dark { 0.24 } else { 0.18 });
            let shape = progress_ring_shape(
                Some(s.updater.display_progress.max(0.95)),
                indeterminate_phase,
                badge_size,
                track,
                fg,
            );
            row()
                .key("update-glyph-progress")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .center()
                .shape(shape)
                .transition(if reduced_motion {
                    Transition::none()
                } else {
                    Transition::scale(0.84)
                        .combined(Transition::opacity())
                        .springs(SpringPair {
                            enter: Spring::new(0.22, 0.04),
                            exit: Spring::new(0.14, 0.0),
                        })
                })
                .child(text("99").font(progress_style).color(fg))
        }
        UpdatePhase::ReadyToRestart { .. } => {
            let mut ready = row()
                .key("update-glyph-ready")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .center();
            if !reduced_motion {
                ready = ready.motion_intent(MotionIntent::OVERSHOOT);
            }
            ready
                .transition(if reduced_motion {
                    Transition::none()
                } else {
                    Transition::scale(0.55)
                        .combined(Transition::opacity())
                        .springs(SpringPair {
                            enter: Spring::new(0.32, 0.14),
                            exit: Spring::new(0.14, 0.0),
                        })
                })
                .child(icon(&UPDATE_CHECK_ICON, icon_size).color(fg).a11y_hidden())
        }
        UpdatePhase::Restarting { .. } => {
            let track = k.alpha(fg, if k.dark { 0.24 } else { 0.18 });
            let shape = progress_ring_shape(None, indeterminate_phase, badge_size, track, fg);
            row()
                .key("update-glyph-restarting")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .center()
                .shape(shape)
                .transition(if reduced_motion {
                    Transition::none()
                } else {
                    Transition::scale(0.84)
                        .combined(Transition::opacity())
                        .springs(SpringPair {
                            enter: Spring::new(0.22, 0.04),
                            exit: Spring::new(0.14, 0.0),
                        })
                })
        }
    };

    let mut button = row()
        .key("update-indicator")
        .role("button")
        .label(tooltip.clone())
        .help(tooltip)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .no_window_drag()
        .size(badge_size, badge_size)
        .center()
        .radius(badge_size * 0.5)
        .fill(fill)
        .hover(hover)
        .press(press);
    if reduced_motion {
        button = button.motion(Spring::NONE).transition(Transition::none());
    } else {
        button = button
            .dissolve()
            .motion(Spring::new(0.30, 0.0))
            .press_scale(0.92)
            .press_motion(Curve::tween(0.10, Easing::EASE_OUT), Spring::new(0.22, 0.0))
            .transition(
                Transition::scale(0.72)
                    .combined(Transition::opacity())
                    .springs(SpringPair {
                        enter: Spring::new(0.28, 0.08),
                        exit: Spring::new(0.18, 0.0),
                    }),
            );
    }
    let button = button
        .on_press(|s: &mut State, tx: &mut Tx| s.open_updater_indicator_dialog(tx))
        .child(inner);

    Some(k.focus_ring(button, 2.0, 2.0))
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ChangelogMarkdownFonts {
    pub(crate) body: TextStyle,
    pub(crate) headings: [TextStyle; 4],
    pub(crate) code_block: TextStyle,
}

pub(crate) fn changelog_markdown_fonts(k: &Kit) -> ChangelogMarkdownFonts {
    ChangelogMarkdownFonts {
        body: crate::ui::scaled_text_style(k, 13.0, 400.0, 20.0),
        headings: [
            crate::ui::scaled_text_style(k, 15.5, 600.0, 22.0),
            crate::ui::scaled_text_style(k, 14.5, 600.0, 20.0),
            crate::ui::scaled_text_style(k, 13.5, 600.0, 19.0),
            crate::ui::scaled_text_style(k, 13.0, 600.0, 19.0),
        ],
        code_block: crate::ui::scaled_text_style(k, 12.0, 400.0, 18.0).family(Family::Mono),
    }
}

pub(crate) fn changelog_markdown_style(k: &Kit, width: f32) -> MarkdownStyle {
    let hairline = k.alpha(k.c.text_base, if k.dark { 0.18 } else { 0.09 });
    let soft_fill = k.alpha(k.c.text_base, if k.dark { 0.075 } else { 0.04 });
    let code_fill = k.alpha(k.c.text_base, if k.dark { 0.09 } else { 0.032 });
    let fonts = changelog_markdown_fonts(k);
    MarkdownStyle::from_kit(k)
        .text_width(width)
        .prose_width(width)
        .prose_center(false)
        .body_font(fonts.body)
        .heading_font(1, fonts.headings[0])
        .heading_font(2, fonts.headings[1])
        .heading_font(3, fonts.headings[2])
        .heading_font(4, fonts.headings[3])
        .paragraph_margin(0.0, 8.0)
        .heading_margin(1, 4.0, 6.0)
        .heading_margin(2, 10.0, 6.0)
        .heading_margin(3, 8.0, 4.0)
        .list_margin(2.0, 8.0)
        .code_margin(6.0, 10.0)
        .inline_code_bg(k.alpha(k.c.text_base, if k.dark { 0.12 } else { 0.06 }))
        .code_block(code_fill, hairline)
        .code_block_padding(10.0, 8.0)
        .code_block_font(fonts.code_block)
        .table_outline(Some(hairline))
        .table_rules(hairline)
        .table_header_rule(hairline)
        .table_header_fill(soft_fill)
}

fn render_release_notes(
    notes: &str,
    key: &'static str,
    k: &Kit,
    content_width: f32,
    max_height: f32,
) -> El {
    let inner_width = (content_width - 24.0).max(180.0);
    let md = Markdown::new(notes)
        .selectable(true)
        .wrap_anywhere(true)
        .style(changelog_markdown_style(k, inner_width))
        .on_link_tx(|_: &mut State, url, tx| {
            let _ = tx.open_url(url);
        })
        .build(k);

    let scroller = k.focus_ring(
        col()
            .key(format!("{key}-scroll"))
            .w_full()
            .max_h(max_height)
            .padding(12.0)
            .radius(8.0)
            .fill(k.c.layer_02)
            .border(0.5, k.c.border_muted)
            .focusable(true)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(md),
        2.0,
        2.0,
    );

    col()
        .key(key)
        .w_full()
        .px(16.0)
        .pb(12.0)
        .child(ScrollBar::scroll_bar_styled(
            scroller,
            subtle_scrollbar_style(k),
        ))
}

pub fn update_dialog(s: &State, k: &Kit, viewport: [f32; 2], overlays: &mut Vec<El>) {
    let lang = s.appearance.language;
    let t = strings(lang);

    let Some(dialog_kind) = s.updater.dialog else {
        if let Some(changelog) = &s.updater.changelog {
            let dialog_w = 480.0_f32.min((viewport[0] - 40.0).max(320.0));
            let notes_max_h = 320.0_f32.min((viewport[1] - 200.0).max(140.0));
            let mut dialog = Dialog::new(
                "changelog",
                changelog_updated_title(lang, &changelog.version),
            )
            .open(true)
            .width(dialog_w)
            .fit()
            .close_label(t.changelog_dismiss)
            .on_close_tx(|s: &mut State, tx: &mut Tx| {
                s.updater.changelog = None;
                s.restore_overlay_focus(crate::app::OverlayKind::UpdaterChangelog, None, tx);
            });

            if let Some(from) = &changelog.from_version
                && !from.trim().is_empty()
                && !versions_match(from, &changelog.version)
            {
                dialog = dialog.description(format!(
                    "v{} → v{}",
                    normalize_version(from),
                    normalize_version(&changelog.version)
                ));
            }

            let body = if !changelog.notes.trim().is_empty() {
                render_release_notes(
                    &changelog.notes,
                    "changelog-notes",
                    k,
                    dialog_w - 32.0,
                    notes_max_h,
                )
            } else {
                col()
                    .key("changelog-notes")
                    .w_full()
                    .px(16.0)
                    .pb(12.0)
                    .child(
                        text(t.changelog_empty)
                            .font(k.ty.ui.lh(19.0))
                            .color(k.c.text_muted)
                            .w_full(),
                    )
            };

            let mut footer = row().gap(8.0).center_y();
            let release_url = changelog.html_url.trim().to_owned();
            if !release_url.is_empty() {
                footer = footer.child(
                    Button::new(t.changelog_view_release)
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Regular)
                        .on_press(move |_: &mut State, tx: &mut Tx| {
                            let _ = tx.open_url(&release_url);
                        })
                        .build(k)
                        .key("changelog-open-release"),
                );
            }
            footer = footer.child(
                Button::new(t.changelog_dismiss)
                    .variant(ButtonVariant::Contrast)
                    .control_size(ControlSize::Regular)
                    .on_press(|s: &mut State, tx: &mut Tx| {
                        s.updater.close_changelog(tx);
                        s.restore_overlay_focus(
                            crate::app::OverlayKind::UpdaterChangelog,
                            None,
                            tx,
                        );
                    })
                    .build(k)
                    .key("changelog-dismiss"),
            );

            dialog.child(body).footer(footer).build(k, overlays);
        }
        return;
    };
    let Some(release) = s.updater.phase.release() else {
        return;
    };

    let current = current_app_version();

    match dialog_kind {
        UpdateDialogKind::ConfirmUpdate => {
            let mut dialog = Dialog::new("update", t.update_available_title)
                .open(true)
                .width(420.0)
                .fit()
                .description(format!("v{current} → v{}", release.version))
                .close_label(t.update_later)
                .on_close_tx(|s: &mut State, tx: &mut Tx| {
                    s.updater.dialog = None;
                    s.restore_overlay_focus(
                        crate::app::OverlayKind::UpdaterDialog,
                        Some("update-indicator"),
                        tx,
                    );
                });

            if !release.notes.trim().is_empty() {
                dialog = dialog.child(render_release_notes(
                    &release.notes,
                    "update-notes",
                    k,
                    420.0 - 32.0,
                    180.0,
                ));
            }

            let footer = row()
                .gap(8.0)
                .center_y()
                .child(
                    Button::new(t.update_later)
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Regular)
                        .on_press(|s: &mut State, tx: &mut Tx| s.updater.close_dialog(tx))
                        .build(k)
                        .key("update-confirm-later"),
                )
                .child(
                    Button::new(t.update_now)
                        .variant(ButtonVariant::Contrast)
                        .control_size(ControlSize::Regular)
                        .on_press(|s: &mut State, tx: &mut Tx| s.updater.start_download(tx))
                        .build(k)
                        .key("update-confirm-start"),
                );

            dialog.footer(footer).build(k, overlays);
        }
        UpdateDialogKind::Downloading => {
            let (downloaded, total) = match &s.updater.phase {
                UpdatePhase::Downloading {
                    downloaded, total, ..
                } => (*downloaded, *total),
                _ => (0, release.asset_size),
            };
            let pct = (s.updater.display_progress * 100.0)
                .round()
                .clamp(0.0, 100.0) as u32;
            let track_width = 380.0;
            let fill_width = (track_width * s.updater.display_progress.clamp(0.0, 1.0)).max(6.0);
            let size_label = match total {
                Some(total_bytes) => {
                    format!(
                        "{} / {}",
                        format_bytes(downloaded),
                        format_bytes(total_bytes)
                    )
                }
                None => format_bytes(downloaded),
            };

            let progress_label = crate::i18n::update_progress_label(lang, pct, &size_label);
            let progress_body = col()
                .w_full()
                .px(16.0)
                .pb(16.0)
                .gap(10.0)
                .child(
                    row()
                        .w(track_width)
                        .h(6.0)
                        .radius(3.0)
                        .fill(k.c.layer_03)
                        .clip_rounded(3.0)
                        .child(crate::ui::accessible_progressbar(
                            el().key("update-dialog-progress-bar")
                                .h_full()
                                .w(fill_width)
                                .radius(3.0)
                                .fill(k.c.text_base),
                            progress_label,
                            f64::from(pct),
                            0.0,
                            100.0,
                            format!("{size_label} ({pct}%)"),
                        )),
                )
                .child(crate::ui::status_region(
                    row()
                        .key("update-dialog-progress-status")
                        .label(format!("{size_label} ({pct}%)"))
                        .w_full()
                        .justify_between()
                        .center_y()
                        .child(text(size_label).font(k.ty.ui_compact).color(k.c.text_muted))
                        .child(
                            text(format!("{pct}%"))
                                .font(k.ty.ui_compact)
                                .color(k.c.text_base),
                        ),
                ));

            let footer = row()
                .gap(8.0)
                .center_y()
                .child(
                    Button::new(t.update_cancel)
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Regular)
                        .on_press(|s: &mut State, tx: &mut Tx| s.updater.cancel_download(tx))
                        .build(k)
                        .key("update-download-cancel"),
                )
                .child(
                    Button::new(t.update_hide)
                        .variant(ButtonVariant::Contrast)
                        .control_size(ControlSize::Regular)
                        .on_press(|s: &mut State, tx: &mut Tx| s.updater.close_dialog(tx))
                        .build(k)
                        .key("update-download-hide"),
                );

            Dialog::new("update", t.update_downloading_title)
                .open(true)
                .width(412.0)
                .fit()
                .description(format!("v{}", release.version))
                .close_label(t.update_hide)
                .on_close_tx(|s: &mut State, tx: &mut Tx| {
                    s.updater.dialog = None;
                    s.restore_overlay_focus(
                        crate::app::OverlayKind::UpdaterDialog,
                        Some("update-indicator"),
                        tx,
                    );
                })
                .child(progress_body)
                .footer(footer)
                .build(k, overlays);
        }
        UpdateDialogKind::ConfirmRestart => {
            let restarting = matches!(s.updater.phase, UpdatePhase::Restarting { .. });
            let description = if restarting {
                update_restarting_prompt(lang, &release.version)
            } else {
                update_restart_prompt(lang, &release.version)
            };
            let mut dialog = Dialog::new("update", t.update_ready_title)
                .open(true)
                .width(412.0)
                .fit()
                .description(description)
                .close_label(t.update_later)
                .on_close_tx(|s: &mut State, tx: &mut Tx| {
                    if !matches!(s.updater.phase, UpdatePhase::Restarting { .. }) {
                        s.updater.dialog = None;
                        s.restore_overlay_focus(
                            crate::app::OverlayKind::UpdaterDialog,
                            Some("update-indicator"),
                            tx,
                        );
                    }
                });

            if !restarting && s.has_unsaved_documents_any_window() {
                dialog = dialog.child(
                    col()
                        .w_full()
                        .px(16.0)
                        .pb(14.0)
                        .child(crate::ui::alert_banner(
                            row()
                                .key("update-unsaved-warning")
                                .label(t.update_unsaved_warning)
                                .w_full()
                                .px(12.0)
                                .py(10.0)
                                .radius(8.0)
                                .fill(k.c.warning.bg)
                                .border(0.5, k.c.warning.border)
                                .child(
                                    text(t.update_unsaved_warning)
                                        .font(k.ty.ui_compact.lh(18.0))
                                        .color(k.c.warning.fg)
                                        .wrap()
                                        .w_full(),
                                ),
                        )),
                );
            }

            let footer = row()
                .gap(8.0)
                .center_y()
                .child(
                    Button::new(t.update_later)
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Regular)
                        .disabled(restarting)
                        .on_press(|s: &mut State, tx: &mut Tx| s.updater.close_dialog(tx))
                        .build(k)
                        .key("update-restart-later"),
                )
                .child(
                    Button::new(if restarting {
                        t.update_restarting
                    } else {
                        t.update_restart_now
                    })
                    .variant(ButtonVariant::Contrast)
                    .control_size(ControlSize::Regular)
                    .disabled(restarting)
                    .on_press(request_restart_for_update)
                    .build(k)
                    .key("update-confirm-restart"),
                );

            dialog.footer(footer).build(k, overlays);
        }
        UpdateDialogKind::Error => {
            let (err_msg, err_detail) = match &s.updater.phase {
                UpdatePhase::Failed { error, .. } => (
                    update_error_message(lang, error),
                    error.detail().map(str::to_owned),
                ),
                _ => (String::new(), None),
            };
            let release_url = release.html_url.clone();
            let details_open = s.updater.error_details_open;

            let mut alert_col = col()
                .key("update-error-message")
                .label(err_msg.clone())
                .w_full()
                .padding(12.0)
                .gap(8.0)
                .radius(8.0)
                .fill(k.c.danger.bg)
                .border(0.5, k.c.danger.border)
                .child(
                    text(err_msg)
                        .font(k.ty.ui_compact.lh(18.0))
                        .color(k.c.danger.fg)
                        .wrap()
                        .w_full(),
                );

            if let Some(detail) = err_detail {
                let copy_detail = detail.clone();
                let mut detail_actions =
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(crate::ui::accessible_disclosure_button(
                            Button::new(if details_open {
                                t.error_hide_details
                            } else {
                                t.error_show_details
                            })
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .on_press(|s: &mut State| {
                                s.updater.error_details_open = !s.updater.error_details_open;
                            })
                            .build(k)
                            .key("update-error-details"),
                            details_open,
                            Some("update-error-detail-text"),
                        ));
                if details_open {
                    detail_actions = detail_actions.child(
                        Button::new(t.error_copy_details)
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .on_press(move |_: &mut State, tx: &mut Tx| {
                                tx.copy(&copy_detail);
                            })
                            .build(k)
                            .key("update-error-copy-details"),
                    );
                }
                alert_col = alert_col.child(detail_actions);
                if details_open {
                    alert_col = alert_col.child(
                        text(detail)
                            .key("update-error-detail-text")
                            .font(rune::TextStyle {
                                size: k.text_size(11.0),
                                line_height: k.text_size(16.0),
                                ..k.ty.mono
                            })
                            .color(k.c.text_muted)
                            .wrap()
                            .w_full(),
                    );
                }
            }

            let body = col()
                .w_full()
                .px(16.0)
                .pb(14.0)
                .child(crate::ui::alert_banner(alert_col));

            let footer = row()
                .gap(8.0)
                .center_y()
                .child(
                    Button::new(t.update_open_release)
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Regular)
                        .on_press(move |_: &mut State, tx: &mut Tx| {
                            let _ = tx.open_url(&release_url);
                        })
                        .build(k)
                        .key("update-error-open"),
                )
                .child(
                    Button::new(t.update_later)
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Regular)
                        .on_press(|s: &mut State, tx: &mut Tx| s.updater.close_dialog(tx))
                        .build(k)
                        .key("update-error-close"),
                )
                .child(
                    Button::new(t.update_retry)
                        .variant(ButtonVariant::Contrast)
                        .control_size(ControlSize::Regular)
                        .on_press(|s: &mut State, tx: &mut Tx| s.updater.start_download(tx))
                        .build(k)
                        .key("update-error-retry"),
                );

            Dialog::new("update", t.update_failed_title)
                .open(true)
                .width(440.0)
                .fit()
                .description(format!("v{}", release.version))
                .close_label(t.update_later)
                .on_close_tx(|s: &mut State, tx: &mut Tx| {
                    s.updater.dialog = None;
                    s.restore_overlay_focus(
                        crate::app::OverlayKind::UpdaterDialog,
                        Some("update-indicator"),
                        tx,
                    );
                })
                .child(body)
                .footer(footer)
                .build(k, overlays);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_release_json(tag: &str, draft: bool, prerelease: bool) -> String {
        format!(
            r#"{{
  "tag_name": "{tag}",
  "draft": {draft},
  "prerelease": {prerelease},
  "body": "Faster block loading and Mermaid support.",
  "html_url": "https://github.com/kurerere/mdx/releases/tag/{tag}",
  "assets": [
    {{
      "name": "mdx-{tag}-windows-x86_64.zip",
      "browser_download_url": "https://example.test/mdx-{tag}-windows-x86_64.zip",
      "size": 12345678
    }},
    {{
      "name": "mdx-{tag}-macos-aarch64.tar.gz",
      "browser_download_url": "https://example.test/mdx-{tag}-macos-aarch64.tar.gz",
      "size": 9876543
    }},
    {{
      "name": "SHA256SUMS.txt",
      "browser_download_url": "https://example.test/SHA256SUMS.txt",
      "size": 256
    }}
  ]
}}"#
        )
    }

    #[test]
    fn parse_github_release_matches_newer_platform_asset() {
        let json = sample_release_json("v0.2.0", false, false);
        let parsed = parse_github_release(&json, "0.1.0", "windows", "x86_64")
            .expect("valid json")
            .expect("newer release should match");
        assert_eq!(parsed.version, "0.2.0");
        assert_eq!(parsed.tag, "v0.2.0");
        assert_eq!(parsed.asset_name, "mdx-v0.2.0-windows-x86_64.zip");
        assert_eq!(parsed.asset_size, Some(12345678));
        assert_eq!(
            parsed.checksum_url.as_deref(),
            Some("https://example.test/SHA256SUMS.txt")
        );

        let same = parse_github_release(&json, "0.2.0", "windows", "x86_64").unwrap();
        assert!(same.is_none());

        let older = parse_github_release(&json, "0.3.0", "windows", "x86_64").unwrap();
        assert!(older.is_none());

        let draft = parse_github_release(
            &sample_release_json("v0.2.0", true, false),
            "0.1.0",
            "windows",
            "x86_64",
        )
        .unwrap();
        assert!(draft.is_none());

        let pre = parse_github_release(
            &sample_release_json("v0.2.0", false, true),
            "0.1.0",
            "windows",
            "x86_64",
        )
        .unwrap();
        assert!(pre.is_none());

        let missing_arch = parse_github_release(&json, "0.1.0", "linux", "x86_64").unwrap();
        assert!(missing_arch.is_none());
    }

    #[test]
    fn parse_sha256sums_handles_standard_and_binary_markers() {
        let digest = "a".repeat(64);
        let text = format!(
            "# comment\n\
             {digest}  mdx-v0.2.0-windows-x86_64.zip\n\
             {digest} *mdx-v0.2.0-macos-aarch64.tar.gz\n"
        );
        assert_eq!(
            parse_sha256sums(&text, "mdx-v0.2.0-windows-x86_64.zip").as_deref(),
            Some(digest.as_str())
        );
        assert_eq!(
            parse_sha256sums(&text, "mdx-v0.2.0-macos-aarch64.tar.gz").as_deref(),
            Some(digest.as_str())
        );
        assert!(parse_sha256sums(&text, "missing.zip").is_none());
    }

    #[test]
    fn extract_binary_from_zip_and_tar_gz_and_reject_traversal() {
        let temp = std::env::temp_dir().join(format!("mdx-extract-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();

        // Test .zip extraction
        let zip_path = temp.join("test.zip");
        {
            let file = File::create(&zip_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("mdx.exe", opts).unwrap();
            zip.write_all(b"windows-exe-payload").unwrap();
            zip.finish().unwrap();
        }
        let zip_out = temp.join("out-mdx.exe");
        extract_binary_from_archive(&zip_path, &zip_out, true).unwrap();
        assert_eq!(fs::read(&zip_out).unwrap(), b"windows-exe-payload");

        // Test .tar.gz extraction
        let tar_path = temp.join("test.tar.gz");
        {
            let file = File::create(&tar_path).unwrap();
            let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut tar = tar::Builder::new(gz);
            let payload = b"unix-elf-payload";
            let mut header = tar::Header::new_gnu();
            header.set_size(payload.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, "mdx", &payload[..]).unwrap();
            tar.into_inner().unwrap().finish().unwrap();
        }
        let tar_out = temp.join("out-mdx");
        extract_binary_from_archive(&tar_path, &tar_out, false).unwrap();
        assert_eq!(fs::read(&tar_out).unwrap(), b"unix-elf-payload");

        // Reject path traversal
        assert!(!is_safe_single_binary(Path::new("../mdx.exe"), "mdx.exe"));
        assert!(is_safe_single_binary(Path::new("bin/mdx.exe"), "mdx.exe"));

        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn extract_binary_from_macos_app_bundle_tar_gz() {
        let temp = std::env::temp_dir().join(format!("mdx-macos-tar-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();

        let tar_path = temp.join("mdx-v0.2.0-macos-aarch64.tar.gz");
        {
            let file = File::create(&tar_path).unwrap();
            let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut tar = tar::Builder::new(gz);
            let plist = b"<plist/>";
            let mut plist_hdr = tar::Header::new_gnu();
            plist_hdr.set_size(plist.len() as u64);
            plist_hdr.set_mode(0o644);
            plist_hdr.set_cksum();
            tar.append_data(&mut plist_hdr, "mdx.app/Contents/Info.plist", &plist[..])
                .unwrap();

            let payload = b"macho-binary-payload";
            let mut bin_hdr = tar::Header::new_gnu();
            bin_hdr.set_size(payload.len() as u64);
            bin_hdr.set_mode(0o755);
            bin_hdr.set_cksum();
            tar.append_data(&mut bin_hdr, "mdx.app/Contents/MacOS/mdx", &payload[..])
                .unwrap();
            tar.into_inner().unwrap().finish().unwrap();
        }

        let extracted = temp.join("staged-mdx");
        extract_binary_from_archive(&tar_path, &extracted, false).unwrap();
        assert_eq!(fs::read(&extracted).unwrap(), b"macho-binary-payload");

        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn swap_binary_files_replaces_target_and_creates_backup() {
        let temp = std::env::temp_dir().join(format!("mdx-swap-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();

        let target = temp.join("mdx.exe");
        let staged = temp.join("staged-mdx.exe");
        fs::write(&target, b"old-version").unwrap();
        fs::write(&staged, b"new-version").unwrap();

        swap_binary_files(&target, &staged).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new-version");
        assert_eq!(fs::read(backup_path_for(&target)).unwrap(), b"old-version");

        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn poll_smoothly_converges_display_progress_and_stops_waking() {
        let mut updater = UpdaterState::default();
        let release = ReleaseInfo {
            version: "0.2.0".to_owned(),
            tag: "v0.2.0".to_owned(),
            notes: String::new(),
            html_url: String::new(),
            asset_name: "mdx.zip".to_owned(),
            download_url: String::new(),
            asset_size: Some(1000),
            checksum_url: None,
        };
        updater.phase = UpdatePhase::Downloading {
            release,
            downloaded: 500,
            total: Some(1000),
        };
        updater.target_progress = 0.5;
        updater.display_progress = 0.0;

        let mut tx = Tx::default();
        assert!(updater.poll(1.0, false, &mut tx));
        assert!(updater.display_progress > 0.0 && updater.display_progress < 0.5);

        let mut t = 1.0;
        for _ in 0..80 {
            t += 1.0 / 60.0;
            let mut step_tx = Tx::default();
            updater.poll(t, false, &mut step_tx);
        }
        assert!((updater.display_progress - 0.5).abs() < 0.001);

        let mut settled_tx = Tx::default();
        assert!(!updater.poll(t + 1.0 / 60.0, false, &mut settled_tx));
    }

    #[test]
    fn poll_reduced_motion_snaps_progress_keeps_phase_static_and_skips_wakes() {
        let release = ReleaseInfo {
            version: "0.2.0".to_owned(),
            tag: "v0.2.0".to_owned(),
            notes: String::new(),
            html_url: String::new(),
            asset_name: "mdx.zip".to_owned(),
            download_url: String::new(),
            asset_size: Some(1000),
            checksum_url: None,
        };

        // Determinate download: snaps directly to target_progress and clears last_clock.
        let mut updater = UpdaterState {
            phase: UpdatePhase::Downloading {
                release: release.clone(),
                downloaded: 500,
                total: Some(1000),
            },
            target_progress: 0.5,
            display_progress: 0.0,
            last_clock: Some(0.5),
            ..Default::default()
        };

        let mut tx = Tx::default();
        assert!(updater.poll(1.0, true, &mut tx));
        assert_eq!(updater.display_progress, 0.5);
        assert!(updater.last_clock.is_none());
        // Already snapped: subsequent poll does not dirty or request redraw.
        assert!(!updater.poll(2.0, true, &mut tx));

        // Indeterminate download: keeps indeterminate_phase stationary and returns false.
        updater.phase = UpdatePhase::Downloading {
            release: release.clone(),
            downloaded: 500,
            total: None,
        };
        updater.indeterminate_phase = 0.25;
        updater.last_clock = Some(2.0);
        assert!(!updater.poll(3.0, true, &mut tx));
        assert_eq!(updater.indeterminate_phase, 0.25);
        assert!(updater.last_clock.is_none());

        // Installing: snaps display_progress to 0.98 and keeps indeterminate_phase stationary.
        updater.phase = UpdatePhase::Installing {
            release: release.clone(),
        };
        updater.display_progress = 0.4;
        updater.indeterminate_phase = 0.25;
        updater.last_clock = Some(3.0);
        assert!(updater.poll(4.0, true, &mut tx));
        assert_eq!(updater.display_progress, 0.98);
        assert_eq!(updater.indeterminate_phase, 0.25);
        assert!(updater.last_clock.is_none());
        assert!(!updater.poll(5.0, true, &mut tx));

        // Restarting: keeps indeterminate_phase stationary and returns false.
        updater.phase = UpdatePhase::Restarting {
            release: release.clone(),
        };
        updater.indeterminate_phase = 0.25;
        updater.last_clock = Some(5.0);
        assert!(!updater.poll(6.0, true, &mut tx));
        assert_eq!(updater.indeterminate_phase, 0.25);
        assert!(updater.last_clock.is_none());
    }

    #[test]
    fn poll_updater_reduced_motion_schedules_no_followup_wakeups_in_runtime() {
        let release = ReleaseInfo {
            version: "0.2.0".to_owned(),
            tag: "v0.2.0".to_owned(),
            notes: String::new(),
            html_url: String::new(),
            asset_name: "mdx.zip".to_owned(),
            download_url: String::new(),
            asset_size: None,
            checksum_url: None,
        };

        let mut rt = rune::App::new(rune::AppSpec {
            poll: Some(crate::app::poll_app),
            ..rune::AppSpec::new("mdx", (800.0, 600.0), State::default, crate::ui::view)
        })
        .headless_runtime(
            (800.0, 600.0),
            rune::Env {
                system_dark: false,
                scale: 1.0,
            },
        );
        rt.set_system_reduced_motion(true);
        // Initial frame caches cx.is_reduced_motion() into s.updater during view().
        rt.frame(0.0);
        assert!(rt.state.updater.is_reduced_motion());

        rt.state.updater.phase = UpdatePhase::Downloading {
            release: release.clone(),
            downloaded: 600,
            total: Some(1000),
        };
        rt.state.updater.target_progress = 0.6;
        rt.state.updater.display_progress = 0.0;
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.updater.display_progress, 0.6);
        assert!(
            rt.wake_deadline().is_none(),
            "reduced-motion determinate download should snap without scheduling follow-up wakeups"
        );

        rt.state.updater.phase = UpdatePhase::Downloading {
            release: release.clone(),
            downloaded: 256,
            total: None,
        };
        rt.state.updater.indeterminate_phase = 0.0;
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.updater.indeterminate_phase, 0.0);
        assert!(
            rt.wake_deadline().is_none(),
            "reduced-motion indeterminate download should not schedule follow-up wakeups"
        );

        rt.state.updater.phase = UpdatePhase::Restarting { release };
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.updater.indeterminate_phase, 0.0);
        assert!(
            rt.wake_deadline().is_none(),
            "reduced-motion restarting indicator should not schedule follow-up wakeups"
        );
    }

    #[test]
    fn parse_github_release_with_mode_prefers_windows_installer_and_falls_back_to_zip() {
        let with_installer = r#"{
  "tag_name": "v0.2.0",
  "draft": false,
  "prerelease": false,
  "body": "Installer test.",
  "html_url": "https://github.com/kurerere/mdx/releases/tag/v0.2.0",
  "assets": [
    {
      "name": "mdx-v0.2.0-windows-x86_64.zip",
      "browser_download_url": "https://example.test/mdx-v0.2.0-windows-x86_64.zip",
      "size": 111
    },
    {
      "name": "mdx-v0.2.0-windows-x86_64-setup.exe",
      "browser_download_url": "https://example.test/mdx-v0.2.0-windows-x86_64-setup.exe",
      "size": 222
    }
  ]
}"#;
        let preferred =
            parse_github_release_with_mode(with_installer, "0.1.1", "windows", "x86_64", true)
                .unwrap()
                .unwrap();
        assert_eq!(preferred.asset_name, "mdx-v0.2.0-windows-x86_64-setup.exe");
        assert_eq!(preferred.asset_size, Some(222));

        let portable =
            parse_github_release_with_mode(with_installer, "0.1.1", "windows", "x86_64", false)
                .unwrap()
                .unwrap();
        assert_eq!(portable.asset_name, "mdx-v0.2.0-windows-x86_64.zip");

        let zip_only = sample_release_json("v0.2.0", false, false);
        let fallback =
            parse_github_release_with_mode(&zip_only, "0.1.1", "windows", "x86_64", true)
                .unwrap()
                .unwrap();
        assert_eq!(fallback.asset_name, "mdx-v0.2.0-windows-x86_64.zip");
    }

    #[test]
    fn paths_refer_to_same_dir_handles_slashes_verbatim_and_case() {
        assert!(paths_refer_to_same_dir(
            Path::new(r"C:\Program Files\mdx\"),
            Path::new(r"\\?\C:\Program Files\mdx")
        ));
        assert!(paths_refer_to_same_dir(
            Path::new(r"C:\Users\Alice\AppData\Local\Programs\mdx/"),
            Path::new(r"C:\Users\Alice\AppData\Local\Programs\mdx")
        ));
        if cfg!(target_os = "windows") {
            assert!(paths_refer_to_same_dir(
                Path::new(r"c:\program files\mdx\"),
                Path::new(r"C:\Program Files\MDX")
            ));
        }
        assert!(!paths_refer_to_same_dir(
            Path::new(r"C:\Apps\mdx"),
            Path::new(r"C:\Apps\mdx2")
        ));
        assert!(!paths_refer_to_same_dir(Path::new(""), Path::new("")));
    }

    #[test]
    fn is_windows_installer_payload_matches_setup_exe_suffix() {
        assert!(is_windows_installer_payload(Path::new(
            r"C:\Temp\mdx-v0.2.0-windows-x86_64-setup.exe"
        )));
        assert!(is_windows_installer_payload(Path::new(
            "MDX-V0.2.0-WINDOWS-X86_64-SETUP.EXE"
        )));
        assert!(!is_windows_installer_payload(Path::new("staged-mdx.exe")));
        assert!(!is_windows_installer_payload(Path::new(
            "mdx-v0.2.0-windows-x86_64.zip"
        )));
    }

    #[test]
    fn resolve_startup_changelog_handles_pending_external_upgrade_fresh_and_same_version() {
        let pending = PendingChangelog {
            from_version: Some("0.1.2".to_owned()),
            version: "0.2.0".to_owned(),
            tag: "v0.2.0".to_owned(),
            notes: "- New feature".to_owned(),
            html_url: "https://example.test/v0.2.0".to_owned(),
        };
        assert_eq!(
            resolve_startup_changelog("0.2.0", Some("0.1.2"), Some(pending.clone())),
            StartupChangelogAction::ShowImmediate(pending.clone())
        );

        let missing_from = PendingChangelog {
            from_version: None,
            ..pending.clone()
        };
        assert_eq!(
            resolve_startup_changelog("0.2.0", Some("v0.1.1"), Some(missing_from)),
            StartupChangelogAction::ShowImmediate(PendingChangelog {
                from_version: Some("0.1.1".to_owned()),
                ..pending.clone()
            })
        );

        // External upgrade: no pending_changelog, last_seen < current
        assert_eq!(
            resolve_startup_changelog("0.2.0", Some("0.1.2"), None),
            StartupChangelogAction::FetchRemoteTag {
                from_version: "0.1.2".to_owned(),
                version: "0.2.0".to_owned(),
                tag: "v0.2.0".to_owned(),
            }
        );

        // Stale pending_changelog for an older version falls back to external upgrade check
        let stale_pending = PendingChangelog {
            version: "0.1.5".to_owned(),
            ..pending
        };
        assert_eq!(
            resolve_startup_changelog("0.2.0", Some("0.1.2"), Some(stale_pending)),
            StartupChangelogAction::FetchRemoteTag {
                from_version: "0.1.2".to_owned(),
                version: "0.2.0".to_owned(),
                tag: "v0.2.0".to_owned(),
            }
        );

        // Fresh install, same version, and downgrade do not prompt
        assert_eq!(
            resolve_startup_changelog("0.2.0", None, None),
            StartupChangelogAction::None
        );
        assert_eq!(
            resolve_startup_changelog("0.2.0", Some("0.2.0"), None),
            StartupChangelogAction::None
        );
        assert_eq!(
            resolve_startup_changelog("0.1.2", Some("0.2.0"), None),
            StartupChangelogAction::None
        );
    }

    #[test]
    fn parse_github_release_changelog_extracts_notes_and_skips_draft_or_empty() {
        let json = sample_release_json("v0.2.0", false, false);
        let parsed = parse_github_release_changelog(&json, Some("0.1.2".to_owned()), "0.2.0")
            .unwrap()
            .expect("release changelog");
        assert_eq!(parsed.from_version.as_deref(), Some("0.1.2"));
        assert_eq!(parsed.version, "0.2.0");
        assert_eq!(parsed.tag, "v0.2.0");
        assert_eq!(parsed.notes, "Faster block loading and Mermaid support.");
        assert_eq!(
            parsed.html_url,
            "https://github.com/kurerere/mdx/releases/tag/v0.2.0"
        );

        let draft = sample_release_json("v0.2.0", true, false);
        assert!(
            parse_github_release_changelog(&draft, None, "0.2.0")
                .unwrap()
                .is_none()
        );

        let empty_body = r#"{
  "tag_name": "v0.2.0",
  "draft": false,
  "prerelease": false,
  "body": "   ",
  "html_url": ""
}"#;
        assert!(
            parse_github_release_changelog(empty_body, None, "0.2.0")
                .unwrap()
                .is_none()
        );

        let fallback_url = "{\n  \"tag_name\": \"v0.2.0\",\n  \"draft\": false,\n  \"prerelease\": false,\n  \"body\": \"## Changes\\n- Fixed bug\",\n  \"html_url\": \"\"\n}";
        let parsed_fallback = parse_github_release_changelog(fallback_url, None, "0.2.0")
            .unwrap()
            .expect("fallback url");
        assert_eq!(
            parsed_fallback.html_url,
            "https://github.com/kurerere/mdx/releases/tag/v0.2.0"
        );
    }

    #[test]
    fn verify_sha256_manifest_fails_closed_when_missing_or_insecure_or_mismatched() {
        let digest = "a".repeat(64);
        let sums = format!("{digest}  mdx-v0.2.0-windows-x86_64.zip\n");

        let missing = verify_sha256_manifest_with(
            None,
            "mdx-v0.2.0-windows-x86_64.zip",
            &digest,
            false,
            |_| unreachable!("must fail before fetching"),
        );
        assert!(missing.is_err());

        let insecure = verify_sha256_manifest_with(
            Some("http://example.test/SHA256SUMS.txt"),
            "mdx-v0.2.0-windows-x86_64.zip",
            &digest,
            false,
            |_| unreachable!("must reject http without override"),
        );
        assert!(insecure.is_err());

        let untrusted = verify_sha256_manifest_with(
            Some("https://example.test/SHA256SUMS.txt"),
            "mdx-v0.2.0-windows-x86_64.zip",
            &digest,
            false,
            |_| unreachable!("must reject untrusted https host without override"),
        );
        assert!(untrusted.is_err());

        let trusted_url = "https://github.com/kurerere/mdx/releases/download/v0.2.0/SHA256SUMS.txt";
        let mismatch = verify_sha256_manifest_with(
            Some(trusted_url),
            "mdx-v0.2.0-windows-x86_64.zip",
            &"b".repeat(64),
            false,
            |_| Ok(sums.clone()),
        );
        assert!(mismatch.is_err());

        verify_sha256_manifest_with(
            Some(trusted_url),
            "mdx-v0.2.0-windows-x86_64.zip",
            &digest,
            false,
            |_| Ok(sums),
        )
        .expect("matching sha256 over trusted github https succeeds");
    }

    #[test]
    fn encode_lower_hex_formats_bytes_and_sha256_digests() {
        assert_eq!(encode_lower_hex(&[]), "");
        assert_eq!(
            encode_lower_hex(&[0x00, 0x0a, 0x0f, 0x10, 0xff]),
            "000a0f10ff"
        );

        let empty_digest = encode_lower_hex(&Sha256::digest(b""));
        assert_eq!(
            empty_digest,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );

        let mut hasher = Sha256::new();
        let cancel = AtomicBool::new(false);
        let mut out = Vec::new();
        let mut reader = io::Cursor::new(b"abc".as_slice());
        stream_download_to_writer(
            &mut reader,
            &mut out,
            &mut hasher,
            &cancel,
            Some(3),
            64,
            |_, _| {},
        )
        .expect("streaming sample payload succeeds");
        let actual = encode_lower_hex(&hasher.finalize());
        assert_eq!(
            actual,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        let sums = format!("{actual}  mdx-v0.2.0-linux-x86_64.tar.gz\n");
        verify_sha256_manifest_with(
            Some("https://github.com/kurerere/mdx/releases/download/v0.2.0/SHA256SUMS.txt"),
            "mdx-v0.2.0-linux-x86_64.tar.gz",
            &actual,
            false,
            |_| Ok(sums),
        )
        .expect("streamed sha256 hex digest verifies against manifest");
    }

    #[test]
    fn validate_update_url_pins_trusted_github_hosts_and_rejects_untrusted_or_http() {
        // Trusted GitHub and release CDN URLs succeed without override.
        for valid in [
            "https://api.github.com/repos/kurerere/mdx/releases/latest",
            "https://api.github.com/repos/kurerere/mdx/releases/tags/v0.2.0",
            "https://github.com/kurerere/mdx/releases/download/v0.2.0/mdx-v0.2.0-linux-x86_64.tar.gz",
            "https://github.com:443/kurerere/mdx/releases/download/v0.2.0/SHA256SUMS.txt",
            "https://objects.githubusercontent.com/github-production-release-asset-2e65be/12345/asset",
            "https://release-assets.githubusercontent.com/github-production-release-asset/12345/asset?sig=abc",
            "  https://GITHUB.COM/kurerere/mdx/releases/download/v0.2.0/SHA256SUMS.txt  ",
        ] {
            validate_update_url(valid, false)
                .unwrap_or_else(|e| panic!("expected `{valid}` to be accepted, got: {e}"));
        }

        // Untrusted HTTPS hosts, wrong repos, path traversal, userinfo, non-default ports, and HTTP are rejected.
        for invalid in [
            "",
            "   ",
            "http://github.com/kurerere/mdx/releases/download/v0.2.0/mdx.tar.gz",
            "http://127.0.0.1:8080/releases/latest",
            "https://example.com/kurerere/mdx/releases/download/v0.2.0/mdx.tar.gz",
            "https://evil-github.com/kurerere/mdx/releases/download/v0.2.0/mdx.tar.gz",
            "https://github.com.evil.test/kurerere/mdx/releases/download/v0.2.0/mdx.tar.gz",
            "https://github.com/other/mdx/releases/download/v0.2.0/mdx.tar.gz",
            "https://github.com/kurerere/mdx-evil/releases/download/v0.2.0/mdx.tar.gz",
            "https://github.com/kurerere/mdx/../../other/repo/releases/download/v0.2.0/mdx.tar.gz",
            "https://github.com/kurerere/mdx/%2e%2e/other/releases/download/v0.2.0/mdx.tar.gz",
            "https://api.github.com/repos/other/mdx/releases/latest",
            "https://api.github.com/kurerere/mdx/releases/latest",
            "https://api.github.com/repos/kurerere/mdx/../other/releases/latest",
            "https://user:pass@github.com/kurerere/mdx/releases/download/v0.2.0/mdx.tar.gz",
            "https://github.com:8443/kurerere/mdx/releases/download/v0.2.0/mdx.tar.gz",
            "ftp://github.com/kurerere/mdx/releases/download/v0.2.0/mdx.tar.gz",
            "https:///kurerere/mdx/releases/download/v0.2.0/mdx.tar.gz",
        ] {
            assert!(
                validate_update_url(invalid, false).is_err(),
                "expected `{invalid}` to be rejected without override"
            );
        }

        // Local override allows http://127.0.0.1 and arbitrary test hosts, but still rejects userinfo and bad schemes.
        validate_update_url("http://127.0.0.1:18080/releases/latest", true)
            .expect("local http allowed with override");
        validate_update_url("https://localhost:8443/releases/latest", true)
            .expect("local https allowed with override");
        assert!(validate_update_url("ftp://127.0.0.1/file", true).is_err());
        assert!(validate_update_url("http://user@127.0.0.1/file", true).is_err());
    }

    #[test]
    fn resolve_redirect_url_handles_absolute_and_relative_locations() {
        assert_eq!(
            resolve_redirect_url(
                "https://github.com/kurerere/mdx/releases/download/v0.2.0/mdx.tar.gz",
                "https://objects.githubusercontent.com/asset?sig=1#frag"
            )
            .unwrap(),
            "https://objects.githubusercontent.com/asset?sig=1"
        );
        assert_eq!(
            resolve_redirect_url(
                "https://github.com/kurerere/mdx/releases/latest",
                "//release-assets.githubusercontent.com/asset/123"
            )
            .unwrap(),
            "https://release-assets.githubusercontent.com/asset/123"
        );
        assert_eq!(
            resolve_redirect_url(
                "https://github.com/kurerere/mdx/releases/latest",
                "/kurerere/mdx/releases/tag/v0.2.0"
            )
            .unwrap(),
            "https://github.com/kurerere/mdx/releases/tag/v0.2.0"
        );
        assert_eq!(
            resolve_redirect_url(
                "https://github.com/kurerere/mdx/releases/download/v0.2.0/old.tar.gz",
                "../v0.2.1/new.tar.gz?sig=1"
            )
            .unwrap(),
            "https://github.com/kurerere/mdx/releases/download/v0.2.1/new.tar.gz?sig=1"
        );
        assert_eq!(
            resolve_redirect_url("http://127.0.0.1:9999/download/file", "?token=abc").unwrap(),
            "http://127.0.0.1:9999/download/file?token=abc"
        );
        assert!(resolve_redirect_url("https://github.com/kurerere/mdx/a", "   ").is_err());
    }

    #[test]
    fn redirect_helper_blocks_downgrades_and_untrusted_hosts_and_allows_github_cdn() {
        let start = "https://github.com/kurerere/mdx/releases/download/v0.2.0/mdx.tar.gz";

        // 1. HTTPS -> HTTP downgrade must be blocked before following.
        let mut hops = Vec::new();
        let downgrade = follow_validated_redirects_with(start, false, |url| {
            hops.push(url.to_owned());
            Ok((
                302,
                Some("http://objects.githubusercontent.com/asset/123".to_owned()),
                "body",
            ))
        });
        assert!(downgrade.is_err());
        assert_eq!(hops, vec![start]);

        // 2. Redirect to an untrusted HTTPS host must be blocked before following.
        let mut hops = Vec::new();
        let untrusted = follow_validated_redirects_with(start, false, |url| {
            hops.push(url.to_owned());
            Ok((
                302,
                Some("https://evil.example/mdx.tar.gz".to_owned()),
                "body",
            ))
        });
        assert!(untrusted.is_err());
        assert_eq!(hops, vec![start]);

        // 3. Relative redirect escaping repo path on github.com must be blocked.
        let mut hops = Vec::new();
        let escaped_repo = follow_validated_redirects_with(start, false, |url| {
            hops.push(url.to_owned());
            Ok((
                301,
                Some("/other/repo/releases/download/v0.2.0/mdx.tar.gz".to_owned()),
                "body",
            ))
        });
        assert!(escaped_repo.is_err());
        assert_eq!(hops, vec![start]);

        // 4. Redirect chain from github.com -> release-assets.githubusercontent.com -> objects.githubusercontent.com succeeds.
        let mut hops = Vec::new();
        let allowed = follow_validated_redirects_with(start, false, |url| {
            hops.push(url.to_owned());
            match hops.len() {
                1 => Ok((
                    302,
                    Some("https://release-assets.githubusercontent.com/step1".to_owned()),
                    "",
                )),
                2 => Ok((
                    307,
                    Some("https://objects.githubusercontent.com/final-asset".to_owned()),
                    "",
                )),
                _ => Ok((200, None, "verified-payload")),
            }
        })
        .expect("trusted GitHub CDN redirects should succeed");
        assert_eq!(allowed, "verified-payload");
        assert_eq!(
            hops,
            vec![
                start,
                "https://release-assets.githubusercontent.com/step1",
                "https://objects.githubusercontent.com/final-asset",
            ]
        );

        // 5. Redirect cap is enforced.
        let too_many = follow_validated_redirects_with(start, false, |_| {
            Ok((
                302,
                Some("https://objects.githubusercontent.com/loop".to_owned()),
                "",
            ))
        });
        assert!(too_many.is_err());
    }

    #[test]
    fn get_with_validated_redirects_works_over_local_http_and_enforces_https_only_agent() {
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local test server");
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut req_line = String::new();
                {
                    let mut reader = BufReader::new(&stream);
                    let _ = reader.read_line(&mut req_line);
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        if line == "\r\n" || line == "\n" {
                            break;
                        }
                        line.clear();
                    }
                }
                if req_line.starts_with("GET /start ") {
                    let resp = "HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(resp.as_bytes());
                } else {
                    let body = "hello-redirect";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
            }
        });

        let start_url = format!("http://{addr}/start");

        // Strict agent (allow_http = false) rejects http:// before even connecting.
        let strict_agent = http_agent(CHECK_TIMEOUT, false);
        assert!(
            strict_agent.get(&start_url).call().is_err(),
            "ureq https_only(true) must reject cleartext http"
        );
        assert!(
            get_with_validated_redirects(&strict_agent, &start_url, &[], false).is_err(),
            "helper must reject cleartext http when allow_http is false"
        );

        // Local override agent follows relative redirect via our helper (with max_redirects(0) on ureq).
        let local_agent = http_agent(CHECK_TIMEOUT, true);
        let body = get_with_validated_redirects(
            &local_agent,
            &start_url,
            &[("User-Agent", "mdx-test")],
            true,
        )
        .expect("local override redirect should succeed")
        .body_mut()
        .read_to_string()
        .unwrap();
        assert_eq!(body, "hello-redirect");

        server.join().unwrap();
    }

    #[test]
    fn cleanup_staging_dirs_respects_active_locks_and_current_pid() {
        let root = std::env::temp_dir().join(format!("mdx-clean-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let current_pid = 4242u32;
        let own_dir = root.join(format!("mdx-update-0.2.0-{current_pid}"));
        let locked_dir = root.join("mdx-update-0.2.0-9001");
        let unlocked_dir = root.join("mdx-update-0.2.0-9002");
        let fresh_legacy_dir = root.join("mdx-update-0.2.0-9003");
        let unrelated_dir = root.join("other-temp-dir");
        for dir in [
            &own_dir,
            &locked_dir,
            &unlocked_dir,
            &fresh_legacy_dir,
            &unrelated_dir,
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        let unrelated_file = root.join("unrelated.txt");
        let unrelated_nested = unrelated_dir.join("keep.txt");
        let matching_prefix_file = root.join("mdx-update-file");
        fs::write(&unrelated_file, b"keep").unwrap();
        fs::write(&unrelated_nested, b"keep").unwrap();
        fs::write(&matching_prefix_file, b"keep").unwrap();

        let held_lock = acquire_staging_lock(&locked_dir).expect("acquire lock");
        let released_lock = acquire_staging_lock(&unlocked_dir).expect("acquire lock");
        drop(released_lock);

        cleanup_staging_dirs_in(&root, current_pid, SystemTime::now());
        assert!(own_dir.exists(), "own pid staging dir must survive");
        assert!(locked_dir.exists(), "actively locked dir must survive");
        assert!(!unlocked_dir.exists(), "unlocked stale dir must be deleted");
        assert!(
            fresh_legacy_dir.exists(),
            "fresh directory without lock file must not be deleted prematurely"
        );
        assert!(unrelated_file.exists(), "unrelated file must survive");
        assert!(unrelated_nested.exists(), "unrelated dir must survive");
        assert!(
            matching_prefix_file.exists(),
            "non-directory matching mdx-update- prefix must survive"
        );

        let future = SystemTime::now() + ORPHAN_STAGING_MAX_AGE + Duration::from_secs(5);
        cleanup_staging_dirs_in(&root, current_pid, future);
        assert!(
            !fresh_legacy_dir.exists(),
            "expired directory without lock file must be cleaned"
        );
        assert!(locked_dir.exists(), "locked dir survives even past age");
        assert!(
            unrelated_file.exists(),
            "unrelated file must survive past age"
        );
        assert!(
            unrelated_nested.exists(),
            "unrelated dir must survive past age"
        );
        assert!(
            matching_prefix_file.exists(),
            "non-directory matching mdx-update- prefix must survive past age"
        );

        drop(held_lock);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cleanup_staging_dirs_ignores_unrelated_entries_and_respects_locks_and_age() {
        let root =
            std::env::temp_dir().join(format!("mdx-clean-filter-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let current_pid = 5150u32;
        let unrelated_dir = root.join("not-mdx-update-9999");
        let unrelated_nested_dir = unrelated_dir.join("mdx-update-0.2.0-9999");
        let unrelated_file = root.join("random-cache.dat");
        let prefix_file = root.join("mdx-update-file");
        let locked_dir = root.join("mdx-update-0.2.0-7001");
        let fresh_dir = root.join("mdx-update-0.2.0-7002");

        fs::create_dir_all(&unrelated_nested_dir).unwrap();
        fs::write(&unrelated_file, b"cache").unwrap();
        fs::write(&prefix_file, b"not-a-dir").unwrap();
        fs::create_dir_all(&locked_dir).unwrap();
        fs::create_dir_all(&fresh_dir).unwrap();

        let held_lock = acquire_staging_lock(&locked_dir).expect("acquire lock");

        let now = SystemTime::now();
        cleanup_staging_dirs_in(&root, current_pid, now);
        assert!(unrelated_nested_dir.exists());
        assert!(unrelated_file.exists());
        assert!(prefix_file.exists());
        assert!(locked_dir.exists());
        assert!(fresh_dir.exists());

        let future = now + ORPHAN_STAGING_MAX_AGE + Duration::from_secs(5);
        cleanup_staging_dirs_in(&root, current_pid, future);
        assert!(
            unrelated_nested_dir.exists(),
            "unrelated directories must not be traversed or removed"
        );
        assert!(unrelated_file.exists());
        assert!(prefix_file.exists());
        assert!(locked_dir.exists(), "actively locked dir must survive");
        assert!(!fresh_dir.exists(), "expired unlocked dir must be removed");

        drop(held_lock);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_and_swap_macos_app_bundle_updates_plist_resources_and_binary() {
        let temp = std::env::temp_dir().join(format!("mdx-bundle-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();

        let tar_path = temp.join("mdx-v0.2.0-macos-aarch64.tar.gz");
        {
            let file = File::create(&tar_path).unwrap();
            let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut tar = tar::Builder::new(gz);
            let append_file = |tar: &mut tar::Builder<_>, path: &str, data: &[u8], mode: u32| {
                let mut hdr = tar::Header::new_gnu();
                hdr.set_size(data.len() as u64);
                hdr.set_mode(mode);
                hdr.set_cksum();
                tar.append_data(&mut hdr, path, data).unwrap();
            };
            append_file(
                &mut tar,
                "mdx.app/Contents/Info.plist",
                b"<plist>0.2.0</plist>",
                0o644,
            );
            append_file(
                &mut tar,
                "mdx.app/Contents/Resources/mdx.icns",
                b"icns-v2",
                0o644,
            );
            append_file(&mut tar, "mdx.app/Contents/MacOS/mdx", b"bin-v2", 0o755);
            tar.into_inner().unwrap().finish().unwrap();
        }

        let staged_bundle = temp.join("staged/mdx.app");
        extract_macos_app_bundle(&tar_path, &staged_bundle).unwrap();
        assert_eq!(
            fs::read(staged_bundle.join("Contents/Info.plist")).unwrap(),
            b"<plist>0.2.0</plist>"
        );
        assert_eq!(
            fs::read(staged_bundle.join("Contents/Resources/mdx.icns")).unwrap(),
            b"icns-v2"
        );
        assert_eq!(
            fs::read(staged_bundle.join("Contents/MacOS/mdx")).unwrap(),
            b"bin-v2"
        );

        let target_bundle = temp.join("Applications/mdx.app");
        fs::create_dir_all(target_bundle.join("Contents/MacOS")).unwrap();
        fs::write(
            target_bundle.join("Contents/Info.plist"),
            b"<plist>0.1.3</plist>",
        )
        .unwrap();
        fs::write(target_bundle.join("Contents/MacOS/mdx"), b"bin-v1").unwrap();

        swap_macos_app_bundle(&target_bundle, &staged_bundle).unwrap();
        assert_eq!(
            fs::read(target_bundle.join("Contents/Info.plist")).unwrap(),
            b"<plist>0.2.0</plist>"
        );
        assert_eq!(
            fs::read(target_bundle.join("Contents/MacOS/mdx")).unwrap(),
            b"bin-v2"
        );
        assert_eq!(
            fs::read(backup_bundle_path_for(&target_bundle).join("Contents/Info.plist")).unwrap(),
            b"<plist>0.1.3</plist>"
        );

        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn create_staging_dir_sets_owner_only_mode_and_retries_on_collision() {
        let root = std::env::temp_dir().join(format!(
            "mdx-staging-dir-test-{}-{}",
            std::process::id(),
            generate_staging_random_suffix()
        ));
        fs::create_dir_all(&root).unwrap();

        let created = create_staging_dir_in(&root, "0.2.0", 4242).expect("create staging dir");
        assert!(created.is_dir());
        let name = created.file_name().and_then(|n| n.to_str()).unwrap();
        assert!(name.starts_with("mdx-update-0.2.0-4242-"));
        assert!(is_staging_dir_for_pid(name, 4242));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::symlink_metadata(&created).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "staging dir must be owner-only 0700");
        }

        // Pre-create a colliding directory and verify helper retries instead of reusing it.
        let colliding = root.join("mdx-update-0.2.0-4242-aaaa");
        fs::create_dir(&colliding).unwrap();
        let sentinel = colliding.join("preexisting.txt");
        fs::write(&sentinel, b"do-not-reuse").unwrap();

        let mut suffixes = ["aaaa", "bbbb"].into_iter();
        let retried =
            create_staging_dir_with(&root, "0.2.0", 4242, || suffixes.next().unwrap().to_owned())
                .expect("should retry past colliding directory");
        assert_eq!(retried, root.join("mdx-update-0.2.0-4242-bbbb"));
        assert!(
            sentinel.is_file(),
            "colliding directory must remain untouched"
        );

        // Exhausting all attempts on collisions returns an error.
        let exhausted = create_staging_dir_with(&root, "0.2.0", 4242, || "aaaa".to_owned());
        assert!(exhausted.is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn is_staging_dir_for_pid_matches_legacy_and_randomized_names() {
        assert!(is_staging_dir_for_pid("mdx-update-0.2.0-4242", 4242));
        assert!(!is_staging_dir_for_pid("mdx-update-0.2.0-4242", 242));
        assert!(!is_staging_dir_for_pid("mdx-update-0.2.0-9001", 4242));
        assert!(is_staging_dir_for_pid(
            "mdx-update-0.2.0-4242-0123456789abcdef0123456789abcdef",
            4242
        ));
        assert!(!is_staging_dir_for_pid(
            "mdx-update-0.2.0-9001-0123456789abcdef0123456789abcdef",
            4242
        ));
        assert!(!is_staging_dir_for_pid("other-dir-4242", 4242));
    }

    #[test]
    fn acquire_staging_lock_rejects_existing_file_and_symlink() {
        let root = std::env::temp_dir().join(format!(
            "mdx-lock-test-{}-{}",
            std::process::id(),
            generate_staging_random_suffix()
        ));
        fs::create_dir_all(&root).unwrap();

        let dir_with_file = root.join("existing-file");
        fs::create_dir(&dir_with_file).unwrap();
        fs::write(dir_with_file.join(STAGING_LOCK_FILE), b"existing").unwrap();
        assert!(acquire_staging_lock(&dir_with_file).is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let victim = root.join("victim.txt");
            fs::write(&victim, b"untouched").unwrap();
            let dir_with_symlink = root.join("symlink-lock");
            fs::create_dir(&dir_with_symlink).unwrap();
            symlink(&victim, dir_with_symlink.join(STAGING_LOCK_FILE)).unwrap();
            assert!(acquire_staging_lock(&dir_with_symlink).is_err());
            assert_eq!(fs::read(&victim).unwrap(), b"untouched");
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_binary_from_archive_file_uses_open_rewound_handle() {
        let root = std::env::temp_dir().join(format!(
            "mdx-handle-extract-test-{}-{}",
            std::process::id(),
            generate_staging_random_suffix()
        ));
        fs::create_dir_all(&root).unwrap();

        let archive_path = root.join("mdx-v0.2.0-linux-x86_64.tar.gz");
        let mut archive_file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&archive_path)
            .unwrap();
        {
            let gz =
                flate2::write::GzEncoder::new(&mut archive_file, flate2::Compression::default());
            let mut tar = tar::Builder::new(gz);
            let payload = b"verified-handle-payload";
            let mut hdr = tar::Header::new_gnu();
            hdr.set_size(payload.len() as u64);
            hdr.set_mode(0o755);
            hdr.set_cksum();
            tar.append_data(&mut hdr, "mdx", &payload[..]).unwrap();
            tar.into_inner().unwrap().finish().unwrap();
        }
        archive_file.seek(SeekFrom::Start(0)).unwrap();

        // On Unix, replace the path on disk with a different file to prove extraction
        // reads exclusively from the already-open file descriptor.
        #[cfg(unix)]
        {
            fs::remove_file(&archive_path).unwrap();
            fs::write(&archive_path, b"tampered-on-disk").unwrap();
        }

        let dest = root.join("staged-mdx");
        extract_binary_from_archive_file(
            archive_file,
            "mdx-v0.2.0-linux-x86_64.tar.gz",
            &dest,
            false,
        )
        .expect("extract from open handle");
        assert_eq!(fs::read(&dest).unwrap(), b"verified-handle-payload");

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_staging_dirs_skips_symlinks_for_dir_and_lock_file() {
        use std::os::unix::fs::symlink;

        let root = std::env::temp_dir().join(format!(
            "mdx-symlink-clean-test-{}-{}",
            std::process::id(),
            generate_staging_random_suffix()
        ));
        fs::create_dir_all(&root).unwrap();

        let victim_dir = root.join("victim-dir");
        fs::create_dir(&victim_dir).unwrap();
        let victim_dir_file = victim_dir.join("keep.txt");
        fs::write(&victim_dir_file, b"keep-dir").unwrap();

        let symlinked_staging = root.join("mdx-update-0.2.0-9001-deadbeef");
        symlink(&victim_dir, &symlinked_staging).unwrap();

        let victim_file = root.join("victim-file.txt");
        fs::write(&victim_file, b"keep-file").unwrap();

        let dir_with_symlink_lock = root.join("mdx-update-0.2.0-9002-cafebabe");
        fs::create_dir(&dir_with_symlink_lock).unwrap();
        symlink(&victim_file, dir_with_symlink_lock.join(STAGING_LOCK_FILE)).unwrap();

        let future = SystemTime::now() + ORPHAN_STAGING_MAX_AGE + Duration::from_secs(60);
        cleanup_staging_dirs_in(&root, 4242, future);

        assert!(
            victim_dir_file.is_file(),
            "symlinked staging dir target must not be deleted"
        );
        assert!(
            fs::symlink_metadata(&symlinked_staging).is_ok(),
            "symlinked staging dir entry must be skipped"
        );
        assert_eq!(
            fs::read(&victim_file).unwrap(),
            b"keep-file",
            "symlinked .lock target must not be opened or modified"
        );
        assert!(
            dir_with_symlink_lock.is_dir(),
            "staging dir with symlinked .lock must be skipped"
        );

        let _ = fs::remove_dir_all(&root);
    }

    fn wait_for_restart_completion(state: &mut State) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut now = 1.0;
        while Instant::now() < deadline {
            let mut tx = Tx::default();
            if finish_pending_restart(state, &mut tx) {
                return true;
            }
            let _ = poll_updater(state, now, &mut tx);
            now += 1.0 / 60.0;
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    fn test_release_info() -> ReleaseInfo {
        ReleaseInfo {
            version: "0.2.0".to_owned(),
            tag: "v0.2.0".to_owned(),
            notes: "New release notes".to_owned(),
            html_url: "https://github.com/kurerere/mdx/releases/tag/v0.2.0".to_owned(),
            asset_name: "mdx-v0.2.0-linux-x86_64.tar.gz".to_owned(),
            download_url: "https://example.test/mdx.tar.gz".to_owned(),
            asset_size: Some(1024),
            checksum_url: None,
        }
    }

    #[test]
    fn confirm_restart_dispatches_off_thread_and_prevents_duplicate_triggers() {
        use std::sync::Mutex;
        use std::sync::atomic::AtomicUsize;

        let main_thread_id = std::thread::current().id();
        let (started_tx, started_rx) = mpsc::channel();
        let (gate_tx, gate_rx) = mpsc::channel::<Result<(), String>>();
        let gate_rx = Arc::new(Mutex::new(gate_rx));
        let calls = Arc::new(AtomicUsize::new(0));

        let mut state = State::default();
        let release = test_release_info();
        state.updater.set_ready_for_test(release.clone());
        state.updater.dialog = Some(UpdateDialogKind::ConfirmRestart);
        state
            .updater
            .set_current_exe_for_test(PathBuf::from("/tmp/fake-mdx"));

        let calls_clone = Arc::clone(&calls);
        let gate_rx_clone = Arc::clone(&gate_rx);
        state
            .updater
            .set_restart_runner_for_test(move |_, _, _, _| {
                calls_clone.fetch_add(1, Ordering::SeqCst);
                let _ = started_tx.send(std::thread::current().id());
                gate_rx_clone
                    .lock()
                    .unwrap()
                    .recv()
                    .unwrap_or_else(|_| Err("gate closed".to_owned()))
            });

        let mut tx = Tx::default();
        confirm_restart(&mut state, &mut tx);

        // Must return immediately while the worker is still blocked.
        assert_eq!(
            state.updater.phase,
            UpdatePhase::Restarting {
                release: release.clone()
            }
        );
        let worker_thread_id = started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("worker thread should start");
        assert_ne!(
            worker_thread_id, main_thread_id,
            "restart work must run off the UI thread"
        );

        // Duplicate confirm_restart / download / cancel calls while Restarting are ignored.
        confirm_restart(&mut state, &mut tx);
        state.updater.start_download(&mut tx);
        state.updater.cancel_download(&mut tx);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            state.updater.phase,
            UpdatePhase::Restarting {
                release: release.clone()
            }
        );

        // Polling while restarting keeps the indeterminate spinner animating.
        let mut poll_tx = Tx::default();
        assert!(poll_updater(&mut state, 1.0, &mut poll_tx));
        assert!(state.updater.indeterminate_phase > 0.0);

        // Unblock worker with success and verify completion handoff.
        gate_tx.send(Ok(())).unwrap();
        assert!(
            wait_for_restart_completion(&mut state),
            "restart completion should be observed"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(state.updater.dialog, None);
    }

    #[test]
    fn confirm_restart_flushes_pending_changelog_and_releases_staging_lock_before_apply() {
        let root = std::env::temp_dir().join(format!(
            "mdx-restart-flush-test-{}-{}",
            std::process::id(),
            generate_staging_random_suffix()
        ));
        fs::create_dir_all(&root).unwrap();
        let cfg_path = root.join("config.json");
        let staging_dir = root.join("staging");
        fs::create_dir_all(&staging_dir).unwrap();
        let lock_file = acquire_staging_lock(&staging_dir).expect("acquire staging lock");
        let lock_path = staging_dir.join(STAGING_LOCK_FILE);

        let mut state = State::default();
        state.apply_loaded_config(
            cfg_path.clone(),
            crate::settings::ConfigLoadOutcome::Missing,
            None,
        );
        let release = test_release_info();
        state.updater.phase = UpdatePhase::ReadyToRestart {
            release: release.clone(),
            staged_binary: staging_dir.join("mdx"),
            staging_dir: staging_dir.clone(),
        };
        state.updater.dialog = Some(UpdateDialogKind::ConfirmRestart);
        state.updater.set_current_exe_for_test(root.join("mdx"));
        state.updater.set_staging_lock_for_test(lock_file);

        let cfg_path_check = cfg_path.clone();
        let lock_path_check = lock_path.clone();
        let expected_version = release.version.clone();
        state
            .updater
            .set_restart_runner_for_test(move |_, _, _, _| {
                let loaded = crate::settings::load_config_from(&cfg_path_check)
                    .into_loaded()
                    .ok_or_else(|| "config was not flushed before apply".to_owned())?;
                let pending = loaded
                    .pending_changelog
                    .ok_or_else(|| "pending_changelog missing on disk".to_owned())?;
                if pending.version != expected_version {
                    return Err(format!("unexpected pending version: {}", pending.version));
                }
                // Non-installer staging lock must have been released before apply runs.
                let probe = open_existing_lock_nofollow(&lock_path_check)
                    .map_err(|e| format!("open lock failed: {e}"))?;
                probe
                    .try_lock()
                    .map_err(|e| format!("staging lock still held during apply: {e}"))?;
                Ok(())
            });

        let mut tx = Tx::default();
        confirm_restart(&mut state, &mut tx);
        assert!(
            wait_for_restart_completion(&mut state),
            "restart should complete"
        );
        assert!(
            !matches!(state.updater.phase, UpdatePhase::Failed { .. }),
            "expected success, got {:?}",
            state.updater.phase
        );
        assert_eq!(state.updater.dialog, None);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn confirm_restart_failure_restores_pending_changelog_and_surfaces_error() {
        let root = std::env::temp_dir().join(format!(
            "mdx-restart-fail-test-{}-{}",
            std::process::id(),
            generate_staging_random_suffix()
        ));
        fs::create_dir_all(&root).unwrap();
        let cfg_path = root.join("config.json");
        let staging_dir = root.join("staging");
        fs::create_dir_all(&staging_dir).unwrap();
        let lock_file = acquire_staging_lock(&staging_dir).expect("acquire staging lock");

        let prev_pending = PendingChangelog {
            from_version: Some("0.1.0".to_owned()),
            version: "0.1.5".to_owned(),
            tag: "v0.1.5".to_owned(),
            notes: "Previous notes".to_owned(),
            html_url: String::new(),
        };
        let initial_cfg = crate::settings::PersistedConfig {
            pending_changelog: Some(prev_pending.clone()),
            ..Default::default()
        };
        crate::settings::save_config_to(&cfg_path, &initial_cfg).unwrap();

        let mut state = State::default();
        state.apply_loaded_config(
            cfg_path.clone(),
            crate::settings::ConfigLoadOutcome::Loaded(Box::new(initial_cfg)),
            None,
        );
        let release = test_release_info();
        state.updater.phase = UpdatePhase::ReadyToRestart {
            release: release.clone(),
            staged_binary: staging_dir.join("mdx-v0.2.0-windows-x86_64-setup.exe"),
            staging_dir: staging_dir.clone(),
        };
        state.updater.dialog = Some(UpdateDialogKind::ConfirmRestart);
        state.updater.set_current_exe_for_test(root.join("mdx.exe"));
        state.updater.set_staging_lock_for_test(lock_file);
        state
            .updater
            .set_restart_runner_for_test(|_, _, _, _| Err("disk full".to_owned()));

        let mut tx = Tx::default();
        confirm_restart(&mut state, &mut tx);
        // Installer payload keeps staging lock alive while in flight.
        assert!(state.updater.has_staging_lock_for_test());
        assert!(
            wait_for_restart_completion(&mut state),
            "failure should complete"
        );

        assert_eq!(
            state.updater.phase,
            UpdatePhase::Failed {
                release,
                error: UpdateError::InstallFailed {
                    detail: "disk full".to_owned(),
                },
            }
        );
        assert_eq!(state.updater.dialog, Some(UpdateDialogKind::Error));
        assert_eq!(state.pending_changelog, Some(prev_pending.clone()));
        assert!(!state.updater.has_staging_lock_for_test());

        state.flush_config_sync();
        let reloaded = crate::settings::load_config_from(&cfg_path)
            .into_loaded()
            .expect("reload config");
        assert_eq!(reloaded.pending_changelog, Some(prev_pending));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn confirm_restart_recovers_if_worker_panics() {
        let mut state = State::default();
        let release = test_release_info();
        state.updater.set_ready_for_test(release.clone());
        state.updater.dialog = Some(UpdateDialogKind::ConfirmRestart);
        state
            .updater
            .set_current_exe_for_test(PathBuf::from("/tmp/fake-mdx"));
        state
            .updater
            .set_restart_runner_for_test(|_, _, _, _| panic!("simulated worker panic"));

        let mut tx = Tx::default();
        confirm_restart(&mut state, &mut tx);
        assert!(
            wait_for_restart_completion(&mut state),
            "disconnected worker should be detected"
        );
        assert!(matches!(
            state.updater.phase,
            UpdatePhase::Failed {
                ref release,
                error: UpdateError::RestartFailed { ref detail },
            }
            if release.version == "0.2.0" && detail.contains("exited unexpectedly")
        ));
        assert_eq!(state.updater.dialog, Some(UpdateDialogKind::Error));
    }

    #[test]
    fn ready_to_restart_light_mode_colors_meet_wcag_contrast() {
        let lin = |c: f32| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        let contrast = |a: Color, b: Color| {
            let lum = |c: Color| 0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b);
            let la = lum(a);
            let lb = lum(b);
            let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
            (hi + 0.05) / (lo + 0.05)
        };

        let phase = UpdatePhase::ReadyToRestart {
            release: test_release_info(),
            staged_binary: PathBuf::from("/tmp/mdx"),
            staging_dir: PathBuf::from("/tmp"),
        };
        let k = crate::ui::kit(false);
        let (normal, hover, press, fg) = indicator_colors(&phase, &k);
        for (name, bg) in [("normal", normal), ("hover", hover), ("press", press)] {
            let vs_white = contrast(bg, Color::WHITE);
            assert!(
                vs_white >= 3.0,
                "light-mode ReadyToRestart {name} fill must have >= 3:1 contrast on white, got {vs_white:.2}:1"
            );
            let fg_ratio = contrast(fg, bg);
            assert!(
                fg_ratio >= 4.5,
                "light-mode ReadyToRestart foreground on {name} fill must have >= 4.5:1 contrast, got {fg_ratio:.2}:1"
            );
        }
    }

    #[test]
    fn copy_bounded_accepts_exact_limit_and_rejects_overflow() {
        let mut exact_reader = io::Cursor::new(vec![b'x'; 16]);
        let mut out = Vec::new();
        let copied = copy_bounded(&mut exact_reader, &mut out, 16).expect("exact limit succeeds");
        assert_eq!(copied, 16);
        assert_eq!(out.len(), 16);

        let mut oversized_reader = io::Cursor::new(vec![b'x'; 17]);
        let mut out_err = Vec::new();
        let err = copy_bounded(&mut oversized_reader, &mut out_err, 16)
            .expect_err("overflow must be rejected");
        assert!(
            err.contains("maximum allowed size"),
            "unexpected err: {err}"
        );
    }

    #[test]
    fn validate_announced_download_size_rejects_oversized_header_or_asset_size() {
        assert!(validate_announced_download_size(Some(64), Some(64), 64).is_ok());
        assert!(validate_announced_download_size(None, None, 64).is_ok());

        let header_err = validate_announced_download_size(Some(65), Some(32), 64)
            .expect_err("oversized content-length must fail");
        assert!(
            header_err.contains("maximum allowed size"),
            "unexpected err: {header_err}"
        );

        let asset_err = validate_announced_download_size(None, Some(65), 64)
            .expect_err("oversized asset_size must fail");
        assert!(
            asset_err.contains("maximum allowed size"),
            "unexpected err: {asset_err}"
        );
    }

    #[test]
    fn stream_download_to_writer_enforces_limit_without_content_length() {
        let cancel = AtomicBool::new(false);
        let mut hasher = Sha256::new();
        let mut out = Vec::new();
        let mut exact = io::Cursor::new(vec![0xAB; 64]);
        let downloaded = stream_download_to_writer(
            &mut exact,
            &mut out,
            &mut hasher,
            &cancel,
            None,
            64,
            |_, _| {},
        )
        .expect("exact limit stream succeeds");
        assert_eq!(downloaded, 64);
        assert_eq!(out.len(), 64);

        let mut hasher = Sha256::new();
        let mut out = Vec::new();
        let mut oversized = io::Cursor::new(vec![0xCD; 65]);
        let err = stream_download_to_writer(
            &mut oversized,
            &mut out,
            &mut hasher,
            &cancel,
            None,
            64,
            |_, _| {},
        )
        .expect_err("oversized stream must fail");
        assert!(
            err.contains("maximum allowed size"),
            "unexpected err: {err}"
        );
        assert!(
            out.len() <= 64,
            "writer must not receive bytes beyond limit (wrote {})",
            out.len()
        );
    }

    #[test]
    fn download_and_stage_update_rejects_oversized_content_length_and_cleans_up() {
        use std::net::TcpListener;

        let temp_root = std::env::temp_dir().join(format!(
            "mdx-dl-cl-limit-test-{}-{}",
            std::process::id(),
            generate_staging_random_suffix()
        ));
        fs::create_dir_all(&temp_root).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf);
                let resp = "HTTP/1.1 200 OK\r\nContent-Length: 1024\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let mut release = test_release_info();
        release.download_url = format!("http://{addr}/mdx.tar.gz");
        release.asset_size = None;
        release.checksum_url = Some(format!("http://{addr}/SHA256SUMS.txt"));

        let cancel = AtomicBool::new(false);
        let config = DownloadStageConfig {
            allow_http: true,
            temp_root: &temp_root,
            max_archive_bytes: 128,
        };
        let err = download_and_stage_update_with_config(
            &release,
            &cancel,
            false,
            &config,
            |_, _| {},
            || {},
        )
        .expect_err("oversized content-length must be rejected");
        assert!(
            err.contains("maximum allowed size"),
            "unexpected err: {err}"
        );

        let _ = server.join();
        assert_eq!(
            fs::read_dir(&temp_root).unwrap().count(),
            0,
            "staging directory must be cleaned up on limit error"
        );
        let _ = fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn download_and_stage_update_rejects_oversized_stream_without_content_length_and_cleans_up() {
        use std::net::TcpListener;

        let temp_root = std::env::temp_dir().join(format!(
            "mdx-dl-stream-limit-test-{}-{}",
            std::process::id(),
            generate_staging_random_suffix()
        ));
        fs::create_dir_all(&temp_root).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf);
                let header = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(header.as_bytes());
                let body = vec![b'Z'; 512];
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });

        let mut release = test_release_info();
        release.download_url = format!("http://{addr}/mdx.tar.gz");
        release.asset_size = None;
        release.checksum_url = Some(format!("http://{addr}/SHA256SUMS.txt"));

        let cancel = AtomicBool::new(false);
        let config = DownloadStageConfig {
            allow_http: true,
            temp_root: &temp_root,
            max_archive_bytes: 128,
        };
        let err = download_and_stage_update_with_config(
            &release,
            &cancel,
            false,
            &config,
            |_, _| {},
            || {},
        )
        .expect_err("oversized streaming body must be rejected");
        assert!(
            err.contains("maximum allowed size"),
            "unexpected err: {err}"
        );

        let _ = server.join();
        assert_eq!(
            fs::read_dir(&temp_root).unwrap().count(),
            0,
            "staging directory must be cleaned up on streaming limit error"
        );
        let _ = fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn extract_binary_from_zip_enforces_size_and_entry_limits() {
        let root = std::env::temp_dir().join(format!(
            "mdx-zip-limits-test-{}-{}",
            std::process::id(),
            generate_staging_random_suffix()
        ));
        fs::create_dir_all(&root).unwrap();

        // Oversized binary inside zip
        let big_zip = root.join("mdx-v0.2.0-windows-x86_64.zip");
        {
            let file = File::create(&big_zip).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            zip.start_file("mdx.exe", opts).unwrap();
            zip.write_all(&vec![0u8; 4096]).unwrap();
            zip.finish().unwrap();
        }
        let dest = root.join("staged-mdx.exe");
        let err = extract_binary_from_archive_file_with_limits(
            File::open(&big_zip).unwrap(),
            "mdx-v0.2.0-windows-x86_64.zip",
            &dest,
            true,
            16,
            1024,
        )
        .expect_err("oversized zip binary must be rejected");
        assert!(
            err.contains("maximum allowed size"),
            "unexpected err: {err}"
        );
        assert!(!dest.exists(), "partial staged binary must not remain");

        // Exact-limit binary inside zip succeeds
        extract_binary_from_archive_file_with_limits(
            File::open(&big_zip).unwrap(),
            "mdx-v0.2.0-windows-x86_64.zip",
            &dest,
            true,
            16,
            4096,
        )
        .expect("exact-limit zip binary must succeed");
        assert_eq!(fs::read(&dest).unwrap().len(), 4096);

        // Excessive entry count inside zip
        let many_zip = root.join("mdx-many-entries.zip");
        {
            let file = File::create(&many_zip).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for i in 0..5 {
                zip.start_file(format!("filler-{i}.txt"), opts).unwrap();
                zip.write_all(b"a").unwrap();
            }
            zip.start_file("mdx.exe", opts).unwrap();
            zip.write_all(b"ok").unwrap();
            zip.finish().unwrap();
        }
        let dest2 = root.join("staged-mdx-2.exe");
        let entry_err = extract_binary_from_archive_file_with_limits(
            File::open(&many_zip).unwrap(),
            "mdx-many-entries.zip",
            &dest2,
            true,
            4,
            1024,
        )
        .expect_err("excessive zip entries must be rejected");
        assert!(
            entry_err.contains("maximum allowed entry count"),
            "unexpected err: {entry_err}"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_binary_from_tar_gz_enforces_size_and_entry_limits() {
        let root = std::env::temp_dir().join(format!(
            "mdx-tar-limits-test-{}-{}",
            std::process::id(),
            generate_staging_random_suffix()
        ));
        fs::create_dir_all(&root).unwrap();

        // Oversized binary inside tar.gz
        let big_tar = root.join("mdx-v0.2.0-linux-x86_64.tar.gz");
        {
            let file = File::create(&big_tar).unwrap();
            let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut tar = tar::Builder::new(gz);
            let payload = vec![0u8; 4096];
            let mut hdr = tar::Header::new_gnu();
            hdr.set_size(payload.len() as u64);
            hdr.set_mode(0o755);
            hdr.set_cksum();
            tar.append_data(&mut hdr, "mdx", &payload[..]).unwrap();
            tar.into_inner().unwrap().finish().unwrap();
        }
        let dest = root.join("staged-mdx");
        let err = extract_binary_from_archive_file_with_limits(
            File::open(&big_tar).unwrap(),
            "mdx-v0.2.0-linux-x86_64.tar.gz",
            &dest,
            false,
            16,
            1024,
        )
        .expect_err("oversized tar.gz binary must be rejected");
        assert!(
            err.contains("maximum allowed size"),
            "unexpected err: {err}"
        );
        assert!(!dest.exists(), "partial staged binary must not remain");

        // Exact-limit binary inside tar.gz succeeds
        extract_binary_from_archive_file_with_limits(
            File::open(&big_tar).unwrap(),
            "mdx-v0.2.0-linux-x86_64.tar.gz",
            &dest,
            false,
            16,
            4096,
        )
        .expect("exact-limit tar.gz binary must succeed");
        assert_eq!(fs::read(&dest).unwrap().len(), 4096);

        // Excessive entry count inside tar.gz
        let many_tar = root.join("mdx-many-entries.tar.gz");
        {
            let file = File::create(&many_tar).unwrap();
            let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut tar = tar::Builder::new(gz);
            for i in 0..5 {
                let data = b"x";
                let mut hdr = tar::Header::new_gnu();
                hdr.set_size(data.len() as u64);
                hdr.set_mode(0o644);
                hdr.set_cksum();
                tar.append_data(&mut hdr, format!("filler-{i}.txt"), &data[..])
                    .unwrap();
            }
            let bin = b"ok";
            let mut hdr = tar::Header::new_gnu();
            hdr.set_size(bin.len() as u64);
            hdr.set_mode(0o755);
            hdr.set_cksum();
            tar.append_data(&mut hdr, "mdx", &bin[..]).unwrap();
            tar.into_inner().unwrap().finish().unwrap();
        }
        let dest2 = root.join("staged-mdx-2");
        let entry_err = extract_binary_from_archive_file_with_limits(
            File::open(&many_tar).unwrap(),
            "mdx-many-entries.tar.gz",
            &dest2,
            false,
            4,
            1024,
        )
        .expect_err("excessive tar.gz entries must be rejected");
        assert!(
            entry_err.contains("maximum allowed entry count"),
            "unexpected err: {entry_err}"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_macos_app_bundle_enforces_file_cumulative_and_entry_limits() {
        let root = std::env::temp_dir().join(format!(
            "mdx-bundle-limits-test-{}-{}",
            std::process::id(),
            generate_staging_random_suffix()
        ));
        fs::create_dir_all(&root).unwrap();

        let tar_path = root.join("mdx-v0.2.0-macos-aarch64.tar.gz");
        {
            let file = File::create(&tar_path).unwrap();
            let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut tar = tar::Builder::new(gz);
            let append_file = |tar: &mut tar::Builder<_>, path: &str, data: &[u8], mode: u32| {
                let mut hdr = tar::Header::new_gnu();
                hdr.set_size(data.len() as u64);
                hdr.set_mode(mode);
                hdr.set_cksum();
                tar.append_data(&mut hdr, path, data).unwrap();
            };
            append_file(
                &mut tar,
                "mdx.app/Contents/Info.plist",
                &vec![b'a'; 600],
                0o644,
            );
            append_file(
                &mut tar,
                "mdx.app/Contents/Resources/mdx.icns",
                &vec![b'b'; 600],
                0o644,
            );
            append_file(
                &mut tar,
                "mdx.app/Contents/MacOS/mdx",
                &vec![b'c'; 600],
                0o755,
            );
            tar.into_inner().unwrap().finish().unwrap();
        }

        // Single file limit exceeded (600 > 500)
        let staged_file_limit = root.join("staged-file-limit/mdx.app");
        let file_err = extract_macos_app_bundle_from_file_with_limits(
            File::open(&tar_path).unwrap(),
            &staged_file_limit,
            16,
            500,
            4096,
        )
        .expect_err("oversized bundle file must be rejected");
        assert!(
            file_err.contains("maximum allowed file size"),
            "unexpected err: {file_err}"
        );

        // Cumulative bundle byte limit exceeded (600 + 600 + 600 = 1800 > 1500)
        let staged_cum_limit = root.join("staged-cum-limit/mdx.app");
        let cum_err = extract_macos_app_bundle_from_file_with_limits(
            File::open(&tar_path).unwrap(),
            &staged_cum_limit,
            16,
            1000,
            1500,
        )
        .expect_err("oversized cumulative bundle must be rejected");
        assert!(
            cum_err.contains("maximum allowed extracted size"),
            "unexpected err: {cum_err}"
        );

        // Entry count limit exceeded (3 > 2)
        let staged_entry_limit = root.join("staged-entry-limit/mdx.app");
        let entry_err = extract_macos_app_bundle_from_file_with_limits(
            File::open(&tar_path).unwrap(),
            &staged_entry_limit,
            2,
            1000,
            4096,
        )
        .expect_err("excessive bundle entries must be rejected");
        assert!(
            entry_err.contains("maximum allowed entry count"),
            "unexpected err: {entry_err}"
        );

        // Exact limits succeed (3 entries, 600 max file, 1800 cumulative)
        let staged_ok = root.join("staged-ok/mdx.app");
        extract_macos_app_bundle_from_file_with_limits(
            File::open(&tar_path).unwrap(),
            &staged_ok,
            3,
            600,
            1800,
        )
        .expect("exact-limit bundle must succeed");
        assert_eq!(
            fs::read(staged_ok.join("Contents/MacOS/mdx"))
                .unwrap()
                .len(),
            600
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn is_safe_asset_filename_accepts_flat_names_and_rejects_traversal_or_paths() {
        for valid in [
            "mdx-v0.2.0-linux-x86_64.tar.gz",
            "mdx-v0.2.0-windows-x86_64.zip",
            "mdx-v0.2.0-windows-x86_64-setup.exe",
            "mdx-v0.2.0-macos-aarch64.tar.gz",
        ] {
            assert!(
                is_safe_asset_filename(valid),
                "expected valid asset filename `{valid}` to be accepted"
            );
        }

        for invalid in [
            "",
            ".",
            "..",
            "mdx\0-v0.2.0-linux-x86_64.tar.gz",
            "../mdx-v0.2.0-linux-x86_64.tar.gz",
            "..\\mdx-v0.2.0-windows-x86_64.zip",
            "dir/mdx-v0.2.0-linux-x86_64.tar.gz",
            "dir\\mdx-v0.2.0-windows-x86_64.zip",
            "/tmp/mdx-v0.2.0-linux-x86_64.tar.gz",
            r"C:\tmp\mdx-v0.2.0-windows-x86_64.zip",
            "C:mdx-v0.2.0-windows-x86_64.zip",
            r"\\server\share\mdx-v0.2.0-windows-x86_64.zip",
        ] {
            assert!(
                !is_safe_asset_filename(invalid),
                "expected unsafe asset filename `{invalid}` to be rejected"
            );
        }
    }

    #[test]
    fn parse_github_release_with_mode_rejects_unsafe_asset_filenames() {
        let unsafe_names = [
            "../mdx-v0.2.0-windows-x86_64.zip",
            "..\\mdx-v0.2.0-windows-x86_64.zip",
            "nested/mdx-v0.2.0-windows-x86_64.zip",
            "nested\\mdx-v0.2.0-windows-x86_64.zip",
            "/tmp/mdx-v0.2.0-windows-x86_64.zip",
            "C:mdx-v0.2.0-windows-x86_64.zip",
            r"C:\tmp\mdx-v0.2.0-windows-x86_64.zip",
            r"\\server\share\mdx-v0.2.0-windows-x86_64.zip",
        ];

        for bad_name in unsafe_names {
            let encoded = serde_json::to_string(bad_name).unwrap();
            let json = format!(
                r#"{{
  "tag_name": "v0.2.0",
  "draft": false,
  "prerelease": false,
  "body": "Security test.",
  "html_url": "https://github.com/kurerere/mdx/releases/tag/v0.2.0",
  "assets": [
    {{
      "name": {encoded},
      "browser_download_url": "https://example.test/evil.zip",
      "size": 123
    }}
  ]
}}"#
            );
            let parsed =
                parse_github_release_with_mode(&json, "0.1.0", "windows", "x86_64", false).unwrap();
            assert!(
                parsed.is_none(),
                "expected unsafe archive asset `{bad_name}` to be ignored"
            );
        }

        // Unsafe Windows installer asset is rejected, falling back to a safe zip asset.
        let mixed = r#"{
  "tag_name": "v0.2.0",
  "draft": false,
  "prerelease": false,
  "body": "Mixed assets test.",
  "html_url": "https://github.com/kurerere/mdx/releases/tag/v0.2.0",
  "assets": [
    {
      "name": "../mdx-v0.2.0-windows-x86_64-setup.exe",
      "browser_download_url": "https://example.test/evil-setup.exe",
      "size": 111
    },
    {
      "name": "nested/mdx-v0.2.0-windows-x86_64.zip",
      "browser_download_url": "https://example.test/evil.zip",
      "size": 222
    },
    {
      "name": "mdx-v0.2.0-windows-x86_64.zip",
      "browser_download_url": "https://example.test/mdx-v0.2.0-windows-x86_64.zip",
      "size": 333
    }
  ]
}"#;
        let parsed = parse_github_release_with_mode(mixed, "0.1.0", "windows", "x86_64", true)
            .unwrap()
            .expect("should skip unsafe assets and select safe fallback");
        assert_eq!(parsed.asset_name, "mdx-v0.2.0-windows-x86_64.zip");
        assert_eq!(parsed.asset_size, Some(333));
    }

    #[test]
    fn download_and_stage_update_rejects_unsafe_asset_filename_before_staging() {
        let cancel = AtomicBool::new(false);
        for bad_name in [
            "../escape-linux-x86_64.tar.gz",
            "dir/escape-linux-x86_64.tar.gz",
            "dir\\escape-windows-x86_64.zip",
            "/tmp/escape-linux-x86_64.tar.gz",
            "C:escape-windows-x86_64.zip",
            r"\\server\share\escape-windows-x86_64.zip",
        ] {
            let mut release = test_release_info();
            release.asset_name = bad_name.to_owned();
            release.checksum_url = Some("https://example.test/SHA256SUMS.txt".to_owned());
            let err = download_and_stage_update(&release, &cancel, false, |_, _| {}, || {})
                .expect_err("unsafe asset_name must fail before staging");
            assert!(
                err.contains("Invalid release asset filename"),
                "unexpected error for `{bad_name}`: {err}"
            );
        }
    }
}
