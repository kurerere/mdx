use std::borrow::Cow;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::export::{ExportError, ExportFormat};
use crate::folder_tree::FileTreeOpKind;

pub(crate) const MAX_ERROR_QUEUE: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppError {
    ReadFile {
        path: PathBuf,
        kind: ErrorKind,
        detail: String,
        tab_id: Option<u64>,
        is_reload: bool,
    },
    SaveFile {
        path: PathBuf,
        kind: ErrorKind,
        detail: String,
        tab_id: u64,
    },
    OpenDialog {
        detail: String,
    },
    SaveDialog {
        tab_id: u64,
        detail: String,
    },
    PasteImageRequiresSavedDoc {
        tab_id: u64,
    },
    SaveClipboardImage {
        doc_path: PathBuf,
        kind: ErrorKind,
        detail: String,
        tab_id: u64,
    },
    CreateFile {
        dir: PathBuf,
        kind: ErrorKind,
        detail: String,
    },
    OpenFolder {
        path: PathBuf,
        kind: ErrorKind,
        detail: String,
    },
    DropImageRequiresOpenDoc,
    DropMixedImagesSkipped,
    PasteImageTargetGone {
        tab_id: u64,
    },
    ExportDocument {
        path: PathBuf,
        format: ExportFormat,
        error: ExportError,
        fallback_html_path: Option<PathBuf>,
        tab_id: u64,
    },
    AutoSaveConflict {
        path: PathBuf,
        tab_id: u64,
    },
    FileTreeOp {
        op: FileTreeOpKind,
        path: PathBuf,
        kind: ErrorKind,
        detail: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ErrorDedupKey {
    ReadFile {
        path: PathBuf,
        kind: ErrorKind,
        is_reload: bool,
    },
    SaveFile {
        path: PathBuf,
        kind: ErrorKind,
        tab_id: u64,
    },
    OpenDialog,
    SaveDialog {
        tab_id: u64,
    },
    PasteImageRequiresSavedDoc {
        tab_id: u64,
    },
    SaveClipboardImage {
        doc_path: PathBuf,
        kind: ErrorKind,
        tab_id: u64,
    },
    CreateFile {
        dir: PathBuf,
        kind: ErrorKind,
    },
    OpenFolder {
        path: PathBuf,
        kind: ErrorKind,
    },
    DropImageRequiresOpenDoc,
    DropMixedImagesSkipped,
    PasteImageTargetGone {
        tab_id: u64,
    },
    ExportDocument {
        path: PathBuf,
        format: ExportFormat,
        tab_id: u64,
    },
    AutoSaveConflict {
        path: PathBuf,
        tab_id: u64,
    },
    FileTreeOp {
        op: FileTreeOpKind,
        path: PathBuf,
        kind: ErrorKind,
    },
}

impl AppError {
    pub fn read_file(
        path: PathBuf,
        err: &std::io::Error,
        tab_id: Option<u64>,
        is_reload: bool,
    ) -> Self {
        Self::ReadFile {
            path,
            kind: err.kind(),
            detail: err.to_string(),
            tab_id,
            is_reload,
        }
    }

    pub fn save_file(path: PathBuf, err: &std::io::Error, tab_id: u64) -> Self {
        Self::SaveFile {
            path,
            kind: err.kind(),
            detail: err.to_string(),
            tab_id,
        }
    }

    pub fn open_dialog(err: &dyn std::fmt::Display) -> Self {
        Self::OpenDialog {
            detail: err.to_string(),
        }
    }

    pub fn save_dialog(tab_id: u64, err: &dyn std::fmt::Display) -> Self {
        Self::SaveDialog {
            tab_id,
            detail: err.to_string(),
        }
    }

    pub fn paste_image_requires_saved_doc(tab_id: u64) -> Self {
        Self::PasteImageRequiresSavedDoc { tab_id }
    }

    pub fn save_clipboard_image(doc_path: PathBuf, err: &std::io::Error, tab_id: u64) -> Self {
        Self::SaveClipboardImage {
            doc_path,
            kind: err.kind(),
            detail: err.to_string(),
            tab_id,
        }
    }

    pub fn create_file(dir: PathBuf, err: &std::io::Error) -> Self {
        Self::CreateFile {
            dir,
            kind: err.kind(),
            detail: err.to_string(),
        }
    }

    pub fn open_folder(path: PathBuf, err: &std::io::Error) -> Self {
        Self::OpenFolder {
            path,
            kind: err.kind(),
            detail: err.to_string(),
        }
    }

    pub(crate) fn export_document(
        path: PathBuf,
        format: ExportFormat,
        error: ExportError,
        fallback_html_path: Option<PathBuf>,
        tab_id: u64,
    ) -> Self {
        Self::ExportDocument {
            path,
            format,
            error,
            fallback_html_path,
            tab_id,
        }
    }

    pub fn auto_save_conflict(path: PathBuf, tab_id: u64) -> Self {
        Self::AutoSaveConflict { path, tab_id }
    }

    pub fn file_tree_op(
        op: FileTreeOpKind,
        path: PathBuf,
        kind: ErrorKind,
        detail: impl Into<String>,
    ) -> Self {
        Self::FileTreeOp {
            op,
            path,
            kind,
            detail: detail.into(),
        }
    }

    pub fn detail(&self) -> Option<Cow<'_, str>> {
        match self {
            Self::ReadFile { detail, .. }
            | Self::SaveFile { detail, .. }
            | Self::OpenDialog { detail }
            | Self::SaveDialog { detail, .. }
            | Self::SaveClipboardImage { detail, .. }
            | Self::CreateFile { detail, .. }
            | Self::FileTreeOp { detail, .. }
            | Self::OpenFolder { detail, .. } => {
                let trimmed = detail.trim();
                (!trimmed.is_empty()).then_some(Cow::Borrowed(trimmed))
            }
            Self::ExportDocument { error, .. } => match error {
                ExportError::Io(detail) | ExportError::BrowserLaunch(detail) => {
                    let trimmed = detail.trim();
                    (!trimmed.is_empty()).then_some(Cow::Borrowed(trimmed))
                }
                ExportError::BrowserFailed { code, stderr } => {
                    let trimmed = stderr.trim();
                    if !trimmed.is_empty() {
                        Some(Cow::Borrowed(trimmed))
                    } else {
                        code.map(|c| Cow::Owned(format!("exit code {c}")))
                    }
                }
                ExportError::BrowserTimeout | ExportError::EmptyOutput => None,
            },
            Self::PasteImageRequiresSavedDoc { .. }
            | Self::DropImageRequiresOpenDoc
            | Self::DropMixedImagesSkipped
            | Self::PasteImageTargetGone { .. }
            | Self::AutoSaveConflict { .. } => None,
        }
    }

    pub fn can_retry(&self) -> bool {
        matches!(
            self,
            Self::ReadFile { .. }
                | Self::SaveFile { .. }
                | Self::OpenDialog { .. }
                | Self::SaveDialog { .. }
                | Self::CreateFile { .. }
                | Self::ExportDocument { .. }
        )
    }

    pub fn export_fallback_path(&self) -> Option<&Path> {
        match self {
            Self::ExportDocument {
                fallback_html_path, ..
            } => fallback_html_path.as_deref(),
            _ => None,
        }
    }

    pub fn save_as_tab_id(&self) -> Option<u64> {
        match self {
            Self::SaveFile { tab_id, .. }
            | Self::PasteImageRequiresSavedDoc { tab_id }
            | Self::SaveClipboardImage { tab_id, .. }
            | Self::AutoSaveConflict { tab_id, .. } => Some(*tab_id),
            Self::ReadFile { .. }
            | Self::OpenDialog { .. }
            | Self::SaveDialog { .. }
            | Self::CreateFile { .. }
            | Self::OpenFolder { .. }
            | Self::DropImageRequiresOpenDoc
            | Self::DropMixedImagesSkipped
            | Self::PasteImageTargetGone { .. }
            | Self::ExportDocument { .. }
            | Self::FileTreeOp { .. } => None,
        }
    }

    pub fn can_open_another(&self) -> bool {
        matches!(self, Self::ReadFile { .. })
    }

    fn dedup_key(&self) -> ErrorDedupKey {
        match self {
            Self::ReadFile {
                path,
                kind,
                is_reload,
                ..
            } => ErrorDedupKey::ReadFile {
                path: path.clone(),
                kind: *kind,
                is_reload: *is_reload,
            },
            Self::SaveFile {
                path, kind, tab_id, ..
            } => ErrorDedupKey::SaveFile {
                path: path.clone(),
                kind: *kind,
                tab_id: *tab_id,
            },
            Self::OpenDialog { .. } => ErrorDedupKey::OpenDialog,
            Self::SaveDialog { tab_id, .. } => ErrorDedupKey::SaveDialog { tab_id: *tab_id },
            Self::PasteImageRequiresSavedDoc { tab_id } => {
                ErrorDedupKey::PasteImageRequiresSavedDoc { tab_id: *tab_id }
            }
            Self::SaveClipboardImage {
                doc_path,
                kind,
                tab_id,
                ..
            } => ErrorDedupKey::SaveClipboardImage {
                doc_path: doc_path.clone(),
                kind: *kind,
                tab_id: *tab_id,
            },
            Self::CreateFile { dir, kind, .. } => ErrorDedupKey::CreateFile {
                dir: dir.clone(),
                kind: *kind,
            },
            Self::OpenFolder { path, kind, .. } => ErrorDedupKey::OpenFolder {
                path: path.clone(),
                kind: *kind,
            },
            Self::DropImageRequiresOpenDoc => ErrorDedupKey::DropImageRequiresOpenDoc,
            Self::DropMixedImagesSkipped => ErrorDedupKey::DropMixedImagesSkipped,
            Self::PasteImageTargetGone { tab_id } => {
                ErrorDedupKey::PasteImageTargetGone { tab_id: *tab_id }
            }
            Self::ExportDocument {
                path,
                format,
                tab_id,
                ..
            } => ErrorDedupKey::ExportDocument {
                path: path.clone(),
                format: *format,
                tab_id: *tab_id,
            },
            Self::AutoSaveConflict { path, tab_id } => ErrorDedupKey::AutoSaveConflict {
                path: path.clone(),
                tab_id: *tab_id,
            },
            Self::FileTreeOp { op, path, kind, .. } => ErrorDedupKey::FileTreeOp {
                op: *op,
                path: path.clone(),
                kind: *kind,
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ErrorBannerItem {
    pub id: u64,
    pub error: AppError,
    pub details_expanded: bool,
    pub count: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ErrorQueue {
    items: Vec<ErrorBannerItem>,
    next_id: u64,
}

impl ErrorQueue {
    pub fn push(&mut self, error: AppError) -> u64 {
        let key = error.dedup_key();
        if let Some(existing) = self
            .items
            .iter_mut()
            .find(|item| item.error.dedup_key() == key)
        {
            existing.error = error;
            existing.count = existing.count.saturating_add(1);
            return existing.id;
        }
        if self.items.len() >= MAX_ERROR_QUEUE {
            self.items.remove(0);
        }
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        self.items.push(ErrorBannerItem {
            id,
            error,
            details_expanded: false,
            count: 1,
        });
        id
    }

    pub fn dismiss(&mut self, id: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|item| item.id != id);
        self.items.len() != before
    }

    pub fn dismiss_latest(&mut self) -> bool {
        self.items.pop().is_some()
    }

    pub fn toggle_details(&mut self, id: u64) -> bool {
        if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
            item.details_expanded = !item.details_expanded;
            true
        } else {
            false
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn clear_for_path(&mut self, path: &Path) {
        self.items.retain(|item| match &item.error {
            AppError::ReadFile { path: err_path, .. }
            | AppError::AutoSaveConflict { path: err_path, .. } => err_path != path,
            _ => true,
        });
    }

    pub fn clear_for_tab_save(&mut self, tab_id: u64) {
        self.items.retain(|item| match &item.error {
            AppError::SaveFile { tab_id: id, .. }
            | AppError::SaveDialog { tab_id: id, .. }
            | AppError::PasteImageRequiresSavedDoc { tab_id: id }
            | AppError::AutoSaveConflict { tab_id: id, .. } => *id != tab_id,
            _ => true,
        });
    }

    pub fn clear_for_export(&mut self, tab_id: u64) {
        self.items.retain(|item| match &item.error {
            AppError::ExportDocument { tab_id: id, .. } => *id != tab_id,
            _ => true,
        });
    }

    pub fn clear_for_clipboard_image(&mut self, tab_id: u64) {
        self.items.retain(|item| match &item.error {
            AppError::PasteImageRequiresSavedDoc { tab_id: id }
            | AppError::SaveClipboardImage { tab_id: id, .. }
            | AppError::PasteImageTargetGone { tab_id: id } => *id != tab_id,
            _ => true,
        });
    }

    pub fn clear_drop_image_errors(&mut self) {
        self.items.retain(|item| {
            !matches!(
                item.error,
                AppError::DropImageRequiresOpenDoc | AppError::DropMixedImagesSkipped
            )
        });
    }

    pub fn clear_open_dialog(&mut self) {
        self.items
            .retain(|item| !matches!(item.error, AppError::OpenDialog { .. }));
    }

    pub fn clear_create_file(&mut self, dir: &Path) {
        self.items.retain(|item| match &item.error {
            AppError::CreateFile { dir: err_dir, .. } => err_dir != dir,
            _ => true,
        });
    }

    pub fn clear_open_folder(&mut self, path: &Path) {
        self.items.retain(|item| match &item.error {
            AppError::OpenFolder { path: err_path, .. } => err_path != path,
            _ => true,
        });
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn items(&self) -> &[ErrorBannerItem] {
        &self.items
    }

    pub fn get(&self, id: u64) -> Option<&ErrorBannerItem> {
        self.items.iter().find(|item| item.id == id)
    }
}
