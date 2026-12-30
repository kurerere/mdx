use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::app::State;
use crate::wikilink::{TagSortOrder, TagTreeNode, WorkspaceLinkIndex};
use crate::worker::{SingleThreadWorker, WorkerPolicy};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SidebarMode {
    #[default]
    Outline,
    Files,
    Search,
    Backlinks,
    Tags,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DirEntry {
    pub(crate) name: String,
    pub(crate) path: PathBuf,
    pub(crate) canonical_path: Option<PathBuf>,
    pub(crate) is_dir: bool,
    pub(crate) is_hidden: bool,
    pub(crate) is_markdown: bool,
    pub(crate) is_symlink_cycle: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LoadedDirEntries {
    pub(crate) entries: Vec<DirEntry>,
    by_name: HashMap<OsString, usize>,
}

impl LoadedDirEntries {
    pub(crate) fn new(entries: Vec<DirEntry>) -> Self {
        let mut by_name = HashMap::with_capacity(entries.len());
        for (idx, entry) in entries.iter().enumerate() {
            if let Some(name) = entry.path.file_name() {
                by_name.entry(name.to_os_string()).or_insert(idx);
            }
        }
        Self { entries, by_name }
    }

    pub(crate) fn find_by_file_name(&self, name: &OsStr) -> Option<&DirEntry> {
        self.by_name
            .get(name)
            .and_then(|&idx| self.entries.get(idx))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DirScanState {
    Loading,
    Loaded(LoadedDirEntries),
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FlatRowKind {
    Dir {
        expanded: bool,
        loading: bool,
        symlink_cycle: bool,
    },
    File {
        is_markdown: bool,
    },
    InlineCreate {
        is_dir: bool,
        parent_dir: PathBuf,
    },
    Status {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FlatTreeRow {
    pub(crate) key: String,
    pub(crate) path: PathBuf,
    pub(crate) canonical_path: Option<PathBuf>,
    pub(crate) name: String,
    pub(crate) depth: usize,
    pub(crate) kind: FlatRowKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FlatTagRowKind {
    Tag {
        key_slug: String,
        full_normalized: String,
        segment: String,
        full_display: String,
        total_note_count: usize,
        expanded: bool,
    },
    Note {
        note_path: PathBuf,
        note_name: String,
        note_relative: String,
        line_number: usize,
        byte_offset: usize,
        snippet: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FlatTagRow {
    pub(crate) key: String,
    pub(crate) depth: usize,
    pub(crate) kind: FlatTagRowKind,
}

fn tag_key_slug(normalized: &str) -> String {
    normalized.replace('/', "--")
}

pub(crate) fn is_markdown_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("md")
                || ext.eq_ignore_ascii_case("markdown")
                || ext.eq_ignore_ascii_case("mdx")
        })
}

pub(crate) fn is_hidden_name(name: &str) -> bool {
    name.starts_with('.')
}

fn cmp_names_case_insensitive(a: &str, b: &str) -> std::cmp::Ordering {
    if a.is_ascii() && b.is_ascii() {
        a.bytes()
            .map(|byte| byte.to_ascii_lowercase())
            .cmp(b.bytes().map(|byte| byte.to_ascii_lowercase()))
    } else {
        a.to_lowercase().cmp(&b.to_lowercase())
    }
}

pub(crate) fn sort_dir_entries(entries: &mut [DirEntry]) {
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| cmp_names_case_insensitive(&a.name, &b.name))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// Scans a single directory (non-recursively) while detecting symlink cycles against
/// `ancestor_canonicals` (the canonical paths of the root and all ancestors down to `dir`).
#[cfg(any(debug_assertions, test, feature = "dev-scenes"))]
pub(crate) fn scan_directory(
    dir: &Path,
    ancestor_canonicals: &[PathBuf],
) -> std::io::Result<Vec<DirEntry>> {
    let dir_canon = std::fs::canonicalize(dir).ok();
    scan_directory_with(dir, dir_canon.as_deref(), ancestor_canonicals, |p| {
        std::fs::canonicalize(p)
    })
}

fn scan_directory_with<F>(
    dir: &Path,
    dir_canon: Option<&Path>,
    ancestor_canonicals: &[PathBuf],
    canonicalize: F,
) -> std::io::Result<Vec<DirEntry>>
where
    F: FnMut(&Path) -> std::io::Result<PathBuf>,
{
    let mut ancestors: HashSet<&Path> =
        HashSet::with_capacity(ancestor_canonicals.len() + usize::from(dir_canon.is_some()));
    for ancestor in ancestor_canonicals {
        ancestors.insert(ancestor.as_path());
    }
    if let Some(canon) = dir_canon {
        ancestors.insert(canon);
    }

    scan_directory_with_cycle_check(
        dir,
        dir_canon,
        |canon| ancestors.contains(canon),
        canonicalize,
    )
}

fn scan_directory_with_cycle_check<C, F>(
    dir: &Path,
    dir_canon: Option<&Path>,
    mut is_cycle: C,
    mut canonicalize: F,
) -> std::io::Result<Vec<DirEntry>>
where
    C: FnMut(&Path) -> bool,
    F: FnMut(&Path) -> std::io::Result<PathBuf>,
{
    let read_dir = std::fs::read_dir(dir)?;
    let mut entries = Vec::new();
    for item in read_dir {
        let Ok(entry) = item else {
            continue;
        };
        let path = entry.path();
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy().into_owned();
        let is_hidden = is_hidden_name(&name);
        let Ok(ft) = entry.file_type() else {
            continue;
        };

        let (is_dir, canonical_path, is_symlink_cycle) = if ft.is_symlink() {
            match std::fs::metadata(&path) {
                Ok(meta) => {
                    let target_is_dir = meta.is_dir();
                    let target_canon = canonicalize(&path).ok();
                    let cycle = target_is_dir && target_canon.as_deref().is_some_and(&mut is_cycle);
                    (target_is_dir, target_canon, cycle)
                }
                Err(_) => {
                    // Broken symlink: treat as non-expandable file entry.
                    (false, None, false)
                }
            }
        } else if ft.is_dir() {
            let canon = dir_canon.map(|parent| parent.join(&file_name));
            let cycle = canon.as_deref().is_some_and(&mut is_cycle);
            (true, canon, cycle)
        } else {
            (false, None, false)
        };

        let is_markdown = !is_dir && is_markdown_file(&path);
        entries.push(DirEntry {
            name,
            path,
            canonical_path,
            is_dir,
            is_hidden,
            is_markdown,
            is_symlink_cycle,
        });
    }

    sort_dir_entries(&mut entries);
    Ok(entries)
}

/// Creates a new Markdown file (`untitled.md`, `untitled-2.md`, ...) in `root` without
/// overwriting any existing file.
pub(crate) fn create_new_markdown_file(root: &Path) -> std::io::Result<PathBuf> {
    create_new_markdown_file_with_content(root, "untitled", "")
}

/// Creates a new Markdown file (`<stem>.md`, `<stem>-2.md`, ...) in `root` initialized with
/// `content`, without overwriting any existing file.
pub(crate) fn create_new_markdown_file_with_content(
    root: &Path,
    stem: &str,
    content: &str,
) -> std::io::Result<PathBuf> {
    let base = if stem.is_empty() { "untitled" } else { stem };
    for idx in 1..=9999u32 {
        let name = if idx == 1 {
            format!("{base}.md")
        } else {
            format!("{base}-{idx}.md")
        };
        let candidate = root.join(name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                if !content.is_empty()
                    && let Err(err) = file.write_all(content.as_bytes())
                {
                    let _ = std::fs::remove_file(&candidate);
                    return Err(err);
                }
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "too many untitled markdown files in folder",
    ))
}

pub(crate) const MAX_INDEXED_FILES: usize = 10_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IndexedFile {
    pub(crate) path: PathBuf,
    pub(crate) canonical_path: Option<PathBuf>,
    pub(crate) relative_path: String,
    pub(crate) file_name: String,
    pub(crate) is_markdown: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecursiveIndexOutcome {
    pub(crate) files: Vec<IndexedFile>,
    pub(crate) truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecursiveFileIndex {
    pub(crate) root: PathBuf,
    pub(crate) show_all_files: bool,
    pub(crate) scan_gen: u64,
    pub(crate) loading: bool,
    pub(crate) files: Vec<IndexedFile>,
    pub(crate) truncated: bool,
}

fn normalized_relative_path(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let mut parts = Vec::new();
    for comp in rel.components() {
        let s = comp.as_os_str().to_string_lossy();
        if !s.is_empty() && s != "." {
            parts.push(s.into_owned());
        }
    }
    if parts.is_empty() {
        rel.to_string_lossy().into_owned()
    } else {
        parts.join("/")
    }
}

/// Recursively indexes files under `root`, reusing `scan_directory_with_cycle_check` for
/// symlink-cycle detection. Always skips `.git`, skips hidden directories/files and non-Markdown
/// files unless `show_all_files` is enabled, and caps results at `max_files`.
pub(crate) fn scan_recursive_files(
    root: &Path,
    show_all_files: bool,
    max_files: usize,
) -> std::io::Result<RecursiveIndexOutcome> {
    let root_canon = std::fs::canonicalize(root).ok();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    visited_dirs.insert(root_canon.clone().unwrap_or_else(|| root.to_path_buf()));

    let mut queue: VecDeque<(PathBuf, Option<PathBuf>, bool)> = VecDeque::new();
    queue.push_back((root.to_path_buf(), root_canon, true));

    let mut files = Vec::new();
    let mut truncated = false;

    'walk: while let Some((dir, dir_canon, is_root)) = queue.pop_front() {
        let entries = match scan_directory_with_cycle_check(
            &dir,
            dir_canon.as_deref(),
            |canon| visited_dirs.contains(canon),
            |p| std::fs::canonicalize(p),
        ) {
            Ok(entries) => entries,
            Err(err) if is_root => return Err(err),
            Err(_) => continue,
        };

        for entry in entries {
            if entry.is_dir {
                if entry.name == ".git" {
                    continue;
                }
                if !show_all_files && entry.is_hidden {
                    continue;
                }
                if entry.is_symlink_cycle {
                    continue;
                }
                let visit_key = entry
                    .canonical_path
                    .clone()
                    .unwrap_or_else(|| entry.path.clone());
                if !visited_dirs.insert(visit_key) {
                    continue;
                }
                queue.push_back((entry.path, entry.canonical_path, false));
            } else {
                if !show_all_files && (entry.is_hidden || !entry.is_markdown) {
                    continue;
                }
                if files.len() >= max_files {
                    truncated = true;
                    break 'walk;
                }
                let relative_path = normalized_relative_path(root, &entry.path);
                let canonical_path = entry
                    .canonical_path
                    .or_else(|| dir_canon.as_ref().map(|parent| parent.join(&entry.name)));
                files.push(IndexedFile {
                    path: entry.path,
                    canonical_path,
                    relative_path,
                    file_name: entry.name,
                    is_markdown: entry.is_markdown,
                });
            }
        }
    }

    Ok(RecursiveIndexOutcome { files, truncated })
}

#[derive(Clone, Debug, Default)]
pub(crate) struct FolderTreeState {
    pub(crate) root: Option<PathBuf>,
    pub(crate) root_canonical: Option<PathBuf>,
    pub(crate) canonical_paths: HashMap<PathBuf, PathBuf>,
    pub(crate) pinned: bool,
    pub(crate) show_all_files: bool,
    pub(crate) expanded: BTreeSet<PathBuf>,
    pub(crate) entries: BTreeMap<PathBuf, DirScanState>,
    pub(crate) file_index: Option<RecursiveFileIndex>,
    pub(crate) link_index: WorkspaceLinkIndex,
    pub(crate) expanded_tags: BTreeSet<String>,
    pub(crate) tag_sort: TagSortOrder,
    pub(crate) flat_tag_rows: Vec<FlatTagRow>,
    pub(crate) tag_rows_rev: u64,
    pub(crate) scan_gen: u64,
    pub(crate) file_index_rev: u64,
    pub(crate) tree_rev: u64,
    pub(crate) flat_rows: Vec<FlatTreeRow>,
    pub(crate) status_error: Option<String>,
    pub(crate) pending_inline_create: Option<(PathBuf, bool)>,
}

impl FolderTreeState {
    pub(crate) fn set_root(&mut self, root: PathBuf, pinned: bool) {
        self.root_canonical = None;
        self.canonical_paths.clear();
        self.root = Some(root.clone());
        self.pinned = pinned;
        self.expanded.clear();
        self.expanded_tags.clear();
        self.entries.clear();
        self.file_index = None;
        self.link_index.reset_for_root(Some(root.clone()));
        self.entries.insert(root, DirScanState::Loading);
        self.status_error = None;
        self.pending_inline_create = None;
        self.scan_gen = self.scan_gen.wrapping_add(1);
        self.file_index_rev = self.file_index_rev.wrapping_add(1);
        self.rebuild_flat_rows();
        self.rebuild_flat_tag_rows();
    }

    pub(crate) fn clear(&mut self) {
        self.root = None;
        self.root_canonical = None;
        self.canonical_paths.clear();
        self.pinned = false;
        self.expanded.clear();
        self.expanded_tags.clear();
        self.entries.clear();
        self.file_index = None;
        self.link_index.reset_for_root(None);
        self.status_error = None;
        self.pending_inline_create = None;
        self.scan_gen = self.scan_gen.wrapping_add(1);
        self.file_index_rev = self.file_index_rev.wrapping_add(1);
        self.flat_rows.clear();
        self.tree_rev = self.tree_rev.wrapping_add(1);
        self.flat_tag_rows.clear();
        self.tag_rows_rev = self.tag_rows_rev.wrapping_add(1);
    }

    pub(crate) fn toggle_show_all_files(&mut self) {
        self.show_all_files = !self.show_all_files;
        self.file_index = None;
        self.file_index_rev = self.file_index_rev.wrapping_add(1);
        self.rebuild_flat_rows();
    }

    pub(crate) fn invalidate_file_index(&mut self) {
        self.file_index = None;
        self.file_index_rev = self.file_index_rev.wrapping_add(1);
    }

    pub(crate) fn needs_recursive_index(&self) -> bool {
        let Some(root) = &self.root else {
            return false;
        };
        match &self.file_index {
            Some(idx) => {
                idx.root != *root
                    || idx.show_all_files != self.show_all_files
                    || idx.scan_gen != self.scan_gen
            }
            None => true,
        }
    }

    pub(crate) fn mark_recursive_index_loading(&mut self) {
        let Some(root) = self.root.clone() else {
            return;
        };
        self.file_index = Some(RecursiveFileIndex {
            root,
            show_all_files: self.show_all_files,
            scan_gen: self.scan_gen,
            loading: true,
            files: Vec::new(),
            truncated: false,
        });
        self.file_index_rev = self.file_index_rev.wrapping_add(1);
    }

    pub(crate) fn apply_recursive_index_result(
        &mut self,
        root: PathBuf,
        show_all_files: bool,
        scan_gen: u64,
        outcome: Result<RecursiveIndexOutcome, String>,
    ) -> bool {
        if scan_gen != self.scan_gen
            || self.root.as_deref() != Some(root.as_path())
            || show_all_files != self.show_all_files
        {
            return false;
        }
        let (files, truncated) = match outcome {
            Ok(res) => (res.files, res.truncated),
            Err(_) => (Vec::new(), false),
        };
        self.file_index = Some(RecursiveFileIndex {
            root,
            show_all_files,
            scan_gen,
            loading: false,
            files,
            truncated,
        });
        self.file_index_rev = self.file_index_rev.wrapping_add(1);
        true
    }

    pub(crate) fn indexed_files(&self) -> &[IndexedFile] {
        self.file_index
            .as_ref()
            .filter(|idx| {
                self.root.as_deref() == Some(idx.root.as_path())
                    && idx.show_all_files == self.show_all_files
                    && idx.scan_gen == self.scan_gen
            })
            .map_or(&[], |idx| idx.files.as_slice())
    }

    pub(crate) fn is_file_index_loading(&self) -> bool {
        self.file_index.as_ref().is_some_and(|idx| {
            idx.loading
                && self.root.as_deref() == Some(idx.root.as_path())
                && idx.show_all_files == self.show_all_files
                && idx.scan_gen == self.scan_gen
        })
    }

    pub(crate) fn is_file_index_truncated(&self) -> bool {
        self.file_index.as_ref().is_some_and(|idx| {
            idx.truncated
                && self.root.as_deref() == Some(idx.root.as_path())
                && idx.show_all_files == self.show_all_files
                && idx.scan_gen == self.scan_gen
        })
    }

    /// Toggles expansion of `dir`. Returns `true` if the directory was just expanded and
    /// needs a background scan.
    pub(crate) fn toggle_expand(&mut self, dir: &Path) -> bool {
        if self.expanded.remove(dir) {
            self.rebuild_flat_rows();
            return false;
        }
        let dir_buf = dir.to_path_buf();
        self.expanded.insert(dir_buf.clone());
        let needs_scan = match self.entries.get(&dir_buf) {
            Some(DirScanState::Loaded(_)) => false,
            Some(DirScanState::Loading) => false,
            Some(DirScanState::Error(_)) | None => {
                self.entries.insert(dir_buf, DirScanState::Loading);
                true
            }
        };
        self.rebuild_flat_rows();
        needs_scan
    }

    /// Ensures `dir` is expanded (unless it is the root or a symlink cycle).
    /// Returns `true` if `dir` needs a background scan.
    pub(crate) fn ensure_expanded(&mut self, dir: &Path) -> bool {
        if self.root.as_deref() == Some(dir) || self.is_symlink_cycle_path(dir) {
            return false;
        }
        let dir_buf = dir.to_path_buf();
        let inserted = self.expanded.insert(dir_buf.clone());
        let needs_scan = match self.entries.get(&dir_buf) {
            Some(DirScanState::Loaded(_)) | Some(DirScanState::Loading) => false,
            Some(DirScanState::Error(_)) | None => {
                self.entries.insert(dir_buf, DirScanState::Loading);
                true
            }
        };
        if inserted || needs_scan {
            self.rebuild_flat_rows();
        }
        needs_scan
    }

    pub(crate) fn set_pending_inline_create(&mut self, pending: Option<(PathBuf, bool)>) {
        if self.pending_inline_create != pending {
            self.pending_inline_create = pending;
            self.rebuild_flat_rows();
        }
    }

    pub(crate) fn is_symlink_cycle_path(&self, path: &Path) -> bool {
        self.flat_rows.iter().any(|row| {
            row.path == path
                && matches!(
                    row.kind,
                    FlatRowKind::Dir {
                        symlink_cycle: true,
                        ..
                    }
                )
        })
    }

    pub(crate) fn is_path_within_root(&self, path: &Path) -> bool {
        let Some(root) = self.root.as_deref() else {
            return false;
        };
        path_is_within_root(root, self.root_canonical.as_deref(), path)
    }

    pub(crate) fn is_deletable_path_within_root(&self, path: &Path) -> bool {
        let Some(root) = self.root.as_deref() else {
            return false;
        };
        path_is_deletable_within_root(root, self.root_canonical.as_deref(), path)
    }

    /// Updates `expanded` and `entries` keys when `old_path` is renamed to `new_path`.
    pub(crate) fn update_paths_for_rename(&mut self, old_path: &Path, new_path: &Path) {
        let updated_expanded: BTreeSet<PathBuf> = self
            .expanded
            .iter()
            .map(|p| remap_renamed_path(p, old_path, new_path).unwrap_or_else(|| p.clone()))
            .collect();
        self.expanded = updated_expanded;

        let old_entries = std::mem::take(&mut self.entries);
        let mut new_entries = BTreeMap::new();
        for (dir_key, state) in old_entries {
            let mapped_key = remap_renamed_path(&dir_key, old_path, new_path).unwrap_or(dir_key);
            let mapped_state = match state {
                DirScanState::Loaded(loaded) => {
                    let mut list = loaded.entries;
                    for entry in &mut list {
                        if let Some(mapped) = remap_renamed_path(&entry.path, old_path, new_path) {
                            if let Some(name) = mapped.file_name() {
                                entry.name = name.to_string_lossy().into_owned();
                                entry.is_hidden = is_hidden_name(&entry.name);
                            }
                            entry.path = mapped;
                            entry.is_markdown = !entry.is_dir && is_markdown_file(&entry.path);
                            entry.canonical_path = std::fs::canonicalize(&entry.path).ok();
                        }
                    }
                    sort_dir_entries(&mut list);
                    DirScanState::Loaded(LoadedDirEntries::new(list))
                }
                other => other,
            };
            new_entries.insert(mapped_key, mapped_state);
        }
        self.entries = new_entries;
        self.rebuild_flat_rows();
    }

    /// Prunes `deleted_path` and any descendants from `expanded` and `entries`.
    pub(crate) fn prune_deleted_path(&mut self, deleted_path: &Path) {
        self.expanded
            .retain(|p| p != deleted_path && !p.starts_with(deleted_path));
        self.entries
            .retain(|p, _| p != deleted_path && !p.starts_with(deleted_path));
        for state in self.entries.values_mut() {
            if let DirScanState::Loaded(loaded) = state {
                let prev_len = loaded.entries.len();
                loaded
                    .entries
                    .retain(|e| e.path != deleted_path && !e.path.starts_with(deleted_path));
                if loaded.entries.len() != prev_len {
                    *loaded = LoadedDirEntries::new(std::mem::take(&mut loaded.entries));
                }
            }
        }
        self.rebuild_flat_rows();
    }

    /// Returns the list of directories that should be scanned on a refresh (root + all expanded).
    pub(crate) fn dirs_to_refresh(&self) -> Vec<(PathBuf, Vec<PathBuf>)> {
        let Some(root) = &self.root else {
            return Vec::new();
        };
        let mut dirs = Vec::with_capacity(1 + self.expanded.len());
        dirs.push((root.clone(), self.ancestor_canonicals_for(root)));
        for expanded in &self.expanded {
            if expanded != root {
                dirs.push((expanded.clone(), self.ancestor_canonicals_for(expanded)));
            }
        }
        dirs
    }

    pub(crate) fn loaded_dir(&self, dir: &Path) -> Option<&LoadedDirEntries> {
        match self.entries.get(dir) {
            Some(DirScanState::Loaded(loaded)) => Some(loaded),
            _ => None,
        }
    }

    pub(crate) fn dir_canonical(&self, dir: &Path) -> Option<&Path> {
        if let Some(canon) = self.canonical_paths.get(dir) {
            return Some(canon.as_path());
        }
        if self.root.as_deref() == Some(dir) {
            return self.root_canonical.as_deref();
        }
        let parent = dir.parent()?;
        let file_name = dir.file_name()?;
        self.loaded_dir(parent)?
            .find_by_file_name(file_name)?
            .canonical_path
            .as_deref()
    }

    pub(crate) fn ancestor_canonicals_for(&self, dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut seen: HashSet<&Path> = HashSet::new();
        if let Some(root_c) = self.root_canonical.as_deref()
            && seen.insert(root_c)
        {
            out.push(root_c.to_path_buf());
        }
        let Some(root) = &self.root else {
            return out;
        };
        if let Ok(rel) = dir.strip_prefix(root) {
            let mut cur = root.clone();
            for comp in rel.components() {
                cur.push(comp);
                if let Some(canon) = self.canonical_paths.get(&cur)
                    && seen.insert(canon.as_path())
                {
                    out.push(canon.clone());
                }
            }
        }
        out
    }

    pub(crate) fn insert_scan_result(
        &mut self,
        dir: PathBuf,
        dir_canonical: Option<PathBuf>,
        scan_gen: u64,
        outcome: Result<Vec<DirEntry>, String>,
    ) -> bool {
        if scan_gen != self.scan_gen {
            return false;
        }
        let is_root = self.root.as_deref() == Some(dir.as_path());
        if !is_root && !self.expanded.contains(&dir) && !self.entries.contains_key(&dir) {
            return false;
        }
        if is_root && let Some(canon) = dir_canonical {
            self.canonical_paths.insert(dir.clone(), canon.clone());
            self.root_canonical = Some(canon);
        } else if !is_root && let Some(canon) = dir_canonical {
            self.canonical_paths.insert(dir.clone(), canon);
        }
        if let Some(DirScanState::Loaded(prev_entries)) = self.entries.get(&dir) {
            for prev in &prev_entries.entries {
                if prev.is_dir {
                    self.canonical_paths.remove(&prev.path);
                }
            }
        }
        match outcome {
            Ok(entries) => {
                if is_root {
                    self.status_error = None;
                }
                for entry in &entries {
                    if entry.is_dir
                        && let Some(canon) = &entry.canonical_path
                    {
                        self.canonical_paths
                            .insert(entry.path.clone(), canon.clone());
                    }
                }
                self.entries
                    .insert(dir, DirScanState::Loaded(LoadedDirEntries::new(entries)));
            }
            Err(err) => {
                if is_root {
                    self.status_error = Some(err.clone());
                }
                self.entries.insert(dir, DirScanState::Error(err));
            }
        }
        true
    }

    #[cfg(any(debug_assertions, test, feature = "dev-scenes"))]
    pub(crate) fn apply_scan_result(
        &mut self,
        dir: PathBuf,
        dir_canonical: Option<PathBuf>,
        scan_gen: u64,
        outcome: Result<Vec<DirEntry>, String>,
    ) -> bool {
        if !self.insert_scan_result(dir, dir_canonical, scan_gen, outcome) {
            return false;
        }
        self.rebuild_flat_rows();
        true
    }

    pub(crate) fn is_root_loading(&self) -> bool {
        self.root
            .as_ref()
            .is_some_and(|r| matches!(self.entries.get(r), Some(DirScanState::Loading)))
    }

    pub(crate) fn has_hidden_root_entries(&self) -> bool {
        if self.show_all_files {
            return false;
        }
        let Some(root) = self.root.as_deref() else {
            return false;
        };
        matches!(
            self.entries.get(root),
            Some(DirScanState::Loaded(loaded))
                if loaded
                    .entries
                    .iter()
                    .any(|e| e.is_hidden || (!e.is_dir && !e.is_markdown))
        )
    }

    pub(crate) fn rebuild_flat_rows(&mut self) {
        let mut rows = std::mem::take(&mut self.flat_rows);
        rows.clear();
        let Some(root) = self.root.as_deref() else {
            self.flat_rows = rows;
            self.tree_rev = self.tree_rev.wrapping_add(1);
            return;
        };
        let mut visited_stack: HashSet<&Path> = HashSet::new();
        if let Some(root_c) = self.root_canonical.as_deref() {
            visited_stack.insert(root_c);
        }
        self.flatten_dir(root, 0, &mut visited_stack, &mut rows);
        self.flat_rows = rows;
        self.tree_rev = self.tree_rev.wrapping_add(1);
    }

    pub(crate) fn rebuild_flat_tag_rows(&mut self) {
        let mut rows = std::mem::take(&mut self.flat_tag_rows);
        rows.clear();
        if self.root.is_some() && !self.link_index.tag_tree.is_empty() {
            Self::flatten_tag_nodes(
                &self.link_index.tag_tree,
                0,
                self.tag_sort,
                &self.expanded_tags,
                &mut rows,
            );
        }
        self.flat_tag_rows = rows;
        self.tag_rows_rev = self.tag_rows_rev.wrapping_add(1);
    }

    fn flatten_tag_nodes(
        nodes: &[TagTreeNode],
        depth: usize,
        sort: TagSortOrder,
        expanded_tags: &BTreeSet<String>,
        rows: &mut Vec<FlatTagRow>,
    ) {
        let push_node = |node: &TagTreeNode, rows: &mut Vec<FlatTagRow>| {
            let key_slug = tag_key_slug(&node.full_normalized);
            let expanded = expanded_tags.contains(&node.full_normalized);
            rows.push(FlatTagRow {
                key: format!("tag-row-wrap-{key_slug}"),
                depth,
                kind: FlatTagRowKind::Tag {
                    key_slug: key_slug.clone(),
                    full_normalized: node.full_normalized.clone(),
                    segment: node.segment.clone(),
                    full_display: node.full_display.clone(),
                    total_note_count: node.total_note_count,
                    expanded,
                },
            });
            if expanded {
                if !node.children.is_empty() {
                    Self::flatten_tag_nodes(&node.children, depth + 1, sort, expanded_tags, rows);
                }
                for (idx, entry) in node.direct_notes.iter().enumerate() {
                    rows.push(FlatTagRow {
                        key: format!("tag-note-{key_slug}-{idx}"),
                        depth: depth + 1,
                        kind: FlatTagRowKind::Note {
                            note_path: entry.note_path.clone(),
                            note_name: entry.note_name.clone(),
                            note_relative: entry.note_relative.clone(),
                            line_number: entry.line_number,
                            byte_offset: entry.byte_offset,
                            snippet: entry.snippet.clone(),
                        },
                    });
                }
            }
        };

        match sort {
            TagSortOrder::NameAsc => {
                // `WorkspaceLinkIndex::rebuild_tags` already constructs `tag_tree` and every
                // `children` slice in sorted `BTreeMap` (`NameAsc`) order.
                for node in nodes {
                    push_node(node, rows);
                }
            }
            TagSortOrder::CountDesc => {
                if nodes.len() <= 1 {
                    for node in nodes {
                        push_node(node, rows);
                    }
                    return;
                }
                let mut order: Vec<usize> = (0..nodes.len()).collect();
                order.sort_by(|&a, &b| {
                    nodes[b]
                        .total_note_count
                        .cmp(&nodes[a].total_note_count)
                        .then_with(|| nodes[a].full_normalized.cmp(&nodes[b].full_normalized))
                });
                for idx in order {
                    push_node(&nodes[idx], rows);
                }
            }
        }
    }

    fn flatten_dir<'a>(
        &'a self,
        dir: &Path,
        depth: usize,
        visited_stack: &mut HashSet<&'a Path>,
        rows: &mut Vec<FlatTreeRow>,
    ) {
        let Some(state) = self.entries.get(dir) else {
            return;
        };
        if let Some((parent_dir, is_dir)) = &self.pending_inline_create
            && parent_dir == dir
        {
            rows.push(FlatTreeRow {
                key: "files-inline-create-row".to_owned(),
                path: parent_dir.clone(),
                canonical_path: None,
                name: String::new(),
                depth,
                kind: FlatRowKind::InlineCreate {
                    is_dir: *is_dir,
                    parent_dir: parent_dir.clone(),
                },
            });
        }
        match state {
            DirScanState::Loading => {}
            DirScanState::Error(msg) => {
                if depth > 0 {
                    rows.push(FlatTreeRow {
                        key: format!("tree-err-{}", dir.to_string_lossy()),
                        path: dir.to_path_buf(),
                        canonical_path: None,
                        name: msg.clone(),
                        depth,
                        kind: FlatRowKind::Status {
                            message: msg.clone(),
                        },
                    });
                }
            }
            DirScanState::Loaded(loaded) => {
                for entry in &loaded.entries {
                    if !self.show_all_files && entry.is_hidden {
                        continue;
                    }
                    if entry.is_dir {
                        let cycle_in_stack = entry.is_symlink_cycle
                            || entry
                                .canonical_path
                                .as_deref()
                                .is_some_and(|c| visited_stack.contains(c));
                        let expanded = !cycle_in_stack && self.expanded.contains(&entry.path);
                        let loading = expanded
                            && matches!(self.entries.get(&entry.path), Some(DirScanState::Loading));
                        rows.push(FlatTreeRow {
                            key: format!("tree-dir-{}", entry.path.to_string_lossy()),
                            path: entry.path.clone(),
                            canonical_path: entry.canonical_path.clone(),
                            name: entry.name.clone(),
                            depth,
                            kind: FlatRowKind::Dir {
                                expanded,
                                loading,
                                symlink_cycle: cycle_in_stack,
                            },
                        });
                        if expanded {
                            let inserted = entry
                                .canonical_path
                                .as_deref()
                                .is_some_and(|c| visited_stack.insert(c));
                            self.flatten_dir(&entry.path, depth + 1, visited_stack, rows);
                            if inserted && let Some(c) = entry.canonical_path.as_deref() {
                                visited_stack.remove(c);
                            }
                        }
                    } else {
                        if !self.show_all_files && !entry.is_markdown {
                            continue;
                        }
                        rows.push(FlatTreeRow {
                            key: format!("tree-file-{}", entry.path.to_string_lossy()),
                            path: entry.path.clone(),
                            canonical_path: entry.canonical_path.clone(),
                            name: entry.name.clone(),
                            depth,
                            kind: FlatRowKind::File {
                                is_markdown: entry.is_markdown,
                            },
                        });
                    }
                }
            }
        }
    }
}

pub(crate) struct FolderScanJob {
    pub(crate) window_key: String,
    pub(crate) dir: PathBuf,
    pub(crate) ancestor_canonicals: Vec<PathBuf>,
    pub(crate) scan_gen: u64,
    pub(crate) wake_handle: Option<rune::AppHandle<State>>,
}

pub(crate) struct RecursiveIndexJob {
    pub(crate) window_key: String,
    pub(crate) root: PathBuf,
    pub(crate) show_all_files: bool,
    pub(crate) max_files: usize,
    pub(crate) scan_gen: u64,
    pub(crate) wake_handle: Option<rune::AppHandle<State>>,
}

pub(crate) struct FolderScanResult {
    pub(crate) window_key: String,
    pub(crate) dir: PathBuf,
    pub(crate) dir_canonical: Option<PathBuf>,
    pub(crate) scan_gen: u64,
    pub(crate) outcome: Result<Vec<DirEntry>, String>,
}

pub(crate) struct RecursiveIndexResult {
    pub(crate) window_key: String,
    pub(crate) root: PathBuf,
    pub(crate) show_all_files: bool,
    pub(crate) scan_gen: u64,
    pub(crate) outcome: Result<RecursiveIndexOutcome, String>,
}

enum WorkerJob {
    SingleDir(FolderScanJob),
    RecursiveIndex(RecursiveIndexJob),
}

enum WorkerResult {
    SingleDir(FolderScanResult),
    RecursiveIndex(RecursiveIndexResult),
}

struct FolderScanPolicy;

impl WorkerPolicy for FolderScanPolicy {
    type Queue = VecDeque<WorkerJob>;
    type Job = WorkerJob;
    type EnqueueOutput = ();
    type Result = WorkerResult;
    type Wake = Option<rune::AppHandle<State>>;

    const THREAD_NAME: &'static str = "mdx-folder-scan";
    const CLEAR_PENDING_ON_DROP: bool = true;

    fn enqueue(queue: &mut Self::Queue, job: Self::Job) {
        // Deduplicate identical pending scan jobs.
        match &job {
            WorkerJob::SingleDir(dir_job) => {
                queue.retain(|existing| {
                    !matches!(
                        existing,
                        WorkerJob::SingleDir(other)
                            if other.window_key == dir_job.window_key
                                && other.dir == dir_job.dir
                                && other.scan_gen == dir_job.scan_gen
                    )
                });
            }
            WorkerJob::RecursiveIndex(idx_job) => {
                queue.retain(|existing| {
                    !matches!(
                        existing,
                        WorkerJob::RecursiveIndex(other)
                            if other.window_key == idx_job.window_key
                                && other.root == idx_job.root
                                && other.show_all_files == idx_job.show_all_files
                                && other.scan_gen == idx_job.scan_gen
                    )
                });
            }
        }
        queue.push_back(job);
    }

    fn execute(job: Self::Job) -> Option<(Self::Result, Self::Wake)> {
        Some(execute_worker_job(job))
    }

    fn wake(wake: Self::Wake) {
        if let Some(handle) = wake {
            handle.update_if(|s, _| s.apply_completed_folder_scans());
        }
    }
}

#[derive(Default)]
pub(crate) struct FolderScanWorker {
    worker: SingleThreadWorker<FolderScanPolicy>,
    buffered: Mutex<(Vec<FolderScanResult>, Vec<RecursiveIndexResult>)>,
}

impl FolderScanWorker {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn enqueue(&mut self, job: FolderScanJob) {
        self.worker.enqueue(WorkerJob::SingleDir(job));
    }

    pub(crate) fn enqueue_recursive_index(&mut self, job: RecursiveIndexJob) {
        self.worker.enqueue(WorkerJob::RecursiveIndex(job));
    }

    fn drain_into_buffers(
        &self,
    ) -> MutexGuard<'_, (Vec<FolderScanResult>, Vec<RecursiveIndexResult>)> {
        let drained = self.worker.drain_completed();
        let mut buffered = self.buffered.lock().unwrap_or_else(|e| e.into_inner());
        for item in drained {
            match item {
                WorkerResult::SingleDir(r) => buffered.0.push(r),
                WorkerResult::RecursiveIndex(r) => buffered.1.push(r),
            }
        }
        buffered
    }

    pub(crate) fn drain_completed(&self) -> Vec<FolderScanResult> {
        let mut buffered = self.drain_into_buffers();
        std::mem::take(&mut buffered.0)
    }

    pub(crate) fn drain_completed_indices(&self) -> Vec<RecursiveIndexResult> {
        let mut buffered = self.drain_into_buffers();
        std::mem::take(&mut buffered.1)
    }

    pub(crate) fn has_pending_or_in_flight(&self) -> bool {
        self.worker.has_pending_or_in_flight()
    }

    #[cfg(test)]
    pub(crate) fn flush(&self) {
        self.worker.flush();
    }

    #[cfg(test)]
    pub(crate) fn jobs_completed(&self) -> usize {
        self.worker.jobs_completed()
    }

    #[cfg(test)]
    pub(crate) fn last_worker_thread_id(&self) -> Option<std::thread::ThreadId> {
        self.worker.last_worker_thread_id()
    }
}

fn execute_folder_scan_job(
    job: FolderScanJob,
) -> (FolderScanResult, Option<rune::AppHandle<State>>) {
    let dir_canonical = std::fs::canonicalize(&job.dir).ok();
    let outcome = scan_directory_with(
        &job.dir,
        dir_canonical.as_deref(),
        &job.ancestor_canonicals,
        |p| std::fs::canonicalize(p),
    )
    .map_err(|e| e.to_string());
    (
        FolderScanResult {
            window_key: job.window_key,
            dir: job.dir,
            dir_canonical,
            scan_gen: job.scan_gen,
            outcome,
        },
        job.wake_handle,
    )
}

fn execute_worker_job(job: WorkerJob) -> (WorkerResult, Option<rune::AppHandle<State>>) {
    match job {
        WorkerJob::SingleDir(dir_job) => {
            let (res, wake) = execute_folder_scan_job(dir_job);
            (WorkerResult::SingleDir(res), wake)
        }
        WorkerJob::RecursiveIndex(idx_job) => {
            let outcome =
                scan_recursive_files(&idx_job.root, idx_job.show_all_files, idx_job.max_files)
                    .map_err(|e| e.to_string());
            (
                WorkerResult::RecursiveIndex(RecursiveIndexResult {
                    window_key: idx_job.window_key,
                    root: idx_job.root,
                    show_all_files: idx_job.show_all_files,
                    scan_gen: idx_job.scan_gen,
                    outcome,
                }),
                idx_job.wake_handle,
            )
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum FileTreeOpKind {
    CreateFile,
    CreateFolder,
    Rename,
    Duplicate,
    Trash,
    PermanentDelete,
    Reveal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum FileNameValidationError {
    Empty,
    PathSeparator,
    DotSegment,
    IllegalChar,
    ReservedName,
    TrailingDotOrSpace,
    AlreadyExists,
    OutsideRoot,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FileTreeContextMenuState {
    pub(crate) path: PathBuf,
    pub(crate) is_dir: bool,
    pub(crate) symlink_cycle: bool,
    pub(crate) row_key: String,
    pub(crate) x: f32,
    pub(crate) y: f32,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum FileTreeInlineEditKind {
    CreateFile {
        parent_dir: PathBuf,
    },
    CreateFolder {
        parent_dir: PathBuf,
    },
    Rename {
        path: PathBuf,
        is_dir: bool,
        original_name: String,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct FileTreeInlineEditState {
    pub(crate) kind: FileTreeInlineEditKind,
    pub(crate) edit: rune::TextEdit,
    pub(crate) error: Option<FileNameValidationError>,
    pub(crate) has_focused: bool,
    pub(crate) trigger_key: String,
    pub(crate) rev: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileDeleteConfirmState {
    pub(crate) path: PathBuf,
    pub(crate) is_dir: bool,
    pub(crate) permanent_fallback: bool,
    pub(crate) dirty_tab_names: Vec<String>,
    pub(crate) fallback_reason: Option<String>,
    pub(crate) trigger_key: String,
}

pub(crate) fn remap_renamed_path(
    candidate: &Path,
    old_path: &Path,
    new_path: &Path,
) -> Option<PathBuf> {
    if candidate == old_path {
        return Some(new_path.to_path_buf());
    }
    let rel = candidate.strip_prefix(old_path).ok()?;
    Some(new_path.join(rel))
}

pub(crate) fn path_matches_or_descends(candidate: &Path, target: &Path) -> bool {
    candidate == target || candidate.starts_with(target)
}

fn resolve_root_canonical<'a>(
    root: &Path,
    root_canonical: Option<&'a Path>,
    owned_buf: &'a mut Option<PathBuf>,
) -> Option<&'a Path> {
    if let Some(rc) = root_canonical {
        return Some(rc);
    }
    *owned_buf = std::fs::canonicalize(root).ok();
    owned_buf.as_deref()
}

pub(crate) fn path_is_within_root(
    root: &Path,
    root_canonical: Option<&Path>,
    candidate: &Path,
) -> bool {
    let mut owned_root = None;
    let Some(root_c) = resolve_root_canonical(root, root_canonical, &mut owned_root) else {
        return false;
    };

    match std::fs::symlink_metadata(candidate) {
        Ok(meta) if meta.file_type().is_symlink() => {
            let Some(parent_c) = candidate
                .parent()
                .and_then(|p| std::fs::canonicalize(p).ok())
            else {
                return false;
            };
            if !(parent_c == root_c || parent_c.starts_with(root_c)) {
                return false;
            }
            match std::fs::canonicalize(candidate) {
                Ok(canon) => canon == root_c || canon.starts_with(root_c),
                Err(_) => false,
            }
        }
        Ok(_) => match std::fs::canonicalize(candidate) {
            Ok(canon) => canon == root_c || canon.starts_with(root_c),
            Err(_) => false,
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if candidate.file_name().is_none() {
                return false;
            }
            let Some(parent_c) = candidate
                .parent()
                .and_then(|p| std::fs::canonicalize(p).ok())
            else {
                return false;
            };
            parent_c == root_c || parent_c.starts_with(root_c)
        }
        Err(_) => false,
    }
}

/// Checks whether `candidate` may be deleted or trashed within `root`.
///
/// Permits everything accepted by `path_is_within_root` plus broken symlinks
/// whose canonicalized parent directory is verified within `root_canonical`
/// (since deleting/trashing a broken symlink only unlinks/moves the link entry
/// itself without following it). Valid symlinks pointing outside `root` remain
/// rejected.
pub(crate) fn path_is_deletable_within_root(
    root: &Path,
    root_canonical: Option<&Path>,
    candidate: &Path,
) -> bool {
    if path_is_within_root(root, root_canonical, candidate) {
        return true;
    }
    let mut owned_root = None;
    let Some(root_c) = resolve_root_canonical(root, root_canonical, &mut owned_root) else {
        return false;
    };
    let Ok(meta) = std::fs::symlink_metadata(candidate) else {
        return false;
    };
    if !meta.file_type().is_symlink() {
        return false;
    }
    let Err(err) = std::fs::canonicalize(candidate) else {
        return false;
    };
    if err.kind() != std::io::ErrorKind::NotFound {
        return false;
    }
    let Some(parent_c) = candidate
        .parent()
        .and_then(|p| std::fs::canonicalize(p).ok())
    else {
        return false;
    };
    parent_c == root_c || parent_c.starts_with(root_c)
}

/// Returns the byte length of the filename stem to preselect during inline editing.
/// For directories, dotfiles (e.g. `.gitignore`), or extensionless files, selects the full name.
pub(crate) fn filename_stem_byte_len(name: &str, is_dir: bool) -> usize {
    if is_dir || name.is_empty() {
        return name.len();
    }
    if let Some(dot_idx) = name.rfind('.')
        && dot_idx > 0
    {
        return dot_idx;
    }
    name.len()
}

pub(crate) fn default_new_file_name(parent: &Path) -> String {
    for idx in 1..=9999u32 {
        let name = if idx == 1 {
            "untitled.md".to_owned()
        } else {
            format!("untitled-{idx}.md")
        };
        if !parent.join(&name).exists() {
            return name;
        }
    }
    "untitled.md".to_owned()
}

pub(crate) fn default_new_folder_name(parent: &Path) -> String {
    for idx in 1..=9999u32 {
        let name = if idx == 1 {
            "new-folder".to_owned()
        } else {
            format!("new-folder-{idx}")
        };
        if !parent.join(&name).exists() {
            return name;
        }
    }
    "new-folder".to_owned()
}

fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub(crate) fn validate_entry_name(
    root: &Path,
    root_canonical: Option<&Path>,
    parent: &Path,
    raw_name: &str,
    existing_self: Option<&Path>,
) -> Result<String, FileNameValidationError> {
    if !path_is_within_root(root, root_canonical, parent) {
        return Err(FileNameValidationError::OutsideRoot);
    }
    let name = raw_name.trim();
    if name.is_empty() {
        return Err(FileNameValidationError::Empty);
    }
    if name == "." || name == ".." {
        return Err(FileNameValidationError::DotSegment);
    }
    if name.contains('/') || name.contains('\\') {
        return Err(FileNameValidationError::PathSeparator);
    }
    if name
        .chars()
        .any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || (c as u32) < 0x20)
    {
        return Err(FileNameValidationError::IllegalChar);
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err(FileNameValidationError::TrailingDotOrSpace);
    }
    if is_windows_reserved_name(name) {
        return Err(FileNameValidationError::ReservedName);
    }
    let candidate = parent.join(name);
    if !path_is_within_root(root, root_canonical, &candidate) {
        return Err(FileNameValidationError::OutsideRoot);
    }
    if let Some(self_path) = existing_self {
        // Exact same name is a no-op rename (handled by caller without error).
        if candidate == self_path {
            return Ok(name.to_owned());
        }
        // On case-insensitive filesystems, allow case-only rename of the same entry.
        let is_case_only_rename = self_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|old_name| old_name.eq_ignore_ascii_case(name));
        if !is_case_only_rename && candidate.exists() {
            return Err(FileNameValidationError::AlreadyExists);
        }
    } else if candidate.exists() {
        return Err(FileNameValidationError::AlreadyExists);
    }
    Ok(name.to_owned())
}

pub(crate) fn create_named_file(parent: &Path, name: &str) -> std::io::Result<PathBuf> {
    let target = parent.join(name);
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)?;
    Ok(target)
}

pub(crate) fn create_named_subfolder(parent: &Path, name: &str) -> std::io::Result<PathBuf> {
    let target = parent.join(name);
    std::fs::create_dir(&target)?;
    Ok(target)
}

pub(crate) fn rename_entry(old_path: &Path, new_path: &Path) -> std::io::Result<()> {
    if old_path == new_path {
        return Ok(());
    }
    let is_case_only = old_path.parent() == new_path.parent()
        && old_path
            .file_name()
            .and_then(|n| n.to_str())
            .zip(new_path.file_name().and_then(|n| n.to_str()))
            .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
    if !is_case_only && new_path.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "target path already exists",
        ));
    }
    std::fs::rename(old_path, new_path)
}

const MAX_DUPLICATE_ENTRIES: usize = 10_000;
const MAX_DUPLICATE_DEPTH: usize = 64;
const MAX_DUPLICATE_BYTES: u64 = 256 * 1024 * 1024;

pub(crate) fn next_duplicate_path(source: &Path) -> std::io::Result<PathBuf> {
    let parent = source.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "path has no parent")
    })?;
    let name = source.file_name().and_then(|n| n.to_str()).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid file name")
    })?;
    let is_dir = source.is_dir();
    let stem_len = filename_stem_byte_len(name, is_dir);
    let (stem, ext) = name.split_at(stem_len);

    for idx in 1..=9999u32 {
        let candidate_name = if idx == 1 {
            format!("{stem}-copy{ext}")
        } else {
            format!("{stem}-copy-{idx}{ext}")
        };
        let candidate = parent.join(candidate_name);
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "too many duplicate entries in folder",
    ))
}

struct CopyBudget {
    entries: usize,
    bytes: u64,
}

fn copy_dir_bounded(
    src: &Path,
    dst: &Path,
    depth: usize,
    budget: &mut CopyBudget,
) -> std::io::Result<()> {
    if depth > MAX_DUPLICATE_DEPTH {
        return Err(std::io::Error::other(
            "directory nesting exceeds safe copy limit",
        ));
    }
    budget.entries += 1;
    if budget.entries > MAX_DUPLICATE_ENTRIES {
        return Err(std::io::Error::other(
            "directory contains too many entries to duplicate safely",
        ));
    }
    std::fs::create_dir(dst)?;
    for item in std::fs::read_dir(src)? {
        let entry = item?;
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            // Skip symlinks during recursive copy to prevent symlink loops or root escape.
            continue;
        }
        let child_src = entry.path();
        let child_dst = dst.join(entry.file_name());
        if ft.is_dir() {
            copy_dir_bounded(&child_src, &child_dst, depth + 1, budget)?;
        } else if ft.is_file() {
            budget.entries += 1;
            if budget.entries > MAX_DUPLICATE_ENTRIES {
                return Err(std::io::Error::other(
                    "directory contains too many entries to duplicate safely",
                ));
            }
            let len = entry.metadata()?.len();
            budget.bytes = budget.bytes.saturating_add(len);
            if budget.bytes > MAX_DUPLICATE_BYTES {
                return Err(std::io::Error::other(
                    "directory size exceeds safe duplicate limit (256 MiB)",
                ));
            }
            std::fs::copy(&child_src, &child_dst)?;
        }
    }
    Ok(())
}

pub(crate) fn duplicate_entry(source: &Path) -> std::io::Result<PathBuf> {
    let meta = std::fs::symlink_metadata(source)?;
    if meta.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "cannot duplicate symlink entries",
        ));
    }
    let dst = next_duplicate_path(source)?;
    if meta.is_dir() {
        let mut budget = CopyBudget {
            entries: 0,
            bytes: 0,
        };
        if let Err(err) = copy_dir_bounded(source, &dst, 0, &mut budget) {
            let _ = std::fs::remove_dir_all(&dst);
            return Err(err);
        }
    } else {
        if meta.len() > MAX_DUPLICATE_BYTES {
            return Err(std::io::Error::other(
                "file size exceeds safe duplicate limit (256 MiB)",
            ));
        }
        std::fs::copy(source, &dst)?;
    }
    Ok(dst)
}

#[derive(Debug)]
pub(crate) enum TrashError {
    Unavailable(String),
    Failed(std::io::Error),
}

pub(crate) fn delete_entry_permanently(path: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || meta.is_file() {
        std::fs::remove_file(path)
    } else if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

#[cfg(unix)]
fn canonicalize_parent_preserving_leaf(path: &Path) -> PathBuf {
    let Some(file_name) = path.file_name() else {
        return path.to_path_buf();
    };
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    match std::fs::canonicalize(parent) {
        Ok(canon_parent) => canon_parent.join(file_name),
        Err(_) => path.to_path_buf(),
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn trash_entry(path: &Path) -> Result<(), TrashError> {
    let meta = std::fs::symlink_metadata(path).map_err(TrashError::Failed)?;
    let target = canonicalize_parent_preserving_leaf(path);
    if meta.file_type().is_symlink() {
        // Unlink symlinks directly instead of passing them to Finder/trash so
        // symlink targets are never dereferenced and broken symlinks succeed.
        return std::fs::remove_file(&target).map_err(TrashError::Failed);
    }
    // Prefer macOS built-in `trash` utility (macOS 14+) or AppleScript Finder move to trash.
    if let Ok(status) = std::process::Command::new("/usr/bin/trash")
        .arg(&target)
        .status()
        && status.success()
    {
        return Ok(());
    }
    let script = "on run argv\n  set p to POSIX file (item 1 of argv)\n  tell application \"Finder\" to delete p\nend run";
    match std::process::Command::new("osascript")
        .arg("-e")
        .arg(script)
        .arg(&target)
        .output()
    {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            Err(TrashError::Unavailable(if stderr.is_empty() {
                "macOS Trash is unavailable".to_owned()
            } else {
                stderr
            }))
        }
        Err(e) => Err(TrashError::Unavailable(e.to_string())),
    }
}

#[cfg(target_os = "windows")]
fn prepare_windows_trash_path(path: &Path) -> std::io::Result<PathBuf> {
    // Use `std::path::absolute` instead of `std::fs::canonicalize` so symlinks
    // are not dereferenced and `\\?\` verbatim prefixes do not break Shell parsing.
    std::path::absolute(path)
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub(crate) fn trash_entry(path: &Path) -> Result<(), TrashError> {
    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOFX_RECYCLEONDELETE,
        FileOperation, IFileOperation, IShellItem, SHCreateItemFromParsingName,
    };
    use windows::core::{Error as WinError, HSTRING};

    struct ComApartmentGuard {
        should_uninitialize: bool,
    }

    impl ComApartmentGuard {
        fn init_sta() -> Result<Self, TrashError> {
            // SAFETY: `CoInitializeEx` is safe to call with `None` for the reserved parameter.
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            if hr == S_OK || hr == S_FALSE {
                Ok(Self {
                    should_uninitialize: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                // Calling thread already initialized COM in another concurrency model
                // (e.g. synchronous fallback on a UI thread); do not call `CoUninitialize`.
                Ok(Self {
                    should_uninitialize: false,
                })
            } else {
                Err(TrashError::Unavailable(format!(
                    "Windows COM initialization failed: {}",
                    WinError::from(hr)
                )))
            }
        }
    }

    impl Drop for ComApartmentGuard {
        fn drop(&mut self) {
            if self.should_uninitialize {
                // SAFETY: Matches a preceding `CoInitializeEx` call that returned `S_OK` or `S_FALSE`.
                unsafe { CoUninitialize() };
            }
        }
    }

    if let Err(e) = std::fs::symlink_metadata(path) {
        return Err(TrashError::Failed(e));
    }

    let abs_path = prepare_windows_trash_path(path).map_err(TrashError::Failed)?;
    let _com = ComApartmentGuard::init_sta()?;

    // Keep all COM interfaces in an inner scope so they are released before
    // `ComApartmentGuard` calls `CoUninitialize`.
    let aborted = {
        let wide_path = HSTRING::from(abs_path.as_path());
        // SAFETY: COM is initialized on this thread and all arguments remain valid for each call.
        unsafe {
            let file_op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)
                .map_err(|e| {
                    TrashError::Unavailable(format!("Windows IFileOperation creation failed: {e}"))
                })?;
            file_op
                .SetOperationFlags(
                    FOF_ALLOWUNDO
                        | FOF_NOCONFIRMATION
                        | FOF_SILENT
                        | FOF_NOERRORUI
                        | FOFX_RECYCLEONDELETE,
                )
                .map_err(|e| {
                    TrashError::Unavailable(format!(
                        "Windows IFileOperation flag configuration failed: {e}"
                    ))
                })?;
            let item: IShellItem = SHCreateItemFromParsingName(&wide_path, None).map_err(|e| {
                TrashError::Unavailable(format!("Windows Shell item lookup failed: {e}"))
            })?;
            file_op.DeleteItem(&item, None).map_err(|e| {
                TrashError::Unavailable(format!("Windows Recycle Bin delete queue failed: {e}"))
            })?;
            file_op.PerformOperations().map_err(|e| {
                TrashError::Unavailable(format!("Windows Recycle Bin operation failed: {e}"))
            })?;
            file_op
                .GetAnyOperationsAborted()
                .map_err(|e| {
                    TrashError::Unavailable(format!("Windows Recycle Bin status check failed: {e}"))
                })?
                .as_bool()
        }
    };

    if aborted {
        Err(TrashError::Unavailable(
            "Recycle Bin operation was aborted".to_owned(),
        ))
    } else {
        Ok(())
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn percent_encode_trash_path(path: &Path) -> String {
    let bytes = path.as_os_str().as_encoded_bytes();
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        let safe = b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn trash_entry(path: &Path) -> Result<(), TrashError> {
    let trash_root = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".local").join("share"))
        })
        .map(|base| base.join("Trash"))
        .ok_or_else(|| TrashError::Unavailable("HOME/XDG_DATA_HOME is not set".to_owned()))?;
    trash_entry_in_dir(path, &trash_root)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn trash_entry_in_dir(path: &Path, trash_root: &Path) -> Result<(), TrashError> {
    if !path.exists() && std::fs::symlink_metadata(path).is_err() {
        return Err(TrashError::Failed(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "file or folder does not exist",
        )));
    }
    let files_dir = trash_root.join("files");
    let info_dir = trash_root.join("info");
    if let Err(e) =
        std::fs::create_dir_all(&files_dir).and_then(|()| std::fs::create_dir_all(&info_dir))
    {
        return Err(TrashError::Unavailable(format!(
            "cannot access Trash directory: {e}"
        )));
    }

    let orig_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("item");
    let abs_path = canonicalize_parent_preserving_leaf(path);
    let encoded_path = percent_encode_trash_path(&abs_path);
    let deletion_date = "2026-01-01T00:00:00";

    for idx in 0..=9999u32 {
        let candidate_name = if idx == 0 {
            orig_name.to_owned()
        } else {
            format!("{orig_name}.{idx}")
        };
        let info_path = info_dir.join(format!("{candidate_name}.trashinfo"));
        let dst_path = files_dir.join(&candidate_name);
        if std::fs::symlink_metadata(&dst_path).is_ok() {
            continue;
        }
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&info_path)
        {
            Ok(mut info_file) => {
                use std::io::Write;
                let info_content =
                    format!("[Trash Info]\nPath={encoded_path}\nDeletionDate={deletion_date}\n");
                if let Err(e) = info_file.write_all(info_content.as_bytes()) {
                    let _ = std::fs::remove_file(&info_path);
                    return Err(TrashError::Unavailable(e.to_string()));
                }
                match std::fs::rename(path, &dst_path) {
                    Ok(()) => return Ok(()),
                    Err(e) => {
                        let _ = std::fs::remove_file(&info_path);
                        return Err(TrashError::Unavailable(format!(
                            "could not move item to Trash: {e}"
                        )));
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(TrashError::Unavailable(e.to_string())),
        }
    }
    Err(TrashError::Unavailable(
        "could not allocate unique Trash entry".to_owned(),
    ))
}

#[cfg(target_os = "macos")]
pub(crate) fn reveal_in_file_manager(path: &Path) -> Result<(), String> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::NSString;

    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let path_str = target.to_string_lossy();
    let full_ns = NSString::from_str(&path_str);
    let root_ns = NSString::from_str("");
    let workspace = NSWorkspace::sharedWorkspace();
    let ok = workspace.selectFile_inFileViewerRootedAtPath(Some(&full_ns), &root_ns);
    if ok {
        Ok(())
    } else {
        Err(format!("Finder could not reveal {}", target.display()))
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn reveal_in_file_manager(path: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;

    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut display = target.to_string_lossy().into_owned();
    if let Some(stripped) = display.strip_prefix(r"\\?\") {
        display = stripped.to_owned();
    }
    let arg = format!("/select,\"{display}\"");
    std::process::Command::new("explorer.exe")
        .raw_arg(arg)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Failed to launch Explorer: {e}"))
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn reveal_in_file_manager(path: &Path) -> Result<(), String> {
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let uri = format!("file://{}", percent_encode_trash_path(&target));
    // Try FreeDesktop org.freedesktop.FileManager1.ShowItems via dbus-send first.
    if let Ok(status) = std::process::Command::new("dbus-send")
        .args([
            "--session",
            "--dest=org.freedesktop.FileManager1",
            "--type=method_call",
            "/org/freedesktop/FileManager1",
            "org.freedesktop.FileManager1.ShowItems",
            &format!("array:string:{uri}"),
            "string:",
        ])
        .status()
        && status.success()
    {
        return Ok(());
    }
    let open_dir = if target.is_dir() {
        target.as_path()
    } else {
        target.parent().unwrap_or(target.as_path())
    };
    std::process::Command::new("xdg-open")
        .arg(open_dir)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Failed to open file manager: {e}"))
}

pub(crate) enum FileTreeOpRequest {
    Duplicate {
        source: PathBuf,
    },
    Trash {
        root: PathBuf,
        root_canonical: Option<PathBuf>,
        path: PathBuf,
        is_dir: bool,
        canonical: Option<PathBuf>,
        trigger_key: String,
    },
    PermanentDelete {
        root: PathBuf,
        root_canonical: Option<PathBuf>,
        path: PathBuf,
        canonical: Option<PathBuf>,
    },
    Reveal {
        path: PathBuf,
    },
}

pub(crate) struct FileTreeOpJob {
    pub(crate) window_key: String,
    pub(crate) request: FileTreeOpRequest,
    pub(crate) wake_handle: Option<rune::AppHandle<State>>,
}

pub(crate) enum FileTreeOpOutcome {
    Duplicated {
        source: PathBuf,
        created: PathBuf,
    },
    Deleted {
        path: PathBuf,
        canonical: Option<PathBuf>,
    },
    TrashUnavailable {
        path: PathBuf,
        is_dir: bool,
        reason: String,
        trigger_key: String,
    },
    Revealed,
    Failed {
        op: FileTreeOpKind,
        path: PathBuf,
        kind: std::io::ErrorKind,
        detail: String,
    },
}

pub(crate) struct FileTreeOpResult {
    pub(crate) window_key: String,
    pub(crate) outcome: FileTreeOpOutcome,
}

pub(crate) struct FileTreeOpPolicy;

impl WorkerPolicy for FileTreeOpPolicy {
    type Queue = VecDeque<FileTreeOpJob>;
    type Job = FileTreeOpJob;
    type EnqueueOutput = ();
    type Result = FileTreeOpResult;
    type Wake = Option<rune::AppHandle<State>>;

    const THREAD_NAME: &'static str = "mdx-file-tree-op";
    const CLEAR_PENDING_ON_DROP: bool = true;
    const WAKE_ON_FALLBACK: bool = true;

    fn enqueue(queue: &mut Self::Queue, job: Self::Job) {
        queue.push_back(job);
    }

    fn execute(job: Self::Job) -> Option<(Self::Result, Self::Wake)> {
        Some(execute_file_tree_op_job(job))
    }

    fn wake(wake: Self::Wake) {
        if let Some(handle) = wake {
            handle.update_if(|s, _| s.apply_completed_file_tree_ops());
        }
    }
}

pub(crate) type FileTreeOpWorker = SingleThreadWorker<FileTreeOpPolicy>;

fn execute_file_tree_op_job(
    job: FileTreeOpJob,
) -> (FileTreeOpResult, Option<rune::AppHandle<State>>) {
    let outcome = match job.request {
        FileTreeOpRequest::Duplicate { source } => match duplicate_entry(&source) {
            Ok(created) => FileTreeOpOutcome::Duplicated { source, created },
            Err(e) => FileTreeOpOutcome::Failed {
                op: FileTreeOpKind::Duplicate,
                path: source,
                kind: e.kind(),
                detail: e.to_string(),
            },
        },
        FileTreeOpRequest::Trash {
            root,
            root_canonical,
            path,
            is_dir,
            canonical,
            trigger_key,
        } => {
            if !path_is_deletable_within_root(&root, root_canonical.as_deref(), &path) {
                FileTreeOpOutcome::Failed {
                    op: FileTreeOpKind::Trash,
                    path,
                    kind: std::io::ErrorKind::PermissionDenied,
                    detail: "cannot delete cyclic or out-of-root entry".to_owned(),
                }
            } else {
                match trash_entry(&path) {
                    Ok(()) => FileTreeOpOutcome::Deleted { path, canonical },
                    Err(TrashError::Unavailable(reason)) => FileTreeOpOutcome::TrashUnavailable {
                        path,
                        is_dir,
                        reason,
                        trigger_key,
                    },
                    Err(TrashError::Failed(e)) => FileTreeOpOutcome::Failed {
                        op: FileTreeOpKind::Trash,
                        path,
                        kind: e.kind(),
                        detail: e.to_string(),
                    },
                }
            }
        }
        FileTreeOpRequest::PermanentDelete {
            root,
            root_canonical,
            path,
            canonical,
        } => {
            if !path_is_deletable_within_root(&root, root_canonical.as_deref(), &path) {
                FileTreeOpOutcome::Failed {
                    op: FileTreeOpKind::PermanentDelete,
                    path,
                    kind: std::io::ErrorKind::PermissionDenied,
                    detail: "cannot delete cyclic or out-of-root entry".to_owned(),
                }
            } else {
                match delete_entry_permanently(&path) {
                    Ok(()) => FileTreeOpOutcome::Deleted { path, canonical },
                    Err(e) => FileTreeOpOutcome::Failed {
                        op: FileTreeOpKind::PermanentDelete,
                        path,
                        kind: e.kind(),
                        detail: e.to_string(),
                    },
                }
            }
        }
        FileTreeOpRequest::Reveal { path } => match reveal_in_file_manager(&path) {
            Ok(()) => FileTreeOpOutcome::Revealed,
            Err(detail) => FileTreeOpOutcome::Failed {
                op: FileTreeOpKind::Reveal,
                path,
                kind: std::io::ErrorKind::Other,
                detail,
            },
        },
    };
    (
        FileTreeOpResult {
            window_key: job.window_key,
            outcome,
        },
        job.wake_handle,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lazy_tree_flattening_sorts_dirs_before_files_and_filters_markdown_and_hidden() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir(root.join("zebra-dir")).unwrap();
        std::fs::create_dir(root.join("alpha-dir")).unwrap();
        std::fs::create_dir(root.join(".hidden-dir")).unwrap();
        std::fs::write(root.join("b.md"), "# B\n").unwrap();
        std::fs::write(root.join("A.markdown"), "# A\n").unwrap();
        std::fs::write(root.join("c.mdx"), "# C\n").unwrap();
        std::fs::write(root.join("notes.txt"), "plain").unwrap();
        std::fs::write(root.join(".secret.md"), "hidden").unwrap();
        std::fs::write(root.join("alpha-dir/nested.md"), "# Nested\n").unwrap();

        let mut tree = FolderTreeState::default();
        tree.set_root(root.to_path_buf(), true);
        let root_entries = scan_directory(root, &tree.ancestor_canonicals_for(root)).unwrap();
        assert!(tree.apply_scan_result(
            root.to_path_buf(),
            std::fs::canonicalize(root).ok(),
            tree.scan_gen,
            Ok(root_entries)
        ));

        // Default filter: directories first (sorted), then Markdown files (sorted); hidden and .txt excluded.
        let names: Vec<&str> = tree.flat_rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["alpha-dir", "zebra-dir", "A.markdown", "b.md", "c.mdx"]
        );
        assert!(matches!(
            tree.flat_rows[0].kind,
            FlatRowKind::Dir {
                expanded: false,
                ..
            }
        ));

        // Lazy expand alpha-dir: requests scan once, then shows nested.md at depth 1.
        let alpha_path = root.join("alpha-dir");
        assert!(tree.toggle_expand(&alpha_path));
        let alpha_entries =
            scan_directory(&alpha_path, &tree.ancestor_canonicals_for(&alpha_path)).unwrap();
        assert!(tree.apply_scan_result(
            alpha_path.clone(),
            std::fs::canonicalize(&alpha_path).ok(),
            tree.scan_gen,
            Ok(alpha_entries)
        ));

        let names_expanded: Vec<(&str, usize)> = tree
            .flat_rows
            .iter()
            .map(|r| (r.name.as_str(), r.depth))
            .collect();
        assert_eq!(
            names_expanded,
            vec![
                ("alpha-dir", 0),
                ("nested.md", 1),
                ("zebra-dir", 0),
                ("A.markdown", 0),
                ("b.md", 0),
                ("c.mdx", 0),
            ]
        );

        // Collapsing and re-expanding uses cached entries without requesting a new scan.
        assert!(!tree.toggle_expand(&alpha_path));
        assert!(!tree.toggle_expand(&alpha_path));
        assert_eq!(tree.flat_rows[1].name, "nested.md");

        // Toggling show_all_files reveals hidden dirs/files and non-Markdown files immediately.
        tree.toggle_show_all_files();
        let all_names: Vec<&str> = tree.flat_rows.iter().map(|r| r.name.as_str()).collect();
        assert!(all_names.contains(&".hidden-dir"));
        assert!(all_names.contains(&".secret.md"));
        assert!(all_names.contains(&"notes.txt"));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_loop_protection_prevents_recursive_cycles() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let sub = root.join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("doc.md"), "# Doc\n").unwrap();
        symlink(root, root.join("self-loop")).unwrap();
        symlink(root, sub.join("parent-loop")).unwrap();

        let mut tree = FolderTreeState::default();
        tree.set_root(root.to_path_buf(), true);
        let root_entries = scan_directory(root, &tree.ancestor_canonicals_for(root)).unwrap();
        tree.apply_scan_result(
            root.to_path_buf(),
            std::fs::canonicalize(root).ok(),
            tree.scan_gen,
            Ok(root_entries),
        );

        let self_loop = tree
            .flat_rows
            .iter()
            .find(|r| r.name == "self-loop")
            .expect("self-loop row present");
        assert!(matches!(
            self_loop.kind,
            FlatRowKind::Dir {
                symlink_cycle: true,
                expanded: false,
                ..
            }
        ));

        // Expanding `sub` scans `parent-loop` and flags it as a symlink cycle too.
        assert!(tree.toggle_expand(&sub));
        let sub_entries = scan_directory(&sub, &tree.ancestor_canonicals_for(&sub)).unwrap();
        tree.apply_scan_result(
            sub.clone(),
            std::fs::canonicalize(&sub).ok(),
            tree.scan_gen,
            Ok(sub_entries),
        );

        let parent_loop = tree
            .flat_rows
            .iter()
            .find(|r| r.name == "parent-loop")
            .expect("parent-loop row present");
        assert!(matches!(
            parent_loop.kind,
            FlatRowKind::Dir {
                symlink_cycle: true,
                expanded: false,
                ..
            }
        ));

        // Even if someone forces the cyclic path into `expanded`, flattening never loops infinitely.
        tree.expanded.insert(sub.join("parent-loop"));
        tree.rebuild_flat_rows();
        assert!(tree.flat_rows.len() < 10);
    }

    #[test]
    fn create_new_markdown_file_picks_unique_names_without_overwriting() {
        let tmp = tempfile::tempdir().unwrap();
        let p1 = create_new_markdown_file(tmp.path()).unwrap();
        let p2 = create_new_markdown_file(tmp.path()).unwrap();
        let p3 = create_new_markdown_file(tmp.path()).unwrap();
        assert_eq!(p1.file_name().unwrap(), "untitled.md");
        assert_eq!(p2.file_name().unwrap(), "untitled-2.md");
        assert_eq!(p3.file_name().unwrap(), "untitled-3.md");
        assert!(p1.exists() && p2.exists() && p3.exists());
    }

    #[test]
    fn folder_scan_worker_runs_off_ui_thread() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("readme.md"), "# Hello\n").unwrap();

        let main_thread = std::thread::current().id();
        let mut worker = FolderScanWorker::new();
        worker.enqueue(FolderScanJob {
            window_key: "main".to_owned(),
            dir: tmp.path().to_path_buf(),
            ancestor_canonicals: Vec::new(),
            scan_gen: 1,
            wake_handle: None,
        });
        worker.flush();

        assert_ne!(worker.last_worker_thread_id(), Some(main_thread));
        let results = worker.drain_completed();
        assert_eq!(results.len(), 1);
        let entries = results[0].outcome.as_ref().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "readme.md");
    }

    #[test]
    fn scan_directory_derives_regular_subdir_canonical_paths_without_extra_canonicalize_calls() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for name in ["alpha", "beta", "gamma", "delta"] {
            std::fs::create_dir(root.join(name)).unwrap();
        }
        std::fs::write(root.join("readme.md"), "# Readme\n").unwrap();

        let root_canon = std::fs::canonicalize(root).unwrap();
        let mut canonicalize_calls = 0usize;
        let entries = scan_directory_with(root, Some(&root_canon), &[], |p| {
            canonicalize_calls += 1;
            std::fs::canonicalize(p)
        })
        .unwrap();

        assert_eq!(
            canonicalize_calls, 0,
            "regular subdirectories must derive canonical_path from parent without calling canonicalize"
        );
        for name in ["alpha", "beta", "gamma", "delta"] {
            let entry = entries
                .iter()
                .find(|e| e.name == name)
                .expect("regular subdir present");
            assert!(entry.is_dir);
            assert!(!entry.is_symlink_cycle);
            assert_eq!(
                entry.canonical_path,
                Some(std::fs::canonicalize(root.join(name)).unwrap())
            );
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;

            let nested_parent = root.join("alpha");
            let nested_child = nested_parent.join("child");
            std::fs::create_dir(&nested_child).unwrap();
            symlink(&nested_parent, nested_child.join("cycle-to-alpha")).unwrap();
            symlink(root.join("beta"), root.join("link-to-beta")).unwrap();

            // Root scan should only call canonicalize for the single symlink entry, not regular subdirs.
            let mut root_calls = 0usize;
            let root_entries = scan_directory_with(root, Some(&root_canon), &[], |p| {
                root_calls += 1;
                std::fs::canonicalize(p)
            })
            .unwrap();
            assert_eq!(root_calls, 1);

            let mut tree = FolderTreeState::default();
            tree.set_root(root.to_path_buf(), true);
            assert!(tree.apply_scan_result(
                root.to_path_buf(),
                Some(root_canon.clone()),
                tree.scan_gen,
                Ok(root_entries),
            ));

            assert!(tree.toggle_expand(&nested_parent));
            let alpha_entries = scan_directory(
                &nested_parent,
                &tree.ancestor_canonicals_for(&nested_parent),
            )
            .unwrap();
            assert!(tree.apply_scan_result(
                nested_parent.clone(),
                None,
                tree.scan_gen,
                Ok(alpha_entries),
            ));

            assert!(tree.toggle_expand(&nested_child));
            let child_ancestors = tree.ancestor_canonicals_for(&nested_child);
            assert!(
                child_ancestors.contains(&std::fs::canonicalize(&nested_parent).unwrap()),
                "derived canonical_path on regular ancestor subdir must be included in ancestor_canonicals_for"
            );
            let child_entries = scan_directory(&nested_child, &child_ancestors).unwrap();
            let cycle_entry = child_entries
                .iter()
                .find(|e| e.name == "cycle-to-alpha")
                .expect("cycle symlink present");
            assert!(cycle_entry.is_dir);
            assert!(
                cycle_entry.is_symlink_cycle,
                "symlink pointing to regular ancestor subdirectory must be flagged as a cycle"
            );
        }
    }

    #[test]
    fn validate_entry_name_rejects_invalid_names_collisions_and_root_escape() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let root_canon = std::fs::canonicalize(root).ok();
        let existing = root.join("existing.md");
        std::fs::write(&existing, "# Existing\n").unwrap();

        assert_eq!(
            validate_entry_name(root, root_canon.as_deref(), root, "   ", None),
            Err(FileNameValidationError::Empty)
        );
        assert_eq!(
            validate_entry_name(root, root_canon.as_deref(), root, ".", None),
            Err(FileNameValidationError::DotSegment)
        );
        assert_eq!(
            validate_entry_name(root, root_canon.as_deref(), root, "..", None),
            Err(FileNameValidationError::DotSegment)
        );
        assert_eq!(
            validate_entry_name(root, root_canon.as_deref(), root, "a/b.md", None),
            Err(FileNameValidationError::PathSeparator)
        );
        assert_eq!(
            validate_entry_name(root, root_canon.as_deref(), root, r"a\b.md", None),
            Err(FileNameValidationError::PathSeparator)
        );
        assert_eq!(
            validate_entry_name(root, root_canon.as_deref(), root, "bad:name.md", None),
            Err(FileNameValidationError::IllegalChar)
        );
        assert_eq!(
            validate_entry_name(root, root_canon.as_deref(), root, "CON.md", None),
            Err(FileNameValidationError::ReservedName)
        );
        assert_eq!(
            validate_entry_name(root, root_canon.as_deref(), root, "trailing.", None),
            Err(FileNameValidationError::TrailingDotOrSpace)
        );
        assert_eq!(
            validate_entry_name(root, root_canon.as_deref(), root, "existing.md", None),
            Err(FileNameValidationError::AlreadyExists)
        );
        // No-op rename to same path is allowed.
        assert_eq!(
            validate_entry_name(
                root,
                root_canon.as_deref(),
                root,
                "existing.md",
                Some(&existing)
            ),
            Ok("existing.md".to_owned())
        );
        // Outside root is rejected.
        let other = tempfile::tempdir().unwrap();
        assert_eq!(
            validate_entry_name(root, root_canon.as_deref(), other.path(), "ok.md", None),
            Err(FileNameValidationError::OutsideRoot)
        );
        // Valid new name passes.
        assert_eq!(
            validate_entry_name(root, root_canon.as_deref(), root, "notes.md", None),
            Ok("notes.md".to_owned())
        );
    }

    #[test]
    fn filename_stem_byte_len_handles_extensions_dotfiles_and_dirs() {
        assert_eq!(filename_stem_byte_len("notes.md", false), 5);
        assert_eq!(filename_stem_byte_len("archive.tar.gz", false), 11);
        assert_eq!(filename_stem_byte_len(".gitignore", false), 10);
        assert_eq!(filename_stem_byte_len("README", false), 6);
        assert_eq!(filename_stem_byte_len("v1.0", true), 4);
    }

    #[test]
    fn crud_helpers_create_rename_duplicate_and_delete_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        let sub = create_named_subfolder(root, "guides").unwrap();
        assert!(sub.is_dir());

        let file = create_named_file(&sub, "intro.md").unwrap();
        std::fs::write(&file, "# Intro\n").unwrap();

        let dup1 = duplicate_entry(&file).unwrap();
        let dup2 = duplicate_entry(&file).unwrap();
        assert_eq!(dup1.file_name().unwrap(), "intro-copy.md");
        assert_eq!(dup2.file_name().unwrap(), "intro-copy-2.md");
        assert_eq!(std::fs::read_to_string(&dup1).unwrap(), "# Intro\n");

        let dir_dup = duplicate_entry(&sub).unwrap();
        assert_eq!(dir_dup.file_name().unwrap(), "guides-copy");
        assert!(dir_dup.join("intro.md").is_file());

        let renamed = root.join("docs");
        rename_entry(&sub, &renamed).unwrap();
        assert!(!sub.exists());
        assert!(renamed.join("intro.md").is_file());

        delete_entry_permanently(&dir_dup).unwrap();
        assert!(!dir_dup.exists());
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn freedesktop_trash_moves_file_and_writes_trashinfo() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("workspace");
        let trash_dir = tmp.path().join("Trash");
        std::fs::create_dir_all(&root).unwrap();
        let note = root.join("remove me.md");
        std::fs::write(&note, "# Bye\n").unwrap();

        trash_entry_in_dir(&note, &trash_dir).unwrap();
        assert!(!note.exists());
        assert!(trash_dir.join("files").join("remove me.md").is_file());
        let info =
            std::fs::read_to_string(trash_dir.join("info").join("remove me.md.trashinfo")).unwrap();
        assert!(info.contains("[Trash Info]"));
        assert!(info.contains("remove%20me.md"));
    }

    #[cfg(unix)]
    #[test]
    fn path_is_within_root_fails_closed_for_external_symlinks_and_missing_canonical_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("workspace");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let secret = outside.join("secret.md");
        std::fs::write(&secret, "# Secret\n").unwrap();
        let escape_link = root.join("escape.md");
        std::os::unix::fs::symlink(&secret, &escape_link).unwrap();

        let inside = root.join("inside.md");
        std::fs::write(&inside, "# Inside\n").unwrap();
        let internal_link = root.join("internal.md");
        std::os::unix::fs::symlink(&inside, &internal_link).unwrap();

        let broken_link = root.join("broken.md");
        std::os::unix::fs::symlink(outside.join("does-not-exist.md"), &broken_link).unwrap();

        // External symlink is rejected even when root_canonical is None.
        assert!(!path_is_within_root(&root, None, &escape_link));
        assert!(!path_is_deletable_within_root(&root, None, &escape_link));

        // Internal symlink is accepted.
        assert!(path_is_within_root(&root, None, &internal_link));
        assert!(path_is_deletable_within_root(&root, None, &internal_link));

        // Broken symlink fails closed for path_is_within_root, but may be deleted
        // from the workspace because its parent is verified within root.
        assert!(!path_is_within_root(&root, None, &broken_link));
        assert!(path_is_deletable_within_root(&root, None, &broken_link));

        // Non-existent root or missing parent fails closed instead of returning true.
        let missing_root = tmp.path().join("does-not-exist");
        assert!(!path_is_within_root(
            &missing_root,
            None,
            &missing_root.join("note.md")
        ));
        assert!(!path_is_within_root(
            &root,
            None,
            &root.join("missing-dir").join("note.md")
        ));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn freedesktop_trash_preserves_symlink_path_in_trashinfo_and_keeps_target_intact() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("workspace");
        let outside = tmp.path().join("outside");
        let trash_dir = tmp.path().join("Trash");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let target = outside.join("target.md");
        std::fs::write(&target, "# Keep me\n").unwrap();
        let link = root.join("alias.md");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        trash_entry_in_dir(&link, &trash_dir).unwrap();
        assert!(std::fs::symlink_metadata(&link).is_err());
        assert!(target.is_file(), "symlink target must remain intact");
        assert!(
            std::fs::symlink_metadata(trash_dir.join("files").join("alias.md"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let info =
            std::fs::read_to_string(trash_dir.join("info").join("alias.md.trashinfo")).unwrap();
        let expected_path = std::fs::canonicalize(&root).unwrap().join("alias.md");
        let expected_line = format!("Path={}", percent_encode_trash_path(&expected_path));
        assert!(
            info.lines().any(|line| line == expected_line),
            "expected {expected_line:?} in trashinfo, got:\n{info}"
        );
        assert!(
            !info.contains("target.md"),
            "trashinfo must not record symlink target path:\n{info}"
        );

        // Broken symlink can also be trashed cleanly.
        let broken = root.join("broken.md");
        std::os::unix::fs::symlink(outside.join("missing.md"), &broken).unwrap();
        trash_entry_in_dir(&broken, &trash_dir).unwrap();
        assert!(std::fs::symlink_metadata(&broken).is_err());
        assert!(
            std::fs::symlink_metadata(trash_dir.join("files").join("broken.md"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_trash_entry_removes_symlink_without_touching_target() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("workspace");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let target = outside.join("target.md");
        std::fs::write(&target, "# Keep me\n").unwrap();
        let link = root.join("alias.md");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        trash_entry(&link).unwrap();
        assert!(std::fs::symlink_metadata(&link).is_err());
        assert!(target.is_file(), "symlink target must remain intact");

        let broken = root.join("broken.md");
        std::os::unix::fs::symlink(outside.join("missing.md"), &broken).unwrap();
        trash_entry(&broken).unwrap();
        assert!(std::fs::symlink_metadata(&broken).is_err());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_trash_entry_missing_path_returns_failed_and_prepares_non_canonical_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("does-not-exist.md");
        let err = trash_entry(&missing).expect_err("missing path must fail");
        match err {
            TrashError::Failed(io_err) => {
                assert_eq!(io_err.kind(), std::io::ErrorKind::NotFound);
            }
            TrashError::Unavailable(reason) => {
                panic!("expected TrashError::Failed for missing path, got Unavailable({reason})");
            }
        }

        // Relative paths become absolute without verbatim `\\?\` prefix.
        let rel_prepared = prepare_windows_trash_path(Path::new("nested/./doc.md")).unwrap();
        assert!(rel_prepared.is_absolute());
        assert!(
            !rel_prepared.to_string_lossy().starts_with(r"\\?\"),
            "prepared path must not have verbatim prefix: {}",
            rel_prepared.display()
        );
        assert!(rel_prepared.ends_with(Path::new("nested").join("doc.md")));

        // Symlinks must not be dereferenced to their target path when prepared.
        let root = tmp.path().join("workspace");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let target = outside.join("target.md");
        std::fs::write(&target, "# Keep me\n").unwrap();
        let link = root.join("alias.md");
        if std::os::windows::fs::symlink_file(&target, &link).is_ok() {
            let prepared_link = prepare_windows_trash_path(&link).unwrap();
            assert!(prepared_link.is_absolute());
            assert_eq!(
                prepared_link.file_name(),
                Some(std::ffi::OsStr::new("alias.md")),
                "symlink must not be canonicalized to target: {}",
                prepared_link.display()
            );
            assert!(
                !prepared_link.to_string_lossy().starts_with(r"\\?\"),
                "prepared symlink path must not have verbatim prefix: {}",
                prepared_link.display()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn file_tree_op_worker_rejects_out_of_root_symlink_delete() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("workspace");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let root_canon = std::fs::canonicalize(&root).ok();

        let target = outside.join("secret.md");
        std::fs::write(&target, "# Secret\n").unwrap();
        let link = root.join("escape.md");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let mut worker = FileTreeOpWorker::new();
        worker.enqueue(FileTreeOpJob {
            window_key: "main".to_owned(),
            request: FileTreeOpRequest::Trash {
                root: root.clone(),
                root_canonical: root_canon.clone(),
                path: link.clone(),
                is_dir: false,
                canonical: None,
                trigger_key: "tree-file-escape".to_owned(),
            },
            wake_handle: None,
        });
        worker.enqueue(FileTreeOpJob {
            window_key: "main".to_owned(),
            request: FileTreeOpRequest::PermanentDelete {
                root: root.clone(),
                root_canonical: root_canon,
                path: link.clone(),
                canonical: None,
            },
            wake_handle: None,
        });
        worker.flush();

        let results = worker.drain_completed();
        assert_eq!(results.len(), 2);
        for res in results {
            assert!(matches!(
                res.outcome,
                FileTreeOpOutcome::Failed {
                    kind: std::io::ErrorKind::PermissionDenied,
                    ..
                }
            ));
        }
        assert!(std::fs::symlink_metadata(&link).is_ok());
        assert!(target.is_file());
    }

    #[test]
    fn file_tree_op_worker_runs_duplicate_off_ui_thread() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("doc.md");
        std::fs::write(&src, "# Doc\n").unwrap();

        let main_thread = std::thread::current().id();
        let mut worker = FileTreeOpWorker::new();
        worker.enqueue(FileTreeOpJob {
            window_key: "main".to_owned(),
            request: FileTreeOpRequest::Duplicate {
                source: src.clone(),
            },
            wake_handle: None,
        });
        worker.flush();

        assert_ne!(worker.last_worker_thread_id(), Some(main_thread));
        let results = worker.drain_completed();
        assert_eq!(results.len(), 1);
        assert!(matches!(
            results[0].outcome,
            FileTreeOpOutcome::Duplicated { .. }
        ));
        assert!(tmp.path().join("doc-copy.md").is_file());
    }

    #[test]
    fn folder_tree_state_updates_expanded_keys_on_rename_and_prunes_on_delete() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let old_dir = root.join("alpha");
        let nested = old_dir.join("child");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("a.md"), "# A\n").unwrap();

        let mut tree = FolderTreeState::default();
        tree.set_root(root.to_path_buf(), true);
        tree.expanded.insert(old_dir.clone());
        tree.expanded.insert(nested.clone());

        let new_dir = root.join("beta");
        std::fs::rename(&old_dir, &new_dir).unwrap();
        tree.update_paths_for_rename(&old_dir, &new_dir);
        assert!(tree.expanded.contains(&new_dir));
        assert!(tree.expanded.contains(&new_dir.join("child")));
        assert!(!tree.expanded.contains(&old_dir));

        tree.prune_deleted_path(&new_dir);
        assert!(!tree.expanded.contains(&new_dir));
        assert!(!tree.expanded.contains(&new_dir.join("child")));
    }

    #[test]
    fn scan_recursive_files_skips_git_hidden_symlinks_and_respects_cap() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();
        std::fs::create_dir_all(root.join("notes/sub")).unwrap();
        std::fs::write(root.join(".git/ignored.md"), "# Git\n").unwrap();
        std::fs::write(root.join(".hidden/secret.md"), "# Secret\n").unwrap();
        std::fs::write(root.join("notes/a.md"), "# A\n").unwrap();
        std::fs::write(root.join("notes/sub/b.mdx"), "# B\n").unwrap();
        std::fs::write(root.join("notes/plain.txt"), "plain").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root, root.join("notes/loop")).unwrap();

        let default_res = scan_recursive_files(root, false, MAX_INDEXED_FILES).unwrap();
        assert!(!default_res.truncated);
        let rels: Vec<&str> = default_res
            .files
            .iter()
            .map(|f| f.relative_path.as_str())
            .collect();
        assert_eq!(rels, vec!["notes/a.md", "notes/sub/b.mdx"]);

        let all_res = scan_recursive_files(root, true, MAX_INDEXED_FILES).unwrap();
        assert!(!all_res.truncated);
        let all_rels: Vec<&str> = all_res
            .files
            .iter()
            .map(|f| f.relative_path.as_str())
            .collect();
        assert!(all_rels.contains(&".hidden/secret.md"));
        assert!(all_rels.contains(&"notes/plain.txt"));
        assert!(
            !all_rels.iter().any(|p| p.starts_with(".git/")),
            ".git must always be skipped"
        );

        let capped = scan_recursive_files(root, false, 1).unwrap();
        assert!(capped.truncated);
        assert_eq!(capped.files.len(), 1);
    }

    #[test]
    fn folder_scan_worker_runs_recursive_index_off_ui_thread() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("docs")).unwrap();
        std::fs::write(tmp.path().join("docs/guide.md"), "# Guide\n").unwrap();

        let main_tid = std::thread::current().id();
        let mut worker = FolderScanWorker::new();
        worker.enqueue_recursive_index(RecursiveIndexJob {
            window_key: "main".to_owned(),
            root: tmp.path().to_path_buf(),
            show_all_files: false,
            max_files: MAX_INDEXED_FILES,
            scan_gen: 1,
            wake_handle: None,
        });
        worker.flush();

        assert_ne!(worker.last_worker_thread_id(), Some(main_tid));
        let results = worker.drain_completed_indices();
        assert_eq!(results.len(), 1);
        let outcome = results[0].outcome.as_ref().unwrap();
        assert_eq!(outcome.files.len(), 1);
        assert_eq!(outcome.files[0].relative_path, "docs/guide.md");
    }

    #[test]
    fn loaded_dir_entries_indexes_filenames_and_dir_canonical_in_o1() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let sub = root.join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(root.join("alpha.md"), "# A\n").unwrap();
        std::fs::write(root.join("beta.md"), "# B\n").unwrap();

        let mut tree = FolderTreeState::default();
        tree.set_root(root.to_path_buf(), true);
        let root_canon = std::fs::canonicalize(root).ok();
        let root_entries = scan_directory(root, &tree.ancestor_canonicals_for(root)).unwrap();
        assert!(tree.apply_scan_result(
            root.to_path_buf(),
            root_canon.clone(),
            tree.scan_gen,
            Ok(root_entries),
        ));

        let loaded = tree.loaded_dir(root).expect("root should be loaded");
        let alpha = loaded
            .find_by_file_name(OsStr::new("alpha.md"))
            .expect("alpha.md should be indexed");
        assert!(!alpha.is_dir);
        let sub_entry = loaded
            .find_by_file_name(OsStr::new("sub"))
            .expect("sub dir should be indexed");
        assert!(sub_entry.is_dir);
        assert!(loaded.find_by_file_name(OsStr::new("missing.md")).is_none());

        assert_eq!(tree.dir_canonical(root), root_canon.as_deref());
        assert_eq!(
            tree.dir_canonical(&sub),
            std::fs::canonicalize(&sub).ok().as_deref()
        );
    }

    #[test]
    fn ancestor_canonicals_for_tracks_nested_and_symlinked_dirs_across_updates_and_resets() {
        let root = PathBuf::from("/workspace");
        let root_canon = PathBuf::from("/real/workspace");
        let a = root.join("a");
        let a_canon = root_canon.join("a");
        let b = a.join("b");
        let b_canon = a_canon.join("b");
        let link = a.join("link");
        let external_canon = PathBuf::from("/real/external");
        let link_child = link.join("child");
        let link_child_canon = external_canon.join("child");
        let self_link = a.join("self-link");

        let make_dir = |name: &str, path: &Path, canon: Option<PathBuf>| DirEntry {
            name: name.to_owned(),
            path: path.to_path_buf(),
            canonical_path: canon,
            is_dir: true,
            is_hidden: false,
            is_markdown: false,
            is_symlink_cycle: false,
        };

        let mut tree = FolderTreeState::default();
        tree.set_root(root.clone(), true);
        assert!(tree.ancestor_canonicals_for(&root).is_empty());

        assert!(tree.insert_scan_result(
            root.clone(),
            Some(root_canon.clone()),
            tree.scan_gen,
            Ok(vec![make_dir("a", &a, Some(a_canon.clone()))]),
        ));
        assert_eq!(
            tree.ancestor_canonicals_for(&root),
            vec![root_canon.clone()]
        );
        assert_eq!(
            tree.ancestor_canonicals_for(&a),
            vec![root_canon.clone(), a_canon.clone()]
        );

        assert!(tree.toggle_expand(&a));
        assert!(tree.insert_scan_result(
            a.clone(),
            Some(a_canon.clone()),
            tree.scan_gen,
            Ok(vec![
                make_dir("b", &b, Some(b_canon.clone())),
                make_dir("link", &link, Some(external_canon.clone())),
                make_dir("self-link", &self_link, Some(root_canon.clone())),
            ]),
        ));
        assert_eq!(
            tree.ancestor_canonicals_for(&b),
            vec![root_canon.clone(), a_canon.clone(), b_canon.clone()]
        );
        // Duplicate canonical path (symlink pointing back to root) is deduplicated.
        assert_eq!(
            tree.ancestor_canonicals_for(&self_link),
            vec![root_canon.clone(), a_canon.clone()]
        );

        assert!(tree.toggle_expand(&link));
        assert!(tree.insert_scan_result(
            link.clone(),
            Some(external_canon.clone()),
            tree.scan_gen,
            Ok(vec![make_dir(
                "child",
                &link_child,
                Some(link_child_canon.clone())
            )]),
        ));
        assert_eq!(
            tree.ancestor_canonicals_for(&link_child),
            vec![
                root_canon.clone(),
                a_canon.clone(),
                external_canon.clone(),
                link_child_canon.clone(),
            ]
        );

        // Rescanning `a` without `b` removes `b` from the canonical-path index.
        assert!(tree.insert_scan_result(
            a.clone(),
            Some(a_canon.clone()),
            tree.scan_gen,
            Ok(vec![make_dir("link", &link, Some(external_canon.clone()))]),
        ));
        assert_eq!(
            tree.ancestor_canonicals_for(&b),
            vec![root_canon.clone(), a_canon.clone()]
        );

        // `set_root` clears the canonical-path index.
        let other_root = PathBuf::from("/other");
        tree.set_root(other_root.clone(), true);
        assert!(tree.canonical_paths.is_empty());
        assert!(tree.ancestor_canonicals_for(&other_root).is_empty());
        assert!(tree.ancestor_canonicals_for(&b).is_empty());

        // `clear` also clears the canonical-path index.
        assert!(tree.insert_scan_result(
            other_root.clone(),
            Some(PathBuf::from("/real/other")),
            tree.scan_gen,
            Ok(Vec::new()),
        ));
        assert!(!tree.canonical_paths.is_empty());
        tree.clear();
        assert!(tree.canonical_paths.is_empty());
        assert!(tree.ancestor_canonicals_for(&other_root).is_empty());
    }

    #[test]
    fn sort_dir_entries_matches_to_lowercase_for_ascii_and_unicode_with_case_ties() {
        let raw_items: &[(&str, bool)] = &[
            ("zebra.md", false),
            ("Alpha.md", false),
            ("alpha.md", false),
            ("ALPHA.md", false),
            ("beta.md", false),
            ("Beta.md", false),
            ("Äpfel.md", false),
            ("äpfel.md", false),
            ("Éclair.md", false),
            ("éclair.md", false),
            ("café.md", false),
            ("car.md", false),
            ("ΌΔΟΣ.md", false),
            ("όδος.md", false),
            ("Docs", true),
            ("docs", true),
            ("DOCS", true),
            ("Über", true),
            ("über", true),
            ("assets", true),
        ];

        let build_entries = || -> Vec<DirEntry> {
            raw_items
                .iter()
                .map(|(name, is_dir)| DirEntry {
                    name: (*name).to_owned(),
                    path: PathBuf::from(name),
                    canonical_path: None,
                    is_dir: *is_dir,
                    is_hidden: false,
                    is_markdown: !*is_dir,
                    is_symlink_cycle: false,
                })
                .collect()
        };

        let mut actual = build_entries();
        sort_dir_entries(&mut actual);

        let mut expected = build_entries();
        expected.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        });

        let actual_keys: Vec<(&str, bool)> =
            actual.iter().map(|e| (e.name.as_str(), e.is_dir)).collect();
        let expected_keys: Vec<(&str, bool)> = expected
            .iter()
            .map(|e| (e.name.as_str(), e.is_dir))
            .collect();
        assert_eq!(actual_keys, expected_keys);
    }

    #[ignore = "benchmark harness; run with cargo test --release -- --ignored --nocapture"]
    #[test]
    fn bench_folder_tree_dirs_to_refresh_and_recursive_scan() {
        use std::hint::black_box;
        use std::time::Instant;

        // 1. Synthetic tree with 50 expanded directories at depth 5 and 500 entries per parent.
        let root = PathBuf::from("/bench-root");
        let root_canon = PathBuf::from("/real/bench-root");
        let mut tree = FolderTreeState::default();
        tree.set_root(root.clone(), true);

        let build_parent_entries = |parent: &Path, parent_canon: &Path, child_dirs: &[String]| {
            let mut entries = Vec::with_capacity(500);
            for idx in 0..(500 - child_dirs.len()) {
                let name = format!("file-{idx:04}.md");
                entries.push(DirEntry {
                    path: parent.join(&name),
                    name,
                    canonical_path: None,
                    is_dir: false,
                    is_hidden: false,
                    is_markdown: true,
                    is_symlink_cycle: false,
                });
            }
            for dir_name in child_dirs {
                entries.push(DirEntry {
                    path: parent.join(dir_name),
                    name: dir_name.clone(),
                    canonical_path: Some(parent_canon.join(dir_name)),
                    is_dir: true,
                    is_hidden: false,
                    is_markdown: false,
                    is_symlink_cycle: false,
                });
            }
            entries
        };

        let branch_names: Vec<String> = (0..10).map(|i| format!("branch-{i:02}")).collect();
        assert!(tree.insert_scan_result(
            root.clone(),
            Some(root_canon.clone()),
            tree.scan_gen,
            Ok(build_parent_entries(&root, &root_canon, &branch_names)),
        ));

        for branch in &branch_names {
            let mut cur = root.join(branch);
            let mut cur_canon = root_canon.join(branch);
            for depth in 1..=5 {
                tree.expanded.insert(cur.clone());
                let next_name = format!("level-{depth}");
                let children = if depth < 5 {
                    vec![next_name.clone()]
                } else {
                    Vec::new()
                };
                assert!(tree.insert_scan_result(
                    cur.clone(),
                    Some(cur_canon.clone()),
                    tree.scan_gen,
                    Ok(build_parent_entries(&cur, &cur_canon, &children)),
                ));
                cur = cur.join(&next_name);
                cur_canon = cur_canon.join(&next_name);
            }
        }
        assert_eq!(tree.expanded.len(), 50);

        let linear_ancestor_canonicals_for = |t: &FolderTreeState, dir: &Path| -> Vec<PathBuf> {
            let mut out = Vec::new();
            if let Some(root_c) = &t.root_canonical {
                out.push(root_c.clone());
            }
            let Some(r) = &t.root else {
                return out;
            };
            if let Ok(rel) = dir.strip_prefix(r) {
                let mut cur = r.clone();
                for comp in rel.components() {
                    cur.push(comp);
                    if let Some(DirScanState::Loaded(list)) =
                        cur.parent().and_then(|parent| t.entries.get(parent))
                        && let Some(entry) = list.entries.iter().find(|e| e.path == cur)
                        && let Some(canon) = &entry.canonical_path
                        && !out.contains(canon)
                    {
                        out.push(canon.clone());
                    }
                }
            }
            out
        };

        let baseline_dirs_to_refresh = |t: &FolderTreeState| -> Vec<(PathBuf, Vec<PathBuf>)> {
            let Some(r) = &t.root else {
                return Vec::new();
            };
            let mut dirs = Vec::with_capacity(1 + t.expanded.len());
            dirs.push((r.clone(), linear_ancestor_canonicals_for(t, r)));
            for expanded in &t.expanded {
                if expanded != r {
                    dirs.push((
                        expanded.clone(),
                        linear_ancestor_canonicals_for(t, expanded),
                    ));
                }
            }
            dirs
        };

        assert_eq!(tree.dirs_to_refresh(), baseline_dirs_to_refresh(&tree));

        let iters = 200;
        let t0 = Instant::now();
        for _ in 0..iters {
            black_box(baseline_dirs_to_refresh(&tree));
        }
        let baseline_us = t0.elapsed().as_secs_f64() * 1e6 / iters as f64;

        let t1 = Instant::now();
        for _ in 0..iters {
            black_box(tree.dirs_to_refresh());
        }
        let indexed_us = t1.elapsed().as_secs_f64() * 1e6 / iters as f64;
        eprintln!(
            "dirs_to_refresh (50 expanded, depth 5, 500 entries/parent): baseline={baseline_us:.1}us indexed={indexed_us:.1}us speedup={:.2}x",
            baseline_us / indexed_us.max(0.001)
        );

        // 2. Multi-level 10,000-file repository for scan_recursive_files.
        let tmp = tempfile::tempdir().unwrap();
        let fs_root = tmp.path();
        for d1 in 0..10 {
            for d2 in 0..10 {
                let dir = fs_root.join(format!("Area-{d1:02}/Sub-{d2:02}"));
                std::fs::create_dir_all(&dir).unwrap();
                for f in 0..100 {
                    let prefix = if f % 2 == 0 { "Doc" } else { "doc" };
                    std::fs::write(dir.join(format!("{prefix}-{f:03}.md")), "# x\n").unwrap();
                }
            }
        }

        let baseline_scan_dir = |dir: &Path,
                                 dir_canon: Option<&Path>,
                                 ancestor_canonicals: &[PathBuf]|
         -> std::io::Result<Vec<DirEntry>> {
            let mut ancestors: HashSet<PathBuf> = ancestor_canonicals.iter().cloned().collect();
            if let Some(canon) = dir_canon {
                ancestors.insert(canon.to_path_buf());
            }
            let mut entries = Vec::new();
            for item in std::fs::read_dir(dir)? {
                let Ok(entry) = item else {
                    continue;
                };
                let path = entry.path();
                let file_name = entry.file_name();
                let name = file_name.to_string_lossy().into_owned();
                let is_hidden = is_hidden_name(&name);
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                let (is_dir, canonical_path, is_symlink_cycle) = if ft.is_symlink() {
                    match std::fs::metadata(&path) {
                        Ok(meta) => {
                            let target_is_dir = meta.is_dir();
                            let target_canon = std::fs::canonicalize(&path).ok();
                            let cycle = target_is_dir
                                && target_canon
                                    .as_ref()
                                    .is_some_and(|canon| ancestors.contains(canon));
                            (target_is_dir, target_canon, cycle)
                        }
                        Err(_) => (false, None, false),
                    }
                } else if ft.is_dir() {
                    let canon = dir_canon.map(|parent| parent.join(&file_name));
                    let cycle = canon.as_ref().is_some_and(|c| ancestors.contains(c));
                    (true, canon, cycle)
                } else {
                    (false, None, false)
                };
                let is_markdown = !is_dir && is_markdown_file(&path);
                entries.push(DirEntry {
                    name,
                    path,
                    canonical_path,
                    is_dir,
                    is_hidden,
                    is_markdown,
                    is_symlink_cycle,
                });
            }
            entries.sort_by(|a, b| {
                b.is_dir
                    .cmp(&a.is_dir)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                    .then_with(|| a.name.cmp(&b.name))
            });
            Ok(entries)
        };

        let baseline_scan_recursive = |root: &Path| -> std::io::Result<RecursiveIndexOutcome> {
            let root_canon = std::fs::canonicalize(root).ok();
            let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
            visited_dirs.insert(root_canon.clone().unwrap_or_else(|| root.to_path_buf()));
            let initial_ancestors: Vec<PathBuf> = root_canon.iter().cloned().collect();
            let mut queue: VecDeque<(PathBuf, Option<PathBuf>, Vec<PathBuf>, bool)> =
                VecDeque::new();
            queue.push_back((root.to_path_buf(), root_canon, initial_ancestors, true));
            let mut files = Vec::new();
            let mut truncated = false;
            'walk: while let Some((dir, dir_canon, ancestors, is_root)) = queue.pop_front() {
                let entries = match baseline_scan_dir(&dir, dir_canon.as_deref(), &ancestors) {
                    Ok(entries) => entries,
                    Err(err) if is_root => return Err(err),
                    Err(_) => continue,
                };
                for entry in entries {
                    if entry.is_dir {
                        if entry.name == ".git" || entry.is_hidden || entry.is_symlink_cycle {
                            continue;
                        }
                        let visit_key = entry
                            .canonical_path
                            .clone()
                            .unwrap_or_else(|| entry.path.clone());
                        if !visited_dirs.insert(visit_key) {
                            continue;
                        }
                        let mut next_ancestors = ancestors.clone();
                        if let Some(canon) = &entry.canonical_path
                            && !next_ancestors.contains(canon)
                        {
                            next_ancestors.push(canon.clone());
                        }
                        queue.push_back((entry.path, entry.canonical_path, next_ancestors, false));
                    } else {
                        if entry.is_hidden || !entry.is_markdown {
                            continue;
                        }
                        if files.len() >= MAX_INDEXED_FILES {
                            truncated = true;
                            break 'walk;
                        }
                        let relative_path = normalized_relative_path(root, &entry.path);
                        let canonical_path = entry
                            .canonical_path
                            .or_else(|| dir_canon.as_ref().map(|parent| parent.join(&entry.name)));
                        files.push(IndexedFile {
                            path: entry.path,
                            canonical_path,
                            relative_path,
                            file_name: entry.name,
                            is_markdown: entry.is_markdown,
                        });
                    }
                }
            }
            Ok(RecursiveIndexOutcome { files, truncated })
        };

        // Warm OS directory cache before timing.
        let warm = scan_recursive_files(fs_root, false, MAX_INDEXED_FILES).unwrap();
        assert_eq!(warm.files.len(), 10_000);
        assert!(!warm.truncated);

        let scan_iters = 5;
        let t_base = Instant::now();
        for _ in 0..scan_iters {
            let res = baseline_scan_recursive(fs_root).unwrap();
            black_box(res.files.len());
        }
        let baseline_scan_ms = t_base.elapsed().as_secs_f64() * 1e3 / scan_iters as f64;

        let t_opt = Instant::now();
        for _ in 0..scan_iters {
            let res = scan_recursive_files(fs_root, false, MAX_INDEXED_FILES).unwrap();
            black_box(res.files.len());
        }
        let optimized_scan_ms = t_opt.elapsed().as_secs_f64() * 1e3 / scan_iters as f64;
        eprintln!(
            "scan_recursive_files (10,000 files, 100 leaf dirs): baseline={baseline_scan_ms:.2}ms optimized={optimized_scan_ms:.2}ms speedup={:.2}x",
            baseline_scan_ms / optimized_scan_ms.max(0.001)
        );
    }
}
