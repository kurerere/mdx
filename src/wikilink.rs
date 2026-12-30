#[cfg(test)]
use std::cell::Cell;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use pulldown_cmark::{Event, LinkType, MetadataBlockKind, Parser, Tag, TagEnd};
use rune::{Align, El, ScrollSpec, Side, Tx, col, row, text};
use rune_kit::{Kit, ScrollBar};

use crate::State;
use crate::document::DocumentMode;
use crate::folder_tree::{is_markdown_file, scan_recursive_files};
use crate::i18n::strings;
use crate::rich_md::markdown_options;
use crate::worker::{SingleThreadWorker, WorkerPolicy};

pub(crate) const MAX_LINK_INDEX_FILES: usize = 5_000;
pub(crate) const MAX_LINK_INDEX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_SNIPPET_CHARS: usize = 160;
const MAX_WIKILINK_CANDIDATES: usize = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IndexedTagCandidate {
    pub(crate) path: PathBuf,
    pub(crate) canonical_path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceNote {
    pub(crate) path: PathBuf,
    pub(crate) canonical_path: PathBuf,
    pub(crate) relative_path: String,
    pub(crate) stem: String,
    pub(crate) relative_stem: String,
    pub(crate) stem_lower: String,
    pub(crate) relative_stem_lower: String,
    pub(crate) relative_path_lower: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OutgoingLink {
    pub(crate) raw_target: String,
    pub(crate) is_wikilink: bool,
    pub(crate) line_number: usize,
    pub(crate) byte_offset: usize,
    pub(crate) snippet: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BacklinkEntry {
    pub(crate) source_path: PathBuf,
    pub(crate) source_name: String,
    pub(crate) source_relative: String,
    pub(crate) line_number: usize,
    pub(crate) byte_offset: usize,
    pub(crate) snippet: String,
}

#[derive(Clone, Debug)]
struct CachedWikiLinkCandidates {
    rev: u64,
    query: String,
    active_canonical: Option<PathBuf>,
    candidates: Arc<[WikiLinkCandidate]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TagOccurrence {
    /// Normalized lowercase tag path without leading `#`, e.g. `"inbox/to-read"`.
    pub(crate) normalized: String,
    /// Display tag path without leading `#`, preserving original casing, e.g. `"Inbox/To-Read"`.
    pub(crate) display: String,
    pub(crate) line_number: usize,
    pub(crate) byte_offset: usize,
    pub(crate) byte_end: usize,
    pub(crate) snippet: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TagNoteEntry {
    pub(crate) note_path: PathBuf,
    pub(crate) note_canonical: PathBuf,
    pub(crate) note_name: String,
    pub(crate) note_relative: String,
    pub(crate) line_number: usize,
    pub(crate) byte_offset: usize,
    pub(crate) snippet: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TagTreeNode {
    pub(crate) full_normalized: String,
    pub(crate) segment: String,
    pub(crate) full_display: String,
    pub(crate) direct_notes: Vec<TagNoteEntry>,
    pub(crate) total_note_count: usize,
    pub(crate) children: Vec<TagTreeNode>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum TagSortOrder {
    #[default]
    NameAsc,
    CountDesc,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct WorkspaceLinkIndex {
    pub(crate) root: Option<PathBuf>,
    pub(crate) root_canonical: Option<PathBuf>,
    pub(crate) index_gen: u64,
    pub(crate) loading: bool,
    pub(crate) loaded: bool,
    pub(crate) truncated: bool,
    pub(crate) rev: u64,
    pub(crate) notes: Vec<WorkspaceNote>,
    pub(crate) stem_counts: HashMap<String, usize>,
    pub(crate) outgoing: HashMap<PathBuf, Vec<OutgoingLink>>,
    pub(crate) backlinks: HashMap<PathBuf, Vec<BacklinkEntry>>,
    pub(crate) path_to_canonical: HashMap<PathBuf, PathBuf>,
    pub(crate) file_tags: HashMap<PathBuf, Vec<TagOccurrence>>,
    pub(crate) tag_tree: Vec<TagTreeNode>,
    pub(crate) total_unique_tags: usize,
    candidate_cache: RefCell<Option<CachedWikiLinkCandidates>>,
    #[cfg(test)]
    candidate_cache_misses: Cell<usize>,
}

fn increment_stem_count(stem_counts: &mut HashMap<String, usize>, stem_lower: &str) {
    if let Some(count) = stem_counts.get_mut(stem_lower) {
        *count += 1;
    } else {
        stem_counts.insert(stem_lower.to_owned(), 1);
    }
}

fn decrement_stem_count(stem_counts: &mut HashMap<String, usize>, stem_lower: &str) {
    if let Some(count) = stem_counts.get_mut(stem_lower) {
        if *count <= 1 {
            stem_counts.remove(stem_lower);
        } else {
            *count -= 1;
        }
    }
}

impl WorkspaceLinkIndex {
    pub(crate) fn clear_candidate_cache(&self) {
        self.candidate_cache.borrow_mut().take();
    }

    pub(crate) fn rebuild_stem_counts(&mut self) {
        self.stem_counts.clear();
        self.stem_counts.reserve(self.notes.len());
        for note in &self.notes {
            increment_stem_count(&mut self.stem_counts, &note.stem_lower);
        }
    }

    pub(crate) fn filtered_candidates(
        &self,
        query: &str,
        active_canonical: Option<&Path>,
    ) -> Arc<[WikiLinkCandidate]> {
        if let Some(cached) = self.candidate_cache.borrow().as_ref()
            && cached.rev == self.rev
            && cached.query == query
            && cached.active_canonical.as_deref() == active_canonical
        {
            return Arc::clone(&cached.candidates);
        }
        #[cfg(test)]
        self.candidate_cache_misses
            .set(self.candidate_cache_misses.get().saturating_add(1));

        let candidates: Arc<[WikiLinkCandidate]> = filter_wikilink_candidates_with_stem_counts(
            &self.notes,
            query,
            active_canonical,
            |stem_lower| self.stem_counts.get(stem_lower).copied().unwrap_or(0),
        )
        .into();
        *self.candidate_cache.borrow_mut() = Some(CachedWikiLinkCandidates {
            rev: self.rev,
            query: query.to_owned(),
            active_canonical: active_canonical.map(Path::to_path_buf),
            candidates: Arc::clone(&candidates),
        });
        candidates
    }

    #[cfg(test)]
    pub(crate) fn candidate_cache_misses(&self) -> usize {
        self.candidate_cache_misses.get()
    }

    pub(crate) fn reset_for_root(&mut self, root: Option<PathBuf>) {
        self.root = root;
        self.root_canonical = None;
        self.index_gen = self.index_gen.wrapping_add(1);
        self.loading = false;
        self.loaded = false;
        self.truncated = false;
        self.notes.clear();
        self.stem_counts.clear();
        self.outgoing.clear();
        self.backlinks.clear();
        self.path_to_canonical.clear();
        self.file_tags.clear();
        self.tag_tree.clear();
        self.total_unique_tags = 0;
        self.rev = self.rev.wrapping_add(1);
        self.clear_candidate_cache();
    }

    pub(crate) fn needs_scan(&self, expected_root: &Path) -> bool {
        self.root.as_deref() != Some(expected_root) || (!self.loaded && !self.loading)
    }

    pub(crate) fn mark_loading(&mut self, root: PathBuf) -> u64 {
        if self.root.as_deref() != Some(root.as_path()) {
            self.reset_for_root(Some(root));
        } else {
            self.index_gen = self.index_gen.wrapping_add(1);
        }
        self.loading = true;
        self.rev = self.rev.wrapping_add(1);
        self.clear_candidate_cache();
        self.index_gen
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_full_scan(
        &mut self,
        root: PathBuf,
        root_canonical: Option<PathBuf>,
        index_gen: u64,
        notes: Vec<WorkspaceNote>,
        outgoing: HashMap<PathBuf, Vec<OutgoingLink>>,
        backlinks: HashMap<PathBuf, Vec<BacklinkEntry>>,
        file_tags: HashMap<PathBuf, Vec<TagOccurrence>>,
        tag_tree: Vec<TagTreeNode>,
        total_unique_tags: usize,
        truncated: bool,
    ) -> bool {
        self.apply_full_scan_retiring(
            root,
            root_canonical,
            index_gen,
            notes,
            outgoing,
            backlinks,
            file_tags,
            tag_tree,
            total_unique_tags,
            truncated,
        )
        .0
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_full_scan_retiring(
        &mut self,
        root: PathBuf,
        root_canonical: Option<PathBuf>,
        index_gen: u64,
        notes: Vec<WorkspaceNote>,
        outgoing: HashMap<PathBuf, Vec<OutgoingLink>>,
        backlinks: HashMap<PathBuf, Vec<BacklinkEntry>>,
        file_tags: HashMap<PathBuf, Vec<TagOccurrence>>,
        tag_tree: Vec<TagTreeNode>,
        total_unique_tags: usize,
        truncated: bool,
    ) -> (bool, Option<RetiredLinkIndexData>) {
        if self.root.as_deref() != Some(root.as_path()) || self.index_gen != index_gen {
            return (
                false,
                Some(RetiredLinkIndexData {
                    notes,
                    outgoing,
                    backlinks,
                    path_to_canonical: HashMap::new(),
                    file_tags,
                    tag_tree,
                }),
            );
        }
        self.root_canonical = root_canonical;
        self.loading = false;
        self.loaded = true;
        self.truncated = truncated;
        let old_notes = std::mem::replace(&mut self.notes, notes);
        let old_outgoing = std::mem::replace(&mut self.outgoing, outgoing);
        let old_backlinks = std::mem::replace(&mut self.backlinks, backlinks);
        let old_file_tags = std::mem::replace(&mut self.file_tags, file_tags);
        let old_tag_tree = std::mem::replace(&mut self.tag_tree, tag_tree);
        self.total_unique_tags = total_unique_tags;
        let mut next_path_to_canonical = HashMap::with_capacity(self.notes.len());
        for note in &self.notes {
            next_path_to_canonical.insert(note.path.clone(), note.canonical_path.clone());
        }
        let old_path_to_canonical =
            std::mem::replace(&mut self.path_to_canonical, next_path_to_canonical);
        self.rebuild_stem_counts();
        self.rev = self.rev.wrapping_add(1);
        self.clear_candidate_cache();
        let retired = if old_notes.is_empty()
            && old_outgoing.is_empty()
            && old_backlinks.is_empty()
            && old_path_to_canonical.is_empty()
            && old_file_tags.is_empty()
            && old_tag_tree.is_empty()
        {
            None
        } else {
            Some(RetiredLinkIndexData {
                notes: old_notes,
                outgoing: old_outgoing,
                backlinks: old_backlinks,
                path_to_canonical: old_path_to_canonical,
                file_tags: old_file_tags,
                tag_tree: old_tag_tree,
            })
        };
        (true, retired)
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_file_refresh(
        &mut self,
        root: &Path,
        index_gen: u64,
        note: Option<WorkspaceNote>,
        removed_path: Option<PathBuf>,
        removed_canonical: Option<PathBuf>,
        links: Vec<OutgoingLink>,
        backlinks: Option<HashMap<PathBuf, Vec<BacklinkEntry>>>,
        tags: Vec<TagOccurrence>,
        tag_tree: Option<(Vec<TagTreeNode>, usize)>,
    ) -> bool {
        self.apply_file_refresh_retiring(
            root,
            index_gen,
            note,
            removed_path,
            removed_canonical,
            links,
            backlinks,
            tags,
            tag_tree,
        )
        .0
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_file_refresh_retiring(
        &mut self,
        root: &Path,
        index_gen: u64,
        note: Option<WorkspaceNote>,
        removed_path: Option<PathBuf>,
        removed_canonical: Option<PathBuf>,
        links: Vec<OutgoingLink>,
        backlinks: Option<HashMap<PathBuf, Vec<BacklinkEntry>>>,
        tags: Vec<TagOccurrence>,
        tag_tree: Option<(Vec<TagTreeNode>, usize)>,
    ) -> (bool, Option<RetiredLinkIndexData>, bool) {
        if self.root.as_deref() != Some(root) || self.index_gen != index_gen {
            let retired_backlinks = backlinks.unwrap_or_default();
            let retired_tag_tree = tag_tree.map(|(tree, _)| tree).unwrap_or_default();
            let retired = (!retired_backlinks.is_empty() || !retired_tag_tree.is_empty())
                .then_some(RetiredLinkIndexData {
                    notes: Vec::new(),
                    outgoing: HashMap::new(),
                    backlinks: retired_backlinks,
                    path_to_canonical: HashMap::new(),
                    file_tags: HashMap::new(),
                    tag_tree: retired_tag_tree,
                });
            return (false, retired, false);
        }
        let mutated = note.is_some() || removed_path.is_some() || removed_canonical.is_some();
        if removed_path.is_some() || removed_canonical.is_some() {
            let mut removed_canons = Vec::new();
            self.notes.retain(|n| {
                let matches_canon = removed_canonical
                    .as_deref()
                    .is_some_and(|rc| n.canonical_path == rc || n.path == rc);
                let matches_raw = removed_path
                    .as_deref()
                    .is_some_and(|rp| n.path == rp || n.canonical_path == rp);
                if matches_canon || matches_raw {
                    decrement_stem_count(&mut self.stem_counts, &n.stem_lower);
                    self.path_to_canonical.remove(&n.path);
                    removed_canons.push(n.canonical_path.clone());
                    false
                } else {
                    true
                }
            });
            for canon in removed_canons {
                if !self.notes.iter().any(|n| n.canonical_path == canon) {
                    self.outgoing.remove(&canon);
                    self.file_tags.remove(&canon);
                }
            }
            if let Some(rc) = removed_canonical
                && !self.notes.iter().any(|n| n.canonical_path == rc)
            {
                self.outgoing.remove(&rc);
                self.file_tags.remove(&rc);
            }
            if let Some(rp) = removed_path {
                self.path_to_canonical.remove(&rp);
                if !self.notes.iter().any(|n| n.canonical_path == rp) {
                    self.outgoing.remove(&rp);
                    self.file_tags.remove(&rp);
                }
            }
        }
        if let Some(note) = note {
            let canon = note.canonical_path.clone();
            if let Some(pos) = self.notes.iter().position(|n| n.canonical_path == canon) {
                if self.notes[pos].stem_lower != note.stem_lower {
                    decrement_stem_count(&mut self.stem_counts, &self.notes[pos].stem_lower);
                    increment_stem_count(&mut self.stem_counts, &note.stem_lower);
                }
                if self.notes[pos].path != note.path {
                    self.path_to_canonical.remove(&self.notes[pos].path);
                }
                self.path_to_canonical
                    .insert(note.path.clone(), canon.clone());
                if self.notes[pos].relative_path == note.relative_path {
                    self.notes[pos] = note;
                } else {
                    self.notes.remove(pos);
                    insert_or_update_workspace_note(&mut self.notes, note);
                }
            } else {
                increment_stem_count(&mut self.stem_counts, &note.stem_lower);
                self.path_to_canonical
                    .insert(note.path.clone(), canon.clone());
                insert_or_update_workspace_note(&mut self.notes, note);
            }
            self.outgoing.insert(canon.clone(), links);
            if tags.is_empty() {
                self.file_tags.remove(&canon);
            } else {
                self.file_tags.insert(canon, tags);
            }
        }
        let needs_full_scan = mutated && (backlinks.is_none() || tag_tree.is_none());
        let old_backlinks = backlinks
            .map(|next| std::mem::replace(&mut self.backlinks, next))
            .unwrap_or_default();
        let old_tag_tree = tag_tree
            .map(|(next_tree, next_total)| {
                self.total_unique_tags = next_total;
                std::mem::replace(&mut self.tag_tree, next_tree)
            })
            .unwrap_or_default();
        let retired = (!old_backlinks.is_empty() || !old_tag_tree.is_empty()).then_some(
            RetiredLinkIndexData {
                notes: Vec::new(),
                outgoing: HashMap::new(),
                backlinks: old_backlinks,
                path_to_canonical: HashMap::new(),
                file_tags: HashMap::new(),
                tag_tree: old_tag_tree,
            },
        );
        self.rev = self.rev.wrapping_add(1);
        self.clear_candidate_cache();
        (true, retired, needs_full_scan)
    }

    pub(crate) fn apply_pruned_path_retiring(
        &mut self,
        root: &Path,
        index_gen: u64,
        backlinks: Option<HashMap<PathBuf, Vec<BacklinkEntry>>>,
        tag_tree: Option<(Vec<TagTreeNode>, usize)>,
    ) -> (bool, Option<RetiredLinkIndexData>, bool) {
        if self.root.as_deref() != Some(root) || self.index_gen != index_gen {
            let retired_backlinks = backlinks.unwrap_or_default();
            let retired_tag_tree = tag_tree.map(|(tree, _)| tree).unwrap_or_default();
            let retired = (!retired_backlinks.is_empty() || !retired_tag_tree.is_empty())
                .then_some(RetiredLinkIndexData {
                    notes: Vec::new(),
                    outgoing: HashMap::new(),
                    backlinks: retired_backlinks,
                    path_to_canonical: HashMap::new(),
                    file_tags: HashMap::new(),
                    tag_tree: retired_tag_tree,
                });
            return (false, retired, false);
        }
        let needs_full_scan = backlinks.is_none() || tag_tree.is_none();
        let old_backlinks = backlinks
            .map(|next| std::mem::replace(&mut self.backlinks, next))
            .unwrap_or_default();
        let old_tag_tree = tag_tree
            .map(|(next_tree, next_total)| {
                self.total_unique_tags = next_total;
                std::mem::replace(&mut self.tag_tree, next_tree)
            })
            .unwrap_or_default();
        let retired = (!old_backlinks.is_empty() || !old_tag_tree.is_empty()).then_some(
            RetiredLinkIndexData {
                notes: Vec::new(),
                outgoing: HashMap::new(),
                backlinks: old_backlinks,
                path_to_canonical: HashMap::new(),
                file_tags: HashMap::new(),
                tag_tree: old_tag_tree,
            },
        );
        if !needs_full_scan {
            self.rev = self.rev.wrapping_add(1);
            self.clear_candidate_cache();
        }
        (!needs_full_scan, retired, needs_full_scan)
    }

    pub(crate) fn prune_deleted_path(
        &mut self,
        deleted_path: &Path,
        deleted_canonical: Option<&Path>,
    ) -> bool {
        let deleted_canonical = deleted_canonical.filter(|&dc| dc != deleted_path);
        let mut removed_canons = Vec::new();
        let before = self.notes.len();
        self.notes.retain(|n| {
            let same_path = n.canonical_path == n.path;
            let matches_raw = crate::folder_tree::path_matches_or_descends(&n.path, deleted_path)
                || (!same_path
                    && crate::folder_tree::path_matches_or_descends(
                        &n.canonical_path,
                        deleted_path,
                    ));
            let matches_canon = !matches_raw
                && deleted_canonical.is_some_and(|dc| {
                    crate::folder_tree::path_matches_or_descends(&n.canonical_path, dc)
                        || (!same_path && crate::folder_tree::path_matches_or_descends(&n.path, dc))
                });
            if matches_raw || matches_canon {
                decrement_stem_count(&mut self.stem_counts, &n.stem_lower);
                self.path_to_canonical.remove(&n.path);
                removed_canons.push(n.canonical_path.clone());
                false
            } else {
                true
            }
        });
        let outgoing_before = self.outgoing.len();
        let tags_before = self.file_tags.len();
        let mut surviving_canons: HashSet<&Path> = HashSet::with_capacity(self.notes.len());
        surviving_canons.extend(self.notes.iter().map(|n| n.canonical_path.as_path()));
        for canon in removed_canons {
            if !surviving_canons.contains(canon.as_path()) {
                self.outgoing.remove(&canon);
                self.file_tags.remove(&canon);
            }
        }
        self.outgoing.retain(|k, _| {
            !(crate::folder_tree::path_matches_or_descends(k, deleted_path)
                || deleted_canonical
                    .is_some_and(|dc| crate::folder_tree::path_matches_or_descends(k, dc)))
                || surviving_canons.contains(k.as_path())
        });
        self.file_tags.retain(|k, _| {
            !(crate::folder_tree::path_matches_or_descends(k, deleted_path)
                || deleted_canonical
                    .is_some_and(|dc| crate::folder_tree::path_matches_or_descends(k, dc)))
                || surviving_canons.contains(k.as_path())
        });
        if self.notes.len() != before
            || self.outgoing.len() != outgoing_before
            || self.file_tags.len() != tags_before
        {
            if self.notes.is_empty() {
                self.backlinks.clear();
                self.tag_tree.clear();
                self.total_unique_tags = 0;
            }
            self.rev = self.rev.wrapping_add(1);
            self.clear_candidate_cache();
            true
        } else {
            false
        }
    }

    #[cfg(test)]
    pub(crate) fn rebuild_backlinks(&mut self) {
        self.backlinks.clear();
        self.path_to_canonical.clear();
        for note in &self.notes {
            self.path_to_canonical
                .insert(note.path.clone(), note.canonical_path.clone());
        }
        let Some(root) = self.root.as_deref() else {
            return;
        };
        let note_by_canon: HashMap<&Path, &WorkspaceNote> = self
            .notes
            .iter()
            .map(|n| (n.canonical_path.as_path(), n))
            .collect();

        for (source_canon, links) in &self.outgoing {
            let Some(source_note) = note_by_canon.get(source_canon.as_path()) else {
                continue;
            };
            let source_name = source_note
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| source_note.relative_path.clone());
            for link in links {
                let target_canon = if link.is_wikilink {
                    resolve_wikilink_to_canonical(
                        &link.raw_target,
                        Some(&source_note.path),
                        Some(root),
                        self.root_canonical.as_deref(),
                        &self.notes,
                    )
                } else {
                    resolve_relative_md_to_canonical(
                        &link.raw_target,
                        &source_note.path,
                        self.root_canonical.as_deref(),
                    )
                };
                let Some(target_canon) = target_canon else {
                    continue;
                };
                if &target_canon == source_canon {
                    continue;
                }
                self.backlinks
                    .entry(target_canon)
                    .or_default()
                    .push(BacklinkEntry {
                        source_path: source_note.path.clone(),
                        source_name: source_name.clone(),
                        source_relative: source_note.relative_path.clone(),
                        line_number: link.line_number,
                        byte_offset: link.byte_offset,
                        snippet: link.snippet.clone(),
                    });
            }
        }

        for entries in self.backlinks.values_mut() {
            sort_backlinks_entries(entries);
        }
    }

    pub(crate) fn resolve_backlinks_key(
        &self,
        active_path: Option<&Path>,
        active_canonical: Option<&Path>,
    ) -> Option<PathBuf> {
        if let Some(canon) = active_canonical {
            return self
                .backlinks
                .contains_key(canon)
                .then(|| canon.to_path_buf());
        }
        if let Some(path) = active_path {
            if self.backlinks.contains_key(path) {
                return Some(path.to_path_buf());
            }
            if let Some(canon) = self.path_to_canonical.get(path)
                && self.backlinks.contains_key(canon)
            {
                return Some(canon.clone());
            }
        }
        None
    }

    #[cfg(test)]
    pub(crate) fn backlinks_for(
        &self,
        active_path: Option<&Path>,
        active_canonical: Option<&Path>,
    ) -> &[BacklinkEntry] {
        self.resolve_backlinks_key(active_path, active_canonical)
            .and_then(|key| self.backlinks.get(&key))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    #[cfg(test)]
    pub(crate) fn rebuild_tags(&mut self) {
        let (tag_tree, total_unique_tags) = compute_tag_tree(&self.notes, &self.file_tags);
        self.tag_tree = tag_tree;
        self.total_unique_tags = total_unique_tags;
    }

    #[cfg(test)]
    pub(crate) fn sorted_tag_tree(&self, sort: TagSortOrder) -> Vec<TagTreeNode> {
        fn sort_nodes(nodes: &mut [TagTreeNode], sort: TagSortOrder) {
            for node in nodes.iter_mut() {
                sort_nodes(&mut node.children, sort);
            }
            nodes.sort_by(|a, b| match sort {
                TagSortOrder::NameAsc => a
                    .full_normalized
                    .cmp(&b.full_normalized)
                    .then_with(|| a.full_display.cmp(&b.full_display)),
                TagSortOrder::CountDesc => b
                    .total_note_count
                    .cmp(&a.total_note_count)
                    .then_with(|| a.full_normalized.cmp(&b.full_normalized)),
            });
        }

        let mut tree = self.tag_tree.clone();
        sort_nodes(&mut tree, sort);
        tree
    }

    pub(crate) fn notes_matching_tag_filters(
        &self,
        filters: &[String],
    ) -> Vec<IndexedTagCandidate> {
        let mut matched = Vec::new();
        if filters.is_empty() {
            return matched;
        }
        for note in &self.notes {
            let Some(tags) = self.file_tags.get(&note.canonical_path) else {
                continue;
            };
            if filters.iter().all(|filter| {
                tags.iter()
                    .any(|occ| tag_matches_filter(&occ.normalized, filter))
            }) {
                matched.push(IndexedTagCandidate {
                    path: note.path.clone(),
                    canonical_path: note.canonical_path.clone(),
                });
            }
        }
        matched
    }
}

pub(crate) fn strip_markdown_ext(rel: &str) -> String {
    for suffix in [".markdown", ".md", ".mdx"] {
        if rel.len() > suffix.len() && rel[rel.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
        {
            return rel[..rel.len() - suffix.len()].to_owned();
        }
    }
    rel.to_owned()
}

pub(crate) fn split_target_and_heading(raw: &str) -> (&str, Option<&str>) {
    let trimmed = raw.trim();
    match trimmed.find('#') {
        Some(idx) => {
            let target = trimmed[..idx].trim();
            let heading = trimmed[idx + 1..].trim();
            let heading = (!heading.is_empty()).then_some(heading);
            (target, heading)
        }
        None => (trimmed, None),
    }
}

pub(crate) fn has_uri_scheme(raw: &str) -> bool {
    let prefix = match raw.find(['/', '\\', '?', '#']) {
        Some(idx) => &raw[..idx],
        None => raw,
    };
    prefix.contains(':')
}

pub(crate) fn is_safe_relative_target(target: &str) -> bool {
    if target.is_empty()
        || target.bytes().any(|b| b.is_ascii_control())
        || has_uri_scheme(target)
        || target.starts_with('/')
        || target.starts_with('\\')
    {
        return false;
    }
    let path = Path::new(target);
    if path.is_absolute() {
        return false;
    }
    for comp in path.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    true
}

pub(crate) fn is_within_root(candidate: &Path, root_canonical: Option<&Path>) -> bool {
    let Some(root_canon) = root_canonical else {
        return true;
    };
    candidate.starts_with(root_canon)
}

fn try_existing_markdown_in_dir(
    dir: &Path,
    target: &str,
    root_canonical: Option<&Path>,
) -> Option<PathBuf> {
    let rel = Path::new(target);
    let mut candidates = Vec::with_capacity(4);
    if is_markdown_file(rel) {
        candidates.push(dir.join(rel));
    } else {
        candidates.push(dir.join(format!("{target}.md")));
        candidates.push(dir.join(format!("{target}.markdown")));
        candidates.push(dir.join(format!("{target}.mdx")));
        candidates.push(dir.join(rel));
    }
    for cand in candidates {
        if cand.is_file() && is_markdown_file(&cand) {
            let Some(canon) = crate::windows::canonicalize_path(&cand) else {
                continue;
            };
            if is_within_root(&canon, root_canonical) {
                return Some(canon);
            }
        }
    }
    None
}

pub(crate) fn resolve_wikilink_to_canonical(
    raw_target: &str,
    active_doc_path: Option<&Path>,
    workspace_root: Option<&Path>,
    workspace_root_canonical: Option<&Path>,
    workspace_notes: &[WorkspaceNote],
) -> Option<PathBuf> {
    let (target_part, _heading) = split_target_and_heading(raw_target);
    if target_part.is_empty() {
        return active_doc_path
            .map(|p| crate::windows::canonicalize_path(p).unwrap_or_else(|| p.to_path_buf()));
    }
    if !is_safe_relative_target(target_part) {
        return None;
    }

    let root_canon_owned = workspace_root_canonical
        .map(Path::to_path_buf)
        .or_else(|| workspace_root.and_then(crate::windows::canonicalize_path));
    let root_canon = root_canon_owned.as_deref();

    // 1. Active document directory
    if let Some(base_dir) = active_doc_path.and_then(Path::parent)
        && let Some(found) = try_existing_markdown_in_dir(base_dir, target_part, root_canon)
    {
        return Some(found);
    }

    // 2. Workspace root directory
    if let Some(root) = workspace_root
        && let Some(found) = try_existing_markdown_in_dir(root, target_part, root_canon)
    {
        return Some(found);
    }

    // 3. Workspace note index lookup (exact relative_stem, case-insensitive relative_stem,
    //    exact stem, case-insensitive stem).
    let normalized = strip_markdown_ext(&target_part.replace('\\', "/"));
    let normalized_lower = normalized.to_lowercase();
    if let Some(note) = workspace_notes
        .iter()
        .find(|n| n.relative_stem == normalized)
        .or_else(|| {
            workspace_notes
                .iter()
                .find(|n| n.relative_stem.to_lowercase() == normalized_lower)
        })
        .or_else(|| workspace_notes.iter().find(|n| n.stem == normalized))
        .or_else(|| {
            workspace_notes
                .iter()
                .find(|n| n.stem.to_lowercase() == normalized_lower)
        })
        && is_within_root(&note.canonical_path, root_canon)
    {
        return Some(note.canonical_path.clone());
    }

    None
}

#[cfg(test)]
pub(crate) fn resolve_relative_md_to_canonical(
    raw_url: &str,
    source_path: &Path,
    root_canonical: Option<&Path>,
) -> Option<PathBuf> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    if has_uri_scheme(trimmed) {
        return None;
    }
    let path_part = match trimmed.find(['?', '#']) {
        Some(idx) => &trimmed[..idx],
        None => trimmed,
    };
    if path_part.is_empty() || path_part.starts_with("//") {
        return None;
    }
    let rel = Path::new(path_part);
    if rel.is_absolute() || !is_markdown_file(rel) {
        return None;
    }
    let base_dir = source_path.parent()?;
    let resolved = base_dir.join(rel);
    if !resolved.is_file() {
        return None;
    }
    let canon = crate::windows::canonicalize_path(&resolved).unwrap_or(resolved);
    if is_within_root(&canon, root_canonical) {
        Some(canon)
    } else {
        None
    }
}

fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => match normalized.components().next_back() {
                Some(Component::Normal(_)) => {
                    normalized.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => normalized.push(comp.as_os_str()),
            },
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

struct LinkLookupTables {
    by_path: HashMap<PathBuf, PathBuf>,
    by_relative_stem: HashMap<String, PathBuf>,
    by_relative_stem_lower: HashMap<String, PathBuf>,
    by_stem: HashMap<String, PathBuf>,
    by_stem_lower: HashMap<String, PathBuf>,
}

impl LinkLookupTables {
    fn build(notes: &[WorkspaceNote]) -> Self {
        let cap = notes.len();
        let mut by_path = HashMap::with_capacity(cap * 2);
        let mut by_relative_stem = HashMap::with_capacity(cap);
        let mut by_relative_stem_lower = HashMap::with_capacity(cap);
        let mut by_stem = HashMap::with_capacity(cap);
        let mut by_stem_lower = HashMap::with_capacity(cap);

        for note in notes {
            let norm_path = normalize_lexical_path(&note.path);
            by_path
                .entry(norm_path)
                .or_insert_with(|| note.canonical_path.clone());
            let norm_canon = normalize_lexical_path(&note.canonical_path);
            by_path
                .entry(norm_canon)
                .or_insert_with(|| note.canonical_path.clone());
            by_relative_stem
                .entry(note.relative_stem.clone())
                .or_insert_with(|| note.canonical_path.clone());
            by_relative_stem_lower
                .entry(note.relative_stem_lower.clone())
                .or_insert_with(|| note.canonical_path.clone());
            by_stem
                .entry(note.stem.clone())
                .or_insert_with(|| note.canonical_path.clone());
            by_stem_lower
                .entry(note.stem_lower.clone())
                .or_insert_with(|| note.canonical_path.clone());
        }

        Self {
            by_path,
            by_relative_stem,
            by_relative_stem_lower,
            by_stem,
            by_stem_lower,
        }
    }
}

fn try_indexed_markdown_in_dir(
    dir: &Path,
    target: &str,
    root_canonical: Option<&Path>,
    lookup: &LinkLookupTables,
) -> Option<PathBuf> {
    let rel = Path::new(target);
    if is_markdown_file(rel) {
        let cand = normalize_lexical_path(&dir.join(rel));
        if let Some(canon) = lookup.by_path.get(&cand)
            && is_within_root(canon, root_canonical)
        {
            return Some(canon.clone());
        }
        return None;
    }
    for ext in [".md", ".markdown", ".mdx"] {
        let cand = normalize_lexical_path(&dir.join(format!("{target}{ext}")));
        if let Some(canon) = lookup.by_path.get(&cand)
            && is_within_root(canon, root_canonical)
        {
            return Some(canon.clone());
        }
    }
    None
}

fn resolve_wikilink_indexed(
    raw_target: &str,
    source_path: &Path,
    source_canonical: &Path,
    workspace_root: &Path,
    root_canonical: Option<&Path>,
    lookup: &LinkLookupTables,
) -> Option<PathBuf> {
    let (target_part, _heading) = split_target_and_heading(raw_target);
    if target_part.is_empty() {
        return Some(source_canonical.to_path_buf());
    }
    if !is_safe_relative_target(target_part) {
        return None;
    }

    // 1. Active document directory
    if let Some(base_dir) = source_path.parent()
        && let Some(found) =
            try_indexed_markdown_in_dir(base_dir, target_part, root_canonical, lookup)
    {
        return Some(found);
    }

    // 2. Workspace root directory
    if let Some(found) =
        try_indexed_markdown_in_dir(workspace_root, target_part, root_canonical, lookup)
    {
        return Some(found);
    }

    // 3. Indexed workspace note lookup (exact relative_stem, case-insensitive relative_stem,
    //    exact stem, case-insensitive stem).
    let normalized = strip_markdown_ext(&target_part.replace('\\', "/"));
    let normalized_lower = normalized.to_lowercase();
    if let Some(canon) = lookup
        .by_relative_stem
        .get(&normalized)
        .or_else(|| lookup.by_relative_stem_lower.get(&normalized_lower))
        .or_else(|| lookup.by_stem.get(&normalized))
        .or_else(|| lookup.by_stem_lower.get(&normalized_lower))
        && is_within_root(canon, root_canonical)
    {
        return Some(canon.clone());
    }

    None
}

fn resolve_relative_md_indexed(
    raw_url: &str,
    source_path: &Path,
    root_canonical: Option<&Path>,
    lookup: &LinkLookupTables,
) -> Option<PathBuf> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    if has_uri_scheme(trimmed) {
        return None;
    }
    let path_part = match trimmed.find(['?', '#']) {
        Some(idx) => &trimmed[..idx],
        None => trimmed,
    };
    if path_part.is_empty() || path_part.starts_with("//") {
        return None;
    }
    let rel = Path::new(path_part);
    if rel.is_absolute() || !is_markdown_file(rel) {
        return None;
    }
    let base_dir = source_path.parent()?;
    let resolved = normalize_lexical_path(&base_dir.join(rel));
    let canon = lookup.by_path.get(&resolved)?;
    if is_within_root(canon, root_canonical) {
        Some(canon.clone())
    } else {
        None
    }
}

fn sort_backlinks_entries(entries: &mut Vec<BacklinkEntry>) {
    if entries.len() <= 1 {
        return;
    }
    let mut keyed: Vec<(String, BacklinkEntry)> = entries
        .drain(..)
        .map(|entry| (entry.source_relative.to_lowercase(), entry))
        .collect();
    keyed.sort_by(|(a_lower, a), (b_lower, b)| {
        a_lower
            .cmp(b_lower)
            .then_with(|| a.source_relative.cmp(&b.source_relative))
            .then_with(|| a.line_number.cmp(&b.line_number))
            .then_with(|| a.byte_offset.cmp(&b.byte_offset))
    });
    entries.extend(keyed.into_iter().map(|(_, entry)| entry));
}

fn compute_backlinks(
    root: &Path,
    root_canonical: Option<&Path>,
    notes: &[WorkspaceNote],
    outgoing: &HashMap<PathBuf, Vec<OutgoingLink>>,
) -> HashMap<PathBuf, Vec<BacklinkEntry>> {
    let lookup = LinkLookupTables::build(notes);
    let note_by_canon: HashMap<&Path, &WorkspaceNote> = notes
        .iter()
        .map(|n| (n.canonical_path.as_path(), n))
        .collect();

    let mut backlinks: HashMap<PathBuf, Vec<BacklinkEntry>> = HashMap::new();
    for (source_canon, links) in outgoing {
        let Some(source_note) = note_by_canon.get(source_canon.as_path()) else {
            continue;
        };
        let source_name = source_note
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| source_note.relative_path.clone());
        for link in links {
            let target_canon = if link.is_wikilink {
                resolve_wikilink_indexed(
                    &link.raw_target,
                    &source_note.path,
                    source_canon,
                    root,
                    root_canonical,
                    &lookup,
                )
            } else {
                resolve_relative_md_indexed(
                    &link.raw_target,
                    &source_note.path,
                    root_canonical,
                    &lookup,
                )
            };
            let Some(target_canon) = target_canon else {
                continue;
            };
            if &target_canon == source_canon {
                continue;
            }
            backlinks
                .entry(target_canon)
                .or_default()
                .push(BacklinkEntry {
                    source_path: source_note.path.clone(),
                    source_name: source_name.clone(),
                    source_relative: source_note.relative_path.clone(),
                    line_number: link.line_number,
                    byte_offset: link.byte_offset,
                    snippet: link.snippet.clone(),
                });
        }
    }

    for entries in backlinks.values_mut() {
        sort_backlinks_entries(entries);
    }

    backlinks
}

pub(crate) fn normalize_tag_name(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim().trim_start_matches('#').trim();
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.ends_with('/') {
        return None;
    }
    let mut has_non_numeric = false;
    for seg in trimmed.split('/') {
        if seg.is_empty() {
            return None;
        }
        for ch in seg.chars() {
            if ch.is_alphabetic() || ch == '_' {
                has_non_numeric = true;
            } else if ch.is_numeric() || ch == '-' {
                // Allowed, but does not by itself satisfy non-numeric requirement.
            } else {
                return None;
            }
        }
    }
    if !has_non_numeric {
        return None;
    }
    Some((trimmed.to_lowercase(), trimmed.to_owned()))
}

pub(crate) fn tag_matches_filter(tag_normalized: &str, filter_normalized: &str) -> bool {
    if filter_normalized.is_empty() {
        return false;
    }
    tag_normalized == filter_normalized
        || (tag_normalized.starts_with(filter_normalized)
            && tag_normalized.as_bytes().get(filter_normalized.len()) == Some(&b'/'))
}

fn is_valid_tag_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '-' | '/')
}

fn is_valid_tag_left_boundary(prev: Option<char>) -> bool {
    match prev {
        None => true,
        Some(ch) => {
            ch.is_whitespace() || matches!(ch, '(' | '[' | '{' | '（' | '【' | '「' | '《' | ',')
        }
    }
}

fn extract_frontmatter_tags(
    source: &str,
    yaml_start: usize,
    yaml_text: &str,
    line_cursor: &mut LineCursor<'_>,
    out: &mut Vec<TagOccurrence>,
) {
    let mut cursor = 0usize;
    let mut in_tags_block = false;

    while cursor < yaml_text.len() {
        let line_rel_start = cursor;
        let line_rel_end = yaml_text[cursor..]
            .find('\n')
            .map_or(yaml_text.len(), |i| cursor + i);
        cursor = if line_rel_end < yaml_text.len() {
            line_rel_end + 1
        } else {
            yaml_text.len()
        };

        let raw_line = yaml_text[line_rel_start..line_rel_end].trim_end_matches('\r');
        let trimmed_start_len = raw_line.len() - raw_line.trim_start().len();
        let trimmed = raw_line[trimmed_start_len..].trim_end();

        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        if in_tags_block {
            if let Some(after_dash) = trimmed.strip_prefix('-')
                && (after_dash.is_empty() || after_dash.starts_with([' ', '\t']))
            {
                let item_leading = after_dash.len() - after_dash.trim_start().len();
                let item_raw = strip_yaml_inline_comment(after_dash.trim());
                let item_offset =
                    yaml_start + line_rel_start + trimmed_start_len + 1 + item_leading;
                push_yaml_tag_value(source, item_raw, item_offset, line_cursor, out);
                continue;
            }
            // Non-list line ends the block sequence.
            in_tags_block = false;
        }

        // Only top-level keys (indent 0) can start `tags:` / `tag:`.
        if trimmed_start_len != 0 {
            continue;
        }
        let Some((key, rest)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key.trim();
        if !key.eq_ignore_ascii_case("tags") && !key.eq_ignore_ascii_case("tag") {
            continue;
        }

        let rest_leading = rest.len() - rest.trim_start().len();
        let val_start_abs = yaml_start + line_rel_start + key.len() + 1 + rest_leading;
        let value = strip_yaml_inline_comment(rest.trim());
        if value.is_empty() {
            in_tags_block = true;
            continue;
        }

        if let Some(inner) = value.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let inner_start_abs = val_start_abs + 1;
            let mut item_cursor = 0usize;
            for part in inner.split(',') {
                let part_leading = part.len() - part.trim_start().len();
                let part_abs = inner_start_abs + item_cursor + part_leading;
                push_yaml_tag_value(source, part.trim(), part_abs, line_cursor, out);
                item_cursor += part.len() + 1;
            }
        } else if value.contains(',') {
            let mut item_cursor = 0usize;
            for part in value.split(',') {
                let part_leading = part.len() - part.trim_start().len();
                let part_abs = val_start_abs + item_cursor + part_leading;
                push_yaml_tag_value(source, part.trim(), part_abs, line_cursor, out);
                item_cursor += part.len() + 1;
            }
        } else {
            push_yaml_tag_value(source, value, val_start_abs, line_cursor, out);
        }
    }
}

fn strip_yaml_inline_comment(raw: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let bytes = raw.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'#' if !in_single && !in_double && i > 0 && bytes[i - 1].is_ascii_whitespace() => {
                return raw[..i].trim_end();
            }
            _ => {}
        }
    }
    raw.trim()
}

fn push_yaml_tag_value(
    source: &str,
    raw_value: &str,
    raw_offset: usize,
    line_cursor: &mut LineCursor<'_>,
    out: &mut Vec<TagOccurrence>,
) {
    let trimmed = raw_value.trim();
    if trimmed.is_empty() {
        return;
    }
    let (unquoted, quote_shift) = if (trimmed.starts_with('"') && trimmed.ends_with('"'))
        || (trimmed.starts_with('\'') && trimmed.ends_with('\''))
    {
        if trimmed.len() >= 2 {
            (&trimmed[1..trimmed.len() - 1], 1usize)
        } else {
            return;
        }
    } else {
        (trimmed, 0usize)
    };
    let Some((normalized, display)) = normalize_tag_name(unquoted) else {
        return;
    };
    let offset = (raw_offset + quote_shift).min(source.len());
    let byte_end = (offset + unquoted.len()).min(source.len());
    let (line_number, snippet) = line_cursor.line_and_snippet_at(offset);
    out.push(TagOccurrence {
        normalized,
        display,
        line_number,
        byte_offset: offset,
        byte_end,
        snippet,
    });
}

fn extract_inline_tags_from_text_event(
    source: &str,
    text: &str,
    range: std::ops::Range<usize>,
    line_cursor: &mut LineCursor<'_>,
    out: &mut Vec<TagOccurrence>,
) {
    if !text.contains('#') {
        return;
    }
    let safe_start = source.floor_char_boundary(range.start.min(source.len()));
    let safe_end = source.floor_char_boundary(range.end.min(source.len()));
    let exact_slice = source.get(safe_start..safe_end) == Some(text);

    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'#' {
            i += 1;
            continue;
        }
        let prev_char = if i > 0 {
            text[..i].chars().next_back()
        } else if safe_start > 0 {
            source[..safe_start].chars().next_back()
        } else {
            None
        };
        if !is_valid_tag_left_boundary(prev_char) {
            i += 1;
            continue;
        }
        let tag_start = i + 1;
        let mut tag_end = tag_start;
        for (rel_idx, ch) in text[tag_start..].char_indices() {
            if is_valid_tag_char(ch) {
                tag_end = tag_start + rel_idx + ch.len_utf8();
            } else {
                break;
            }
        }
        let raw_tag = &text[tag_start..tag_end];
        let trimmed_tag = raw_tag.trim_end_matches('/');
        let effective_end = tag_start + trimmed_tag.len();
        if let Some((normalized, display)) = normalize_tag_name(trimmed_tag) {
            let (byte_offset, byte_end) = if exact_slice {
                (
                    safe_start + i,
                    (safe_start + effective_end).min(source.len()),
                )
            } else {
                let needle = format!("#{trimmed_tag}");
                if let Some(rel) = source[safe_start..safe_end].find(&needle) {
                    (safe_start + rel, safe_start + rel + needle.len())
                } else {
                    (safe_start, safe_end)
                }
            };
            let (line_number, snippet) = line_cursor.line_and_snippet_at(byte_offset);
            out.push(TagOccurrence {
                normalized,
                display,
                line_number,
                byte_offset,
                byte_end,
                snippet,
            });
        }
        i = effective_end.max(i + 1);
    }
}

fn extract_from_markdown(
    source: &str,
    extract_links: bool,
) -> (Vec<OutgoingLink>, Vec<TagOccurrence>) {
    if source.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let may_have_links = extract_links && source.contains('[');
    let may_have_tags = source.contains('#') || source.starts_with("---");
    if !may_have_links && !may_have_tags {
        return (Vec::new(), Vec::new());
    }

    let mut links = Vec::new();
    let mut tags = Vec::new();
    let mut line_cursor = LineCursor::new(source);
    let mut in_metadata_block = false;
    let mut in_code_block = false;
    let mut in_heading = false;
    let mut autolink_depth = 0usize;

    let parser = Parser::new_ext(source, markdown_options()).into_offset_iter();
    for (event, range) in parser {
        match event {
            Event::Start(Tag::MetadataBlock(MetadataBlockKind::YamlStyle)) => {
                in_metadata_block = true;
            }
            Event::End(TagEnd::MetadataBlock(MetadataBlockKind::YamlStyle)) => {
                in_metadata_block = false;
            }
            Event::Start(Tag::CodeBlock(_)) => {
                in_code_block = true;
            }
            Event::End(TagEnd::CodeBlock) => {
                in_code_block = false;
            }
            Event::Start(Tag::Heading { .. }) => {
                in_heading = true;
            }
            Event::End(TagEnd::Heading(_)) => {
                in_heading = false;
            }
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                ..
            }) => {
                if matches!(link_type, LinkType::Autolink | LinkType::Email) {
                    autolink_depth += 1;
                }
                if may_have_links {
                    let is_wikilink = matches!(link_type, LinkType::WikiLink { .. });
                    let raw_target = dest_url.into_string();
                    if is_wikilink || !has_uri_scheme(&raw_target) {
                        let offset = range.start.min(source.len());
                        let (line_number, snippet) = line_cursor.line_and_snippet_at(offset);
                        links.push(OutgoingLink {
                            raw_target,
                            is_wikilink,
                            line_number,
                            byte_offset: offset,
                            snippet,
                        });
                    }
                }
            }
            Event::End(TagEnd::Link) => {
                autolink_depth = autolink_depth.saturating_sub(1);
            }
            Event::Text(text) if may_have_tags => {
                if in_metadata_block {
                    extract_frontmatter_tags(
                        source,
                        range.start,
                        &text,
                        &mut line_cursor,
                        &mut tags,
                    );
                } else if !in_code_block && !in_heading && autolink_depth == 0 {
                    extract_inline_tags_from_text_event(
                        source,
                        &text,
                        range,
                        &mut line_cursor,
                        &mut tags,
                    );
                }
            }
            _ => {}
        }
    }
    (links, tags)
}

pub(crate) fn extract_links_and_tags_from_markdown(
    source: &str,
) -> (Vec<OutgoingLink>, Vec<TagOccurrence>) {
    extract_from_markdown(source, true)
}

pub(crate) fn extract_tags_from_markdown(source: &str) -> Vec<TagOccurrence> {
    extract_from_markdown(source, false).1
}

struct LineCursor<'a> {
    source: &'a str,
    last_offset: usize,
    line_number: usize,
}

impl<'a> LineCursor<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            last_offset: 0,
            line_number: 1,
        }
    }

    fn line_and_snippet_at(&mut self, byte_offset: usize) -> (usize, String) {
        let safe_offset = self
            .source
            .floor_char_boundary(byte_offset.min(self.source.len()));
        let line_start = self.source[..safe_offset].rfind('\n').map_or(0, |i| i + 1);
        let line_end = self.source[safe_offset..]
            .find('\n')
            .map_or(self.source.len(), |i| safe_offset + i);
        let line_number = self.line_number_at_line_start(line_start);
        let raw_line = self.source[line_start..line_end].trim();
        let snippet = if raw_line.chars().count() > MAX_SNIPPET_CHARS {
            let mut s: String = raw_line.chars().take(MAX_SNIPPET_CHARS).collect();
            s.push('…');
            s
        } else {
            raw_line.to_owned()
        };
        (line_number, snippet)
    }

    fn line_number_at_line_start(&mut self, line_start: usize) -> usize {
        match line_start.cmp(&self.last_offset) {
            std::cmp::Ordering::Greater => {
                self.line_number += self.source[self.last_offset..line_start]
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .count();
                self.last_offset = line_start;
            }
            std::cmp::Ordering::Less => {
                self.line_number -= self.source[line_start..self.last_offset]
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .count();
                self.last_offset = line_start;
            }
            std::cmp::Ordering::Equal => {}
        }
        self.line_number
    }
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

fn build_workspace_note(root: &Path, path: PathBuf, canonical_path: PathBuf) -> WorkspaceNote {
    let relative_path = normalized_relative_path(root, &path);
    let relative_stem = strip_markdown_ext(&relative_path);
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| relative_path.clone());
    let stem = strip_markdown_ext(&file_name);
    let stem_lower = stem.to_lowercase();
    let relative_stem_lower = relative_stem.to_lowercase();
    let relative_path_lower = relative_path.to_lowercase();
    WorkspaceNote {
        path,
        canonical_path,
        relative_path,
        stem,
        relative_stem,
        stem_lower,
        relative_stem_lower,
        relative_path_lower,
    }
}

fn sort_workspace_notes(notes: &mut [WorkspaceNote]) {
    notes.sort_by(|a, b| {
        a.relative_path_lower
            .cmp(&b.relative_path_lower)
            .then_with(|| a.relative_path.cmp(&b.relative_path))
    });
}

fn insert_or_update_workspace_note(notes: &mut Vec<WorkspaceNote>, note: WorkspaceNote) {
    if let Some(pos) = notes
        .iter()
        .position(|n| n.canonical_path == note.canonical_path)
    {
        if notes[pos].relative_path == note.relative_path {
            notes[pos] = note;
            return;
        }
        notes.remove(pos);
    }
    let insert_idx = notes.partition_point(|existing| {
        existing
            .relative_path_lower
            .cmp(&note.relative_path_lower)
            .then_with(|| existing.relative_path.cmp(&note.relative_path))
            .is_lt()
    });
    notes.insert(insert_idx, note);
}

fn read_markdown_capped(path: &Path, max_bytes: u64) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

pub(crate) struct LinkIndexFullScanJob {
    pub(crate) window_key: String,
    pub(crate) root: PathBuf,
    pub(crate) index_gen: u64,
    pub(crate) max_files: usize,
    pub(crate) max_file_bytes: u64,
    pub(crate) wake_handle: Option<rune::AppHandle<State>>,
}

pub(crate) struct LinkIndexFileRefreshJob {
    pub(crate) window_key: String,
    pub(crate) root: PathBuf,
    pub(crate) file_path: PathBuf,
    pub(crate) canonical_path: Option<PathBuf>,
    pub(crate) index_gen: u64,
    pub(crate) max_file_bytes: u64,
    pub(crate) wake_handle: Option<rune::AppHandle<State>>,
}

pub(crate) fn compute_tag_tree(
    notes: &[WorkspaceNote],
    file_tags: &HashMap<PathBuf, Vec<TagOccurrence>>,
) -> (Vec<TagTreeNode>, usize) {
    #[derive(Default)]
    struct BuilderNode<'a> {
        full_normalized: String,
        segment: String,
        full_display: String,
        direct_notes: Vec<(&'a str, TagNoteEntry)>,
        unique_note_canons: HashSet<&'a Path>,
        children: BTreeMap<String, BuilderNode<'a>>,
    }

    impl BuilderNode<'_> {
        fn into_tree(self) -> TagTreeNode {
            let mut direct_notes = self.direct_notes;
            direct_notes.sort_by(|(a_lower, a), (b_lower, b)| {
                a_lower
                    .cmp(b_lower)
                    .then_with(|| a.note_relative.cmp(&b.note_relative))
                    .then_with(|| a.line_number.cmp(&b.line_number))
                    .then_with(|| a.byte_offset.cmp(&b.byte_offset))
            });
            let direct_notes = direct_notes.into_iter().map(|(_, entry)| entry).collect();
            let children: Vec<TagTreeNode> = self
                .children
                .into_values()
                .map(BuilderNode::into_tree)
                .collect();
            TagTreeNode {
                full_normalized: self.full_normalized,
                segment: self.segment,
                full_display: self.full_display,
                direct_notes,
                total_note_count: self.unique_note_canons.len(),
                children,
            }
        }
    }

    let mut roots: BTreeMap<String, BuilderNode<'_>> = BTreeMap::new();
    let mut distinct_tags: HashSet<&str> = HashSet::new();

    for note in notes {
        let Some(tags) = file_tags.get(&note.canonical_path) else {
            continue;
        };
        let note_name = note
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| note.relative_path.clone());
        // Track the first occurrence per exact normalized tag in this note so each note
        // appears at most once in a tag's direct_notes list.
        let mut seen_exact_in_note: HashSet<&str> = HashSet::new();
        for occ in tags {
            let is_first_for_exact = seen_exact_in_note.insert(occ.normalized.as_str());
            distinct_tags.insert(occ.normalized.as_str());

            let norm_segs: Vec<&str> = occ.normalized.split('/').collect();
            let disp_segs: Vec<&str> = occ.display.split('/').collect();
            let mut current_map = &mut roots;
            let mut acc_norm = String::new();
            let mut acc_disp = String::new();

            for (idx, &seg_norm) in norm_segs.iter().enumerate() {
                let seg_disp = disp_segs.get(idx).copied().unwrap_or(seg_norm);
                if !acc_norm.is_empty() {
                    acc_norm.push('/');
                    acc_disp.push('/');
                }
                acc_norm.push_str(seg_norm);
                acc_disp.push_str(seg_disp);

                let node = current_map
                    .entry(seg_norm.to_owned())
                    .or_insert_with(|| BuilderNode {
                        full_normalized: acc_norm.clone(),
                        segment: seg_disp.to_owned(),
                        full_display: acc_disp.clone(),
                        ..BuilderNode::default()
                    });
                node.unique_note_canons
                    .insert(note.canonical_path.as_path());
                if idx + 1 == norm_segs.len() && is_first_for_exact {
                    node.direct_notes.push((
                        note.relative_path_lower.as_str(),
                        TagNoteEntry {
                            note_path: note.path.clone(),
                            note_canonical: note.canonical_path.clone(),
                            note_name: note_name.clone(),
                            note_relative: note.relative_path.clone(),
                            line_number: occ.line_number,
                            byte_offset: occ.byte_offset,
                            snippet: occ.snippet.clone(),
                        },
                    ));
                }
                current_map = &mut node.children;
            }
        }
    }

    let total_unique_tags = distinct_tags.len();
    let tag_tree = roots.into_values().map(BuilderNode::into_tree).collect();
    (tag_tree, total_unique_tags)
}

pub(crate) enum LinkIndexResult {
    FullScan {
        window_key: String,
        root: PathBuf,
        root_canonical: Option<PathBuf>,
        index_gen: u64,
        notes: Vec<WorkspaceNote>,
        outgoing: HashMap<PathBuf, Vec<OutgoingLink>>,
        backlinks: HashMap<PathBuf, Vec<BacklinkEntry>>,
        file_tags: HashMap<PathBuf, Vec<TagOccurrence>>,
        tag_tree: Vec<TagTreeNode>,
        total_unique_tags: usize,
        truncated: bool,
    },
    FileRefresh {
        window_key: String,
        root: PathBuf,
        index_gen: u64,
        note: Option<WorkspaceNote>,
        removed_path: Option<PathBuf>,
        removed_canonical: Option<PathBuf>,
        links: Vec<OutgoingLink>,
        backlinks: Option<HashMap<PathBuf, Vec<BacklinkEntry>>>,
        tags: Vec<TagOccurrence>,
        tag_tree: Option<(Vec<TagTreeNode>, usize)>,
    },
    PruneDeletedPath {
        window_key: String,
        root: PathBuf,
        index_gen: u64,
        backlinks: Option<HashMap<PathBuf, Vec<BacklinkEntry>>>,
        tag_tree: Option<(Vec<TagTreeNode>, usize)>,
    },
}

pub(crate) struct RetiredLinkIndexData {
    #[allow(dead_code)]
    notes: Vec<WorkspaceNote>,
    #[allow(dead_code)]
    outgoing: HashMap<PathBuf, Vec<OutgoingLink>>,
    #[allow(dead_code)]
    backlinks: HashMap<PathBuf, Vec<BacklinkEntry>>,
    #[allow(dead_code)]
    path_to_canonical: HashMap<PathBuf, PathBuf>,
    #[allow(dead_code)]
    file_tags: HashMap<PathBuf, Vec<TagOccurrence>>,
    #[allow(dead_code)]
    tag_tree: Vec<TagTreeNode>,
}

struct WorkerWorkspaceState {
    root: PathBuf,
    root_canonical: Option<PathBuf>,
    index_gen: u64,
    notes: Vec<WorkspaceNote>,
    outgoing: HashMap<PathBuf, Vec<OutgoingLink>>,
    file_tags: HashMap<PathBuf, Vec<TagOccurrence>>,
}

type WorkerStateCache = Arc<Mutex<HashMap<String, WorkerWorkspaceState>>>;

enum LinkWorkerJob {
    FullScan {
        job: LinkIndexFullScanJob,
        cache: WorkerStateCache,
    },
    RefreshFile {
        job: LinkIndexFileRefreshJob,
        cache: WorkerStateCache,
    },
    PruneDeletedPath {
        window_key: String,
        root: PathBuf,
        index_gen: u64,
        deleted_path: PathBuf,
        deleted_canonical: Option<PathBuf>,
        wake_handle: Option<rune::AppHandle<State>>,
        cache: WorkerStateCache,
    },
    ClearWindow {
        window_key: String,
        cache: WorkerStateCache,
    },
    RetireData(RetiredLinkIndexData),
}

struct LinkIndexPolicy;

impl WorkerPolicy for LinkIndexPolicy {
    type Queue = VecDeque<LinkWorkerJob>;
    type Job = LinkWorkerJob;
    type EnqueueOutput = ();
    type Result = LinkIndexResult;
    type Wake = Option<rune::AppHandle<State>>;

    const THREAD_NAME: &'static str = "mdx-link-index";
    const CLEAR_PENDING_ON_DROP: bool = true;
    const WAKE_ON_FALLBACK: bool = true;

    fn enqueue(queue: &mut Self::Queue, mut job: Self::Job) {
        match &mut job {
            LinkWorkerJob::FullScan { job: scan, .. } => {
                // Drop any older pending jobs for this window.
                queue.retain(|existing| match existing {
                    LinkWorkerJob::FullScan { job: other, .. } => {
                        other.window_key != scan.window_key
                    }
                    LinkWorkerJob::RefreshFile { job: other, .. } => {
                        other.window_key != scan.window_key
                    }
                    LinkWorkerJob::PruneDeletedPath { window_key, .. } => {
                        window_key != &scan.window_key
                    }
                    LinkWorkerJob::ClearWindow { window_key, .. } => window_key != &scan.window_key,
                    LinkWorkerJob::RetireData(_) => true,
                });
            }
            LinkWorkerJob::RefreshFile { job: rf, .. } => {
                let mut preserved_canon = None;
                queue.retain(|existing| match existing {
                    LinkWorkerJob::RefreshFile { job: other, .. }
                        if other.window_key == rf.window_key
                            && other.file_path == rf.file_path
                            && other.index_gen == rf.index_gen =>
                    {
                        if preserved_canon.is_none() {
                            preserved_canon = other.canonical_path.clone();
                        }
                        false
                    }
                    _ => true,
                });
                if rf.canonical_path.is_none() {
                    rf.canonical_path = preserved_canon;
                }
            }
            LinkWorkerJob::PruneDeletedPath { .. } => {}
            LinkWorkerJob::ClearWindow { window_key, .. } => {
                queue.retain(|existing| match existing {
                    LinkWorkerJob::FullScan { job: other, .. } => &other.window_key != window_key,
                    LinkWorkerJob::RefreshFile { job: other, .. } => {
                        &other.window_key != window_key
                    }
                    LinkWorkerJob::PruneDeletedPath {
                        window_key: other, ..
                    } => other != window_key,
                    LinkWorkerJob::ClearWindow {
                        window_key: other, ..
                    } => other != window_key,
                    LinkWorkerJob::RetireData(_) => true,
                });
            }
            LinkWorkerJob::RetireData(_) => {}
        }
        queue.push_back(job);
    }

    fn execute(job: Self::Job) -> Option<(Self::Result, Self::Wake)> {
        execute_link_job(job)
    }

    fn wake(wake: Self::Wake) {
        if let Some(handle) = wake {
            handle.update_if(|s, _| s.apply_completed_link_index());
        }
    }
}

#[derive(Default)]
pub(crate) struct LinkIndexWorker {
    worker: SingleThreadWorker<LinkIndexPolicy>,
    cache: WorkerStateCache,
}

impl LinkIndexWorker {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn enqueue_full_scan(&mut self, job: LinkIndexFullScanJob) {
        self.worker.enqueue(LinkWorkerJob::FullScan {
            job,
            cache: Arc::clone(&self.cache),
        });
    }

    pub(crate) fn enqueue_file_refresh(&mut self, job: LinkIndexFileRefreshJob) {
        self.worker.enqueue(LinkWorkerJob::RefreshFile {
            job,
            cache: Arc::clone(&self.cache),
        });
    }

    pub(crate) fn prune_deleted_path(
        &mut self,
        window_key: &str,
        root: PathBuf,
        index_gen: u64,
        deleted_path: PathBuf,
        deleted_canonical: Option<PathBuf>,
        wake_handle: Option<rune::AppHandle<State>>,
    ) {
        self.worker.enqueue(LinkWorkerJob::PruneDeletedPath {
            window_key: window_key.to_owned(),
            root,
            index_gen,
            deleted_path,
            deleted_canonical,
            wake_handle,
            cache: Arc::clone(&self.cache),
        });
    }

    pub(crate) fn clear_window(&mut self, window_key: &str) {
        if self.worker.has_pending_or_in_flight() {
            self.worker.enqueue(LinkWorkerJob::ClearWindow {
                window_key: window_key.to_owned(),
                cache: Arc::clone(&self.cache),
            });
        } else {
            let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.remove(window_key);
        }
    }

    pub(crate) fn retire_data(&mut self, data: RetiredLinkIndexData) {
        self.worker.enqueue(LinkWorkerJob::RetireData(data));
    }

    pub(crate) fn drain_completed(&self) -> Vec<LinkIndexResult> {
        self.worker.drain_completed()
    }

    pub(crate) fn has_pending_or_in_flight(&self) -> bool {
        self.worker.has_pending_or_in_flight()
    }

    #[cfg(test)]
    pub(crate) fn flush(&self) {
        self.worker.flush();
    }

    #[cfg(test)]
    pub(crate) fn last_worker_thread_id(&self) -> Option<std::thread::ThreadId> {
        self.worker.last_worker_thread_id()
    }

    #[cfg(test)]
    pub(crate) fn cached_window_count(&self) -> usize {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    #[cfg(test)]
    pub(crate) fn cached_window_meta(&self, window_key: &str) -> Option<(PathBuf, u64, usize)> {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(window_key)
            .map(|state| (state.root.clone(), state.index_gen, state.notes.len()))
    }
}

fn prune_worker_workspace_state(
    state: &mut WorkerWorkspaceState,
    deleted_path: &Path,
    deleted_canonical: Option<&Path>,
) -> bool {
    let deleted_canonical = deleted_canonical.filter(|&dc| dc != deleted_path);
    let mut removed_canons = Vec::new();
    let before = state.notes.len();
    state.notes.retain(|n| {
        let same_path = n.canonical_path == n.path;
        let matches_raw = crate::folder_tree::path_matches_or_descends(&n.path, deleted_path)
            || (!same_path
                && crate::folder_tree::path_matches_or_descends(&n.canonical_path, deleted_path));
        let matches_canon = !matches_raw
            && deleted_canonical.is_some_and(|dc| {
                crate::folder_tree::path_matches_or_descends(&n.canonical_path, dc)
                    || (!same_path && crate::folder_tree::path_matches_or_descends(&n.path, dc))
            });
        if matches_raw || matches_canon {
            removed_canons.push(n.canonical_path.clone());
            false
        } else {
            true
        }
    });
    let outgoing_before = state.outgoing.len();
    let tags_before = state.file_tags.len();
    let mut surviving_canons: HashSet<&Path> = HashSet::with_capacity(state.notes.len());
    surviving_canons.extend(state.notes.iter().map(|n| n.canonical_path.as_path()));
    for canon in removed_canons {
        if !surviving_canons.contains(canon.as_path()) {
            state.outgoing.remove(&canon);
            state.file_tags.remove(&canon);
        }
    }
    state.outgoing.retain(|k, _| {
        !(crate::folder_tree::path_matches_or_descends(k, deleted_path)
            || deleted_canonical
                .is_some_and(|dc| crate::folder_tree::path_matches_or_descends(k, dc)))
            || surviving_canons.contains(k.as_path())
    });
    state.file_tags.retain(|k, _| {
        !(crate::folder_tree::path_matches_or_descends(k, deleted_path)
            || deleted_canonical
                .is_some_and(|dc| crate::folder_tree::path_matches_or_descends(k, dc)))
            || surviving_canons.contains(k.as_path())
    });
    state.notes.len() != before
        || state.outgoing.len() != outgoing_before
        || state.file_tags.len() != tags_before
}

fn execute_link_job(
    job: LinkWorkerJob,
) -> Option<(LinkIndexResult, Option<rune::AppHandle<State>>)> {
    match job {
        LinkWorkerJob::RetireData(data) => {
            drop(data);
            None
        }
        LinkWorkerJob::PruneDeletedPath {
            window_key,
            root,
            index_gen,
            deleted_path,
            deleted_canonical,
            wake_handle,
            cache,
        } => {
            let computed = {
                let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(state) = guard.get_mut(&window_key)
                    && state.root == root
                    && state.index_gen == index_gen
                {
                    let pruned = prune_worker_workspace_state(
                        state,
                        &deleted_path,
                        deleted_canonical.as_deref(),
                    );
                    if !pruned {
                        return None;
                    }
                    let backlinks = compute_backlinks(
                        &state.root,
                        state.root_canonical.as_deref(),
                        &state.notes,
                        &state.outgoing,
                    );
                    let tag_tree = compute_tag_tree(&state.notes, &state.file_tags);
                    Some((backlinks, tag_tree))
                } else {
                    None
                }
            };
            let (backlinks, tag_tree) = match computed {
                Some((backlinks, tag_tree)) => (Some(backlinks), Some(tag_tree)),
                None => (None, None),
            };
            Some((
                LinkIndexResult::PruneDeletedPath {
                    window_key,
                    root,
                    index_gen,
                    backlinks,
                    tag_tree,
                },
                wake_handle,
            ))
        }
        LinkWorkerJob::ClearWindow { window_key, cache } => {
            let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&window_key);
            None
        }
        LinkWorkerJob::FullScan { job: scan, cache } => {
            let root_canonical = crate::windows::canonicalize_path(&scan.root);
            let mut notes = Vec::new();
            let mut outgoing = HashMap::new();
            let mut file_tags = HashMap::new();
            let mut truncated = false;

            if let Ok(outcome) = scan_recursive_files(&scan.root, false, scan.max_files) {
                truncated = outcome.truncated;
                for file in outcome.files {
                    if !file.is_markdown {
                        continue;
                    }
                    let is_symlink = std::fs::symlink_metadata(&file.path)
                        .is_ok_and(|meta| meta.file_type().is_symlink());
                    let Some(canon) = (if is_symlink {
                        crate::windows::canonicalize_path(&file.path)
                    } else {
                        file.canonical_path
                            .or_else(|| crate::windows::canonicalize_path(&file.path))
                    }) else {
                        continue;
                    };
                    if !is_within_root(&canon, root_canonical.as_deref()) {
                        continue;
                    }
                    let (links, tags) = read_markdown_capped(&file.path, scan.max_file_bytes)
                        .map(|content| extract_links_and_tags_from_markdown(&content))
                        .unwrap_or_default();
                    let note = build_workspace_note(&scan.root, file.path, canon.clone());
                    notes.push(note);
                    outgoing.insert(canon.clone(), links);
                    if !tags.is_empty() {
                        file_tags.insert(canon, tags);
                    }
                }
                sort_workspace_notes(&mut notes);
            }

            let backlinks =
                compute_backlinks(&scan.root, root_canonical.as_deref(), &notes, &outgoing);
            let (tag_tree, total_unique_tags) = compute_tag_tree(&notes, &file_tags);

            {
                let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                guard.insert(
                    scan.window_key.clone(),
                    WorkerWorkspaceState {
                        root: scan.root.clone(),
                        root_canonical: root_canonical.clone(),
                        index_gen: scan.index_gen,
                        notes: notes.clone(),
                        outgoing: outgoing.clone(),
                        file_tags: file_tags.clone(),
                    },
                );
            }

            Some((
                LinkIndexResult::FullScan {
                    window_key: scan.window_key,
                    root: scan.root,
                    root_canonical,
                    index_gen: scan.index_gen,
                    notes,
                    outgoing,
                    backlinks,
                    file_tags,
                    tag_tree,
                    total_unique_tags,
                    truncated,
                },
                scan.wake_handle,
            ))
        }
        LinkWorkerJob::RefreshFile { job: rf, cache } => {
            let root_canonical = crate::windows::canonicalize_path(&rf.root);
            if !rf.file_path.is_file() || !is_markdown_file(&rf.file_path) {
                let removed_canonical = rf
                    .canonical_path
                    .or_else(|| canonicalize_or_parent_path(&rf.file_path));
                let computed = {
                    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(state) = guard.get_mut(&rf.window_key)
                        && state.root == rf.root
                        && state.index_gen == rf.index_gen
                    {
                        let mut removed_canons = Vec::new();
                        state.notes.retain(|n| {
                            let matches_canon = removed_canonical
                                .as_deref()
                                .is_some_and(|rc| n.canonical_path == rc || n.path == rc);
                            let matches_raw =
                                n.path == rf.file_path || n.canonical_path == rf.file_path;
                            if matches_canon || matches_raw {
                                removed_canons.push(n.canonical_path.clone());
                                false
                            } else {
                                true
                            }
                        });
                        for canon in removed_canons {
                            if !state.notes.iter().any(|n| n.canonical_path == canon) {
                                state.outgoing.remove(&canon);
                                state.file_tags.remove(&canon);
                            }
                        }
                        if let Some(rc) = removed_canonical.as_deref()
                            && !state.notes.iter().any(|n| n.canonical_path == rc)
                        {
                            state.outgoing.remove(rc);
                            state.file_tags.remove(rc);
                        }
                        if !state.notes.iter().any(|n| n.canonical_path == rf.file_path) {
                            state.outgoing.remove(&rf.file_path);
                            state.file_tags.remove(&rf.file_path);
                        }
                        let backlinks = compute_backlinks(
                            &state.root,
                            state.root_canonical.as_deref(),
                            &state.notes,
                            &state.outgoing,
                        );
                        let tag_tree = compute_tag_tree(&state.notes, &state.file_tags);
                        Some((backlinks, tag_tree))
                    } else {
                        None
                    }
                };
                let (backlinks, tag_tree) = match computed {
                    Some((backlinks, tag_tree)) => (Some(backlinks), Some(tag_tree)),
                    None => (None, None),
                };
                return Some((
                    LinkIndexResult::FileRefresh {
                        window_key: rf.window_key,
                        root: rf.root,
                        index_gen: rf.index_gen,
                        note: None,
                        removed_path: Some(rf.file_path),
                        removed_canonical,
                        links: Vec::new(),
                        backlinks,
                        tags: Vec::new(),
                        tag_tree,
                    },
                    rf.wake_handle,
                ));
            }

            let Some(canon) =
                crate::windows::canonicalize_path(&rf.file_path).or(rf.canonical_path)
            else {
                return Some((
                    LinkIndexResult::FileRefresh {
                        window_key: rf.window_key,
                        root: rf.root,
                        index_gen: rf.index_gen,
                        note: None,
                        removed_path: None,
                        removed_canonical: None,
                        links: Vec::new(),
                        backlinks: None,
                        tags: Vec::new(),
                        tag_tree: None,
                    },
                    rf.wake_handle,
                ));
            };
            if !is_within_root(&canon, root_canonical.as_deref()) {
                return Some((
                    LinkIndexResult::FileRefresh {
                        window_key: rf.window_key,
                        root: rf.root,
                        index_gen: rf.index_gen,
                        note: None,
                        removed_path: None,
                        removed_canonical: None,
                        links: Vec::new(),
                        backlinks: None,
                        tags: Vec::new(),
                        tag_tree: None,
                    },
                    rf.wake_handle,
                ));
            }
            let (links, tags) = read_markdown_capped(&rf.file_path, rf.max_file_bytes)
                .map(|content| extract_links_and_tags_from_markdown(&content))
                .unwrap_or_default();
            let note_path = if rf.file_path.starts_with(&rf.root) {
                rf.file_path
            } else if let Some(rel) = root_canonical
                .as_deref()
                .and_then(|rc| canon.strip_prefix(rc).ok())
            {
                rf.root.join(rel)
            } else {
                rf.file_path
            };
            let note = build_workspace_note(&rf.root, note_path, canon.clone());
            let computed = {
                let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(state) = guard.get_mut(&rf.window_key)
                    && state.root == rf.root
                    && state.index_gen == rf.index_gen
                {
                    insert_or_update_workspace_note(&mut state.notes, note.clone());
                    state.outgoing.insert(canon.clone(), links.clone());
                    if tags.is_empty() {
                        state.file_tags.remove(&canon);
                    } else {
                        state.file_tags.insert(canon, tags.clone());
                    }
                    let backlinks = compute_backlinks(
                        &state.root,
                        state.root_canonical.as_deref(),
                        &state.notes,
                        &state.outgoing,
                    );
                    let tag_tree = compute_tag_tree(&state.notes, &state.file_tags);
                    Some((backlinks, tag_tree))
                } else {
                    None
                }
            };
            let (backlinks, tag_tree) = match computed {
                Some((backlinks, tag_tree)) => (Some(backlinks), Some(tag_tree)),
                None => (None, None),
            };
            Some((
                LinkIndexResult::FileRefresh {
                    window_key: rf.window_key,
                    root: rf.root,
                    index_gen: rf.index_gen,
                    note: Some(note),
                    removed_path: None,
                    removed_canonical: None,
                    links,
                    backlinks,
                    tags,
                    tag_tree,
                },
                rf.wake_handle,
            ))
        }
    }
}

fn canonicalize_or_parent_path(path: &Path) -> Option<PathBuf> {
    if let Some(canon) = crate::windows::canonicalize_path(path) {
        return Some(canon);
    }
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty())?;
    let name = path.file_name()?;
    let parent_canon = crate::windows::canonicalize_path(parent)?;
    Some(parent_canon.join(name))
}
// ---------------------------------------------------------------------------
// Wiki-link autocomplete (`[[`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WikiLinkQuery {
    pub(crate) trigger_start: usize,
    pub(crate) caret: usize,
    pub(crate) query: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WikiLinkCandidate {
    pub(crate) note: WorkspaceNote,
    pub(crate) insert_target: String,
}

pub(crate) fn active_wikilink_query(
    text: &str,
    anchor: usize,
    focus: usize,
) -> Option<WikiLinkQuery> {
    if anchor != focus {
        return None;
    }
    let caret = text.floor_char_boundary(focus);
    let before = &text[..caret];
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let line_prefix = &before[line_start..];
    let open_rel = line_prefix.rfind("[[")?;
    let query = &line_prefix[open_rel + 2..];
    if query.contains(']') || query.contains('[') || query.contains('|') {
        return None;
    }
    Some(WikiLinkQuery {
        trigger_start: line_start + open_rel,
        caret,
        query: query.to_owned(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ScoredWikiLinkCandidate<'a> {
    rank: u8,
    is_self: bool,
    stem_lower: &'a str,
    relative_path_lower: &'a str,
    note_idx: usize,
}

impl Ord for ScoredWikiLinkCandidate<'_> {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        // BinaryHeap is a max-heap, so ordering worse candidates as Greater
        // keeps the worst of the top-K at the root for O(1) rejection and
        // makes `into_sorted_vec()` return items in exact best-first order.
        self.rank
            .cmp(&other.rank)
            .then_with(|| self.is_self.cmp(&other.is_self))
            .then_with(|| self.stem_lower.cmp(other.stem_lower))
            .then_with(|| self.relative_path_lower.cmp(other.relative_path_lower))
            .then_with(|| self.note_idx.cmp(&other.note_idx))
    }
}

impl PartialOrd for ScoredWikiLinkCandidate<'_> {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[inline]
fn push_top_k_wikilink<'a>(
    heap: &mut BinaryHeap<ScoredWikiLinkCandidate<'a>>,
    item: ScoredWikiLinkCandidate<'a>,
) {
    if heap.len() < MAX_WIKILINK_CANDIDATES {
        heap.push(item);
    } else if let Some(mut worst) = heap.peek_mut()
        && item < *worst
    {
        *worst = item;
    }
}

fn filter_wikilink_candidates_with_stem_counts(
    notes: &[WorkspaceNote],
    query: &str,
    active_canonical: Option<&Path>,
    stem_count: impl Fn(&str) -> usize,
) -> Vec<WikiLinkCandidate> {
    let q = query.trim().to_lowercase();
    let mut top_k: BinaryHeap<ScoredWikiLinkCandidate<'_>> =
        BinaryHeap::with_capacity(MAX_WIKILINK_CANDIDATES);

    for (note_idx, note) in notes.iter().enumerate() {
        let rank = if q.is_empty() || note.stem_lower.starts_with(&q) {
            0
        } else if note.stem_lower.contains(&q) {
            1
        } else if note.relative_stem_lower.contains(&q) {
            2
        } else {
            continue;
        };
        let is_self = active_canonical.is_some_and(|p| p == note.canonical_path.as_path());
        push_top_k_wikilink(
            &mut top_k,
            ScoredWikiLinkCandidate {
                rank,
                is_self,
                stem_lower: note.stem_lower.as_str(),
                relative_path_lower: note.relative_path_lower.as_str(),
                note_idx,
            },
        );
    }

    top_k
        .into_sorted_vec()
        .into_iter()
        .map(|entry| {
            let note = &notes[entry.note_idx];
            let insert_target = if stem_count(&note.stem_lower) <= 1 {
                note.stem.clone()
            } else {
                note.relative_stem.clone()
            };
            WikiLinkCandidate {
                note: note.clone(),
                insert_target,
            }
        })
        .collect()
}

#[cfg(test)]
pub(crate) fn filter_wikilink_candidates(
    notes: &[WorkspaceNote],
    query: &str,
    active_canonical: Option<&Path>,
) -> Vec<WikiLinkCandidate> {
    let mut stem_counts: HashMap<&str, usize> = HashMap::with_capacity(notes.len());
    for note in notes {
        *stem_counts.entry(note.stem_lower.as_str()).or_insert(0) += 1;
    }
    filter_wikilink_candidates_with_stem_counts(notes, query, active_canonical, |stem_lower| {
        stem_counts.get(stem_lower).copied().unwrap_or(0)
    })
}

pub(crate) fn active_doc_wikilink_query(s: &State) -> Option<(Option<u64>, WikiLinkQuery)> {
    let doc = s.active_document()?;
    match doc.mode {
        DocumentMode::Preview => {
            let block_id = doc.focused_block?;
            let q = doc
                .blocks
                .with_block_by_id(block_id, doc.focused_block, |block| {
                    let edit = block.rich_edit()?;
                    active_wikilink_query(&edit.text, edit.anchor, edit.focus)
                })
                .flatten()?;
            if doc.wikilink_dismissed == Some((Some(block_id), q.trigger_start)) {
                return None;
            }
            Some((Some(block_id), q))
        }
        DocumentMode::Source => {
            if !doc.edit.focused {
                return None;
            }
            let q = active_wikilink_query(&doc.edit.text, doc.edit.anchor, doc.edit.focus)?;
            if doc.wikilink_dismissed == Some((None, q.trigger_start)) {
                return None;
            }
            Some((None, q))
        }
        DocumentMode::Split => {
            if doc.edit.focused {
                let q = active_wikilink_query(&doc.edit.text, doc.edit.anchor, doc.edit.focus)?;
                if doc.wikilink_dismissed == Some((None, q.trigger_start)) {
                    return None;
                }
                return Some((None, q));
            }
            let block_id = doc.focused_block?;
            let q = doc
                .blocks
                .with_block_by_id(block_id, doc.focused_block, |block| {
                    let edit = block.rich_edit()?;
                    active_wikilink_query(&edit.text, edit.anchor, edit.focus)
                })
                .flatten()?;
            if doc.wikilink_dismissed == Some((Some(block_id), q.trigger_start)) {
                return None;
            }
            Some((Some(block_id), q))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ActiveWikiLinkPopup {
    /// `Some(block_id)` when open for a rich preview block, `None` when open for the source editor.
    pub(crate) block_id: Option<u64>,
    /// Index of the currently highlighted option, if any candidates match.
    pub(crate) active_option: Option<usize>,
}

pub(crate) fn active_wikilink_popup(s: &State) -> Option<ActiveWikiLinkPopup> {
    s.folder_tree.root.as_ref()?;
    let (block_id, query) = active_doc_wikilink_query(s)?;
    let doc = s.active_document()?;
    let candidates = s
        .folder_tree
        .link_index
        .filtered_candidates(&query.query, doc.canonical_path());
    let active_option = if candidates.is_empty() {
        None
    } else {
        Some(doc.wikilink_selected.min(candidates.len() - 1))
    };
    Some(ActiveWikiLinkPopup {
        block_id,
        active_option,
    })
}

pub(crate) fn wikilink_autocomplete_overlay(s: &State, k: &Kit, overlays: &mut Vec<El>) {
    if s.folder_tree.root.is_none() {
        return;
    }
    let Some((block_id, query)) = active_doc_wikilink_query(s) else {
        return;
    };
    let Some(doc) = s.active_document() else {
        return;
    };

    let lang = s.appearance.language;
    let t = strings(lang);
    let c = &k.c;
    let hairline = k.alpha(c.text_base, if k.dark { 0.16 } else { 0.10 });
    let candidates = s
        .folder_tree
        .link_index
        .filtered_candidates(&query.query, doc.canonical_path());
    let candidates_len = candidates.len();
    let selected = if candidates_len == 0 {
        0
    } else {
        doc.wikilink_selected.min(candidates_len - 1)
    };

    let mut list = col().w_full().padding(4.0).gap(2.0);
    if candidates.is_empty() {
        let msg = if s.folder_tree.link_index.loading {
            t.backlinks_loading
        } else {
            t.no_matching_notes
        };
        list = list.child(crate::ui::status_region(
            row()
                .key("wikilink-empty-status")
                .label(msg)
                .w_full()
                .px(10.0)
                .py(8.0)
                .child(text(msg).font(k.ty.ui_compact).color(c.text_faint)),
        ));
    } else {
        for (idx, cand) in candidates.iter().enumerate() {
            let active_row = idx == selected;
            let row_bg = if active_row {
                c.layer_02
            } else {
                rune::Color::TRANSPARENT
            };
            let target_for_click = cand.insert_target.clone();
            let trigger_start = query.trigger_start;
            let caret = query.caret;
            let show_subpath = cand.note.relative_stem != cand.note.stem;
            let mut label_col = col().grow(1.0).min_w(0.0).gap(1.0).a11y_hidden().child(
                text(cand.note.stem.clone())
                    .font(k.ty.ui_compact)
                    .color(c.text_base)
                    .truncate(),
            );
            if show_subpath {
                label_col = label_col.child(
                    text(cand.note.relative_path.clone())
                        .font(k.ty.small)
                        .color(c.text_faint)
                        .truncate(),
                );
            }
            let item_row = crate::ui::scaled_row_height(
                row().key(format!("wikilink-item-{idx}")).w_full(),
                k,
                if show_subpath { 40.0 } else { 32.0 },
                4.0,
            )
            .px(8.0)
            .center_y()
            .radius(6.0)
            .fill(row_bg)
            .hover(c.hover)
            .press(c.pressed)
            .child(label_col);

            let item = crate::ui::accessible_listbox_option(
                item_row,
                cand.note.relative_path.clone(),
                active_row,
                true,
                k,
                move |s: &mut State, tx: &mut Tx| {
                    s.clear_overlay_focus(crate::app::OverlayKind::WikiLinkAutocomplete);
                    if let Some(doc) = s.active_document_mut() {
                        doc.apply_wikilink_completion(
                            block_id,
                            trigger_start,
                            caret,
                            &target_for_click,
                            tx,
                        );
                    }
                },
            );
            list = list.child(item);
        }
    }

    let scroll_list = col()
        .key("wikilink-menu-scroll")
        .w_full()
        .max_h(320.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(list)
        .scroll_bar(k);

    let mut menu = crate::ui::accessible_listbox(
        col()
            .key("wikilink-menu")
            .w(crate::ui::scaled_width(k, 280.0))
            .radius(10.0)
            .fill(c.bg_base)
            .border(1.0, hairline)
            .clip_rounded(10.0)
            .child(scroll_list),
        t.wikilink_autocomplete_label,
    );
    if candidates_len > 0 {
        let count_msg = crate::i18n::wikilink_result_count(lang, candidates_len);
        menu = menu.child(crate::ui::status_region(
            row()
                .key("wikilink-status")
                .label(count_msg.clone())
                .w_full()
                .px(10.0)
                .py(4.0)
                .child(text(count_msg).font(k.ty.small).color(c.text_faint)),
        ));
    }

    let anchor_key = match block_id {
        Some(id) => format!("rich-block-{id}"),
        None => "source-editor".to_owned(),
    };
    let menu = k.elevate(menu, &k.elevation.overlay).anchored_fit(
        anchor_key,
        Side::Bottom,
        Align::Start,
        6.0,
    );
    overlays.push(menu);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{
        DocumentOrigin, LinkTarget, OpenDocument, resolve_link_target_in_workspace,
    };
    use crate::rich_md::{
        LinkRefMap, decode_wikilink_url, encode_wikilink_url, parse_inline_markdown_with_refs,
        serialize_inline_markdown,
    };
    use rune::Mark;

    #[test]
    fn wikilinks_parse_and_roundtrip_losslessly() {
        let cases = [
            ("See [[Note]] here.", "See Note here.", "Note"),
            ("Path [[sub/Note]] ok.", "Path sub/Note ok.", "sub/Note"),
            ("Alias [[Note|Display]] ok.", "Alias Display ok.", "Note"),
            (
                "Heading [[Note#Section]] ok.",
                "Heading Note#Section ok.",
                "Note#Section",
            ),
            (
                "Both [[Note#Section|Display]] ok.",
                "Both Display ok.",
                "Note#Section",
            ),
        ];
        let refs = LinkRefMap::default();
        for (raw, expected_text, expected_target) in cases {
            let edit = parse_inline_markdown_with_refs(raw, &refs);
            assert_eq!(edit.text, expected_text, "display text for {raw}");
            let link_url = edit
                .marks()
                .iter()
                .find_map(|m| match &m.mark {
                    Mark::Link(u) => Some(u.as_str()),
                    _ => None,
                })
                .expect("expected Mark::Link");
            assert_eq!(decode_wikilink_url(link_url), Some(expected_target));
            assert_eq!(
                serialize_inline_markdown(&edit),
                raw,
                "lossless roundtrip for {raw}"
            );
        }
    }

    #[test]
    fn unmodified_document_with_wikilinks_has_zero_diff() {
        let src =
            "# Title\n\nLink to [[Note]], [[sub/Note]], [[Note|Display]], and [[Note#Section]].\n";
        let doc = OpenDocument::new(src.to_owned(), DocumentOrigin::File(PathBuf::from("a.md")));
        assert_eq!(doc.markdown_text(), src);
    }

    #[test]
    fn resolve_wikilink_relative_workspace_heading_create_and_guardrails() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        let active = root.join("index.md");
        let sibling = root.join("Note.md");
        let nested = root.join("sub/Deep.md");
        std::fs::write(&active, "# Index\n").unwrap();
        std::fs::write(&sibling, "# Note\n## Section\n").unwrap();
        std::fs::write(&nested, "# Deep\n").unwrap();

        let root_canon = crate::windows::canonicalize_path(root);
        let sibling_canon = crate::windows::canonicalize_path(&sibling).unwrap();
        let nested_canon = crate::windows::canonicalize_path(&nested).unwrap();
        let active_canon = crate::windows::canonicalize_path(&active).unwrap();

        let notes = vec![
            build_workspace_note(root, active.clone(), active_canon.clone()),
            build_workspace_note(root, sibling.clone(), sibling_canon.clone()),
            build_workspace_note(root, nested.clone(), nested_canon.clone()),
        ];

        // Bare stem in active dir
        assert_eq!(
            resolve_link_target_in_workspace(
                &encode_wikilink_url("Note"),
                Some(&active),
                Some(root),
                root_canon.as_deref(),
                &notes,
            ),
            Some(LinkTarget::LocalMarkdown(sibling_canon.clone()))
        );

        // Workspace-wide bare stem in subdirectory
        assert_eq!(
            resolve_link_target_in_workspace(
                &encode_wikilink_url("Deep"),
                Some(&active),
                Some(root),
                root_canon.as_deref(),
                &notes,
            ),
            Some(LinkTarget::LocalMarkdown(nested_canon.clone()))
        );

        // Explicit subpath with heading fragment
        assert_eq!(
            resolve_link_target_in_workspace(
                &encode_wikilink_url("Note#Section"),
                Some(&active),
                Some(root),
                root_canon.as_deref(),
                &notes,
            ),
            Some(LinkTarget::LocalMarkdownHeading {
                path: sibling_canon,
                heading: "Section".to_owned(),
            })
        );

        // Missing target resolves to CreateMarkdown inside active folder
        assert_eq!(
            resolve_link_target_in_workspace(
                &encode_wikilink_url("New Note"),
                Some(&active),
                Some(root),
                root_canon.as_deref(),
                &notes,
            ),
            Some(LinkTarget::CreateMarkdown {
                path: root.join("New Note.md"),
            })
        );

        // Guardrails: reject path traversal and unsafe URI schemes
        for bad in [
            "../outside",
            "sub/../../outside",
            "/etc/passwd",
            "javascript:alert(1)",
            "file:///etc/passwd",
        ] {
            assert_eq!(
                resolve_link_target_in_workspace(
                    &encode_wikilink_url(bad),
                    Some(&active),
                    Some(root),
                    root_canon.as_deref(),
                    &notes,
                ),
                None,
                "expected {bad} to be rejected"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn wikilink_click_to_create_rejects_escaping_symlinks_and_allows_in_workspace_symlinks() {
        use crate::document::{LinkTargetError, resolve_link_target_in_workspace_result};
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().expect("tempdir");
        let ws = tmp.path().join("ws");
        let outside = tmp.path().join("outside");
        let real_sub = ws.join("real_sub");
        std::fs::create_dir_all(&real_sub).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let active = ws.join("Index.md");
        std::fs::write(&active, "# Index\n").unwrap();
        let outside_existing = outside.join("existing.md");
        std::fs::write(&outside_existing, "# Secret\n").unwrap();

        let ext_link = ws.join("ext_link");
        symlink(&outside, &ext_link).expect("directory symlink outside workspace");

        let dangling_file = ws.join("dangling.md");
        symlink(outside.join("pwn.md"), &dangling_file).expect("dangling file symlink");

        let dangling_dir = ws.join("dangling_dir");
        symlink(outside.join("nonexistent_dir"), &dangling_dir).expect("dangling dir symlink");

        let in_ws_link = ws.join("alias");
        symlink(&real_sub, &in_ws_link).expect("in-workspace directory symlink");

        let ws_canon = crate::windows::canonicalize_path(&ws);
        let notes: Vec<WorkspaceNote> = Vec::new();

        // Escaping directory symlink with non-existent nested target is rejected.
        assert_eq!(
            resolve_link_target_in_workspace_result(
                &encode_wikilink_url("ext_link/subdir/mdx-canary"),
                Some(&active),
                Some(&ws),
                ws_canon.as_deref(),
                &notes,
            ),
            Err(LinkTargetError::UnsupportedTarget)
        );

        // Escaping directory symlink pointing to an existing external file is rejected
        // rather than falling through to CreateMarkdown.
        assert_eq!(
            resolve_link_target_in_workspace_result(
                &encode_wikilink_url("ext_link/existing"),
                Some(&active),
                Some(&ws),
                ws_canon.as_deref(),
                &notes,
            ),
            Err(LinkTargetError::UnsupportedTarget)
        );

        // Dangling file symlink pointing outside the workspace is rejected.
        assert_eq!(
            resolve_link_target_in_workspace_result(
                &encode_wikilink_url("dangling"),
                Some(&active),
                Some(&ws),
                ws_canon.as_deref(),
                &notes,
            ),
            Err(LinkTargetError::UnsupportedTarget)
        );

        // Dangling directory symlink is rejected because canonicalization fails.
        assert_eq!(
            resolve_link_target_in_workspace_result(
                &encode_wikilink_url("dangling_dir/note"),
                Some(&active),
                Some(&ws),
                ws_canon.as_deref(),
                &notes,
            ),
            Err(LinkTargetError::UnsupportedTarget)
        );

        // Valid in-workspace directory symlink continues to resolve to CreateMarkdown.
        assert_eq!(
            resolve_link_target_in_workspace_result(
                &encode_wikilink_url("alias/nested/new-note"),
                Some(&active),
                Some(&ws),
                ws_canon.as_deref(),
                &notes,
            ),
            Ok(LinkTarget::CreateMarkdown {
                path: ws.join("alias/nested/new-note.md"),
            })
        );

        // Without an open workspace folder, containment falls back to canonicalized base_dir.
        assert_eq!(
            resolve_link_target_in_workspace_result(
                &encode_wikilink_url("ext_link/subdir/mdx-canary"),
                Some(&active),
                None,
                None,
                &notes,
            ),
            Err(LinkTargetError::UnsupportedTarget)
        );
        assert_eq!(
            resolve_link_target_in_workspace_result(
                &encode_wikilink_url("fresh_sub/new-note"),
                Some(&active),
                None,
                None,
                &notes,
            ),
            Ok(LinkTarget::CreateMarkdown {
                path: ws.join("fresh_sub/new-note.md"),
            })
        );
    }

    #[test]
    fn background_link_index_worker_builds_backlinks_skips_hidden_and_discards_stale_gen() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();

        let target = root.join("Target.md");
        let source_wiki = root.join("sub/SourceWiki.md");
        let source_md = root.join("SourceMd.md");
        std::fs::write(&target, "# Target\n").unwrap();
        std::fs::write(
            &source_wiki,
            "First line\nSee [[Target|the target]] here.\n",
        )
        .unwrap();
        std::fs::write(&source_md, "Standard [link](Target.md) here.\n").unwrap();
        std::fs::write(root.join(".git/ignored.md"), "[[Target]]\n").unwrap();
        std::fs::write(root.join(".obsidian/ignored.md"), "[[Target]]\n").unwrap();

        let mut index = WorkspaceLinkIndex::default();
        let gen1 = index.mark_loading(root.to_path_buf());

        let mut worker = LinkIndexWorker::new();
        worker.enqueue_full_scan(LinkIndexFullScanJob {
            window_key: "primary".to_owned(),
            root: root.to_path_buf(),
            index_gen: gen1,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();

        assert_ne!(
            worker.last_worker_thread_id(),
            Some(std::thread::current().id()),
            "link indexer must run on a background thread"
        );

        let results = worker.drain_completed();
        assert_eq!(results.len(), 1);
        match results.into_iter().next().unwrap() {
            LinkIndexResult::FullScan {
                root: res_root,
                root_canonical,
                index_gen,
                notes,
                outgoing,
                backlinks,
                file_tags,
                tag_tree,
                total_unique_tags,
                truncated,
                ..
            } => {
                assert!(index.apply_full_scan(
                    res_root,
                    root_canonical,
                    index_gen,
                    notes,
                    outgoing,
                    backlinks,
                    file_tags,
                    tag_tree,
                    total_unique_tags,
                    truncated,
                ));
            }
            _ => panic!("expected FullScan result"),
        }

        // Hidden directories (.git and .obsidian) must not be indexed
        assert_eq!(index.notes.len(), 3);
        let target_canon = crate::windows::canonicalize_path(&target).unwrap();
        let backlinks = index.backlinks_for(Some(&target), Some(&target_canon));
        assert_eq!(backlinks.len(), 2);
        assert!(
            backlinks
                .iter()
                .any(|b| b.source_name == "SourceMd.md" && b.line_number == 1)
        );
        assert!(
            backlinks
                .iter()
                .any(|b| b.source_name == "SourceWiki.md" && b.line_number == 2)
        );

        // Incremental single-file refresh updates backlinks when a file is edited & saved
        std::fs::write(&source_md, "No more link here.\n").unwrap();
        worker.enqueue_file_refresh(LinkIndexFileRefreshJob {
            window_key: "primary".to_owned(),
            root: root.to_path_buf(),
            file_path: source_md.clone(),
            canonical_path: None,
            index_gen: gen1,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        for res in worker.drain_completed() {
            if let LinkIndexResult::FileRefresh {
                root: r,
                index_gen,
                note,
                removed_path,
                removed_canonical,
                links,
                backlinks,
                tags,
                tag_tree,
                ..
            } = res
            {
                assert!(backlinks.is_some());
                assert!(tag_tree.is_some());
                assert!(index.apply_file_refresh(
                    &r,
                    index_gen,
                    note,
                    removed_path,
                    removed_canonical,
                    links,
                    backlinks,
                    tags,
                    tag_tree,
                ));
            }
        }
        assert_eq!(
            index
                .backlinks_for(Some(&target), Some(&target_canon))
                .len(),
            1
        );

        // Stale generation cancellation: bump gen and ensure old gen result is rejected
        let _gen2 = index.mark_loading(root.to_path_buf());
        assert!(!index.apply_full_scan(
            root.to_path_buf(),
            None,
            gen1,
            Vec::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            0,
            false,
        ));
    }

    #[test]
    fn wikilink_autocomplete_query_filter_and_disambiguation() {
        assert_eq!(
            active_wikilink_query("hello [[Pro", 11, 11),
            Some(WikiLinkQuery {
                trigger_start: 6,
                caret: 11,
                query: "Pro".to_owned(),
            })
        );
        assert_eq!(active_wikilink_query("hello [[Done]]", 14, 14), None);
        assert_eq!(active_wikilink_query("hello [[Note|alias", 18, 18), None);
        assert_eq!(active_wikilink_query("hello [[Pro", 6, 11), None);

        let notes = vec![
            build_workspace_note(
                Path::new("/v"),
                PathBuf::from("/v/Project Plan.md"),
                PathBuf::from("/v/Project Plan.md"),
            ),
            build_workspace_note(
                Path::new("/v"),
                PathBuf::from("/v/a/Dup.md"),
                PathBuf::from("/v/a/Dup.md"),
            ),
            build_workspace_note(
                Path::new("/v"),
                PathBuf::from("/v/b/Dup.md"),
                PathBuf::from("/v/b/Dup.md"),
            ),
        ];

        let filtered = filter_wikilink_candidates(&notes, "pro", None);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].insert_target, "Project Plan");

        let dups = filter_wikilink_candidates(&notes, "dup", None);
        assert_eq!(dups.len(), 2);
        assert_eq!(dups[0].insert_target, "a/Dup");
        assert_eq!(dups[1].insert_target, "b/Dup");
    }

    #[test]
    fn extract_tags_handles_yaml_inline_block_single_and_inline_tokens() {
        let inline_list = "---\ntitle: Note\ntags: [Inbox/To-Read, \"Project/Alpha\", '#review']\n---\n\nBody with #Work/Urgent and (#Solo) and #中文/标签.\n";
        let tags = extract_tags_from_markdown(inline_list);
        let pairs: Vec<(&str, &str, usize)> = tags
            .iter()
            .map(|t| (t.normalized.as_str(), t.display.as_str(), t.line_number))
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("inbox/to-read", "Inbox/To-Read", 3),
                ("project/alpha", "Project/Alpha", 3),
                ("review", "review", 3),
                ("work/urgent", "Work/Urgent", 6),
                ("solo", "Solo", 6),
                ("中文/标签", "中文/标签", 6),
            ]
        );

        let block_list = "---\ntags:\n  - Inbox/To-Read\n  - \"#review\" # trailing comment\nauthor: Alice\n---\n";
        let block_tags = extract_tags_from_markdown(block_list);
        let block_norm: Vec<(&str, usize)> = block_tags
            .iter()
            .map(|t| (t.normalized.as_str(), t.line_number))
            .collect();
        assert_eq!(block_norm, vec![("inbox/to-read", 3), ("review", 4)]);

        let single_str = "---\ntags: SoloTag\n---\nPlain paragraph.\n";
        let single_tags = extract_tags_from_markdown(single_str);
        assert_eq!(single_tags.len(), 1);
        assert_eq!(single_tags[0].normalized, "solotag");
        assert_eq!(single_tags[0].display, "SoloTag");
        assert_eq!(single_tags[0].line_number, 2);
    }

    #[test]
    fn extract_tags_ignores_code_links_urls_headings_and_numeric_fragments() {
        let md = "\
# Heading #heading-tag
## Subheading

Real #valid-tag and #nested/child here.

Inline code `#inline-code-tag` and numeric #123 and #2024/01 and mid#word and C#.

[link label](https://example.com#link-dest-tag)
[local](other.md#local-anchor)
<https://example.com/page#autolink-tag>
Bare URL https://example.com/path#bare-url-tag should be ignored.

```rust
let x = \"#fenced-code-tag\";
// #another-code-tag
```
";
        let tags = extract_tags_from_markdown(md);
        let norms: Vec<&str> = tags.iter().map(|t| t.normalized.as_str()).collect();
        assert_eq!(norms, vec!["valid-tag", "nested/child"]);
    }

    #[test]
    fn workspace_tag_index_builds_hierarchy_dedupes_counts_sorts_and_refreshes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        let a = root.join("a.md");
        let b = root.join("sub/b.md");
        let c = root.join("c.md");
        std::fs::write(&a, "---\ntags: [Inbox, Inbox/To-Read]\n---\nBody #inbox\n").unwrap();
        std::fs::write(&b, "Read later #inbox/to-read and #project/alpha\n").unwrap();
        std::fs::write(&c, "Other #inbox2 and #zebra\n").unwrap();

        let mut index = WorkspaceLinkIndex::default();
        let gen1 = index.mark_loading(root.to_path_buf());
        let mut worker = LinkIndexWorker::new();
        worker.enqueue_full_scan(LinkIndexFullScanJob {
            window_key: "primary".to_owned(),
            root: root.to_path_buf(),
            index_gen: gen1,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        for res in worker.drain_completed() {
            if let LinkIndexResult::FullScan {
                root: r,
                root_canonical,
                index_gen,
                notes,
                outgoing,
                backlinks,
                file_tags,
                tag_tree,
                total_unique_tags,
                truncated,
                ..
            } = res
            {
                assert!(index.apply_full_scan(
                    r,
                    root_canonical,
                    index_gen,
                    notes,
                    outgoing,
                    backlinks,
                    file_tags,
                    tag_tree,
                    total_unique_tags,
                    truncated,
                ));
            }
        }

        // `#inbox` has 2 unique notes (a.md has both #inbox and #inbox/to-read, counted once; b.md has #inbox/to-read).
        let by_name = index.sorted_tag_tree(TagSortOrder::NameAsc);
        let root_names: Vec<(&str, usize)> = by_name
            .iter()
            .map(|n| (n.full_normalized.as_str(), n.total_note_count))
            .collect();
        assert_eq!(
            root_names,
            vec![("inbox", 2), ("inbox2", 1), ("project", 1), ("zebra", 1)]
        );
        let inbox_node = &by_name[0];
        assert_eq!(inbox_node.direct_notes.len(), 1);
        assert_eq!(inbox_node.children.len(), 1);
        assert_eq!(inbox_node.children[0].full_normalized, "inbox/to-read");
        assert_eq!(inbox_node.children[0].total_note_count, 2);

        // Sort by count descending puts `inbox` (2) first.
        let by_count = index.sorted_tag_tree(TagSortOrder::CountDesc);
        assert_eq!(by_count[0].full_normalized, "inbox");
        assert_eq!(by_count[0].total_note_count, 2);

        // Filter candidates for `inbox` includes a.md and b.md, NOT c.md (#inbox2).
        let inbox_candidates = index.notes_matching_tag_filters(&["inbox".to_owned()]);
        let a_canon = crate::windows::canonicalize_path(&a).unwrap();
        let b_canon = crate::windows::canonicalize_path(&b).unwrap();
        let c_canon = crate::windows::canonicalize_path(&c).unwrap();
        assert!(
            inbox_candidates
                .iter()
                .any(|cand| cand.path == a && cand.canonical_path == a_canon)
        );
        assert!(
            inbox_candidates
                .iter()
                .any(|cand| cand.path == b && cand.canonical_path == b_canon)
        );
        assert!(
            !inbox_candidates
                .iter()
                .any(|cand| cand.canonical_path == c_canon)
        );

        // Saving edits to c.md adding #review and removing #zebra updates tag_tree via apply_file_refresh.
        std::fs::write(&c, "---\ntags: [review]\n---\nUpdated note\n").unwrap();
        worker.enqueue_file_refresh(LinkIndexFileRefreshJob {
            window_key: "primary".to_owned(),
            root: root.to_path_buf(),
            file_path: c.clone(),
            canonical_path: None,
            index_gen: gen1,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        for res in worker.drain_completed() {
            if let LinkIndexResult::FileRefresh {
                root: r,
                index_gen,
                note,
                removed_path,
                removed_canonical,
                links,
                backlinks,
                tags,
                tag_tree,
                ..
            } = res
            {
                assert!(index.apply_file_refresh(
                    &r,
                    index_gen,
                    note,
                    removed_path,
                    removed_canonical,
                    links,
                    backlinks,
                    tags,
                    tag_tree,
                ));
            }
        }

        let updated_tree = index.sorted_tag_tree(TagSortOrder::NameAsc);
        let updated_names: Vec<&str> = updated_tree
            .iter()
            .map(|n| n.full_normalized.as_str())
            .collect();
        assert_eq!(updated_names, vec!["inbox", "project", "review"]);
    }

    #[test]
    fn link_index_worker_coalesces_redundant_pending_jobs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        let note_a = root.join("A.md");
        let note_b = root.join("B.md");
        std::fs::write(&note_a, "See [[B]].\n").unwrap();
        std::fs::write(&note_b, "# B\n").unwrap();

        let make_scan = |window_key: &str, index_gen: u64| LinkIndexFullScanJob {
            window_key: window_key.to_owned(),
            root: root.to_path_buf(),
            index_gen,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        };
        let make_refresh =
            |window_key: &str, file_path: &Path, index_gen: u64| LinkIndexFileRefreshJob {
                window_key: window_key.to_owned(),
                root: root.to_path_buf(),
                file_path: file_path.to_path_buf(),
                canonical_path: None,
                index_gen,
                max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
                wake_handle: None,
            };

        let mut worker = LinkIndexWorker::new();
        // Hold the first job briefly so subsequent enqueues coalesce in the pending queue.
        worker
            .worker
            .set_artificial_delay(Some(std::time::Duration::from_millis(100)));
        worker.enqueue_full_scan(make_scan("blocker", 1));
        worker.enqueue_file_refresh(make_refresh("primary", &note_a, 1));
        worker.enqueue_file_refresh(make_refresh("primary", &note_a, 1));
        worker.enqueue_file_refresh(make_refresh("other", &note_b, 1));
        // A full scan for "primary" drops all older pending jobs for "primary" but keeps "other".
        worker.enqueue_full_scan(make_scan("primary", 2));
        // Duplicate refreshes for the same (window, path, gen) coalesce into one.
        worker.enqueue_file_refresh(make_refresh("primary", &note_a, 2));
        worker.enqueue_file_refresh(make_refresh("primary", &note_a, 2));
        worker.worker.set_artificial_delay(None);
        worker.flush();

        assert_eq!(worker.worker.jobs_completed(), 4);
        let results = worker.drain_completed();
        assert_eq!(results.len(), 4);
        assert!(matches!(
            &results[0],
            LinkIndexResult::FullScan { window_key, index_gen: 1, .. } if window_key == "blocker"
        ));
        assert!(matches!(
            &results[1],
            LinkIndexResult::FileRefresh { window_key, index_gen: 1, .. } if window_key == "other"
        ));
        assert!(matches!(
            &results[2],
            LinkIndexResult::FullScan { window_key, index_gen: 2, .. } if window_key == "primary"
        ));
        assert!(matches!(
            &results[3],
            LinkIndexResult::FileRefresh { window_key, index_gen: 2, .. } if window_key == "primary"
        ));
    }

    #[test]
    fn link_index_worker_falls_back_synchronously_on_spawn_failure() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        let target = root.join("Target.md");
        let source = root.join("Source.md");
        std::fs::write(&target, "# Target\n").unwrap();
        std::fs::write(&source, "See [[Target]].\n").unwrap();

        let main_thread = std::thread::current().id();
        let mut worker = LinkIndexWorker::new();
        worker.worker.set_force_spawn_failure(true);

        worker.enqueue_full_scan(LinkIndexFullScanJob {
            window_key: "primary".to_owned(),
            root: root.to_path_buf(),
            index_gen: 1,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });

        assert!(!worker.worker.has_worker());
        assert!(!worker.has_pending_or_in_flight());
        assert_eq!(worker.last_worker_thread_id(), Some(main_thread));
        assert_eq!(worker.worker.jobs_completed(), 1);
        let results = worker.drain_completed();
        assert_eq!(results.len(), 1);
        assert!(matches!(
            &results[0],
            LinkIndexResult::FullScan { window_key, notes, backlinks, .. }
                if window_key == "primary" && notes.len() == 2 && backlinks.len() == 1
        ));

        worker.enqueue_file_refresh(LinkIndexFileRefreshJob {
            window_key: "primary".to_owned(),
            root: root.to_path_buf(),
            file_path: source,
            canonical_path: None,
            index_gen: 1,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });

        assert!(!worker.worker.has_worker());
        assert_eq!(worker.last_worker_thread_id(), Some(main_thread));
        assert_eq!(worker.worker.jobs_completed(), 2);
        let results = worker.drain_completed();
        assert_eq!(results.len(), 1);
        assert!(matches!(
            &results[0],
            LinkIndexResult::FileRefresh { window_key, links, backlinks: Some(backlinks), .. }
                if window_key == "primary" && links.len() == 1 && backlinks.len() == 1
        ));
    }

    #[test]
    fn indexed_resolution_matches_legacy_across_extensions_nesting_case_self_and_out_of_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("ws");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::create_dir_all(root.join("sub/deep")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let outside_note = outside.join("Secret.md");
        std::fs::write(&outside_note, "# Secret\n").unwrap();

        let files: &[(&str, &str)] = &[
            (
                "RootNote.md",
                "# Root\n[[#Root]] [[RootNote]] [[Dup]] [[dup]] [[MixedCase]] [[mixedcase]] [[MultiExt]] [[OnlyMdx]] [[OnlyMarkdown]] [rel](sub/deep/Nested.markdown#h) [out](../outside/Secret.md)\n",
            ),
            (
                "MultiExt.md",
                "# Multi MD\nSee [[RootNote]] and [md](a/Dup.md).\n",
            ),
            ("MultiExt.markdown", "# Multi Markdown\n"),
            ("MultiExt.mdx", "# Multi MDX\n"),
            ("OnlyMarkdown.markdown", "# Only Markdown\n"),
            ("OnlyMdx.mdx", "# Only MDX\n"),
            (
                "a/Dup.md",
                "# A Dup\nSee [[Dup]] and [[sub/deep/Nested]] and [[SUB/DEEP/NESTED]] and [up](../RootNote.md?x=1#top).\n",
            ),
            (
                "b/Dup.md",
                "# B Dup\nSee [[a/Dup]] and [self](Dup.md) and [sibling](../a/Dup.md).\n",
            ),
            (
                "a/MixedCase.md",
                "# A Mixed\nSee [[b/Dup]] and [[OnlyMdx]].\n",
            ),
            ("b/mixedcase.md", "# B Mixed\nSee [[a/MixedCase]].\n"),
            (
                "sub/deep/Nested.markdown",
                "# Nested\nSee [[./Sibling]] and [[RootNote]] and [sib](./Sibling.mdx) and [up](../../RootNote.md) and [escape](../../../outside/Secret.md).\n",
            ),
            (
                "sub/deep/Sibling.mdx",
                "# Sibling\nSee [[Nested]] and [[../outside]] and [[javascript:alert(1)]].\n",
            ),
        ];

        for (rel, content) in files {
            std::fs::write(root.join(rel), content).unwrap();
        }

        let root_canon = crate::windows::canonicalize_path(&root);
        let mut notes = Vec::new();
        let mut outgoing = HashMap::new();
        for (rel, content) in files {
            let path = root.join(rel);
            let canon = crate::windows::canonicalize_path(&path).unwrap();
            notes.push(build_workspace_note(&root, path, canon.clone()));
            outgoing.insert(canon, extract_links_and_tags_from_markdown(content).0);
        }
        sort_workspace_notes(&mut notes);

        let lookup = LinkLookupTables::build(&notes);

        // Verify per-link resolution parity against legacy resolvers.
        for note in &notes {
            let links = outgoing.get(&note.canonical_path).unwrap();
            for link in links {
                if link.is_wikilink {
                    let legacy = resolve_wikilink_to_canonical(
                        &link.raw_target,
                        Some(&note.path),
                        Some(&root),
                        root_canon.as_deref(),
                        &notes,
                    );
                    let indexed = resolve_wikilink_indexed(
                        &link.raw_target,
                        &note.path,
                        &note.canonical_path,
                        &root,
                        root_canon.as_deref(),
                        &lookup,
                    );
                    assert_eq!(
                        indexed, legacy,
                        "wikilink mismatch for {:?} in {}",
                        link.raw_target, note.relative_path
                    );
                } else {
                    let legacy = resolve_relative_md_to_canonical(
                        &link.raw_target,
                        &note.path,
                        root_canon.as_deref(),
                    );
                    let indexed = resolve_relative_md_indexed(
                        &link.raw_target,
                        &note.path,
                        root_canon.as_deref(),
                        &lookup,
                    );
                    assert_eq!(
                        indexed, legacy,
                        "relative md link mismatch for {:?} in {}",
                        link.raw_target, note.relative_path
                    );
                }
            }
        }

        // Verify full backlink map and sort order parity against legacy rebuild_backlinks.
        let indexed_backlinks = compute_backlinks(&root, root_canon.as_deref(), &notes, &outgoing);
        let mut legacy_index = WorkspaceLinkIndex {
            root: Some(root.clone()),
            root_canonical: root_canon,
            notes,
            outgoing,
            ..WorkspaceLinkIndex::default()
        };
        legacy_index.rebuild_backlinks();

        assert_eq!(indexed_backlinks, legacy_index.backlinks);
        // Out-of-root target must never appear in backlinks.
        let outside_canon = crate::windows::canonicalize_path(&outside_note).unwrap();
        assert!(!indexed_backlinks.contains_key(&outside_canon));
    }

    #[test]
    fn apply_file_refresh_updates_backlinks_off_thread_without_ui_disk_probes() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("ws");
        std::fs::create_dir_all(&root).unwrap();

        let target_a = root.join("TargetA.md");
        let target_b = root.join("TargetB.md");
        let source = root.join("Source.md");
        std::fs::write(&target_a, "# A\n").unwrap();
        std::fs::write(&target_b, "# B\n").unwrap();
        std::fs::write(&source, "Points to [[TargetA]].\n").unwrap();

        let target_a_canon = crate::windows::canonicalize_path(&target_a).unwrap();
        let target_b_canon = crate::windows::canonicalize_path(&target_b).unwrap();

        let mut index = WorkspaceLinkIndex::default();
        let gen1 = index.mark_loading(root.clone());

        let mut worker = LinkIndexWorker::new();
        worker.enqueue_full_scan(LinkIndexFullScanJob {
            window_key: "primary".to_owned(),
            root: root.clone(),
            index_gen: gen1,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        for res in worker.drain_completed() {
            if let LinkIndexResult::FullScan {
                root: r,
                root_canonical,
                index_gen,
                notes,
                outgoing,
                backlinks,
                file_tags,
                tag_tree,
                total_unique_tags,
                truncated,
                ..
            } = res
            {
                assert!(index.apply_full_scan(
                    r,
                    root_canonical,
                    index_gen,
                    notes,
                    outgoing,
                    backlinks,
                    file_tags,
                    tag_tree,
                    total_unique_tags,
                    truncated,
                ));
            }
        }
        assert_eq!(index.backlinks_for(None, Some(&target_a_canon)).len(), 1);
        assert_eq!(index.backlinks_for(None, Some(&target_b_canon)).len(), 0);

        // Edit Source.md so it links to TargetB instead of TargetA, then refresh on worker.
        std::fs::write(&source, "Now links to [[TargetB]] and [b](TargetB.md).\n").unwrap();
        worker.enqueue_file_refresh(LinkIndexFileRefreshJob {
            window_key: "primary".to_owned(),
            root: root.clone(),
            file_path: source.clone(),
            canonical_path: None,
            index_gen: gen1,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        assert_ne!(
            worker.last_worker_thread_id(),
            Some(std::thread::current().id()),
            "file refresh must compute backlinks on background thread"
        );
        let refresh_results = worker.drain_completed();
        assert_eq!(refresh_results.len(), 1);

        // Remove all workspace files from disk BEFORE applying the refresh on the UI thread.
        // If apply_file_refresh performed any is_file/canonicalize disk probes, backlink
        // resolution would fail to find TargetB.md.
        std::fs::remove_dir_all(&root).unwrap();

        match refresh_results.into_iter().next().unwrap() {
            LinkIndexResult::FileRefresh {
                root: r,
                index_gen,
                note,
                removed_path,
                removed_canonical,
                links,
                backlinks,
                tags,
                tag_tree,
                ..
            } => {
                assert!(backlinks.is_some());
                assert!(tag_tree.is_some());
                assert!(index.apply_file_refresh(
                    &r,
                    index_gen,
                    note,
                    removed_path,
                    removed_canonical,
                    links,
                    backlinks,
                    tags,
                    tag_tree,
                ));
            }
            _ => panic!("expected FileRefresh result"),
        }

        assert_eq!(index.backlinks_for(None, Some(&target_a_canon)).len(), 0);
        let b_backlinks = index.backlinks_for(None, Some(&target_b_canon));
        assert_eq!(b_backlinks.len(), 2);
        assert!(b_backlinks.iter().all(|b| b.source_name == "Source.md"));
    }

    #[test]
    fn worker_cache_evicts_on_root_switch_gen_bump_and_clear_window() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root_a = tmp.path().join("ws_a");
        let root_b = tmp.path().join("ws_b");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        std::fs::write(root_a.join("A.md"), "# A\n").unwrap();
        std::fs::write(root_b.join("B1.md"), "# B1\n").unwrap();
        std::fs::write(root_b.join("B2.md"), "[[B1]]\n").unwrap();

        let mut worker = LinkIndexWorker::new();
        assert_eq!(worker.cached_window_count(), 0);

        worker.enqueue_full_scan(LinkIndexFullScanJob {
            window_key: "primary".to_owned(),
            root: root_a.clone(),
            index_gen: 1,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.enqueue_full_scan(LinkIndexFullScanJob {
            window_key: "win-2".to_owned(),
            root: root_a.clone(),
            index_gen: 1,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        let _ = worker.drain_completed();
        assert_eq!(worker.cached_window_count(), 2);
        assert_eq!(worker.cached_window_meta("primary"), Some((root_a, 1, 1)));

        // Switching roots and bumping index_gen replaces the primary cache entry in place.
        worker.enqueue_full_scan(LinkIndexFullScanJob {
            window_key: "primary".to_owned(),
            root: root_b.clone(),
            index_gen: 2,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        let _ = worker.drain_completed();
        assert_eq!(worker.cached_window_count(), 2);
        assert_eq!(worker.cached_window_meta("primary"), Some((root_b, 2, 2)));

        // Clearing closed windows frees their worker cache entries.
        worker.clear_window("win-2");
        worker.flush();
        assert_eq!(worker.cached_window_count(), 1);
        assert_eq!(worker.cached_window_meta("win-2"), None);

        worker.clear_window("primary");
        worker.flush();
        assert_eq!(worker.cached_window_count(), 0);
    }

    #[test]
    #[ignore = "performance benchmark; run with cargo test --release -- --ignored --nocapture"]
    fn benchmark_backlink_apply_5000_notes_ui_thread_latency() {
        use std::time::Instant;

        const NOTE_COUNT: usize = 5_000;
        const FOLDERS: usize = 50;

        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("vault");
        for f in 0..FOLDERS {
            std::fs::create_dir_all(root.join(format!("dir_{f:02}"))).unwrap();
        }
        for i in 0..NOTE_COUNT {
            let folder = i % FOLDERS;
            let next_i = (i + 1) % NOTE_COUNT;
            let far_i = (i + 137) % NOTE_COUNT;
            let next_folder = next_i % FOLDERS;
            let path = root.join(format!("dir_{folder:02}/note_{i:04}.md"));
            let content = format!(
                "# Note {i}\n\nWiki [[note_{far_i:04}]] and [rel](../dir_{next_folder:02}/note_{next_i:04}.md).\n"
            );
            std::fs::write(&path, content).unwrap();
        }

        let mut worker = LinkIndexWorker::new();
        let mut index = WorkspaceLinkIndex::default();
        let gen1 = index.mark_loading(root.clone());

        let scan_start = Instant::now();
        worker.enqueue_full_scan(LinkIndexFullScanJob {
            window_key: "primary".to_owned(),
            root: root.clone(),
            index_gen: gen1,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        let worker_scan_elapsed = scan_start.elapsed();

        let full_scan_res = worker.drain_completed().into_iter().next().unwrap();
        let (
            res_root,
            res_root_canon,
            res_gen,
            res_notes,
            res_outgoing,
            res_backlinks,
            res_file_tags,
            res_tag_tree,
            res_total_unique_tags,
            res_truncated,
        ) = match full_scan_res {
            LinkIndexResult::FullScan {
                root,
                root_canonical,
                index_gen,
                notes,
                outgoing,
                backlinks,
                file_tags,
                tag_tree,
                total_unique_tags,
                truncated,
                ..
            } => (
                root,
                root_canonical,
                index_gen,
                notes,
                outgoing,
                backlinks,
                file_tags,
                tag_tree,
                total_unique_tags,
                truncated,
            ),
            _ => panic!("expected FullScan"),
        };

        // Measure legacy synchronous UI-thread rebuild_backlinks (before).
        let mut legacy_index = WorkspaceLinkIndex {
            root: Some(res_root.clone()),
            root_canonical: res_root_canon.clone(),
            index_gen: res_gen,
            notes: res_notes.clone(),
            outgoing: res_outgoing.clone(),
            ..WorkspaceLinkIndex::default()
        };
        let legacy_start = Instant::now();
        legacy_index.rebuild_backlinks();
        let legacy_full_elapsed = legacy_start.elapsed();

        // Measure new UI-thread apply_full_scan (after, matching State::apply_completed_link_index).
        let ui_full_start = Instant::now();
        let (applied, retired) = index.apply_full_scan_retiring(
            res_root,
            res_root_canon,
            res_gen,
            res_notes,
            res_outgoing,
            res_backlinks,
            res_file_tags,
            res_tag_tree,
            res_total_unique_tags,
            res_truncated,
        );
        assert!(applied);
        if let Some(retired) = retired {
            worker.retire_data(retired);
        }
        let ui_full_elapsed = ui_full_start.elapsed();
        assert_eq!(index.notes.len(), NOTE_COUNT);
        assert_eq!(index.backlinks, legacy_index.backlinks);

        // Single-file save refresh.
        let edited = root.join("dir_00/note_0000.md");
        std::fs::write(&edited, "# Note 0\n\nUpdated [[note_0042]].\n").unwrap();
        let refresh_start = Instant::now();
        worker.enqueue_file_refresh(LinkIndexFileRefreshJob {
            window_key: "primary".to_owned(),
            root: root.clone(),
            file_path: edited,
            canonical_path: None,
            index_gen: gen1,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        let worker_refresh_elapsed = refresh_start.elapsed();

        let refresh_res = worker.drain_completed().into_iter().next().unwrap();
        let (
            rf_root,
            rf_gen,
            rf_note,
            rf_removed_path,
            rf_removed_canon,
            rf_links,
            rf_backlinks,
            rf_tags,
            rf_tag_tree,
        ) = match refresh_res {
            LinkIndexResult::FileRefresh {
                root,
                index_gen,
                note,
                removed_path,
                removed_canonical,
                links,
                backlinks,
                tags,
                tag_tree,
                ..
            } => (
                root,
                index_gen,
                note,
                removed_path,
                removed_canonical,
                links,
                backlinks,
                tags,
                tag_tree,
            ),
            _ => panic!("expected FileRefresh"),
        };

        // Measure new UI-thread apply_file_refresh (after, matching State::apply_completed_link_index).
        let ui_refresh_start = Instant::now();
        let (applied, retired, needs_full_scan) = index.apply_file_refresh_retiring(
            &rf_root,
            rf_gen,
            rf_note,
            rf_removed_path,
            rf_removed_canon,
            rf_links,
            rf_backlinks,
            rf_tags,
            rf_tag_tree,
        );
        assert!(applied);
        assert!(!needs_full_scan);
        if let Some(retired) = retired {
            worker.retire_data(retired);
        }
        let ui_refresh_elapsed = ui_refresh_start.elapsed();
        worker.flush();

        // Measure legacy synchronous UI-thread rebuild_backlinks after single-file refresh.
        let legacy_refresh_start = Instant::now();
        index.rebuild_backlinks();
        let legacy_refresh_elapsed = legacy_refresh_start.elapsed();

        let full_speedup =
            legacy_full_elapsed.as_secs_f64() / ui_full_elapsed.as_secs_f64().max(1e-9);
        let refresh_speedup =
            legacy_refresh_elapsed.as_secs_f64() / ui_refresh_elapsed.as_secs_f64().max(1e-9);
        println!(
            "5,000-note backlink benchmark:\n  worker full scan:   {worker_scan_elapsed:?}\n  UI apply full scan: {ui_full_elapsed:?} vs legacy {legacy_full_elapsed:?} ({full_speedup:.1}x speedup)\n  worker refresh:     {worker_refresh_elapsed:?}\n  UI apply refresh:   {ui_refresh_elapsed:?} vs legacy {legacy_refresh_elapsed:?} ({refresh_speedup:.1}x speedup)"
        );

        assert!(
            ui_full_elapsed.as_secs_f64() * 1000.0 < 2.0,
            "UI apply_full_scan exceeded 2 ms: {ui_full_elapsed:?}"
        );
        assert!(
            ui_refresh_elapsed.as_secs_f64() * 1000.0 < 2.0,
            "UI apply_file_refresh exceeded 2 ms: {ui_refresh_elapsed:?}"
        );
        assert!(
            full_speedup >= 10.0,
            "expected >= 10x full scan UI speedup, got {full_speedup:.1}x"
        );
        assert!(
            refresh_speedup >= 10.0,
            "expected >= 10x file refresh UI speedup, got {refresh_speedup:.1}x"
        );
    }

    fn naive_filter_wikilink_candidates(
        notes: &[WorkspaceNote],
        query: &str,
        active_canonical: Option<&Path>,
    ) -> Vec<WikiLinkCandidate> {
        let mut stem_counts: HashMap<String, usize> = HashMap::new();
        for note in notes {
            *stem_counts.entry(note.stem.to_lowercase()).or_insert(0) += 1;
        }
        let q = query.trim().to_lowercase();
        let mut scored: Vec<(u8, bool, WorkspaceNote, String)> = Vec::new();
        for note in notes {
            let stem_lower = note.stem.to_lowercase();
            let rel_lower = note.relative_stem.to_lowercase();
            let rank = if q.is_empty() || stem_lower.starts_with(&q) {
                0
            } else if stem_lower.contains(&q) {
                1
            } else if rel_lower.contains(&q) {
                2
            } else {
                continue;
            };
            let is_self = active_canonical.is_some_and(|p| p == note.canonical_path.as_path());
            let insert_target = if stem_counts.get(&stem_lower).copied().unwrap_or(0) <= 1 {
                note.stem.clone()
            } else {
                note.relative_stem.clone()
            };
            scored.push((rank, is_self, note.clone(), insert_target));
        }
        scored.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.stem.to_lowercase().cmp(&b.2.stem.to_lowercase()))
                .then_with(|| {
                    a.2.relative_path
                        .to_lowercase()
                        .cmp(&b.2.relative_path.to_lowercase())
                })
        });
        scored
            .into_iter()
            .take(MAX_WIKILINK_CANDIDATES)
            .map(|(_, _, note, insert_target)| WikiLinkCandidate {
                note,
                insert_target,
            })
            .collect()
    }

    fn make_synthetic_notes(count: usize) -> Vec<WorkspaceNote> {
        let root = Path::new("/vault");
        let mut notes = Vec::with_capacity(count);
        for i in 0..count {
            let folder = match i % 5 {
                0 => "projects/alpha",
                1 => "notes/daily",
                2 => "archive/2026",
                3 => "sub/dup",
                _ => "misc",
            };
            let file_name = if i % 17 == 0 {
                format!("Shared_{}.md", i % 51)
            } else if i % 11 == 0 {
                format!("My_Note_{i:04}.md")
            } else {
                format!("Note_{i:04}.md")
            };
            let path = root.join(folder).join(file_name);
            notes.push(build_workspace_note(root, path.clone(), path));
        }
        sort_workspace_notes(&mut notes);
        notes
    }

    #[test]
    fn wikilink_top_50_filtering_matches_full_sort_parity() {
        let notes = make_synthetic_notes(180);
        let root = PathBuf::from("/vault");
        let mut index = WorkspaceLinkIndex::default();
        let index_gen = index.mark_loading(root.clone());
        assert!(index.apply_full_scan(
            root.clone(),
            Some(root),
            index_gen,
            notes.clone(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            0,
            false,
        ));

        let active_a = notes[0].canonical_path.as_path();
        let active_b = notes[42].canonical_path.as_path();
        for query in [
            "",
            "note",
            "  NOTE_00 ",
            "shared",
            "alpha",
            "sub/dup",
            "zzz",
        ] {
            for active in [None, Some(active_a), Some(active_b)] {
                let expected = naive_filter_wikilink_candidates(&notes, query, active);
                let actual = index.filtered_candidates(query, active);
                assert_eq!(
                    actual.as_ref(),
                    expected.as_slice(),
                    "parity mismatch for query={query:?}, active={active:?}"
                );
                assert!(actual.len() <= MAX_WIKILINK_CANDIDATES);
            }
        }
    }

    #[test]
    fn wikilink_candidate_cache_hits_and_invalidates_on_mutations() {
        let root = PathBuf::from("/vault");
        let alpha = build_workspace_note(&root, root.join("Alpha.md"), root.join("Alpha.md"));
        let beta = build_workspace_note(&root, root.join("a/Beta.md"), root.join("a/Beta.md"));
        let mut index = WorkspaceLinkIndex::default();
        let index_gen = index.mark_loading(root.clone());
        assert!(index.apply_full_scan(
            root.clone(),
            Some(root.clone()),
            index_gen,
            vec![alpha.clone(), beta.clone()],
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            0,
            false,
        ));
        assert_eq!(index.candidate_cache_misses(), 0);

        // First lookup populates cache; repeated lookup hits cache.
        let c1 = index.filtered_candidates("", Some(&alpha.canonical_path));
        assert_eq!(index.candidate_cache_misses(), 1);
        assert_eq!(c1[0].note.stem, "Beta");
        assert_eq!(c1[0].insert_target, "Beta");
        assert_eq!(c1[1].note.stem, "Alpha"); // self-link sorted after peer of same rank

        let c2 = index.filtered_candidates("", Some(&alpha.canonical_path));
        assert_eq!(index.candidate_cache_misses(), 1);
        assert_eq!(c1.as_ref(), c2.as_ref());

        // Switching active tab (different active_canonical) misses cache and re-sorts self-link.
        let c3 = index.filtered_candidates("", Some(&beta.canonical_path));
        assert_eq!(index.candidate_cache_misses(), 2);
        assert_eq!(c3[0].note.stem, "Alpha");
        assert_eq!(c3[1].note.stem, "Beta");

        // Changing query misses cache.
        let c4 = index.filtered_candidates("bet", Some(&alpha.canonical_path));
        assert_eq!(index.candidate_cache_misses(), 3);
        assert_eq!(c4.len(), 1);
        assert_eq!(c4[0].insert_target, "Beta");

        // apply_file_refresh adding a duplicate stem invalidates cache and updates stem_counts.
        let beta_dup = build_workspace_note(&root, root.join("b/Beta.md"), root.join("b/Beta.md"));
        assert!(index.apply_file_refresh(
            &root,
            index_gen,
            Some(beta_dup.clone()),
            None,
            None,
            Vec::new(),
            None,
            Vec::new(),
            None,
        ));
        let c5 = index.filtered_candidates("bet", Some(&alpha.canonical_path));
        assert_eq!(index.candidate_cache_misses(), 4);
        assert_eq!(c5.len(), 2);
        assert_eq!(c5[0].insert_target, "a/Beta");
        assert_eq!(c5[1].insert_target, "b/Beta");

        // apply_file_refresh removing the duplicate invalidates cache and restores short stem.
        assert!(index.apply_file_refresh(
            &root,
            index_gen,
            None,
            None,
            Some(beta_dup.canonical_path.clone()),
            Vec::new(),
            None,
            Vec::new(),
            None,
        ));
        let c6 = index.filtered_candidates("bet", Some(&alpha.canonical_path));
        assert_eq!(index.candidate_cache_misses(), 5);
        assert_eq!(c6.len(), 1);
        assert_eq!(c6[0].insert_target, "Beta");

        // prune_deleted_path invalidates cache and decrements stem_counts.
        assert!(index.prune_deleted_path(&beta.path, Some(beta.canonical_path.as_path())));
        let c6_pruned = index.filtered_candidates("bet", Some(&alpha.canonical_path));
        assert_eq!(index.candidate_cache_misses(), 6);
        assert!(c6_pruned.is_empty());
        assert!(!index.stem_counts.contains_key("beta"));

        // apply_full_scan invalidates cache.
        assert!(index.apply_full_scan(
            root.clone(),
            Some(root.clone()),
            index_gen,
            vec![alpha.clone()],
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            0,
            false,
        ));
        let c7 = index.filtered_candidates("bet", Some(&alpha.canonical_path));
        assert_eq!(index.candidate_cache_misses(), 7);
        assert!(c7.is_empty());

        // reset_for_root clears notes, stem_counts, and cache.
        index.reset_for_root(None);
        assert!(index.stem_counts.is_empty());
        let c8 = index.filtered_candidates("", None);
        assert_eq!(index.candidate_cache_misses(), 8);
        assert!(c8.is_empty());
    }

    #[test]
    fn wikilink_popup_and_overlay_share_cached_candidates() {
        let root = PathBuf::from("/vault");
        let doc_path = root.join("Index.md");
        let mut doc = OpenDocument::file_with_canonical_path(
            "See [[Al".to_owned(),
            doc_path.clone(),
            Some(doc_path.clone()),
            1.0,
        );
        doc.mode = DocumentMode::Source;
        doc.edit.text = "See [[Al".to_owned();
        let len = doc.edit.text.len();
        doc.edit.set_caret(len);
        doc.edit.focused = true;

        let mut state = State {
            tabs: vec![crate::app::Tab::document(1, doc)],
            active: 0,
            ..State::default()
        };
        state.folder_tree.root = Some(root.clone());
        let index_gen = state.folder_tree.link_index.mark_loading(root.clone());
        let alpha = build_workspace_note(&root, root.join("Alpha.md"), root.join("Alpha.md"));
        let alpine = build_workspace_note(&root, root.join("Alpine.md"), root.join("Alpine.md"));
        assert!(state.folder_tree.link_index.apply_full_scan(
            root.clone(),
            Some(root),
            index_gen,
            vec![alpha, alpine],
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            0,
            false,
        ));

        let popup = active_wikilink_popup(&state);
        assert_eq!(
            popup,
            Some(ActiveWikiLinkPopup {
                block_id: None,
                active_option: Some(0),
            })
        );
        assert_eq!(state.folder_tree.link_index.candidate_cache_misses(), 1);

        let kit = Kit::neutral(false);
        let mut overlays = Vec::new();
        wikilink_autocomplete_overlay(&state, &kit, &mut overlays);
        assert_eq!(overlays.len(), 1);
        assert_eq!(
            state.folder_tree.link_index.candidate_cache_misses(),
            1,
            "overlay render in the same frame must reuse cached candidates"
        );
    }

    #[test]
    #[ignore = "performance benchmark; run with cargo test --release -- --ignored --nocapture"]
    fn wikilink_5000_notes_benchmark() {
        let notes = make_synthetic_notes(MAX_LINK_INDEX_FILES);
        let root = PathBuf::from("/vault");
        let mut index = WorkspaceLinkIndex::default();
        let index_gen = index.mark_loading(root.clone());
        assert!(index.apply_full_scan(
            root.clone(),
            Some(root),
            index_gen,
            notes.clone(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            0,
            false,
        ));
        let active = Some(notes[100].canonical_path.as_path());

        let iterations = 20;
        for query in ["", "note_4", "shared"] {
            let t0 = std::time::Instant::now();
            let mut baseline = Vec::new();
            for _ in 0..iterations {
                baseline = naive_filter_wikilink_candidates(&notes, query, active);
            }
            let baseline_avg = t0.elapsed() / iterations;

            let t1 = std::time::Instant::now();
            let mut optimized = Arc::from([]);
            for _ in 0..iterations {
                index.clear_candidate_cache();
                optimized = index.filtered_candidates(query, active);
            }
            let optimized_cold_avg = t1.elapsed() / iterations;

            let t2 = std::time::Instant::now();
            let mut cached = Arc::from([]);
            for _ in 0..iterations {
                cached = index.filtered_candidates(query, active);
            }
            let cached_avg = t2.elapsed() / iterations;

            assert_eq!(optimized.as_ref(), baseline.as_slice());
            assert_eq!(cached.as_ref(), baseline.as_slice());
            println!(
                "5000 notes query={query:?}: baseline={baseline_avg:?}, optimized_cold={optimized_cold_avg:?}, cached_hit={cached_avg:?}"
            );
            assert!(
                optimized_cold_avg < baseline_avg,
                "expected optimized cold scan ({optimized_cold_avg:?}) < baseline ({baseline_avg:?}) for query={query:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn deleting_file_through_symlinked_workspace_removes_notes_outgoing_and_backlinks() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().expect("tempdir");
        let real_ws = tmp.path().join("real_ws");
        let link_ws = tmp.path().join("link_ws");
        std::fs::create_dir_all(real_ws.join("sub")).unwrap();
        symlink(&real_ws, &link_ws).unwrap();

        let target = link_ws.join("Target.md");
        let source = link_ws.join("sub/Source.md");
        std::fs::write(&target, "# Target\n").unwrap();
        std::fs::write(&source, "See [[Target]] here.\n").unwrap();

        let mut index = WorkspaceLinkIndex::default();
        let gen1 = index.mark_loading(link_ws.clone());
        let mut worker = LinkIndexWorker::new();
        worker.enqueue_full_scan(LinkIndexFullScanJob {
            window_key: "primary".to_owned(),
            root: link_ws.clone(),
            index_gen: gen1,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        for res in worker.drain_completed() {
            if let LinkIndexResult::FullScan {
                root,
                root_canonical,
                index_gen,
                notes,
                outgoing,
                backlinks,
                file_tags,
                tag_tree,
                total_unique_tags,
                truncated,
                ..
            } = res
            {
                assert!(index.apply_full_scan(
                    root,
                    root_canonical,
                    index_gen,
                    notes,
                    outgoing,
                    backlinks,
                    file_tags,
                    tag_tree,
                    total_unique_tags,
                    truncated,
                ));
            }
        }

        let target_canon = crate::windows::canonicalize_path(&target).unwrap();
        let source_canon = crate::windows::canonicalize_path(&source).unwrap();
        assert_eq!(index.notes.len(), 2);
        assert!(index.outgoing.contains_key(&source_canon));
        assert_eq!(
            index
                .backlinks_for(Some(&target), Some(&target_canon))
                .len(),
            1
        );

        // Delete the file through the symlinked workspace path and refresh without a
        // pre-resolved canonical path (matching a watcher deletion event).
        std::fs::remove_file(&source).unwrap();
        worker.enqueue_file_refresh(LinkIndexFileRefreshJob {
            window_key: "primary".to_owned(),
            root: link_ws.clone(),
            file_path: source.clone(),
            canonical_path: None,
            index_gen: gen1,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        for res in worker.drain_completed() {
            if let LinkIndexResult::FileRefresh {
                root,
                index_gen,
                note,
                removed_path,
                removed_canonical,
                links,
                backlinks,
                tags,
                tag_tree,
                ..
            } = res
            {
                assert!(index.apply_file_refresh(
                    &root,
                    index_gen,
                    note,
                    removed_path,
                    removed_canonical,
                    links,
                    backlinks,
                    tags,
                    tag_tree,
                ));
            }
        }

        assert!(
            !index
                .notes
                .iter()
                .any(|n| n.path == source || n.canonical_path == source_canon),
            "deleted symlinked note must be removed from notes"
        );
        assert!(
            !index.outgoing.contains_key(&source_canon) && !index.outgoing.contains_key(&source),
            "deleted symlinked note must be removed from outgoing"
        );
        assert!(
            index
                .backlinks_for(Some(&target), Some(&target_canon))
                .is_empty(),
            "backlinks from deleted symlinked note must be removed"
        );
    }

    #[test]
    fn apply_file_refresh_and_prune_match_both_raw_and_canonical_paths() {
        let root = PathBuf::from("/link/ws");
        let target_raw = root.join("Target.md");
        let target_canon = PathBuf::from("/real/ws/Target.md");
        let src_raw = root.join("sub/Source.md");
        let src_canon = PathBuf::from("/real/ws/sub/Source.md");

        let mut index = WorkspaceLinkIndex::default();
        let gen1 = index.mark_loading(root.clone());
        let (src_links, src_tags) =
            extract_links_and_tags_from_markdown("See [[Target]] #source-only\n");
        let mut outgoing = HashMap::new();
        outgoing.insert(src_canon.clone(), src_links);
        outgoing.insert(target_canon.clone(), Vec::new());
        let mut file_tags = HashMap::new();
        file_tags.insert(src_canon.clone(), src_tags);
        file_tags.insert(
            target_canon.clone(),
            extract_tags_from_markdown("Target note #target-tag\n"),
        );
        let notes = vec![
            build_workspace_note(&root, src_raw.clone(), src_canon.clone()),
            build_workspace_note(&root, target_raw.clone(), target_canon.clone()),
        ];
        let backlinks = compute_backlinks(&root, Some(Path::new("/real/ws")), &notes, &outgoing);
        let (tag_tree, total_unique_tags) = compute_tag_tree(&notes, &file_tags);
        assert!(index.apply_full_scan(
            root.clone(),
            Some(PathBuf::from("/real/ws")),
            gen1,
            notes,
            outgoing,
            backlinks,
            file_tags,
            tag_tree,
            total_unique_tags,
            false,
        ));
        assert_eq!(
            index
                .backlinks_for(Some(&target_raw), Some(&target_canon))
                .len(),
            1
        );
        assert_eq!(index.total_unique_tags, 2);

        // Remove by raw path alone (simulating a deleted parent where canonicalize failed),
        // with precomputed off-thread backlinks and tag tree.
        let remaining_notes = vec![build_workspace_note(
            &root,
            target_raw.clone(),
            target_canon.clone(),
        )];
        let mut remaining_outgoing = HashMap::new();
        remaining_outgoing.insert(target_canon.clone(), Vec::new());
        let mut remaining_tags = HashMap::new();
        remaining_tags.insert(
            target_canon.clone(),
            extract_tags_from_markdown("Target note #target-tag\n"),
        );
        let next_backlinks = compute_backlinks(
            &root,
            Some(Path::new("/real/ws")),
            &remaining_notes,
            &remaining_outgoing,
        );
        let next_tag_tree = compute_tag_tree(&remaining_notes, &remaining_tags);
        assert!(index.apply_file_refresh(
            &root,
            gen1,
            None,
            Some(src_raw.clone()),
            None,
            Vec::new(),
            Some(next_backlinks),
            Vec::new(),
            Some(next_tag_tree),
        ));
        assert_eq!(index.notes.len(), 1);
        assert!(!index.outgoing.contains_key(&src_canon));
        assert!(!index.file_tags.contains_key(&src_canon));
        assert_eq!(index.total_unique_tags, 1);
        assert!(
            index
                .backlinks_for(Some(&target_raw), Some(&target_canon))
                .is_empty()
        );

        // Prune directory subtree by canonical path.
        assert!(index.prune_deleted_path(Path::new("/link/ws"), Some(Path::new("/real/ws")),));
        assert!(index.notes.is_empty());
        assert!(index.stem_counts.is_empty());
        assert!(index.outgoing.is_empty());
        assert!(index.backlinks.is_empty());
        assert!(index.file_tags.is_empty());
        assert!(index.tag_tree.is_empty());
        assert_eq!(index.total_unique_tags, 0);
    }

    #[test]
    fn backlinks_for_zero_backlinks_and_active_canonical_miss_return_empty_without_fallback() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        let target = root.join("Target.md");
        let orphan = root.join("Orphan.md");
        let source = root.join("Source.md");
        std::fs::write(&target, "# Target\n").unwrap();
        std::fs::write(&orphan, "# Orphan\n").unwrap();
        std::fs::write(&source, "See [[Target]].\n").unwrap();

        let root_canon = crate::windows::canonicalize_path(root);
        let target_canon = crate::windows::canonicalize_path(&target).unwrap();
        let orphan_canon = crate::windows::canonicalize_path(&orphan).unwrap();
        let source_canon = crate::windows::canonicalize_path(&source).unwrap();

        let notes = vec![
            build_workspace_note(root, orphan.clone(), orphan_canon.clone()),
            build_workspace_note(root, source.clone(), source_canon.clone()),
            build_workspace_note(root, target.clone(), target_canon.clone()),
        ];
        let mut outgoing = HashMap::new();
        outgoing.insert(
            source_canon,
            extract_links_and_tags_from_markdown("See [[Target]].\n").0,
        );
        let backlinks = compute_backlinks(root, root_canon.as_deref(), &notes, &outgoing);

        let mut index = WorkspaceLinkIndex::default();
        let gen1 = index.mark_loading(root.to_path_buf());
        assert!(index.apply_full_scan(
            root.to_path_buf(),
            root_canon,
            gen1,
            notes,
            outgoing,
            backlinks,
            HashMap::new(),
            Vec::new(),
            0,
            false,
        ));

        // Target has one backlink when queried with its canonical path.
        assert_eq!(
            index
                .backlinks_for(Some(&target), Some(&target_canon))
                .len(),
            1
        );

        // Zero-backlink note returns empty for both Some(canon) and None.
        assert!(
            index
                .backlinks_for(Some(&orphan), Some(&orphan_canon))
                .is_empty()
        );
        assert!(index.backlinks_for(Some(&orphan), None).is_empty());

        // When active_canonical is Some(...) and misses, return &[] immediately without
        // falling through to active_path (even when active_path maps to a note with backlinks).
        let missing_canon = root.join("NonExistentCanonical.md");
        assert!(
            index
                .backlinks_for(Some(&target), Some(&missing_canon))
                .is_empty()
        );
        assert!(
            index
                .backlinks_for(Some(&target_canon), Some(&missing_canon))
                .is_empty()
        );
        assert!(index.backlinks_for(None, None).is_empty());
    }

    #[test]
    fn backlinks_for_none_canonical_uses_path_to_canonical_and_stays_in_sync() {
        let root = PathBuf::from("/virtual/workspace");
        let alias_target = root.join("alias/Target.md");
        let canon_target = PathBuf::from("/real/workspace/Target.md");
        let source_path = root.join("Source.md");
        let source_canon = PathBuf::from("/real/workspace/Source.md");

        let mut index = WorkspaceLinkIndex::default();
        let gen1 = index.mark_loading(root.clone());
        let notes = vec![
            build_workspace_note(&root, source_path.clone(), source_canon.clone()),
            build_workspace_note(&root, alias_target.clone(), canon_target.clone()),
        ];
        let mut outgoing = HashMap::new();
        outgoing.insert(
            source_canon.clone(),
            extract_links_and_tags_from_markdown("See [[Target]].\n").0,
        );
        let backlinks =
            compute_backlinks(&root, Some(Path::new("/real/workspace")), &notes, &outgoing);

        assert!(index.apply_full_scan(
            root.clone(),
            Some(PathBuf::from("/real/workspace")),
            gen1,
            notes,
            outgoing,
            backlinks,
            HashMap::new(),
            Vec::new(),
            0,
            false,
        ));

        // path_to_canonical is populated from notes.
        assert_eq!(
            index.path_to_canonical.get(&alias_target),
            Some(&canon_target)
        );
        assert_eq!(
            index.path_to_canonical.get(&source_path),
            Some(&source_canon)
        );

        // active_canonical: None resolves via path_to_canonical when active_path != canonical_path.
        let via_alias = index.backlinks_for(Some(&alias_target), None);
        assert_eq!(via_alias.len(), 1);
        assert_eq!(via_alias[0].source_name, "Source.md");

        // active_canonical: None also resolves directly when active_path is already canonical.
        let via_canon = index.backlinks_for(Some(&canon_target), None);
        assert_eq!(via_canon.len(), 1);

        // Incremental note update keeps path_to_canonical in sync.
        let renamed_alias = root.join("renamed/Target.md");
        let updated_note = build_workspace_note(&root, renamed_alias.clone(), canon_target.clone());
        assert!(index.apply_file_refresh(
            &root,
            gen1,
            Some(updated_note),
            None,
            None,
            Vec::new(),
            None,
            Vec::new(),
            None,
        ));
        assert!(!index.path_to_canonical.contains_key(&alias_target));
        assert_eq!(
            index.path_to_canonical.get(&renamed_alias),
            Some(&canon_target)
        );
        assert_eq!(index.backlinks_for(Some(&renamed_alias), None).len(), 1);
        assert!(index.backlinks_for(Some(&alias_target), None).is_empty());

        // Incremental removal removes the entry from path_to_canonical.
        assert!(index.apply_file_refresh(
            &root,
            gen1,
            None,
            None,
            Some(canon_target.clone()),
            Vec::new(),
            None,
            Vec::new(),
            None,
        ));
        assert!(!index.path_to_canonical.contains_key(&renamed_alias));
        assert!(index.backlinks_for(Some(&renamed_alias), None).is_empty());

        // reset_for_root clears path_to_canonical.
        assert!(!index.path_to_canonical.is_empty());
        index.reset_for_root(None);
        assert!(index.path_to_canonical.is_empty());
    }

    #[test]
    fn backlinks_for_does_not_call_fs_canonicalize() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        let target = root.join("Target.md");
        let source = root.join("Source.md");
        std::fs::write(&target, "# Target\n").unwrap();
        std::fs::write(&source, "See [[Target]].\n").unwrap();

        let root_canon = crate::windows::canonicalize_path(root);
        let target_canon = crate::windows::canonicalize_path(&target).unwrap();
        let source_canon = crate::windows::canonicalize_path(&source).unwrap();

        let notes = vec![
            build_workspace_note(root, source.clone(), source_canon.clone()),
            build_workspace_note(root, target.clone(), target_canon.clone()),
        ];
        let mut outgoing = HashMap::new();
        outgoing.insert(
            source_canon,
            extract_links_and_tags_from_markdown("See [[Target]].\n").0,
        );
        let backlinks = compute_backlinks(root, root_canon.as_deref(), &notes, &outgoing);

        let mut index = WorkspaceLinkIndex::default();
        let gen1 = index.mark_loading(root.to_path_buf());
        assert!(index.apply_full_scan(
            root.to_path_buf(),
            root_canon,
            gen1,
            notes,
            outgoing,
            backlinks,
            HashMap::new(),
            Vec::new(),
            0,
            false,
        ));

        // Construct an unnormalized path that exists on disk and canonicalizes to target_canon,
        // but is not a key in backlinks or path_to_canonical (`Path::eq` ignores `.`, so use `sub/..`).
        std::fs::create_dir_all(root.join("sub")).unwrap();
        let unnormalized_target = root.join("sub").join("..").join("Target.md");
        assert_ne!(unnormalized_target, target);
        assert_ne!(unnormalized_target, target_canon);
        assert_eq!(
            crate::windows::canonicalize_path(&unnormalized_target).as_deref(),
            Some(target_canon.as_path()),
            "precondition: filesystem canonicalize would resolve the unnormalized path"
        );

        // Because backlinks_for performs zero std::fs::canonicalize calls, this unindexed
        // unnormalized path must return empty rather than hitting the filesystem.
        assert!(
            index
                .backlinks_for(Some(&unnormalized_target), None)
                .is_empty()
        );

        // Conversely, after deleting the file from disk (so fs::canonicalize would fail),
        // looking up the indexed path with active_canonical: None still succeeds via
        // in-memory path_to_canonical without touching the filesystem.
        std::fs::remove_file(&target).unwrap();
        assert!(std::fs::canonicalize(&target).is_err());
        assert_eq!(index.backlinks_for(Some(&target), None).len(), 1);
    }

    #[test]
    fn compute_tag_tree_preserves_hierarchy_counts_and_case_insensitive_direct_note_order() {
        let root = PathBuf::from("/vault");
        let specs: &[(&str, &str)] = &[
            ("B.md", "See #Inbox/To-Read and #inbox/to-read\n"),
            ("a.md", "See #Inbox and #Project/Alpha\n"),
            ("A.md", "See #inbox/To-Read\n"),
            ("sub/Z.md", "See #project/beta\n"),
            ("sub/a.md", "See #Inbox/To-Read\n"),
        ];
        let mut notes = Vec::new();
        let mut file_tags = HashMap::new();
        for (rel, content) in specs {
            let path = root.join(rel);
            let note = build_workspace_note(&root, path.clone(), path.clone());
            let tags = extract_tags_from_markdown(content);
            file_tags.insert(path, tags);
            notes.push(note);
        }
        sort_workspace_notes(&mut notes);

        let (tag_tree, total_unique_tags) = compute_tag_tree(&notes, &file_tags);
        assert_eq!(total_unique_tags, 4);

        let mut index = WorkspaceLinkIndex {
            notes,
            file_tags,
            ..WorkspaceLinkIndex::default()
        };
        index.rebuild_tags();
        assert_eq!(tag_tree, index.tag_tree);
        assert_eq!(total_unique_tags, index.total_unique_tags);

        let by_name = index.sorted_tag_tree(TagSortOrder::NameAsc);
        assert_eq!(by_name[0].full_normalized, "inbox");
        assert_eq!(by_name[0].total_note_count, 4);
        assert_eq!(by_name[0].children[0].full_normalized, "inbox/to-read");
        let direct_rels: Vec<&str> = by_name[0].children[0]
            .direct_notes
            .iter()
            .map(|n| n.note_relative.as_str())
            .collect();
        assert_eq!(direct_rels, vec!["A.md", "B.md", "sub/a.md"]);

        let by_count = index.sorted_tag_tree(TagSortOrder::CountDesc);
        assert_eq!(by_count[0].full_normalized, "inbox");
        assert_eq!(by_count[1].full_normalized, "project");
    }

    #[test]
    fn prune_deleted_path_offloads_to_worker_even_when_idle_and_guards_index_gen() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        let target = root.join("Target.md");
        let source = root.join("sub/Source.md");
        let survivor = root.join("Survivor.md");
        std::fs::write(&target, "# Target\n\nBody #shared\n").unwrap();
        std::fs::write(&source, "See [[Target]] #sub-only #shared\n").unwrap();
        std::fs::write(&survivor, "See [[Target]] #keep\n").unwrap();

        let mut index = WorkspaceLinkIndex::default();
        let gen1 = index.mark_loading(root.to_path_buf());
        let mut worker = LinkIndexWorker::new();
        worker.enqueue_full_scan(LinkIndexFullScanJob {
            window_key: "primary".to_owned(),
            root: root.to_path_buf(),
            index_gen: gen1,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        match worker.drain_completed().into_iter().next().unwrap() {
            LinkIndexResult::FullScan {
                root,
                root_canonical,
                index_gen,
                notes,
                outgoing,
                backlinks,
                file_tags,
                tag_tree,
                total_unique_tags,
                truncated,
                ..
            } => {
                assert!(index.apply_full_scan(
                    root,
                    root_canonical,
                    index_gen,
                    notes,
                    outgoing,
                    backlinks,
                    file_tags,
                    tag_tree,
                    total_unique_tags,
                    truncated,
                ));
            }
            _ => panic!("expected FullScan"),
        }

        let target_canon = crate::windows::canonicalize_path(&target).unwrap();
        let sub_dir = root.join("sub");
        let sub_canon = crate::windows::canonicalize_path(&sub_dir);
        assert_eq!(
            index
                .backlinks_for(Some(&target), Some(&target_canon))
                .len(),
            2
        );
        assert_eq!(index.total_unique_tags, 3);
        assert!(
            !worker.has_pending_or_in_flight(),
            "worker must be idle before prune_deleted_path"
        );

        // UI-thread prune drops notes/outgoing/file_tags in O(N) without rebuilding backlinks/tags.
        assert!(index.prune_deleted_path(&sub_dir, sub_canon.as_deref()));
        assert_eq!(index.notes.len(), 2);

        // Worker prune always enqueues onto the background thread even when idle.
        worker.prune_deleted_path(
            "primary",
            root.to_path_buf(),
            gen1,
            sub_dir,
            sub_canon,
            None,
        );
        worker.flush();
        assert_ne!(
            worker.last_worker_thread_id(),
            Some(std::thread::current().id()),
            "prune_deleted_path must execute on the background worker thread"
        );

        let prune_res = worker.drain_completed().into_iter().next().unwrap();
        let (pr_root, pr_gen, pr_backlinks, pr_tag_tree) = match prune_res {
            LinkIndexResult::PruneDeletedPath {
                root,
                index_gen,
                backlinks,
                tag_tree,
                ..
            } => (root, index_gen, backlinks, tag_tree),
            _ => panic!("expected PruneDeletedPath"),
        };
        assert!(pr_backlinks.is_some());
        assert!(pr_tag_tree.is_some());

        // Stale index_gen must be rejected and retire its payload.
        let (stale_applied, stale_retired, stale_needs_scan) = index.apply_pruned_path_retiring(
            &pr_root,
            pr_gen + 99,
            pr_backlinks.clone(),
            pr_tag_tree.clone(),
        );
        assert!(!stale_applied);
        assert!(stale_retired.is_some());
        assert!(!stale_needs_scan);

        // Current index_gen swaps in updated backlinks and tag tree and retires old data.
        let (applied, retired, needs_full_scan) =
            index.apply_pruned_path_retiring(&pr_root, pr_gen, pr_backlinks, pr_tag_tree);
        assert!(applied);
        assert!(retired.is_some());
        assert!(!needs_full_scan);
        assert_eq!(
            index
                .backlinks_for(Some(&target), Some(&target_canon))
                .len(),
            1
        );
        assert_eq!(index.total_unique_tags, 2);
        let root_tags: Vec<String> = index
            .sorted_tag_tree(TagSortOrder::NameAsc)
            .into_iter()
            .map(|n| n.full_normalized)
            .collect();
        assert_eq!(root_tags, vec!["keep".to_owned(), "shared".to_owned()]);
    }

    #[test]
    fn rename_fifo_order_prunes_old_path_before_refreshing_new_path() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        let target = root.join("Target.md");
        let old_path = root.join("Old.md");
        let new_path = root.join("New.md");
        std::fs::write(&target, "# Target\n").unwrap();
        std::fs::write(&old_path, "See [[Target]] #old-tag\n").unwrap();

        let mut index = WorkspaceLinkIndex::default();
        let gen1 = index.mark_loading(root.to_path_buf());
        let mut worker = LinkIndexWorker::new();
        worker.enqueue_full_scan(LinkIndexFullScanJob {
            window_key: "primary".to_owned(),
            root: root.to_path_buf(),
            index_gen: gen1,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        for res in worker.drain_completed() {
            if let LinkIndexResult::FullScan {
                root,
                root_canonical,
                index_gen,
                notes,
                outgoing,
                backlinks,
                file_tags,
                tag_tree,
                total_unique_tags,
                truncated,
                ..
            } = res
            {
                assert!(index.apply_full_scan(
                    root,
                    root_canonical,
                    index_gen,
                    notes,
                    outgoing,
                    backlinks,
                    file_tags,
                    tag_tree,
                    total_unique_tags,
                    truncated,
                ));
            }
        }

        let old_canon = crate::windows::canonicalize_path(&old_path);
        std::fs::rename(&old_path, &new_path).unwrap();
        std::fs::write(&new_path, "See [[Target]] #new-tag\n").unwrap();
        let new_canon = crate::windows::canonicalize_path(&new_path);

        assert!(index.prune_deleted_path(&old_path, old_canon.as_deref()));
        worker.prune_deleted_path(
            "primary",
            root.to_path_buf(),
            gen1,
            old_path,
            old_canon,
            None,
        );
        worker.enqueue_file_refresh(LinkIndexFileRefreshJob {
            window_key: "primary".to_owned(),
            root: root.to_path_buf(),
            file_path: new_path.clone(),
            canonical_path: new_canon,
            index_gen: gen1,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();

        let results = worker.drain_completed();
        assert_eq!(results.len(), 2);
        assert!(matches!(
            results[0],
            LinkIndexResult::PruneDeletedPath { .. }
        ));
        assert!(matches!(results[1], LinkIndexResult::FileRefresh { .. }));

        for res in results {
            match res {
                LinkIndexResult::PruneDeletedPath {
                    root,
                    index_gen,
                    backlinks,
                    tag_tree,
                    ..
                } => {
                    let (applied, _, needs_scan) =
                        index.apply_pruned_path_retiring(&root, index_gen, backlinks, tag_tree);
                    assert!(applied);
                    assert!(!needs_scan);
                }
                LinkIndexResult::FileRefresh {
                    root,
                    index_gen,
                    note,
                    removed_path,
                    removed_canonical,
                    links,
                    backlinks,
                    tags,
                    tag_tree,
                    ..
                } => {
                    let (applied, _, needs_scan) = index.apply_file_refresh_retiring(
                        &root,
                        index_gen,
                        note,
                        removed_path,
                        removed_canonical,
                        links,
                        backlinks,
                        tags,
                        tag_tree,
                    );
                    assert!(applied);
                    assert!(!needs_scan);
                }
                _ => panic!("unexpected result"),
            }
        }

        let target_canon = crate::windows::canonicalize_path(&target).unwrap();
        let backlinks = index.backlinks_for(Some(&target), Some(&target_canon));
        assert_eq!(backlinks.len(), 1);
        assert_eq!(backlinks[0].source_name, "New.md");
        assert_eq!(index.total_unique_tags, 1);
        assert_eq!(index.tag_tree[0].full_normalized, "new-tag");
    }

    #[test]
    fn apply_file_refresh_and_prune_cache_miss_signal_full_scan_without_sync_rebuild() {
        let root = PathBuf::from("/vault");
        let a_path = root.join("A.md");
        let b_path = root.join("B.md");
        let a_note = build_workspace_note(&root, a_path.clone(), a_path.clone());
        let b_note = build_workspace_note(&root, b_path.clone(), b_path.clone());
        let notes = vec![a_note.clone(), b_note.clone()];
        let mut outgoing = HashMap::new();
        outgoing.insert(
            a_path.clone(),
            extract_links_and_tags_from_markdown("See [[B]] #alpha\n").0,
        );
        let mut file_tags = HashMap::new();
        file_tags.insert(a_path.clone(), extract_tags_from_markdown("#alpha\n"));
        let backlinks = compute_backlinks(&root, Some(root.as_path()), &notes, &outgoing);
        let (tag_tree, total_unique_tags) = compute_tag_tree(&notes, &file_tags);

        let mut index = WorkspaceLinkIndex::default();
        let gen1 = index.mark_loading(root.clone());
        assert!(index.apply_full_scan(
            root.clone(),
            Some(root.clone()),
            gen1,
            notes,
            outgoing,
            backlinks.clone(),
            file_tags,
            tag_tree.clone(),
            total_unique_tags,
            false,
        ));

        // Cache miss on mutated FileRefresh signals needs_full_scan without synchronous rebuild.
        let (applied, retired, needs_full_scan) = index.apply_file_refresh_retiring(
            &root,
            gen1,
            Some(a_note),
            None,
            None,
            Vec::new(),
            None,
            extract_tags_from_markdown("#beta\n"),
            None,
        );
        assert!(applied);
        assert!(retired.is_none());
        assert!(needs_full_scan);
        // Existing backlinks/tag_tree remain untouched until background full scan arrives.
        assert_eq!(index.backlinks, backlinks);
        assert_eq!(index.tag_tree, tag_tree);

        // Non-mutated no-op FileRefresh with None payloads does not request a full scan.
        let (applied, _, needs_full_scan) = index.apply_file_refresh_retiring(
            &root,
            gen1,
            None,
            None,
            None,
            Vec::new(),
            None,
            Vec::new(),
            None,
        );
        assert!(applied);
        assert!(!needs_full_scan);

        // Cache miss on PruneDeletedPath signals needs_full_scan for current gen, not stale gen.
        let (applied, _, needs_full_scan) =
            index.apply_pruned_path_retiring(&root, gen1, None, None);
        assert!(!applied);
        assert!(needs_full_scan);

        let (stale_applied, _, stale_needs_scan) =
            index.apply_pruned_path_retiring(&root, gen1 + 1, None, None);
        assert!(!stale_applied);
        assert!(!stale_needs_scan);
    }

    #[test]
    fn tagged_5000_notes_ui_apply_and_500_note_delete_prune_regression() {
        use std::time::Instant;

        const NOTE_COUNT: usize = MAX_LINK_INDEX_FILES;
        const FOLDERS: usize = 10;
        const PER_FOLDER: usize = NOTE_COUNT / FOLDERS;

        let root = PathBuf::from("/vault");
        let mut notes = Vec::with_capacity(NOTE_COUNT);
        let mut outgoing = HashMap::with_capacity(NOTE_COUNT);
        let mut file_tags = HashMap::with_capacity(NOTE_COUNT);

        for i in 0..NOTE_COUNT {
            let folder = i / PER_FOLDER;
            let rel = format!("dir_{folder:02}/Note_{i:04}.md");
            let path = root.join(&rel);
            let note = build_workspace_note(&root, path.clone(), path.clone());
            let target_idx = (i + 1) % NOTE_COUNT;
            let links = vec![OutgoingLink {
                raw_target: format!("Note_{target_idx:04}"),
                is_wikilink: true,
                line_number: 1,
                byte_offset: 0,
                snippet: String::new(),
            }];
            let tags = vec![
                TagOccurrence {
                    normalized: format!("area/folder_{folder:02}/topic_{:02}", i % 20),
                    display: format!("Area/Folder_{folder:02}/Topic_{:02}", i % 20),
                    line_number: 1,
                    byte_offset: 0,
                    byte_end: 10,
                    snippet: String::new(),
                },
                TagOccurrence {
                    normalized: format!("status/bucket_{:02}", i % 10),
                    display: format!("Status/Bucket_{:02}", i % 10),
                    line_number: 2,
                    byte_offset: 12,
                    byte_end: 24,
                    snippet: String::new(),
                },
            ];
            notes.push(note);
            outgoing.insert(path.clone(), links);
            file_tags.insert(path, tags);
        }
        sort_workspace_notes(&mut notes);

        let sync_full_start = Instant::now();
        let full_backlinks = compute_backlinks(&root, Some(root.as_path()), &notes, &outgoing);
        let (full_tag_tree, full_unique_tags) = compute_tag_tree(&notes, &file_tags);
        let sync_full_elapsed = sync_full_start.elapsed();

        let mut index = WorkspaceLinkIndex::default();
        let gen1 = index.mark_loading(root.clone());

        let ui_full_start = Instant::now();
        let (applied, _retired_full) = index.apply_full_scan_retiring(
            root.clone(),
            Some(root.clone()),
            gen1,
            notes.clone(),
            outgoing.clone(),
            full_backlinks,
            file_tags.clone(),
            full_tag_tree,
            full_unique_tags,
            false,
        );
        let ui_full_elapsed = ui_full_start.elapsed();
        assert!(applied);
        assert_eq!(index.notes.len(), NOTE_COUNT);

        // Single-file refresh with precomputed off-thread backlinks and tag tree.
        let edited_note = notes[0].clone();
        let edited_links = vec![OutgoingLink {
            raw_target: "Note_0042".to_owned(),
            is_wikilink: true,
            line_number: 1,
            byte_offset: 0,
            snippet: String::new(),
        }];
        let edited_tags = vec![TagOccurrence {
            normalized: "review/updated".to_owned(),
            display: "Review/Updated".to_owned(),
            line_number: 1,
            byte_offset: 0,
            byte_end: 14,
            snippet: String::new(),
        }];
        outgoing.insert(edited_note.canonical_path.clone(), edited_links.clone());
        file_tags.insert(edited_note.canonical_path.clone(), edited_tags.clone());

        let sync_refresh_start = Instant::now();
        let refreshed_backlinks = compute_backlinks(&root, Some(root.as_path()), &notes, &outgoing);
        let refreshed_tag_tree = compute_tag_tree(&notes, &file_tags);
        let sync_refresh_elapsed = sync_refresh_start.elapsed();

        let ui_refresh_start = Instant::now();
        let (applied, retired_refresh, needs_full_scan) = index.apply_file_refresh_retiring(
            &root,
            gen1,
            Some(edited_note),
            None,
            None,
            edited_links,
            Some(refreshed_backlinks),
            edited_tags,
            Some(refreshed_tag_tree),
        );
        let ui_refresh_elapsed = ui_refresh_start.elapsed();
        assert!(applied);
        assert!(!needs_full_scan);
        assert!(retired_refresh.is_some());
        drop(retired_refresh);

        // 500-note folder delete (dir_00).
        let deleted_dir = root.join("dir_00");
        let ui_prune_start = Instant::now();
        let pruned = index.prune_deleted_path(&deleted_dir, Some(deleted_dir.as_path()));
        let ui_prune_elapsed = ui_prune_start.elapsed();
        assert!(pruned);
        assert_eq!(index.notes.len(), NOTE_COUNT - PER_FOLDER);

        let sync_prune_start = Instant::now();
        let pruned_backlinks =
            compute_backlinks(&root, Some(root.as_path()), &index.notes, &index.outgoing);
        let pruned_tag_tree = compute_tag_tree(&index.notes, &index.file_tags);
        let sync_prune_elapsed = sync_prune_start.elapsed();

        let ui_prune_apply_start = Instant::now();
        let (applied, retired_prune, needs_full_scan) = index.apply_pruned_path_retiring(
            &root,
            gen1,
            Some(pruned_backlinks.clone()),
            Some(pruned_tag_tree.clone()),
        );
        let ui_prune_apply_elapsed = ui_prune_apply_start.elapsed();
        assert!(applied);
        assert!(!needs_full_scan);
        assert!(retired_prune.is_some());
        assert_eq!(index.backlinks, pruned_backlinks);
        assert_eq!(index.tag_tree, pruned_tag_tree.0);
        assert_eq!(index.total_unique_tags, pruned_tag_tree.1);
        drop(retired_prune);

        assert!(
            ui_full_elapsed < sync_full_elapsed,
            "UI apply_full_scan_retiring ({ui_full_elapsed:?}) must be faster than sync rebuild ({sync_full_elapsed:?})"
        );
        assert!(
            ui_refresh_elapsed < sync_refresh_elapsed,
            "UI apply_file_refresh_retiring ({ui_refresh_elapsed:?}) must be faster than sync rebuild ({sync_refresh_elapsed:?})"
        );
        assert!(
            ui_prune_elapsed + ui_prune_apply_elapsed < sync_prune_elapsed,
            "UI prune + apply ({:?}) must be faster than sync rebuild ({sync_prune_elapsed:?})",
            ui_prune_elapsed + ui_prune_apply_elapsed
        );
    }

    #[test]
    #[ignore = "performance benchmark; run with cargo test --release -- --ignored --nocapture"]
    fn benchmark_5000_tagged_notes_refresh_and_500_note_folder_delete() {
        use std::time::Instant;

        const NOTE_COUNT: usize = MAX_LINK_INDEX_FILES;
        const FOLDERS: usize = 10;
        const PER_FOLDER: usize = NOTE_COUNT / FOLDERS;

        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("vault");
        for f in 0..FOLDERS {
            std::fs::create_dir_all(root.join(format!("dir_{f:02}"))).unwrap();
        }
        for i in 0..NOTE_COUNT {
            let f = i / PER_FOLDER;
            let next = (i + 1) % NOTE_COUNT;
            let path = root.join(format!("dir_{f:02}/note_{i:04}.md"));
            let body = format!(
                "# Note {i}\n\nLinks to [[note_{next:04}]]. #Area/Folder_{f:02}/Topic_{:02} #Status/Bucket_{:02}\n",
                i % 20,
                i % 10
            );
            std::fs::write(&path, body).unwrap();
        }

        let mut index = WorkspaceLinkIndex::default();
        let gen1 = index.mark_loading(root.clone());
        let mut worker = LinkIndexWorker::new();
        worker.enqueue_full_scan(LinkIndexFullScanJob {
            window_key: "primary".to_owned(),
            root: root.clone(),
            index_gen: gen1,
            max_files: MAX_LINK_INDEX_FILES,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();

        let (
            res_root,
            res_root_canon,
            res_gen,
            res_notes,
            res_outgoing,
            res_backlinks,
            res_file_tags,
            res_tag_tree,
            res_total_unique_tags,
            res_truncated,
        ) = match worker.drain_completed().into_iter().next().unwrap() {
            LinkIndexResult::FullScan {
                root,
                root_canonical,
                index_gen,
                notes,
                outgoing,
                backlinks,
                file_tags,
                tag_tree,
                total_unique_tags,
                truncated,
                ..
            } => (
                root,
                root_canonical,
                index_gen,
                notes,
                outgoing,
                backlinks,
                file_tags,
                tag_tree,
                total_unique_tags,
                truncated,
            ),
            _ => panic!("expected FullScan"),
        };

        let ui_full_start = Instant::now();
        let (applied, retired) = index.apply_full_scan_retiring(
            res_root,
            res_root_canon,
            res_gen,
            res_notes,
            res_outgoing,
            res_backlinks,
            res_file_tags,
            res_tag_tree,
            res_total_unique_tags,
            res_truncated,
        );
        assert!(applied);
        if let Some(retired) = retired {
            worker.retire_data(retired);
        }
        let ui_full_elapsed = ui_full_start.elapsed();
        worker.flush();

        // Single-file refresh.
        let edited = root.join("dir_01/note_0500.md");
        std::fs::write(
            &edited,
            "# Note 500\n\nUpdated [[note_0042]] #Review/Updated.\n",
        )
        .unwrap();
        worker.enqueue_file_refresh(LinkIndexFileRefreshJob {
            window_key: "primary".to_owned(),
            root: root.clone(),
            file_path: edited,
            canonical_path: None,
            index_gen: gen1,
            max_file_bytes: MAX_LINK_INDEX_FILE_BYTES,
            wake_handle: None,
        });
        worker.flush();
        let (
            rf_root,
            rf_gen,
            rf_note,
            rf_removed_path,
            rf_removed_canon,
            rf_links,
            rf_backlinks,
            rf_tags,
            rf_tag_tree,
        ) = match worker.drain_completed().into_iter().next().unwrap() {
            LinkIndexResult::FileRefresh {
                root,
                index_gen,
                note,
                removed_path,
                removed_canonical,
                links,
                backlinks,
                tags,
                tag_tree,
                ..
            } => (
                root,
                index_gen,
                note,
                removed_path,
                removed_canonical,
                links,
                backlinks,
                tags,
                tag_tree,
            ),
            _ => panic!("expected FileRefresh"),
        };

        let ui_refresh_start = Instant::now();
        let (applied, retired, needs_full_scan) = index.apply_file_refresh_retiring(
            &rf_root,
            rf_gen,
            rf_note,
            rf_removed_path,
            rf_removed_canon,
            rf_links,
            rf_backlinks,
            rf_tags,
            rf_tag_tree,
        );
        assert!(applied);
        assert!(!needs_full_scan);
        if let Some(retired) = retired {
            worker.retire_data(retired);
        }
        let ui_refresh_elapsed = ui_refresh_start.elapsed();
        worker.flush();

        let sync_refresh_start = Instant::now();
        let _ = compute_backlinks(
            &root,
            index.root_canonical.as_deref(),
            &index.notes,
            &index.outgoing,
        );
        let _ = compute_tag_tree(&index.notes, &index.file_tags);
        let sync_refresh_elapsed = sync_refresh_start.elapsed();

        // 500-note folder delete (dir_00).
        let deleted_dir = root.join("dir_00");
        let deleted_canon = crate::windows::canonicalize_path(&deleted_dir);
        let ui_prune_start = Instant::now();
        assert!(index.prune_deleted_path(&deleted_dir, deleted_canon.as_deref()));
        worker.prune_deleted_path(
            "primary",
            root.clone(),
            gen1,
            deleted_dir,
            deleted_canon,
            None,
        );
        let ui_prune_elapsed = ui_prune_start.elapsed();
        worker.flush();

        let (pr_root, pr_gen, pr_backlinks, pr_tag_tree) =
            match worker.drain_completed().into_iter().next().unwrap() {
                LinkIndexResult::PruneDeletedPath {
                    root,
                    index_gen,
                    backlinks,
                    tag_tree,
                    ..
                } => (root, index_gen, backlinks, tag_tree),
                _ => panic!("expected PruneDeletedPath"),
            };
        let ui_prune_apply_start = Instant::now();
        let (applied, retired, needs_full_scan) =
            index.apply_pruned_path_retiring(&pr_root, pr_gen, pr_backlinks, pr_tag_tree);
        assert!(applied);
        assert!(!needs_full_scan);
        if let Some(retired) = retired {
            worker.retire_data(retired);
        }
        let ui_prune_apply_elapsed = ui_prune_apply_start.elapsed();
        worker.flush();

        let sync_prune_start = Instant::now();
        let _ = compute_backlinks(
            &root,
            index.root_canonical.as_deref(),
            &index.notes,
            &index.outgoing,
        );
        let _ = compute_tag_tree(&index.notes, &index.file_tags);
        let sync_prune_elapsed = sync_prune_start.elapsed();

        let refresh_speedup =
            sync_refresh_elapsed.as_secs_f64() / ui_refresh_elapsed.as_secs_f64().max(1e-9);
        let prune_speedup = sync_prune_elapsed.as_secs_f64()
            / (ui_prune_elapsed + ui_prune_apply_elapsed)
                .as_secs_f64()
                .max(1e-9);
        println!(
            "5,000-tagged-note benchmark:\n  UI apply full scan:  {ui_full_elapsed:?}\n  UI apply refresh:    {ui_refresh_elapsed:?} vs sync {sync_refresh_elapsed:?} ({refresh_speedup:.1}x speedup)\n  UI 500-note prune:   {ui_prune_elapsed:?} + apply {ui_prune_apply_elapsed:?} vs sync {sync_prune_elapsed:?} ({prune_speedup:.1}x speedup)"
        );

        assert!(
            ui_refresh_elapsed.as_secs_f64() * 1000.0 < 2.0,
            "UI apply_file_refresh exceeded 2 ms: {ui_refresh_elapsed:?}"
        );
        assert!(
            ui_prune_apply_elapsed.as_secs_f64() * 1000.0 < 2.0,
            "UI apply_pruned_path exceeded 2 ms: {ui_prune_apply_elapsed:?}"
        );
        assert!(
            refresh_speedup >= 10.0,
            "expected >= 10x refresh UI speedup, got {refresh_speedup:.1}x"
        );
        assert!(
            prune_speedup >= 5.0,
            "expected >= 5x 500-note prune UI speedup, got {prune_speedup:.1}x"
        );
    }

    fn reference_line_and_snippet_at(source: &str, byte_offset: usize) -> (usize, String) {
        let safe_offset = source.floor_char_boundary(byte_offset.min(source.len()));
        let line_start = source[..safe_offset].rfind('\n').map_or(0, |i| i + 1);
        let line_end = source[safe_offset..]
            .find('\n')
            .map_or(source.len(), |i| safe_offset + i);
        let line_number = source[..line_start].bytes().filter(|&b| b == b'\n').count() + 1;
        let raw_line = source[line_start..line_end].trim();
        let snippet = if raw_line.chars().count() > MAX_SNIPPET_CHARS {
            let mut s: String = raw_line.chars().take(MAX_SNIPPET_CHARS).collect();
            s.push('…');
            s
        } else {
            raw_line.to_owned()
        };
        (line_number, snippet)
    }

    #[test]
    fn line_cursor_matches_stateless_forward_backward_same_line_and_utf8() {
        let long_line = "x".repeat(MAX_SNIPPET_CHARS + 25);
        let source = format!(
            "First line #one\nSecond 中文 line 🚀 #two\n\nFourth line\n{long_line}\nSixth line\n"
        );
        let mut cursor = LineCursor::new(&source);

        // Exercise forward jumps, same-line lookups, backward jumps (including back to line 1),
        // mid-UTF-8 byte offsets, and out-of-bounds offsets.
        let utf8_pos = source.find('中').unwrap();
        let emoji_pos = source.find('🚀').unwrap();
        let long_pos = source.find(&long_line).unwrap();
        let offsets = [
            0,
            6,
            utf8_pos + 1,
            emoji_pos + 2,
            long_pos + 10,
            source.len() + 50,
            long_pos,
            utf8_pos,
            3,
            0,
            source.len(),
        ];

        for offset in offsets {
            assert_eq!(
                cursor.line_and_snippet_at(offset),
                reference_line_and_snippet_at(&source, offset),
                "mismatch at byte_offset={offset}"
            );
        }
    }

    #[test]
    fn extract_links_and_tags_matches_stateless_across_frontmatter_escaped_text_and_large_doc() {
        let mut md = String::from(
            "---\ntitle: Regression\ntags:\n  - Inbox/To-Read\n  - \"Project/Alpha\"\n---\n\n",
        );
        // Include wikilinks, markdown links, autolinks, inline tags, multi-byte UTF-8, and
        // escaped/entity text events where `exact_slice` is false and fallback `find` runs.
        md.push_str(
            "Intro with [[NoteOne]] and [local](docs/a.md) and #alpha #beta and <https://example.com#ignored-frag>.\n",
        );
        md.push_str("Escaped \\& #dup and #中文/标签 and #dup again.\n");
        md.push_str("Entity &amp; #second-tag with [[NoteTwo|Alias]] and <user@example.com>.\n");
        for i in 0..500 {
            md.push_str(&format!(
                "Synthetic line {i:04} with [[Target{i:04}]] and [doc](sub/doc_{i:04}.md) and #batch/tag_{i:04} 中文.\n"
            ));
        }

        let (links, tags) = extract_links_and_tags_from_markdown(&md);
        let tags_only = extract_tags_from_markdown(&md);

        assert_eq!(links.len(), 1_004);
        assert_eq!(tags.len(), 508);
        assert_eq!(tags_only, tags);

        for link in &links {
            let expected = reference_line_and_snippet_at(&md, link.byte_offset);
            assert_eq!(
                (link.line_number, link.snippet.as_str()),
                (expected.0, expected.1.as_str()),
                "link mismatch for {}",
                link.raw_target
            );
        }
        for tag in &tags {
            let expected = reference_line_and_snippet_at(&md, tag.byte_offset);
            assert_eq!(
                (tag.line_number, tag.snippet.as_str()),
                (expected.0, expected.1.as_str()),
                "tag mismatch for {}",
                tag.display
            );
        }

        // Verify backward-offset fallback directly when `exact_slice` is false across lines.
        let multi_line_source = "Line 1 #repeat\nLine 2 #repeat and #later\n";
        let mut fallback_cursor = LineCursor::new(multi_line_source);
        let mut fallback_tags = Vec::new();
        // Force `exact_slice == false` by passing slightly different text spanning both lines;
        // #later advances the cursor to line 2, then #repeat finds line 1 (< last_offset).
        extract_inline_tags_from_text_event(
            multi_line_source,
            "Line 2 #later\nLine 1 #repeat",
            0..multi_line_source.len(),
            &mut fallback_cursor,
            &mut fallback_tags,
        );
        assert_eq!(fallback_tags.len(), 2);
        assert_eq!(fallback_tags[0].normalized, "later");
        assert_eq!(fallback_tags[0].line_number, 2);
        assert_eq!(fallback_tags[1].normalized, "repeat");
        assert_eq!(fallback_tags[1].line_number, 1);
    }

    #[test]
    fn extract_tags_fast_path_handles_link_only_frontmatter_only_and_autolinks() {
        // Link-only document with no `#` and no `---` frontmatter hits the fast-path early return.
        let link_only = "See [[Alpha]] and [Beta](beta.md) and [[Gamma|Display]].\n";
        let (links, tags) = extract_links_and_tags_from_markdown(link_only);
        assert_eq!(links.len(), 3);
        assert!(tags.is_empty());
        assert!(extract_tags_from_markdown(link_only).is_empty());

        // Frontmatter-only tags (starts with `---`, contains no `#`) must still be extracted.
        let frontmatter_only = "---\ntags: [Work, Personal/Notes]\n---\nSee [[Alpha]] here.\n";
        let (fm_links, fm_tags) = extract_links_and_tags_from_markdown(frontmatter_only);
        assert_eq!(fm_links.len(), 1);
        assert_eq!(fm_tags.len(), 2);
        assert_eq!(extract_tags_from_markdown(frontmatter_only), fm_tags);

        // Autolink fragments must remain excluded in tag-only mode.
        let autolink_doc = "<https://example.com/a#not-a-tag> and [[Link]] and #real-tag\n";
        let (al_links, al_tags) = extract_links_and_tags_from_markdown(autolink_doc);
        assert_eq!(al_links.len(), 1);
        assert_eq!(al_tags.len(), 1);
        assert_eq!(al_tags[0].normalized, "real-tag");
        assert_eq!(extract_tags_from_markdown(autolink_doc), al_tags);
    }

    #[ignore = "performance benchmark; run with cargo test --release -- --ignored --nocapture"]
    #[test]
    fn benchmark_extract_links_and_tags_large_markdown() {
        let filler = "lorem ipsum dolor sit amet consectetur adipiscing elit sed do eiusmod tempor incididunt ut labore et dolore magna aliqua ut enim ad minim veniam quis nostrud exercitation ullamco laboris nisi ut aliquip ex ea commodo consequat ".repeat(9);
        let mut mixed_md = String::with_capacity(2 * 1024 * 1024);
        mixed_md.push_str("---\ntags:\n  - Project/Bench\n  - Perf/LineCursor\n---\n\n");
        for i in 0..1_000 {
            mixed_md.push_str(&format!(
                "Paragraph line {i:05} with [[TargetNote{i:05}]] and [doc](docs/note_{i:05}.md) and #tag/item_{i:05} {filler}end.\n"
            ));
        }

        let mut links_only_md = String::with_capacity(2 * 1024 * 1024);
        for i in 0..1_000 {
            links_only_md.push_str(&format!(
                "Paragraph line {i:05} with [[TargetNote{i:05}]] and [doc](docs/note_{i:05}.md) {filler}without tags.\n"
            ));
        }

        let t_both = std::time::Instant::now();
        let (links, tags) = extract_links_and_tags_from_markdown(&mixed_md);
        let both_elapsed = t_both.elapsed();

        let t_tags_mixed = std::time::Instant::now();
        let tags_only_mixed = extract_tags_from_markdown(&mixed_md);
        let tags_mixed_elapsed = t_tags_mixed.elapsed();

        let t_tags_links_only = std::time::Instant::now();
        let tags_only_none = extract_tags_from_markdown(&links_only_md);
        let tags_links_only_elapsed = t_tags_links_only.elapsed();

        eprintln!(
            "mixed_md={} bytes, links={}, tags={}: extract_links_and_tags={:?}, extract_tags={:?}",
            mixed_md.len(),
            links.len(),
            tags.len(),
            both_elapsed,
            tags_mixed_elapsed
        );
        eprintln!(
            "links_only_md={} bytes, tags={}: extract_tags={:?}",
            links_only_md.len(),
            tags_only_none.len(),
            tags_links_only_elapsed
        );

        assert_eq!(links.len(), 2_000);
        assert_eq!(tags.len(), 1_002);
        assert_eq!(tags_only_mixed.len(), tags.len());
        assert!(tags_only_none.is_empty());
    }
}
