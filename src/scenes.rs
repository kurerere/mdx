use std::path::PathBuf;

use crate::app::*;
use crate::document::*;
use crate::i18n::Language;
use crate::rich_md::{EditorBlock, RichBlockKind, new_rich_edit};
use crate::settings::{self, SettingsDialogState, Theme};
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
            if let Ok(cwd) = std::env::current_dir() {
                s.open_folder(&cwd);
                let _ = s.folder_tree.apply_scan_result(
                    cwd.clone(),
                    std::fs::canonicalize(&cwd).ok(),
                    s.folder_tree.scan_gen,
                    crate::folder_tree::scan_directory(&cwd, &[]).map_err(|e| e.to_string()),
                );
            }
        }),
        ("files-sidebar-context-menu", |s| {
            load_scene_doc(s);
            if let Ok(cwd) = std::env::current_dir() {
                s.open_folder(&cwd);
                let _ = s.folder_tree.apply_scan_result(
                    cwd.clone(),
                    std::fs::canonicalize(&cwd).ok(),
                    s.folder_tree.scan_gen,
                    crate::folder_tree::scan_directory(&cwd, &[]).map_err(|e| e.to_string()),
                );
                if let Some(first_dir) = s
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
            }
        }),
        ("files-sidebar-delete-confirm", |s| {
            load_scene_doc(s);
            if let Ok(cwd) = std::env::current_dir() {
                s.open_folder(&cwd);
                let _ = s.folder_tree.apply_scan_result(
                    cwd.clone(),
                    std::fs::canonicalize(&cwd).ok(),
                    s.folder_tree.scan_gen,
                    crate::folder_tree::scan_directory(&cwd, &[]).map_err(|e| e.to_string()),
                );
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
            if let Ok(cwd) = std::env::current_dir() {
                s.open_folder(&cwd);
                let _ = s.folder_tree.apply_scan_result(
                    cwd.clone(),
                    std::fs::canonicalize(&cwd).ok(),
                    s.folder_tree.scan_gen,
                    crate::folder_tree::scan_directory(&cwd, &[]).map_err(|e| e.to_string()),
                );
            }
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
            s.reset_to_empty();
            s.appearance.language = Language::En;
            s.appearance.theme = Theme::Light;
            s.recent_folders = vec![
                PathBuf::from("/workspace/mdx-docs"),
                PathBuf::from("/workspace/engineering-specs"),
            ];
            s.recent = vec![
                PathBuf::from("/workspace/mdx-docs/README.md"),
                PathBuf::from("/workspace/engineering-specs/architecture.md"),
            ];
        }),
        ("empty-recents-dark", |s| {
            s.reset_to_empty();
            s.appearance.language = Language::En;
            s.appearance.theme = Theme::Dark;
            s.recent_folders = vec![
                PathBuf::from("/workspace/mdx-docs"),
                PathBuf::from("/workspace/engineering-specs"),
            ];
            s.recent = vec![
                PathBuf::from("/workspace/mdx-docs/README.md"),
                PathBuf::from("/workspace/engineering-specs/architecture.md"),
            ];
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
            let md = concat!(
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
            s.appearance.language = Language::En;
            s.appearance.theme = Theme::Light;
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(md.to_owned(), PathBuf::from("scientific-notes.md")),
            )];
            s.active = 0;
            s.next_tab_id = 2;
        }),
        ("math-frontmatter-dark", |s| {
            let md = concat!(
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
            s.appearance.language = Language::En;
            s.appearance.theme = Theme::Dark;
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(md.to_owned(), PathBuf::from("scientific-notes.md")),
            )];
            s.active = 0;
            s.next_tab_id = 2;
        }),
        ("mermaid", |s| {
            let md = concat!(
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
            s.appearance.language = Language::En;
            s.appearance.theme = Theme::Light;
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(md.to_owned(), PathBuf::from("architecture.md")),
            )];
            s.active = 0;
            s.next_tab_id = 2;
        }),
        ("mermaid-dark", |s| {
            let md = concat!(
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
            s.appearance.language = Language::En;
            s.appearance.theme = Theme::Dark;
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(md.to_owned(), PathBuf::from("architecture.md")),
            )];
            s.active = 0;
            s.next_tab_id = 2;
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
            load_scene_doc(s);
            let rel = scene_release_info();
            s.updater.changelog = Some(updater::PendingChangelog {
                from_version: Some("0.1.2".to_owned()),
                version: rel.version,
                tag: rel.tag,
                notes: rel.notes,
                html_url: rel.html_url,
            });
        }),
        ("update-changelog-dark", |s| {
            load_scene_doc(s);
            s.appearance.theme = Theme::Dark;
            let rel = scene_release_info();
            s.updater.changelog = Some(updater::PendingChangelog {
                from_version: Some("0.1.2".to_owned()),
                version: rel.version,
                tag: rel.tag,
                notes: rel.notes,
                html_url: rel.html_url,
            });
        }),
        ("error-banner", |s| {
            load_scene_doc(s);
            s.appearance.language = Language::Zh;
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
        }),
        ("error-banner-en", |s| {
            load_scene_doc(s);
            s.appearance.language = Language::En;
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
            load_scene_doc(s);
            s.appearance.language = Language::En;
            let tab_id = s.active_tab().id;
            let disk = ConflictDiskContent::Utf8 {
                text: concat!(
                    "# Project Roadmap\n",
                    "\n",
                    "## Milestones\n",
                    "- [x] Core Markdown parser\n",
                    "- [ ] Watch open files on disk\n",
                    "- [ ] Publish v0.3 release notes\n",
                    "\n",
                    "Updated externally by git pull.\n",
                )
                .to_owned(),
                truncated: false,
            };
            let memory = concat!(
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
            s.open_save_conflict(SaveConflictDialogState::new(
                tab_id,
                PathBuf::from("ROADMAP.md"),
                Some(&disk),
                memory,
            ));
        }),
        ("save-conflict-side-by-side", |s| {
            load_scene_doc(s);
            s.appearance.language = Language::En;
            let tab_id = s.active_tab().id;
            let disk = ConflictDiskContent::Utf8 {
                text: concat!(
                    "# Project Roadmap\n",
                    "\n",
                    "## Milestones\n",
                    "- [x] Core Markdown parser\n",
                    "- [ ] Watch open files on disk\n",
                    "- [ ] Publish v0.3 release notes\n",
                    "\n",
                    "Updated externally by git pull.\n",
                )
                .to_owned(),
                truncated: false,
            };
            let memory = concat!(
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
            let mut dialog = SaveConflictDialogState::new(
                tab_id,
                PathBuf::from("ROADMAP.md"),
                Some(&disk),
                memory,
            );
            dialog.view_mode = SaveConflictDiffView::SideBySide;
            s.open_save_conflict(dialog);
        }),
        ("save-conflict-dark", |s| {
            load_scene_doc(s);
            s.appearance.theme = Theme::Dark;
            s.appearance.language = Language::En;
            let tab_id = s.active_tab().id;
            let disk = ConflictDiskContent::Utf8 {
                text: concat!(
                    "# Project Roadmap\n",
                    "\n",
                    "## Milestones\n",
                    "- [x] Core Markdown parser\n",
                    "- [ ] Watch open files on disk\n",
                    "- [ ] Publish v0.3 release notes\n",
                    "\n",
                    "Updated externally by git pull.\n",
                )
                .to_owned(),
                truncated: false,
            };
            let memory = concat!(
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
            s.open_save_conflict(SaveConflictDialogState::new(
                tab_id,
                PathBuf::from("ROADMAP.md"),
                Some(&disk),
                memory,
            ));
        }),
    ]
}
