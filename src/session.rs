use std::collections::{HashSet, VecDeque};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::doc_store::{ContentFingerprint, FingerprintSnapshot};
use crate::document::DocumentMode;
use crate::worker::{SingleThreadWorker, WorkerPolicy};

pub(crate) const SESSION_MANIFEST_VERSION: u32 = 1;
pub(crate) const RECOVERY_SNAPSHOT_DEBOUNCE_SECS: f64 = 2.0;
pub(crate) const SESSION_MANIFEST_DEBOUNCE_SECS: f64 = 0.5;

static NEXT_RECOVERY_ID_SEQ: AtomicU64 = AtomicU64::new(1);

pub(crate) fn alloc_recovery_id() -> String {
    let seq = NEXT_RECOVERY_ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    format!("draft-{pid}-{nanos:x}-{seq}")
}

pub(crate) fn session_manifest_path(config_path: &Path) -> PathBuf {
    config_dir_for(config_path).join("session.json")
}

pub(crate) fn recovery_dir_path(config_path: &Path) -> PathBuf {
    config_dir_for(config_path).join("recovery")
}

pub(crate) fn recovery_draft_path(config_path: &Path, draft_id: &str) -> PathBuf {
    let sanitized: String = draft_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect();
    let name = if sanitized.is_empty() {
        "draft".to_owned()
    } else {
        sanitized
    };
    recovery_dir_path(config_path).join(format!("{name}.md"))
}

fn config_dir_for(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PersistedDocumentMode {
    Preview,
    Source,
    Split,
}

impl From<DocumentMode> for PersistedDocumentMode {
    fn from(mode: DocumentMode) -> Self {
        match mode {
            DocumentMode::Preview => Self::Preview,
            DocumentMode::Source => Self::Source,
            DocumentMode::Split => Self::Split,
        }
    }
}

impl From<PersistedDocumentMode> for DocumentMode {
    fn from(mode: PersistedDocumentMode) -> Self {
        match mode {
            PersistedDocumentMode::Preview => Self::Preview,
            PersistedDocumentMode::Source => Self::Source,
            PersistedDocumentMode::Split => Self::Split,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PersistedFingerprint {
    pub(crate) len: usize,
    pub(crate) h1: u64,
    pub(crate) h2: u64,
}

impl From<ContentFingerprint> for PersistedFingerprint {
    fn from(fp: ContentFingerprint) -> Self {
        let (len, h1, h2) = fp.raw_parts();
        Self { len, h1, h2 }
    }
}

impl From<PersistedFingerprint> for ContentFingerprint {
    fn from(fp: PersistedFingerprint) -> Self {
        Self::from_raw_parts(fp.len, fp.h1, fp.h2)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum PersistedTabKind {
    Empty,
    Untitled,
    File { path: PathBuf },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PersistedTab {
    #[serde(flatten)]
    pub(crate) kind: PersistedTabKind,
    #[serde(default = "default_preview_mode")]
    pub(crate) mode: PersistedDocumentMode,
    #[serde(default)]
    pub(crate) recovery_id: Option<String>,
    #[serde(default)]
    pub(crate) base_fingerprint: Option<PersistedFingerprint>,
}

fn default_preview_mode() -> PersistedDocumentMode {
    PersistedDocumentMode::Preview
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PersistedWindow {
    pub(crate) key: String,
    pub(crate) active: usize,
    pub(crate) tabs: Vec<PersistedTab>,
    #[serde(default)]
    pub(crate) sidebar_open: bool,
    #[serde(default)]
    pub(crate) pinned_folder_root: Option<PathBuf>,
    #[serde(default)]
    pub(crate) secondary_tab_index: Option<usize>,
    #[serde(default)]
    pub(crate) doc_split_ratio: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SessionManifest {
    pub(crate) version: u32,
    pub(crate) clean_shutdown: bool,
    pub(crate) windows: Vec<PersistedWindow>,
}

impl Default for SessionManifest {
    fn default() -> Self {
        Self {
            version: SESSION_MANIFEST_VERSION,
            clean_shutdown: true,
            windows: Vec::new(),
        }
    }
}

pub(crate) fn load_session_manifest(path: &Path) -> Option<SessionManifest> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

pub(crate) fn write_atomic_bytes(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".mdx-session-")
        .suffix(".tmp")
        .tempfile_in(parent)?;
    tmp.as_file_mut().write_all(bytes)?;
    tmp.as_file_mut().flush()?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

pub(crate) fn write_atomic_snapshot(
    path: &Path,
    snapshot: &FingerprintSnapshot,
) -> std::io::Result<ContentFingerprint> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".mdx-recovery-")
        .suffix(".tmp")
        .tempfile_in(parent)?;
    let fp = {
        let (buf, fp) = snapshot.write_io(BufWriter::new(tmp.as_file_mut()))?;
        let _ = buf
            .into_inner()
            .map_err(std::io::IntoInnerError::into_error)?;
        fp
    };
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(fp)
}

pub(crate) fn save_session_manifest(
    path: &Path,
    manifest: &SessionManifest,
) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(manifest)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    write_atomic_bytes(path, &bytes)
}

pub(crate) fn prune_stale_recovery_files(recovery_dir: &Path, keep_file_names: &HashSet<String>) {
    let Ok(entries) = std::fs::read_dir(recovery_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !keep_file_names.contains(name) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

pub(crate) enum SessionRecoveryJob {
    WriteDraft {
        path: PathBuf,
        snapshot: Arc<FingerprintSnapshot>,
    },
    DeleteDraft {
        path: PathBuf,
    },
    WriteManifest {
        path: PathBuf,
        manifest: SessionManifest,
    },
    PruneRecoveryDir {
        dir: PathBuf,
        keep_file_names: HashSet<String>,
    },
}

pub(crate) struct SessionRecoveryPolicy;

impl WorkerPolicy for SessionRecoveryPolicy {
    type Queue = VecDeque<SessionRecoveryJob>;
    type Job = SessionRecoveryJob;
    type EnqueueOutput = ();
    type Result = ();
    type Wake = ();

    const THREAD_NAME: &'static str = "mdx-session-recovery";
    const CLEAR_PENDING_ON_DROP: bool = false;

    fn enqueue(queue: &mut Self::Queue, job: Self::Job) {
        match &job {
            SessionRecoveryJob::WriteDraft { path, .. }
            | SessionRecoveryJob::DeleteDraft { path } => {
                queue.retain(|existing| {
                    !matches!(
                        existing,
                        SessionRecoveryJob::WriteDraft { path: p, .. }
                            | SessionRecoveryJob::DeleteDraft { path: p }
                            if p == path
                    )
                });
            }
            SessionRecoveryJob::WriteManifest { path, .. } => {
                queue.retain(|existing| {
                    !matches!(
                        existing,
                        SessionRecoveryJob::WriteManifest { path: p, .. } if p == path
                    )
                });
            }
            SessionRecoveryJob::PruneRecoveryDir { dir, .. } => {
                queue.retain(|existing| {
                    !matches!(
                        existing,
                        SessionRecoveryJob::PruneRecoveryDir { dir: d, .. } if d == dir
                    )
                });
            }
        }
        queue.push_back(job);
    }

    fn execute(job: Self::Job) -> Option<(Self::Result, Self::Wake)> {
        execute_session_recovery_job(job);
        Some(((), ()))
    }

    fn should_record_result(_queue: &Self::Queue, _result: &Self::Result) -> bool {
        false
    }
}

pub(crate) type SessionRecoveryWorker = SingleThreadWorker<SessionRecoveryPolicy>;

fn execute_session_recovery_job(job: SessionRecoveryJob) {
    match job {
        SessionRecoveryJob::WriteDraft { path, snapshot } => {
            let _ = write_atomic_snapshot(&path, &snapshot);
        }
        SessionRecoveryJob::DeleteDraft { path } => {
            let _ = std::fs::remove_file(&path);
        }
        SessionRecoveryJob::WriteManifest { path, manifest } => {
            let _ = save_session_manifest(&path, &manifest);
        }
        SessionRecoveryJob::PruneRecoveryDir {
            dir,
            keep_file_names,
        } => {
            prune_stale_recovery_files(&dir, &keep_file_names);
        }
    }
}
