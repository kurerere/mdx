use std::path::PathBuf;

use crate::app::*;
use crate::document::*;
use crate::i18n::Language;
use crate::rich_md::{EditorBlock, RichBlockKind, new_rich_edit};
use crate::settings::{self, SettingsDialogState, Theme, ThemePreset};
use crate::updater;

pub(crate) fn scene_release_info() -> updater::ReleaseInfo {
    updater::ReleaseInfo {
        version: "0.2.0".to_owned(),
        tag: "v0.2.0".to_owned(),
        notes: concat!(
            "- Lazy block store with content-fingerprint dirty tracking\n",
            "- Native Mermaid diagram rendering and live preview\n",
            "- Smooth incremental updates in the titlebar"
        )
        .to_owned(),
        html_url: "https://github.com/kurerere/mdx/releases/tag/v0.2.0".to_owned(),
        asset_name: "mdx-v0.2.0-windows-x86_64.zip".to_owned(),
        download_url:
            "https://github.com/kurerere/mdx/releases/download/v0.2.0/mdx-v0.2.0-windows-x86_64.zip"
                .to_owned(),
        asset_size: Some(12_480_000),
        checksum_url: None,
    }
}

pub(crate) fn set_scene_downloading(s: &mut State, progress: f32) {
    let rel = scene_release_info();
    let total = rel.asset_size.unwrap_or(12_480_000);
    let downloaded = ((total as f64) * f64::from(progress)).round() as u64;
    s.updater.phase = updater::UpdatePhase::Downloading {
        release: rel,
        downloaded,
        total: Some(total),
    };
    s.updater.display_progress = progress;
    s.updater.target_progress = progress;
}

pub(crate) fn set_scene_ready(s: &mut State) {
    s.updater.phase = updater::UpdatePhase::ReadyToRestart {
        release: scene_release_info(),
        staged_binary: PathBuf::from("staged-mdx"),
        staging_dir: PathBuf::from("mdx-staging"),
    };
    s.updater.display_progress = 1.0;
    s.updater.target_progress = 1.0;
}

const MATH_FRONTMATTER_PREFIX_MD: &str = concat!(
    "---\n",
    "title: Native Math, Frontmatter & Footnotes\n",
    "author: Ada Lovelace\n",
    "date: 2026-12-21\n",
    "tags: [markdown, latex, yaml]\n",
    "---\n\n",
    "# Scientific Notes\n\n",
    "Mass-energy equivalence $E = mc^2$ and Euler's identity $e^{i\\pi} + 1 = 0$ render inline[^1], while code spans like `$x + y$` stay verbatim[^2].\n\n",
    "$$\n",
    "\\int_0^\\infty e^{-x^2} \\, dx = \\frac{\\sqrt{\\pi}}{2}\n",
    "$$\n\n",
    "$$\n",
    "\\sum_{k=1}^{n} k^2 = \\frac{n(n+1)(2n+1)}{6}\n",
    "$$\n\n",
    "$$\n",
    "A = \\begin{pmatrix} a & b \\\\ c & d \\end{pmatrix}\n",
    "$$\n\n",
);

const MATH_FRONTMATTER_MALFORMED_MD: &str = concat!("$$\n", "\\frac{1}{2\n", "$$\n\n");

const MATH_FRONTMATTER_FOOTNOTES_MD: &str = concat!(
    "[^1]: Inline math is typeset natively without external webviews.\n\n",
    "[^2]: Footnotes support bidirectional navigation and inline $a^2 + b^2 = c^2$ expressions.\n"
);

const MERMAID_SCENE_MD: &str = concat!(
    "# Mermaid Architecture Diagrams\n\n",
    "Diagrams are laid out on a background worker with stale-while-revalidate caching.\n\n",
    "```mermaid\n",
    "flowchart LR\n",
    "    A[Markdown Input] --> B{Mermaid Worker}\n",
    "    B -->|Cache Hit| C[Instant Render]\n",
    "    B -->|Background Job| D[Vector Layout]\n",
    "    D --> E[UI Wake & Swap]\n",
    "```\n\n",
    "```mermaid\n",
    "sequenceDiagram\n",
    "    participant UI as UI Thread\n",
    "    participant W as MermaidWorker\n",
    "    UI->>W: Enqueue(block_id, key)\n",
    "    W-->>UI: Stale or Placeholder\n",
    "    W->>UI: Wake + Arc<MermaidVectorDiagram>\n",
    "```\n\n",
    "```mermaid\n",
    "not a valid diagram\n",
    "    A --> B\n",
    "```\n",
);

const SAVE_CONFLICT_DISK_MD: &str = concat!(
    "# Project Roadmap\n",
    "\n",
    "## Milestones\n",
    "- [x] Core Markdown parser\n",
    "- [ ] Watch open files on disk\n",
    "- [ ] Publish v0.3 release notes\n",
    "\n",
    "Updated externally by git pull.\n",
);

const SAVE_CONFLICT_MEMORY_MD: &str = concat!(
    "# Project Roadmap\n",
    "\n",
    "## Milestones\n",
    "- [x] Core Markdown parser\n",
    "- [x] Watch open files on disk with debounce\n",
    "- [x] Add conflict diff preview modal\n",
    "- [ ] Publish v0.3 release notes\n",
    "\n",
    "Edited locally in mdx.\n",
);

fn load_scene_doc(s: &mut State) {
    let fixture_path = PathBuf::from("README.md");
    let md = std::fs::read_to_string(&fixture_path).unwrap_or_else(|_| {
        concat!(
            "# Document Title\n\n",
            "Sample scene body paragraph for layout inspection.\n\n",
            "| Key | Value |\n",
            "|:--|:--|\n",
            "| `alpha` | `1` |\n\n",
            "```rust\n",
            "fn main() {}\n",
            "```\n",
        )
        .to_owned()
    });
    s.tabs = vec![Tab::document(1, OpenDocument::file(md, fixture_path))];
    s.active = 0;
    s.next_tab_id = 2;
}

fn load_dual_pane_docs(s: &mut State) {
    load_scene_doc(s);
    let notes_md = concat!(
        "# Architecture Notes\n\n",
        "Side-by-side editing lets you compare two documents without leaving the window.\n\n",
        "## Highlights\n\n",
        "- Independent Preview and Source modes per pane\n",
        "- Draggable split divider with minimum pane width clamping\n",
        "- Flat tab strip with single-window session persistence\n\n",
        "```rust\n",
        "state.open_tab_to_side(tab_id);\n",
        "state.swap_split_panes();\n",
        "```\n",
    )
    .to_owned();
    let mut secondary_doc = OpenDocument::file(notes_md, PathBuf::from("NOTES.md"));
    secondary_doc.switch_to_source();
    let secondary_id = s.next_tab_id;
    s.next_tab_id += 1;
    s.tabs.push(Tab::document(secondary_id, secondary_doc));
    s.open_tab_to_side(secondary_id);
}

fn load_inline_scene_doc(s: &mut State, filename: &str, markdown: String) {
    s.tabs = vec![Tab::document(
        1,
        OpenDocument::file(markdown, PathBuf::from(filename)),
    )];
    s.active = 0;
    s.next_tab_id = 2;
}

fn open_scanned_current_dir(s: &mut State) -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    s.open_folder(&cwd);
    let _ = s.folder_tree.apply_scan_result(
        cwd.clone(),
        std::fs::canonicalize(&cwd).ok(),
        s.folder_tree.scan_gen,
        crate::folder_tree::scan_directory(&cwd, &[]).map_err(|e| e.to_string()),
    );
    Some(cwd)
}

fn setup_empty_recents_scene(s: &mut State, theme: Theme) {
    s.reset_to_empty();
    s.appearance.language = Language::En;
    s.appearance.theme = theme;
    s.recent_folders = vec![
        PathBuf::from("/workspace/mdx-docs"),
        PathBuf::from("/workspace/engineering-specs"),
    ];
    s.recent = vec![
        PathBuf::from("/workspace/mdx-docs/README.md"),
        PathBuf::from("/workspace/engineering-specs/architecture.md"),
    ];
}

fn math_frontmatter_markdown(include_malformed: bool) -> String {
    let mut md = String::with_capacity(
        MATH_FRONTMATTER_PREFIX_MD.len()
            + if include_malformed {
                MATH_FRONTMATTER_MALFORMED_MD.len()
            } else {
                0
            }
            + MATH_FRONTMATTER_FOOTNOTES_MD.len(),
    );
    md.push_str(MATH_FRONTMATTER_PREFIX_MD);
    if include_malformed {
        md.push_str(MATH_FRONTMATTER_MALFORMED_MD);
    }
    md.push_str(MATH_FRONTMATTER_FOOTNOTES_MD);
    md
}

fn setup_math_frontmatter_scene(s: &mut State, theme: Theme, include_malformed: bool) {
    s.appearance.language = Language::En;
    s.appearance.theme = theme;
    load_inline_scene_doc(
        s,
        "scientific-notes.md",
        math_frontmatter_markdown(include_malformed),
    );
}

fn setup_mermaid_scene(s: &mut State, theme: Theme) {
    s.appearance.language = Language::En;
    s.appearance.theme = theme;
    load_inline_scene_doc(s, "architecture.md", MERMAID_SCENE_MD.to_owned());
}

fn setup_update_changelog_scene(s: &mut State, theme: Option<Theme>) {
    load_scene_doc(s);
    if let Some(theme) = theme {
        s.appearance.theme = theme;
    }
    let rel = scene_release_info();
    s.updater.changelog = Some(updater::PendingChangelog {
        from_version: Some("0.1.2".to_owned()),
        version: rel.version,
        tag: rel.tag,
        notes: rel.notes,
        html_url: rel.html_url,
    });
}

fn setup_error_banner_scene(s: &mut State, language: Language) {
    load_scene_doc(s);
    s.appearance.language = language;
    let tab_id = s.active_tab().id;
    let io_err = std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "Permission denied (os error 13)",
    );
    s.push_error(crate::error::AppError::save_file(
        PathBuf::from("README.md"),
        &io_err,
        tab_id,
    ));
    if let Some(first_id) = s.errors.items().first().map(|item| item.id) {
        s.errors.toggle_details(first_id);
    }
}

fn setup_save_conflict_scene(
    s: &mut State,
    theme: Option<Theme>,
    view_mode: Option<SaveConflictDiffView>,
) {
    load_scene_doc(s);
    if let Some(theme) = theme {
        s.appearance.theme = theme;
    }
    s.appearance.language = Language::En;
    let tab_id = s.active_tab().id;
    let disk = ConflictDiskContent::Utf8 {
        text: SAVE_CONFLICT_DISK_MD.to_owned(),
        truncated: false,
    };
    let mut dialog = SaveConflictDialogState::new(
        tab_id,
        PathBuf::from("ROADMAP.md"),
        Some(&disk),
        SAVE_CONFLICT_MEMORY_MD,
    );
    if let Some(view_mode) = view_mode {
        dialog.view_mode = view_mode;
    }
    s.open_save_conflict(dialog);
}

fn mark_scene_doc_dirty(doc: &mut OpenDocument) {
    doc.saved_rev = None;
    doc.cached_dirty = true;
}

fn setup_unsaved_confirm_scene(s: &mut State, preset: ThemePreset, language: Language) {
    load_scene_doc(s);
    s.appearance.select_preset(preset);
    s.appearance.language = language;
    if let Some(doc) = s.active_document_mut() {
        mark_scene_doc_dirty(doc);
    }
    let tab_id = s.active_tab().id;
    s.open_unsaved_confirm(UnsavedConfirmAction::CloseTab(tab_id));
}

fn setup_unsaved_confirm_multi_scene(s: &mut State, preset: ThemePreset, language: Language) {
    load_scene_doc(s);
    s.appearance.select_preset(preset);
    s.appearance.language = language;
    if let Some(doc) = s.active_document_mut() {
        mark_scene_doc_dirty(doc);
    }
    let mut second = OpenDocument::file(
        "# Project Roadmap\n\nPending milestone edits.\n".to_owned(),
        PathBuf::from("ROADMAP.md"),
    );
    mark_scene_doc_dirty(&mut second);
    let second_id = s.alloc_tab_id();
    s.tabs.push(Tab::document(second_id, second));

    let mut third = OpenDocument::file(
        "# Architecture Notes\n\nDraft notes for native dialogs.\n".to_owned(),
        PathBuf::from("architecture-notes.md"),
    );
    mark_scene_doc_dirty(&mut third);
    let third_id = s.alloc_tab_id();
    s.tabs.push(Tab::document(third_id, third));

    s.open_unsaved_confirm(UnsavedConfirmAction::CloseWindow);
}

pub(crate) type SceneEntry = (&'static str, fn(&mut State));

pub(crate) fn app_scenes() -> &'static [SceneEntry] {
    &[
        ("light", |s| {
            load_scene_doc(s);
            s.appearance.theme = Theme::Light;
        }),
        ("dark", |s| {
            load_scene_doc(s);
            s.appearance.theme = Theme::Dark;
        }),
        ("split", |s| {
            load_scene_doc(s);
            s.appearance.theme = Theme::Light;
            if let Some(doc) = s.active_document_mut() {
                doc.switch_to_split();
            }
        }),
        ("split-dark", |s| {
            load_scene_doc(s);
            s.appearance.theme = Theme::Dark;
            if let Some(doc) = s.active_document_mut() {
                doc.switch_to_split();
            }
        }),
        ("dual-pane", |s| {
            load_dual_pane_docs(s);
            s.appearance.language = Language::En;
            s.appearance.theme = Theme::Light;
        }),
        ("dual-pane-dark", |s| {
            load_dual_pane_docs(s);
            s.appearance.language = Language::En;
            s.appearance.theme = Theme::Dark;
        }),
        ("en", |s| {
            load_scene_doc(s);
            s.appearance.language = Language::En;
        }),
        ("settings", |s| {
            s.settings = Some(SettingsDialogState::default());
        }),
        ("settings-en", |s| {
            s.appearance.language = Language::En;
            s.settings = Some(SettingsDialogState::default());
        }),
        ("settings-dark", |s| {
            s.appearance.theme = Theme::Dark;
            s.settings = Some(SettingsDialogState::default());
        }),
        ("settings-general", |s| {
            s.open_settings();
            if let Some(dialog) = &mut s.settings {
                dialog.section = settings::SettingsSection::General;
            }
        }),
        ("outline", |s| {
            load_scene_doc(s);
            s.sidebar_mode = crate::folder_tree::SidebarMode::Outline;
            s.sidebar_open = true;
        }),
        ("command-palette-files", |s| {
            load_scene_doc(s);
            s.appearance.language = Language::En;
            s.appearance.theme = Theme::Light;
            if let Ok(cwd) = std::env::current_dir() {
                s.folder_tree.set_root(cwd.clone(), true);
                let _ = s.folder_tree.apply_recursive_index_result(
                    cwd.clone(),
                    s.folder_tree.show_all_files,
                    s.folder_tree.scan_gen,
                    crate::folder_tree::scan_recursive_files(
                        &cwd,
                        s.folder_tree.show_all_files,
                        crate::folder_tree::MAX_INDEXED_FILES,
                    )
                    .map_err(|e| e.to_string()),
                );
            }
            s.command_palette = Some(crate::palette::CommandPaletteState::new(
                crate::palette::CommandPaletteMode::Files,
            ));
            s.refresh_command_palette_cache();
        }),
        ("command-palette-commands", |s| {
            load_scene_doc(s);
            s.appearance.language = Language::En;
            s.appearance.theme = Theme::Dark;
            s.command_palette = Some(crate::palette::CommandPaletteState::new(
                crate::palette::CommandPaletteMode::Commands,
            ));
            s.refresh_command_palette_cache();
        }),
        ("files-sidebar", |s| {
            load_scene_doc(s);
            let _ = open_scanned_current_dir(s);
        }),
        ("files-sidebar-context-menu", |s| {
            load_scene_doc(s);
            if open_scanned_current_dir(s).is_some()
                && let Some(first_dir) = s
                    .folder_tree
                    .flat_rows
                    .iter()
                    .find(|r| matches!(r.kind, crate::folder_tree::FlatRowKind::Dir { .. }))
            {
                s.file_tree_context_menu = Some(crate::folder_tree::FileTreeContextMenuState {
                    path: first_dir.path.clone(),
                    is_dir: true,
                    symlink_cycle: false,
                    row_key: first_dir.key.clone(),
                    x: 112.0,
                    y: 126.0,
                });
            }
        }),
        ("files-sidebar-delete-confirm", |s| {
            load_scene_doc(s);
            if let Some(cwd) = open_scanned_current_dir(s) {
                let target = cwd.join("README.md");
                s.file_delete_confirm = Some(crate::folder_tree::FileDeleteConfirmState {
                    path: target.clone(),
                    is_dir: false,
                    trigger_key: format!("tree-file-{}", target.display()),
                    dirty_tab_names: vec!["README.md".to_owned()],
                    permanent_fallback: false,
                    fallback_reason: None,
                });
            }
        }),
        ("search-sidebar", |s| {
            load_scene_doc(s);
            s.appearance.language = Language::En;
            if let Ok(cwd) = std::env::current_dir() {
                s.open_folder(&cwd);
                s.sidebar_mode = crate::folder_tree::SidebarMode::Search;
                s.sidebar_open = true;
                s.workspace_search.query = rune::TextEdit::new("Markdown");
                s.dispatch_workspace_search_now();
                // Wait briefly for the local repo scan to finish in the scene.
                for _ in 0..200 {
                    s.apply_completed_workspace_search();
                    if !s.workspace_search.scanning {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
        }),
        ("files-recent-menu", |s| {
            load_scene_doc(s);
            s.appearance.language = Language::En;
            s.appearance.theme = Theme::Light;
            let _ = open_scanned_current_dir(s);
            s.recent_folders = vec![
                PathBuf::from("/workspace/mdx-docs"),
                PathBuf::from("/workspace/design-system"),
                PathBuf::from("/workspace/notes"),
            ];
            s.files_menu = Some(FilesMenuState {
                kind: FilesMenuKind::RecentFolders,
                x: 8.0,
                y: 112.0,
            });
        }),
        ("empty-recents", |s| {
            setup_empty_recents_scene(s, Theme::Light);
        }),
        ("empty-recents-dark", |s| {
            setup_empty_recents_scene(s, Theme::Dark);
        }),
        ("source", |s| {
            load_scene_doc(s);
            if let Some(document) = s.active_document_mut() {
                document.switch_to_source();
            }
        }),
        ("blank", State::reset_to_empty),
        ("blank-dark", |s| {
            s.reset_to_empty();
            s.appearance.theme = Theme::Dark;
        }),
        ("blank-recent", |s| {
            s.reset_to_empty();
            s.recent = vec![PathBuf::from("README.md"), PathBuf::from("AGENTS.md")];
        }),
        ("multi-tab", |s| {
            let first = OpenDocument::file(
                "# First Document\n\nPreview content.\n".to_owned(),
                PathBuf::from("AGENTS.md"),
            );
            let second = OpenDocument::file(
                "# Second Document\n\nPreview content.\n".to_owned(),
                PathBuf::from("README.md"),
            );
            s.tabs = vec![
                Tab::document(1, first),
                Tab::document(2, second),
                Tab::empty(3),
            ];
            s.active = 1;
            s.next_tab_id = 4;
        }),
        ("preview-edit", |s| {
            load_scene_doc(s);
            if let Some(document) = s.active_document_mut()
                && let Some(id) = document.blocks.id_at(1)
            {
                document.focus_rich_block(id, Some(12));
            }
        }),
        ("preview-format-bar", |s| {
            load_scene_doc(s);
            if let Some(document) = s.active_document_mut()
                && let Some(EditorBlock::Rich { id, edit, .. }) = document.blocks.materialize_mut(1)
            {
                let block_id = *id;
                let end = 12.min(edit.text.len());
                edit.set_selection(0, end);
                edit.focused = true;
                document.focused_block = Some(block_id);
            }
        }),
        ("preview-table-edit", |s| {
            load_scene_doc(s);
            if let Some(document) = s.active_document_mut()
                && let Some(tid) = document.blocks.first_table_id()
                && let Some(EditorBlock::Table { table, .. }) =
                    document.blocks.materialize_by_id_mut(tid)
            {
                table.focus_cell(tid, 1, 0);
                document.focused_block = Some(tid);
            }
        }),
        ("preview-code-edit", |s| {
            load_scene_doc(s);
            if let Some(document) = s.active_document_mut()
                && let Some(cid) = document.blocks.first_code_id()
                && let Some(EditorBlock::Code { edit, .. }) =
                    document.blocks.materialize_by_id_mut(cid)
            {
                edit.focused = true;
                document.active_code_block = Some(cid);
                document.focused_block = Some(cid);
            }
        }),
        ("preview-slash", |s| {
            load_scene_doc(s);
            if let Some(document) = s.active_document_mut() {
                let new_id = document.alloc_block_id();
                let mut edit = new_rich_edit("/", Vec::new());
                edit.set_caret(1);
                edit.focused = true;
                let pos = 2.min(document.blocks.len());
                document.blocks.insert_block(
                    pos,
                    EditorBlock::Rich {
                        id: new_id,
                        kind: RichBlockKind::Paragraph,
                        edit,
                    },
                );
                document.focused_block = Some(new_id);
            }
        }),
        ("preview-block-menu", |s| {
            load_scene_doc(s);
            if let Some(document) = s.active_document_mut() {
                document.block_menu = Some(1);
            }
        }),
        ("wide-table", |s| {
            let md = concat!(
                "## 附录 B: 源码索引\n\n",
                "| 文件 | 关键函数 | 说明 |\n",
                "|:--|:--|:--|\n",
                "| `crates/runtime/src/storage/page_cache.rs` | `mmap()` | MAP_SHARED -> MAP_PRIVATE 映射检查与权限校验 |\n",
                "| `crates/runtime/src/storage/page_cache.rs:369` | `msync()` | MS_INVALIDATE -> 触发页面缓存失效与磁盘回写 |\n",
                "| `crates/runtime/src/memory/region_map.rs:190` | `fill_mapped_page()` | 缺页时从文件 pread 读取数据填充物理页面 |\n",
                "| `crates/runtime/src/memory/region_map.rs:117` | `sync_mapped_region()` | iInval=1 时调用 InvalidateRegionHook 清理映射 |\n",
                "| `crates/runtime/src/memory/allocator.rs:97` | `invalidate_region_hook()` | 释放物理页，下次访问重新触发缺页异常加载 |\n",
                "| `crates/runtime/src/io/block_device.rs:191` | `device_pwrite()` | 纯文件驱动写，不经 VMM 映射区域缓存同步 |\n",
                "| `crates/runtime/src/memory/fault_handler.rs:774` | `handle_shared_fault()` | SHARED 缺页处理与写时回填逻辑 |\n\n",
                "```rust\n",
                "let very_long_unbroken_pipeline_call = runtime_manager.prepare_memory_mapped_file_descriptor_with_invalidate_hook(\"crates/runtime/src/memory/region_map.rs\", 190, true, false);\n",
                "```\n\n",
                "https://example.invalid/crates/runtime/src/storage/page_cache.rs/very/long/unbroken/path/segment/without/spaces/to/verify/wrapping\n"
            );
            let mut doc = OpenDocument::file(md.to_owned(), PathBuf::from("wide-table.md"));
            if let Some(tid) = doc.blocks.first_table_id()
                && let Some(EditorBlock::Table { table, .. }) =
                    doc.blocks.materialize_by_id_mut(tid)
            {
                table.focus_cell(tid, 1, 0);
                doc.focused_block = Some(tid);
            }
            s.tabs = vec![Tab::document(1, doc)];
            s.active = 0;
        }),
        ("math-frontmatter", |s| {
            setup_math_frontmatter_scene(s, Theme::Light, true);
        }),
        ("math-frontmatter-dark", |s| {
            setup_math_frontmatter_scene(s, Theme::Dark, false);
        }),
        ("mermaid", |s| {
            setup_mermaid_scene(s, Theme::Light);
        }),
        ("mermaid-dark", |s| {
            setup_mermaid_scene(s, Theme::Dark);
        }),
        ("update-available", |s| {
            s.reset_to_empty();
            s.updater.set_available(scene_release_info());
        }),
        ("update-available-dark", |s| {
            s.reset_to_empty();
            s.appearance.theme = Theme::Dark;
            s.updater.set_available(scene_release_info());
        }),
        ("update-confirm", |s| {
            load_scene_doc(s);
            s.updater.set_available(scene_release_info());
            s.updater.dialog = Some(updater::UpdateDialogKind::ConfirmUpdate);
        }),
        ("update-downloading", |s| {
            s.reset_to_empty();
            set_scene_downloading(s, 0.44);
        }),
        ("update-downloading-dark", |s| {
            s.reset_to_empty();
            s.appearance.theme = Theme::Dark;
            set_scene_downloading(s, 0.44);
        }),
        ("update-ready", |s| {
            s.reset_to_empty();
            set_scene_ready(s);
        }),
        ("update-ready-dark", |s| {
            s.reset_to_empty();
            s.appearance.theme = Theme::Dark;
            set_scene_ready(s);
        }),
        ("update-restart", |s| {
            load_scene_doc(s);
            set_scene_ready(s);
            s.updater.dialog = Some(updater::UpdateDialogKind::ConfirmRestart);
        }),
        ("update-changelog", |s| {
            setup_update_changelog_scene(s, None);
        }),
        ("update-changelog-dark", |s| {
            setup_update_changelog_scene(s, Some(Theme::Dark));
        }),
        ("error-banner", |s| {
            setup_error_banner_scene(s, Language::Zh);
        }),
        ("error-banner-en", |s| {
            setup_error_banner_scene(s, Language::En);
        }),
        ("config-save-error", |s| {
            load_scene_doc(s);
            s.appearance.language = Language::En;
            s.config_alert = Some(ConfigAlert::SaveFailed {
                error: "Permission denied (os error 13)".to_owned(),
            });
        }),
        ("config-backup-warning", |s| {
            load_scene_doc(s);
            s.appearance.language = Language::En;
            s.config_alert = Some(ConfigAlert::StartupLoadFailed {
                issue: ConfigLoadIssue::Corrupt,
                error: "expected value at line 1 column 2".to_owned(),
                backup_path: Some(PathBuf::from(
                    "/home/user/.config/mdx/config.corrupt-1734770400.json",
                )),
            });
        }),
        ("save-conflict", |s| {
            setup_save_conflict_scene(s, None, None);
        }),
        ("save-conflict-side-by-side", |s| {
            setup_save_conflict_scene(s, None, Some(SaveConflictDiffView::SideBySide));
        }),
        ("save-conflict-dark", |s| {
            setup_save_conflict_scene(s, Some(Theme::Dark), None);
        }),
        ("unsaved-confirm", |s| {
            setup_unsaved_confirm_scene(s, ThemePreset::Light, Language::Zh);
        }),
        ("unsaved-confirm-multi", |s| {
            setup_unsaved_confirm_multi_scene(s, ThemePreset::Light, Language::Zh);
        }),
        ("unsaved-confirm-en", |s| {
            setup_unsaved_confirm_scene(s, ThemePreset::Light, Language::En);
        }),
        ("unsaved-confirm-dark", |s| {
            setup_unsaved_confirm_scene(s, ThemePreset::Dark, Language::Zh);
        }),
        ("unsaved-confirm-sepia", |s| {
            setup_unsaved_confirm_scene(s, ThemePreset::Sepia, Language::Zh);
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_scene(name: &str) -> State {
        let (_, setup) = app_scenes()
            .iter()
            .find(|(scene_name, _)| *scene_name == name)
            .unwrap_or_else(|| panic!("scene {name:?} should exist"));
        let mut state = State::default();
        setup(&mut state);
        state
    }

    #[test]
    fn app_scenes_names_and_order_are_preserved() {
        let names: Vec<&str> = app_scenes().iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            vec![
                "light",
                "dark",
                "split",
                "split-dark",
                "dual-pane",
                "dual-pane-dark",
                "en",
                "settings",
                "settings-en",
                "settings-dark",
                "settings-general",
                "outline",
                "command-palette-files",
                "command-palette-commands",
                "files-sidebar",
                "files-sidebar-context-menu",
                "files-sidebar-delete-confirm",
                "search-sidebar",
                "files-recent-menu",
                "empty-recents",
                "empty-recents-dark",
                "source",
                "blank",
                "blank-dark",
                "blank-recent",
                "multi-tab",
                "preview-edit",
                "preview-format-bar",
                "preview-table-edit",
                "preview-code-edit",
                "preview-slash",
                "preview-block-menu",
                "wide-table",
                "math-frontmatter",
                "math-frontmatter-dark",
                "mermaid",
                "mermaid-dark",
                "update-available",
                "update-available-dark",
                "update-confirm",
                "update-downloading",
                "update-downloading-dark",
                "update-ready",
                "update-ready-dark",
                "update-restart",
                "update-changelog",
                "update-changelog-dark",
                "error-banner",
                "error-banner-en",
                "config-save-error",
                "config-backup-warning",
                "save-conflict",
                "save-conflict-side-by-side",
                "save-conflict-dark",
                "unsaved-confirm",
                "unsaved-confirm-multi",
                "unsaved-confirm-en",
                "unsaved-confirm-dark",
                "unsaved-confirm-sepia",
            ]
        );
        assert_eq!(names.len(), 59);
    }

    #[test]
    fn math_frontmatter_scenes_match_expected_state_and_markdown() {
        let expected_light_md = concat!(
            "---\n",
            "title: Native Math, Frontmatter & Footnotes\n",
            "author: Ada Lovelace\n",
            "date: 2026-12-21\n",
            "tags: [markdown, latex, yaml]\n",
            "---\n\n",
            "# Scientific Notes\n\n",
            "Mass-energy equivalence $E = mc^2$ and Euler's identity $e^{i\\pi} + 1 = 0$ render inline[^1], while code spans like `$x + y$` stay verbatim[^2].\n\n",
            "$$\n",
            "\\int_0^\\infty e^{-x^2} \\, dx = \\frac{\\sqrt{\\pi}}{2}\n",
            "$$\n\n",
            "$$\n",
            "\\sum_{k=1}^{n} k^2 = \\frac{n(n+1)(2n+1)}{6}\n",
            "$$\n\n",
            "$$\n",
            "A = \\begin{pmatrix} a & b \\\\ c & d \\end{pmatrix}\n",
            "$$\n\n",
            "$$\n",
            "\\frac{1}{2\n",
            "$$\n\n",
            "[^1]: Inline math is typeset natively without external webviews.\n\n",
            "[^2]: Footnotes support bidirectional navigation and inline $a^2 + b^2 = c^2$ expressions.\n"
        );
        let expected_dark_md = concat!(
            "---\n",
            "title: Native Math, Frontmatter & Footnotes\n",
            "author: Ada Lovelace\n",
            "date: 2026-12-21\n",
            "tags: [markdown, latex, yaml]\n",
            "---\n\n",
            "# Scientific Notes\n\n",
            "Mass-energy equivalence $E = mc^2$ and Euler's identity $e^{i\\pi} + 1 = 0$ render inline[^1], while code spans like `$x + y$` stay verbatim[^2].\n\n",
            "$$\n",
            "\\int_0^\\infty e^{-x^2} \\, dx = \\frac{\\sqrt{\\pi}}{2}\n",
            "$$\n\n",
            "$$\n",
            "\\sum_{k=1}^{n} k^2 = \\frac{n(n+1)(2n+1)}{6}\n",
            "$$\n\n",
            "$$\n",
            "A = \\begin{pmatrix} a & b \\\\ c & d \\end{pmatrix}\n",
            "$$\n\n",
            "[^1]: Inline math is typeset natively without external webviews.\n\n",
            "[^2]: Footnotes support bidirectional navigation and inline $a^2 + b^2 = c^2$ expressions.\n"
        );

        assert_eq!(math_frontmatter_markdown(true), expected_light_md);
        assert_eq!(math_frontmatter_markdown(false), expected_dark_md);

        let light = run_scene("math-frontmatter");
        assert_eq!(light.appearance.language, Language::En);
        assert_eq!(light.appearance.theme, Theme::Light);
        assert_eq!(light.tabs.len(), 1);
        assert_eq!(light.active, 0);
        assert_eq!(light.next_tab_id, 2);
        let light_doc = light.active_document().expect("light doc");
        assert_eq!(
            light_doc.path(),
            Some(std::path::Path::new("scientific-notes.md"))
        );
        assert_eq!(light_doc.markdown_text(), expected_light_md);

        let dark = run_scene("math-frontmatter-dark");
        assert_eq!(dark.appearance.language, Language::En);
        assert_eq!(dark.appearance.theme, Theme::Dark);
        assert_eq!(dark.tabs.len(), 1);
        assert_eq!(dark.active, 0);
        assert_eq!(dark.next_tab_id, 2);
        let dark_doc = dark.active_document().expect("dark doc");
        assert_eq!(
            dark_doc.path(),
            Some(std::path::Path::new("scientific-notes.md"))
        );
        assert_eq!(dark_doc.markdown_text(), expected_dark_md);
    }

    #[test]
    fn mermaid_scenes_match_expected_state_and_markdown() {
        let light = run_scene("mermaid");
        let dark = run_scene("mermaid-dark");

        assert_eq!(light.appearance.language, Language::En);
        assert_eq!(light.appearance.theme, Theme::Light);
        assert_eq!(dark.appearance.language, Language::En);
        assert_eq!(dark.appearance.theme, Theme::Dark);

        for state in [&light, &dark] {
            assert_eq!(state.tabs.len(), 1);
            assert_eq!(state.active, 0);
            assert_eq!(state.next_tab_id, 2);
            let doc = state.active_document().expect("mermaid doc");
            assert_eq!(doc.path(), Some(std::path::Path::new("architecture.md")));
            assert_eq!(doc.markdown_text(), MERMAID_SCENE_MD);
        }
    }

    #[test]
    fn directory_scan_scenes_match_expected_state() {
        let cwd = std::env::current_dir().expect("cwd");

        let sidebar = run_scene("files-sidebar");
        assert_eq!(sidebar.folder_tree.root.as_deref(), Some(cwd.as_path()));
        assert!(!sidebar.folder_tree.flat_rows.is_empty());
        assert!(sidebar.sidebar_open);
        assert!(sidebar.file_tree_context_menu.is_none());
        assert!(sidebar.file_delete_confirm.is_none());
        assert!(sidebar.files_menu.is_none());

        let context = run_scene("files-sidebar-context-menu");
        assert_eq!(context.folder_tree.root.as_deref(), Some(cwd.as_path()));
        let first_dir = context
            .folder_tree
            .flat_rows
            .iter()
            .find(|r| matches!(r.kind, crate::folder_tree::FlatRowKind::Dir { .. }))
            .expect("repo should contain at least one directory");
        let menu = context
            .file_tree_context_menu
            .as_ref()
            .expect("context menu should be populated");
        assert_eq!(menu.path, first_dir.path);
        assert!(menu.is_dir);
        assert!(!menu.symlink_cycle);
        assert_eq!(menu.row_key, first_dir.key);
        assert_eq!(menu.x, 112.0);
        assert_eq!(menu.y, 126.0);

        let delete = run_scene("files-sidebar-delete-confirm");
        assert_eq!(delete.folder_tree.root.as_deref(), Some(cwd.as_path()));
        let expected_target = cwd.join("README.md");
        let confirm = delete
            .file_delete_confirm
            .as_ref()
            .expect("delete confirm should be populated");
        assert_eq!(confirm.path, expected_target);
        assert!(!confirm.is_dir);
        assert_eq!(
            confirm.trigger_key,
            format!("tree-file-{}", expected_target.display())
        );
        assert_eq!(confirm.dirty_tab_names, vec!["README.md".to_owned()]);
        assert!(!confirm.permanent_fallback);
        assert_eq!(confirm.fallback_reason, None);

        let recent_menu = run_scene("files-recent-menu");
        assert_eq!(recent_menu.appearance.language, Language::En);
        assert_eq!(recent_menu.appearance.theme, Theme::Light);
        assert_eq!(recent_menu.folder_tree.root.as_deref(), Some(cwd.as_path()));
        assert_eq!(
            recent_menu.recent_folders,
            vec![
                PathBuf::from("/workspace/mdx-docs"),
                PathBuf::from("/workspace/design-system"),
                PathBuf::from("/workspace/notes"),
            ]
        );
        let files_menu = recent_menu
            .files_menu
            .expect("files_menu should be populated");
        assert_eq!(files_menu.kind, FilesMenuKind::RecentFolders);
        assert_eq!(files_menu.x, 8.0);
        assert_eq!(files_menu.y, 112.0);
    }

    #[test]
    fn empty_recents_scenes_match_expected_state() {
        let expected_folders = vec![
            PathBuf::from("/workspace/mdx-docs"),
            PathBuf::from("/workspace/engineering-specs"),
        ];
        let expected_recent = vec![
            PathBuf::from("/workspace/mdx-docs/README.md"),
            PathBuf::from("/workspace/engineering-specs/architecture.md"),
        ];

        for (name, expected_theme) in [
            ("empty-recents", Theme::Light),
            ("empty-recents-dark", Theme::Dark),
        ] {
            let state = run_scene(name);
            assert!(state.active_document().is_none());
            assert_eq!(state.appearance.language, Language::En);
            assert_eq!(state.appearance.theme, expected_theme);
            assert_eq!(state.recent_folders, expected_folders);
            assert_eq!(state.recent, expected_recent);
        }
    }

    #[test]
    fn update_changelog_scenes_match_expected_state() {
        let default_theme = State::default().appearance.theme;
        let rel = scene_release_info();
        let expected_changelog = updater::PendingChangelog {
            from_version: Some("0.1.2".to_owned()),
            version: rel.version,
            tag: rel.tag,
            notes: rel.notes,
            html_url: rel.html_url,
        };

        for (name, expected_theme) in [
            ("update-changelog", default_theme),
            ("update-changelog-dark", Theme::Dark),
        ] {
            let state = run_scene(name);
            assert!(state.active_document().is_some());
            assert_eq!(state.appearance.theme, expected_theme);
            let changelog = state.updater.changelog.as_ref().expect("pending changelog");
            assert_eq!(changelog.from_version, expected_changelog.from_version);
            assert_eq!(changelog.version, expected_changelog.version);
            assert_eq!(changelog.tag, expected_changelog.tag);
            assert_eq!(changelog.notes, expected_changelog.notes);
            assert_eq!(changelog.html_url, expected_changelog.html_url);
        }
    }

    #[test]
    fn error_banner_scenes_match_expected_state() {
        for (name, expected_language) in [
            ("error-banner", Language::Zh),
            ("error-banner-en", Language::En),
        ] {
            let state = run_scene(name);
            assert!(state.active_document().is_some());
            assert_eq!(state.appearance.language, expected_language);
            assert_eq!(state.errors.items().len(), 1);
            let item = &state.errors.items()[0];
            assert!(item.details_expanded);
            assert_eq!(
                item.error,
                crate::error::AppError::SaveFile {
                    path: PathBuf::from("README.md"),
                    kind: std::io::ErrorKind::PermissionDenied,
                    detail: "Permission denied (os error 13)".to_owned(),
                    tab_id: state.active_tab().id,
                }
            );
        }
    }

    #[test]
    fn save_conflict_scenes_match_expected_state() {
        let default_theme = State::default().appearance.theme;
        let expected_disk = ConflictDiskContent::Utf8 {
            text: SAVE_CONFLICT_DISK_MD.to_owned(),
            truncated: false,
        };
        let expected_diff =
            SaveConflictDiff::compute(Some(&expected_disk), SAVE_CONFLICT_MEMORY_MD);

        for (name, expected_theme, expected_view_mode) in [
            (
                "save-conflict",
                default_theme,
                SaveConflictDiffView::Unified,
            ),
            (
                "save-conflict-side-by-side",
                default_theme,
                SaveConflictDiffView::SideBySide,
            ),
            (
                "save-conflict-dark",
                Theme::Dark,
                SaveConflictDiffView::Unified,
            ),
        ] {
            let state = run_scene(name);
            assert!(state.active_document().is_some());
            assert_eq!(state.appearance.language, Language::En);
            assert_eq!(state.appearance.theme, expected_theme);
            let dialog = state
                .save_conflict
                .as_ref()
                .expect("save_conflict dialog should be open");
            assert_eq!(dialog.tab_id, state.active_tab().id);
            assert_eq!(dialog.path, PathBuf::from("ROADMAP.md"));
            assert_eq!(dialog.view_mode, expected_view_mode);
            assert_eq!(dialog.diff, expected_diff);
        }
    }

    #[test]
    fn unsaved_confirm_scenes_match_expected_state() {
        for (name, expected_preset, expected_lang) in [
            ("unsaved-confirm", ThemePreset::Light, Language::Zh),
            ("unsaved-confirm-en", ThemePreset::Light, Language::En),
            ("unsaved-confirm-dark", ThemePreset::Dark, Language::Zh),
            ("unsaved-confirm-sepia", ThemePreset::Sepia, Language::Zh),
        ] {
            let state = run_scene(name);
            assert_eq!(state.active_theme_preset(), expected_preset);
            assert_eq!(state.appearance.language, expected_lang);
            let tab_id = state.active_tab().id;
            assert_eq!(
                state.unsaved_confirm,
                Some(UnsavedConfirmAction::CloseTab(tab_id))
            );
            assert_eq!(
                state.dirty_tabs_for(UnsavedConfirmAction::CloseTab(tab_id)),
                vec![tab_id]
            );
        }

        let multi = run_scene("unsaved-confirm-multi");
        assert_eq!(multi.active_theme_preset(), ThemePreset::Light);
        assert_eq!(multi.appearance.language, Language::Zh);
        assert_eq!(multi.tabs.len(), 3);
        assert_eq!(
            multi.unsaved_confirm,
            Some(UnsavedConfirmAction::CloseWindow)
        );
        assert_eq!(
            multi
                .dirty_tabs_for(UnsavedConfirmAction::CloseWindow)
                .len(),
            3
        );
    }
}
