#[cfg(test)]
pub(crate) const TEST_SAMPLE: &str = r#"# Rune Markdown Preview

一个贴近 Claude Desktop 阅读体验的 Markdown 预览器。拖入 `.md` 文件，或从源码模式继续编辑。

## 环境变量

| 环境变量 | 默认值 | 适用范围 | 说明 |
|:--|:--|:--|:--|
| `APP_DATA_DIR` | `/var/lib/app` | Core | 数据根目录 |
| `APP_GRPC_LISTEN` | `0.0.0:1113` | Core | gRPC 监听地址 |
| `APP_STREAM_LISTEN` | `0.0.0:1114` | Core | 流式 Exec 监听地址 |
| `APP_LOG_MAX_SIZE` | `5m` | Core | 单个日志文件轮转大小 |
| `APP_RPC_PORT` | `1112` | RPC | RPC 监听端口 |

## 格式

段落支持 **强调**、*斜体*、`inline code` 和 [链接](https://github.com/anomalyco/rune)。

- 左侧大纲定位章节
- 代码块带语言标签、复制和折叠
- 表格、任务列表和引用直接渲染

## 代码

```rust
fn main() {
    let document = markdown::load("README.md");
    for block in document.blocks() {
        render(block);
    }
}

fn render(block: Block) {
    match block.kind() {
        BlockKind::Heading => render_heading(block),
        BlockKind::Table => render_table(block),
        BlockKind::Code => render_code(block),
        _ => render_text(block),
    }
}
```

> 拖放 Markdown 文件到窗口任意位置即可打开。
"#;

mod suite {
    use super::TEST_SAMPLE;
    use crate::app::{State, *};
    use crate::doc_store::*;
    use crate::document::*;

    use crate::i18n::*;
    use crate::input::*;

    use crate::rich_md::*;
    use crate::scenes::scene_release_info;

    use crate::settings::Theme;
    use crate::slash::*;

    use crate::ui::outline::*;

    use crate::ui::*;

    use crate::{default_editor, selection, settings, table, updater, windows};

    use rune::{
        App, AppSpec, ChromeInsets, CloseResponse, Color, Cursor, Env, Key, KeyEvent, LaunchArgs,
        Mods, PaintCommand, QuitReason, QuitResponse, Runtime, Shell, TextStyle, Titlebar,
        TitlebarAction, Tx, WindowPlacement,
    };
    use rune_kit::shell::TabReorder;

    use std::path::PathBuf;
    use std::sync::Arc;

    fn runtime() -> Runtime<State> {
        settings::register_bundled_fonts();
        let env = Env {
            system_dark: false,
            scale: 2.0,
        };
        let mut state = State::default();
        state.appearance.language = Language::Zh;
        state.open_document_in_tab(OpenDocument::file(
            TEST_SAMPLE.to_owned(),
            PathBuf::from("README.md"),
        ));
        let mut rt = Runtime::new(state, view, DEFAULT_WINDOW_SIZE, env);
        rt.set_font_families(settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT);
        rt.frame(0.0);
        rt
    }

    #[test]
    fn default_startup_opens_empty_state_without_sample_document() {
        let env = Env {
            system_dark: false,
            scale: 2.0,
        };
        let mut rt = Runtime::new(State::default(), view, DEFAULT_WINDOW_SIZE, env);
        rt.frame(0.0);

        assert!(rt.state.active_document().is_none());
        assert!(rt.find("empty-state").is_some());
        assert!(rt.find("open-button").is_some());
        assert!(rt.find("new-document").is_some());
        assert!(rt.find("open-sample").is_none());

        let elements = rt.elements();
        assert!(
            !elements
                .iter()
                .any(|e| e.key.as_deref() == Some("empty-watermark")),
            "empty-watermark must be removed"
        );
        let rect_of = |key: &str| {
            elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
                .rect
        };
        let state_rect = rect_of("empty-state");
        let _hero_rect = rect_of("empty-hero");
        let logo_rect = rect_of("empty-logo");
        let actions_rect = rect_of("empty-actions");
        let open_rect = rect_of("open-button");
        let new_rect = rect_of("new-document");

        let cx = |r: [f32; 4]| r[0] + r[2] * 0.5;
        assert!(
            (95.0..=97.0).contains(&logo_rect[2]) && (95.0..=97.0).contains(&logo_rect[3]),
            "empty-logo must be 96x96 pt, got {:?}",
            logo_rect
        );
        assert!(
            (cx(logo_rect) - cx(state_rect)).abs() <= 1.0,
            "logo center x {} must match empty-state center x {}",
            cx(logo_rect),
            cx(state_rect)
        );
        assert!(
            (cx(actions_rect) - cx(state_rect)).abs() <= 1.0,
            "actions center x {} must match empty-state center x {}",
            cx(actions_rect),
            cx(state_rect)
        );
        assert!(
            logo_rect[1] + logo_rect[3] + 20.0 <= actions_rect[1],
            "logo {:?} must sit cleanly above actions {:?}",
            logo_rect,
            actions_rect
        );
        assert!(
            (258.0..=262.0).contains(&open_rect[2]) && (258.0..=262.0).contains(&new_rect[2]),
            "empty buttons must be 260 pt wide: open={}, new={}",
            open_rect[2],
            new_rect[2]
        );
    }

    fn click(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn dispatch_key(rt: &mut Runtime<State>, ev: KeyEvent) -> bool {
        let mut captured = false;
        rt.update_if(|s, tx| {
            captured = handle_key(s, &ev, tx);
            captured
        });
        if !captured {
            rt.key(ev);
        }
        rt.frame(1.0 / 60.0);
        captured
    }

    fn element_info(rt: &Runtime<State>, key: &str) -> rune::ElementInfo {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element {key:?}"))
    }

    fn colors_close(a: Color, b: Color) -> bool {
        (a.r - b.r).abs() < 0.01
            && (a.g - b.g).abs() < 0.01
            && (a.b - b.b).abs() < 0.01
            && (a.a - b.a).abs() < 0.01
    }

    fn assert_in_viewport(info: &rune::ElementInfo, vp: (f32, f32)) {
        let label = info.key.as_deref().unwrap_or(info.role);
        assert!(
            info.visible[2] > 0.0 && info.visible[3] > 0.0,
            "{label} must have non-empty visible rect, got {:?}",
            info.visible
        );
        assert!(
            info.visible[0] >= -0.5
                && info.visible[1] >= -0.5
                && info.visible[0] + info.visible[2] <= vp.0 + 0.5
                && info.visible[1] + info.visible[3] <= vp.1 + 0.5,
            "{label} visible {:?} escaped viewport {vp:?}",
            info.visible
        );
    }

    fn open_document(s: &State) -> &OpenDocument {
        s.active_document().expect("a document is open")
    }

    fn open_document_mut(s: &mut State) -> &mut OpenDocument {
        s.active_document_mut().expect("a document is open")
    }

    fn active_tab_key(s: &State) -> String {
        format!("t-{}", s.active_tab().key_id())
    }

    fn block_id_at(s: &State, idx: usize) -> u64 {
        open_document(s)
            .blocks
            .id_at(idx)
            .unwrap_or_else(|| panic!("missing block at idx {idx}"))
    }

    fn preview_block_key(s: &State, idx: usize) -> String {
        format!("preview-block-{}", block_id_at(s, idx))
    }

    fn block_add_key(s: &State, idx: usize) -> String {
        format!("block-add-{}", block_id_at(s, idx))
    }

    fn block_drag_key(s: &State, idx: usize) -> String {
        format!("block-drag-{}", block_id_at(s, idx))
    }

    fn click_block_add(rt: &mut Runtime<State>, idx: usize) {
        let key = block_add_key(&rt.state, idx);
        click(rt, &key);
    }

    fn click_block_drag(rt: &mut Runtime<State>, idx: usize) {
        let key = block_drag_key(&rt.state, idx);
        click(rt, &key);
    }

    fn close_active_tab_button(rt: &mut Runtime<State>) {
        let tab_key = active_tab_key(&rt.state);
        let tab_rect = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(tab_key.as_str()))
            .unwrap_or_else(|| panic!("missing {tab_key}"))
            .rect;
        let close_label = strings(rt.state.appearance.language).close_tab;
        let btn = rt
            .elements()
            .into_iter()
            .find(|e| {
                e.role == "button"
                    && e.label.as_deref() == Some(close_label)
                    && e.rect[0] >= tab_rect[0]
                    && e.rect[0] + e.rect[2] <= tab_rect[0] + tab_rect[2] + 0.5
            })
            .expect("active tab close button mounted");
        let x = btn.rect[0] + btn.rect[2] * 0.5;
        let y = btn.rect[1] + btn.rect[3] * 0.5;
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn temp_markdown(name: &str, contents: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("mdx-{name}-{}.md", std::process::id()));
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn the_document_viewer_is_mounted() {
        let rt = runtime();
        assert!(rt.find("tab-strip").is_some());
        assert!(rt.find(&active_tab_key(&rt.state)).is_some());
        assert!(rt.find("new-tab-button").is_some());
        assert!(rt.find("settings-button").is_some());
        assert!(rt.find("outline-toggle").is_some());
        assert!(rt.find("mode-toggle").is_some());
        assert!(rt.find("theme-switch").is_none());
        assert!(rt.find("document-toolbar").is_none());
        assert!(rt.find("markdown-preview").is_some());
        assert!(rt.find("open-button").is_none());
    }

    #[test]
    fn source_mode_edits_the_same_document_shown_in_preview() {
        let mut rt = runtime();
        click(&mut rt, "mode-toggle");
        assert!(rt.find("source-editor").is_some());

        rt.update(|s, _| open_document_mut(s).edit.focused = true);
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Text("## Added live".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        click(&mut rt, "mode-toggle");

        assert!(open_document(&rt.state).edit.text.is_empty());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .ends_with("## Added live")
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref().is_some_and(|t| t.contains("Added live"))),
            "the inserted heading reached the rendered preview"
        );
    }

    #[test]
    fn the_outline_lists_headings_outside_code_fences() {
        let source = "# One\n\n```md\n# Not a heading\n```\n\n## Two ##\n";
        let found = headings(source);
        assert_eq!(
            found
                .iter()
                .map(|h| (h.level, h.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(1, "One"), (2, "Two")]
        );

        let mut rt = runtime();
        click(&mut rt, "outline-toggle");
        assert!(rt.find("outline-panel").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("环境变量")),
            "the sample heading is visible in the outline"
        );
    }

    #[test]
    fn code_blocks_copy_and_expand() {
        let mut rt = runtime();
        assert!(rt.find("copy-code-0").is_some());
        assert!(rt.find("expand-code-0").is_some());

        rt.update(|_, tx| tx.scroll_key_to("copy-code-0", 120.0));
        rt.frame(1.0 / 60.0);
        click(&mut rt, "copy-code-0");
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("已复制")),
            "copying a block gives visible feedback"
        );

        let collapsed = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("code-frame-0"))
            .unwrap()
            .rect[3];
        let first_code_id = open_document(&rt.state).blocks.first_code_id().unwrap();
        click(&mut rt, "expand-code-0");
        assert!(
            open_document(&rt.state)
                .expanded_code
                .contains(&first_code_id)
        );
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        let expanded = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("code-frame-0"))
            .unwrap()
            .rect[3];
        assert!(
            expanded > collapsed + 50.0,
            "expanded height {expanded} should exceed collapsed height {collapsed}"
        );
    }

    #[test]
    fn the_outline_shortcut_returns_from_source_to_preview() {
        let mut rt = runtime();
        click(&mut rt, "mode-toggle");
        assert!(rt.find("source-editor").is_some());
        click(&mut rt, "outline-toggle");
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Preview);
        assert!(rt.state.sidebar_open);
        assert!(rt.find("outline-panel").is_some());
        assert!(rt.find("markdown-preview").is_some());
    }

    #[test]
    fn the_tab_close_control_works_from_the_keyboard() {
        let mut rt = runtime();
        let tab_key = active_tab_key(&rt.state);
        rt.update(move |_, tx| tx.focus(tab_key, true));
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Text(" ".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);

        assert!(rt.find("empty-state").is_some());
        assert!(rt.state.active_document().is_none());
    }

    #[test]
    fn closing_the_tab_shows_the_empty_state_and_opening_restores_the_document() {
        let path = temp_markdown("reopen", "# Reopened\n");
        let mut rt = runtime();
        close_active_tab_button(&mut rt);

        assert!(rt.state.active_document().is_none());
        assert!(rt.find("mode-toggle").is_none());
        assert!(rt.find("outline-toggle").is_some());
        assert!(rt.find("markdown-preview").is_none());
        assert!(rt.find("empty-toolbar").is_none());
        assert!(rt.find("empty-state").is_some());
        assert!(rt.find("open-button").is_some());
        assert!(rt.find("new-document").is_some());
        assert!(rt.find("open-sample").is_none());
        assert!(rt.find("theme-switch").is_none());
        assert!(rt.find("document-toolbar").is_none());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("打开文件")),
            "the empty state offers one labelled open action"
        );

        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        assert!(rt.find("empty-state").is_none());
        assert!(rt.state.active_document().is_some());
        assert!(rt.find("markdown-preview").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref().is_some_and(|t| t.contains("Reopened"))),
            "the reopened document is rendered"
        );
    }

    #[test]
    fn the_empty_state_open_target_is_large_and_keyboard_operable() {
        let path = temp_markdown("empty-open", "# Opened from the empty state\n");
        let mut rt = runtime();
        close_active_tab_button(&mut rt);

        let target = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("open-button"))
            .expect("the empty state open target is mounted");
        assert_eq!(target.role, "button");
        assert_eq!(target.label.as_deref(), Some("打开文件"));
        assert!(target.focusable);
        assert!(
            (250.0..=270.0).contains(&target.rect[2]),
            "open target width {} stays in the intended range",
            target.rect[2]
        );
        assert!(
            (38.0..=44.0).contains(&target.rect[3]),
            "open target height {} stays in the intended range",
            target.rect[3]
        );
        assert!(rt.find("new-document").is_some());
        assert!(rt.find("open-sample").is_none());

        rt.update(|_, tx| tx.focus("open-button", true));
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Text(" ".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(
            rt.file_dialog().is_some(),
            "keyboard activation requests the open-file dialog"
        );

        rt.resolve_file_dialog(Some(path.clone())).unwrap();
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();
        assert!(rt.find("empty-state").is_none());
        assert!(rt.find("markdown-preview").is_some());
    }

    #[test]
    fn new_document_from_empty_state_clears_errors() {
        let mut rt = runtime();
        close_active_tab_button(&mut rt);
        rt.update(|s, _| {
            s.push_error(crate::error::AppError::open_dialog(&"previous error"));
        });
        rt.frame(0.0);
        assert!(rt.find("error-bar").is_some());

        click(&mut rt, "new-document");

        assert_eq!(open_document(&rt.state).edit.text, "");
        assert_eq!(open_document(&rt.state).path(), None);
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);
        assert!(rt.state.errors.is_empty());
        assert!(rt.find("error-bar").is_none());
        assert!(rt.find("empty-state").is_none());
        assert!(rt.find("source-editor").is_some());
    }

    #[test]
    fn file_dialog_errors_are_shown_in_the_error_bar() {
        let mut rt = runtime();
        close_active_tab_button(&mut rt);

        rt.update(|s, _| {
            open_dialog_result(s, Err(rune::FileDialogError("dialog unavailable".into())));
        });
        rt.frame(0.0);

        assert!(rt.find("error-bar").is_some());
        assert!(
            rt.elements().iter().any(|e| e
                .text
                .as_deref()
                .is_some_and(|t| t.contains("无法打开文件对话框"))),
            "the dialog failure is visible"
        );
        assert!(rt.find("empty-state").is_some());
        assert!(rt.state.active_document().is_none());
    }

    #[test]
    fn a_failed_open_in_the_empty_state_shows_an_error_without_a_document() {
        let path =
            std::env::temp_dir().join(format!("mdx-empty-missing-{}.md", std::process::id()));
        let mut rt = runtime();
        close_active_tab_button(&mut rt);

        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);

        assert!(rt.find("error-bar").is_some());
        assert!(rt.find("empty-state").is_some());
        assert!(rt.state.active_document().is_none());
        assert!(rt.find("markdown-preview").is_none());
    }

    #[test]
    fn source_copy_and_expansion_state_do_not_leak_into_the_next_document() {
        let mut fixture = String::from("# Reopened\n\n```rust\n");
        for i in 0..15 {
            fixture.push_str(&format!("println!(\"{i}\");\n"));
        }
        fixture.push_str("```\n");
        let path = temp_markdown("state-reset", &fixture);

        let mut rt = runtime();
        rt.update(|_, tx| tx.scroll_key_to("copy-code-0", 120.0));
        rt.frame(1.0 / 60.0);
        click(&mut rt, "copy-code-0");
        click(&mut rt, "expand-code-0");
        click(&mut rt, "mode-toggle");
        assert!(rt.find("source-editor").is_some());

        close_active_tab_button(&mut rt);
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        assert!(rt.find("source-editor").is_none());
        assert!(rt.find("markdown-preview").is_some());
        assert!(rt.find("expand-code-0").is_some());
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref().is_some_and(|t| t.starts_with("展开 "))),
            "the reopened document starts with its code block collapsed"
        );
        assert!(
            !rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("已复制")),
            "the reopened document does not keep copy feedback"
        );
    }

    #[test]
    fn outline_state_does_not_leak_into_the_next_document() {
        let path = temp_markdown("outline-reset", "# Reopened\n");
        let mut rt = runtime();
        click(&mut rt, "outline-toggle");
        assert!(rt.find("outline-panel").is_some());

        close_active_tab_button(&mut rt);
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        assert!(rt.find("markdown-preview").is_some());
        assert!(rt.find("outline-toggle").is_some());
        // Sidebar visibility is per-window so it stays open across tabs, while per-document
        // active heading state does not leak into the next document.
        assert!(rt.find("outline-panel").is_some());
        assert!(open_document(&rt.state).active_heading.is_none());
    }

    #[test]
    fn dropping_a_file_on_the_empty_state_opens_it() {
        let path = temp_markdown("empty-drop", "# Dropped\n");
        let mut rt = runtime();
        close_active_tab_button(&mut rt);
        assert!(rt.find("empty-state").is_some());

        rt.drop_files(vec![path.clone()], Some((500.0, 360.0)));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        assert!(rt.find("empty-state").is_none());
        assert!(rt.state.active_document().is_some());
        assert!(rt.find("markdown-preview").is_some());
    }

    #[test]
    fn clicking_the_empty_state_open_button_requests_the_file_dialog() {
        let path = temp_markdown("empty-click-open", "# Clicked open\n");
        let mut rt = runtime();
        close_active_tab_button(&mut rt);
        assert!(rt.find("empty-state").is_some());

        click(&mut rt, "open-button");
        assert!(
            rt.file_dialog().is_some(),
            "clicking the empty state open button requests the file dialog"
        );

        rt.resolve_file_dialog(Some(path.clone())).unwrap();
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();
        assert!(rt.find("empty-state").is_none());
        assert!(rt.find("markdown-preview").is_some());
    }

    #[test]
    fn open_button_only_appears_in_empty_tabs() {
        let mut rt = runtime();
        assert!(rt.find("open-button").is_none());

        click(&mut rt, "new-tab-button");
        assert!(rt.find("empty-state").is_some());
        assert!(
            rt.find("open-button").is_some(),
            "new empty tab shows open-button"
        );

        click(&mut rt, "open-button");
        assert!(
            rt.file_dialog().is_some(),
            "clicking open-button in a new empty tab requests the file dialog"
        );
        rt.resolve_file_dialog(None).unwrap();
        rt.frame(0.0);
        assert!(rt.find("empty-state").is_some());
    }

    #[test]
    fn new_document_opens_an_untitled_source_editor() {
        let mut rt = runtime();
        close_active_tab_button(&mut rt);
        click(&mut rt, "new-document");

        let document = open_document(&rt.state);
        assert_eq!(document.title(Language::Zh), "未命名.md");
        assert_eq!(document.mode, DocumentMode::Source);
        assert_eq!(document.path(), None);
        assert!(rt.find("source-editor").is_some());
        assert!(rt.find("empty-state").is_none());
    }

    #[test]
    fn recent_files_appear_in_empty_state_and_reopen_on_click() {
        let path = temp_markdown("recent-open", "# Recent doc\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        close_active_tab_button(&mut rt);
        close_active_tab_button(&mut rt);

        assert!(rt.find("recent-files").is_some());
        assert!(rt.find("recent-0").is_some());

        click(&mut rt, "recent-0");
        std::fs::remove_file(&path).unwrap();

        assert!(rt.find("empty-state").is_none());
        assert_eq!(open_document(&rt.state).path(), Some(path.as_path()));
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref().is_some_and(|t| t.contains("Recent doc"))),
            "clicking a recent row reopens that file"
        );
    }

    #[test]
    fn shortcuts_open_new_and_close_documents() {
        let mut rt = runtime();
        let cmd_mods = Mods {
            cmd: true,
            ..Mods::default()
        };

        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text("w".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert!(rt.find("empty-state").is_some());

        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text("n".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert_eq!(open_document(&rt.state).title(Language::Zh), "未命名.md");
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);

        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text("o".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert!(rt.file_dialog().is_some());
        rt.resolve_file_dialog(None).unwrap();
    }

    #[test]
    fn load_file_replaces_the_document_and_records_the_source() {
        let path = std::env::temp_dir().join(format!("mdx-load-{}.md", std::process::id()));
        std::fs::write(&path, "# Loaded\n").unwrap();
        let mut s = State::default();
        load_file(&mut s, &path);
        std::fs::remove_file(&path).unwrap();

        let document = open_document(&s);
        assert_eq!(document.markdown_text(), "# Loaded\n");
        assert_eq!(document.path(), Some(path.as_path()));
        assert!(s.errors.is_empty());
        assert_eq!(document.mode, DocumentMode::Preview);
    }

    #[test]
    fn load_file_errors_are_kept_without_losing_the_document() {
        let path = std::env::temp_dir().join(format!("mdx-missing-{}.md", std::process::id()));
        let mut s = State::default();
        s.appearance.language = Language::Zh;
        open_blank_document(&mut s);
        let before = open_document(&s).markdown_text();
        load_file(&mut s, &path);
        let document = open_document(&s);
        assert_eq!(document.markdown_text(), before);
        assert_eq!(document.path(), None);
        assert!(s.errors.items().iter().any(|item| {
            crate::i18n::app_error_message(s.appearance.language, &item.error).contains("找不到")
        }));
    }

    #[test]
    fn heading_keys_use_rendered_text_and_survive_insertions() {
        let first = headings("# Intro\n\n## Target **Section** with `code`\n");
        let second = headings(
            "# Intro\n\nInserted paragraphs before the target.\n\n## Target **Section** with `code`\n",
        );
        assert_eq!(first[1].text, "Target Section with code");
        assert_eq!(first[1].key, second[1].key);
        assert_ne!(first[1].offset, second[1].offset);

        let repeated = headings("# Same\n\n# Same\n");
        assert_ne!(repeated[0].key, repeated[1].key);
    }

    #[test]
    fn fenced_code_does_not_create_outline_entries() {
        let source = "# Real\n\n````md\n# hidden\n```\n# still hidden\n````\n\n~~~~\n## hidden too\n~~~~\n\n## Visible\n";
        assert_eq!(
            headings(source)
                .iter()
                .map(|h| h.text.as_str())
                .collect::<Vec<_>>(),
            vec!["Real", "Visible"]
        );
    }

    #[test]
    fn setext_headings_use_rendered_inline_text() {
        let found = headings(concat!(
            "Title *em*\n=====\n\n",
            "Multi **bold**\nline `code`\n-----\n\n",
            "Hard break  \nline\n=====\n"
        ));
        assert_eq!(
            found
                .iter()
                .map(|h| (h.level, h.text.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (1, "Title em"),
                (2, "Multi bold line code"),
                (1, "Hard break\nline")
            ]
        );
    }

    #[test]
    fn nested_and_empty_headings_are_not_outline_entries() {
        let source = "# Root\n\n#\n\n> # Quote\n> Quote setext\n> ============\n\n- # List\n\n  ## Indented list\n\n## After\n";
        assert_eq!(
            headings(source)
                .iter()
                .map(|h| (h.level, h.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(1, "Root"), (2, "After")]
        );
    }

    fn assert_outline_row_scrolls(target_block: &str) {
        let mut document = String::from("# Top\n\n");
        for i in 0..80 {
            document.push_str(&format!(
                "Filler paragraph {i} with enough words to take vertical space.\n\n"
            ));
        }
        document.push_str(target_block);
        for i in 0..40 {
            document.push_str(&format!(
                "Trailing paragraph {i} keeps enough content below the target.\n\n"
            ));
        }
        let heading = headings(&document)
            .into_iter()
            .find(|h| h.text == "Target Section")
            .unwrap();

        let mut rt = runtime();
        rt.update(move |s, _| {
            let doc = open_document_mut(s);
            doc.blocks = BlockStore::from_markdown(document, &mut doc.next_block_id);
            doc.refresh_block_metadata();
        });
        rt.frame(0.0);
        click(&mut rt, "outline-toggle");
        click(&mut rt, &format!("outline-row-{}", heading.key));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }

        let y = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(heading.key.as_str()))
            .unwrap_or_else(|| panic!("heading key {} is not mounted", heading.key))
            .rect[1];
        assert!(y < 180.0, "target heading should move near the top, y={y}");
    }

    #[test]
    fn clicking_an_outline_row_scrolls_to_its_heading() {
        assert_outline_row_scrolls("  ## Target **Section**\n\n");
    }

    #[test]
    fn clicking_a_setext_outline_row_scrolls_to_its_heading() {
        assert_outline_row_scrolls("Target **Section**\n-----\n\n");
    }

    #[test]
    fn settings_dialog_opens_from_button_and_shortcut_and_closes() {
        let mut rt = runtime();
        assert!(rt.find("settings-panel").is_none());

        click(&mut rt, "settings-button");
        assert!(rt.find("settings-panel").is_some());
        assert!(rt.find("settings-nav-appearance").is_some());
        assert!(rt.find("theme-card-light").is_some());
        assert!(rt.find("theme-card-dark").is_some());
        assert!(rt.find("theme-system").is_some());
        assert!(rt.find("code-font-picker-trigger").is_some());
        assert!(rt.find("base-font-picker-trigger").is_some());

        click(&mut rt, "settings-close");
        assert!(rt.find("settings-panel").is_none());

        let cmd_mods = Mods {
            cmd: true,
            ..Mods::default()
        };
        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text(",".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert!(rt.find("settings-panel").is_some());

        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("settings-panel").is_none());

        close_active_tab_button(&mut rt);
        assert!(rt.find("empty-state").is_some());
        click(&mut rt, "settings-button");
        assert!(rt.find("settings-panel").is_some());

        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text(",".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert!(rt.find("settings-panel").is_none());
    }

    struct StubDefaultEditor {
        status: std::sync::Mutex<default_editor::DefaultEditorStatus>,
        result: std::sync::Mutex<
            Result<default_editor::SetDefaultOutcome, default_editor::DefaultEditorError>,
        >,
    }

    struct StubDefaultEditorBackend(Arc<StubDefaultEditor>);

    impl StubDefaultEditor {
        fn new(
            status: default_editor::DefaultEditorStatus,
            result: Result<default_editor::SetDefaultOutcome, default_editor::DefaultEditorError>,
        ) -> Arc<Self> {
            Arc::new(Self {
                status: std::sync::Mutex::new(status),
                result: std::sync::Mutex::new(result),
            })
        }
    }

    impl default_editor::DefaultEditorBackend for StubDefaultEditorBackend {
        fn status(&self) -> default_editor::DefaultEditorStatus {
            *self.0.status.lock().unwrap()
        }

        fn set_as_default(
            &self,
        ) -> Result<default_editor::SetDefaultOutcome, default_editor::DefaultEditorError> {
            let res = self.0.result.lock().unwrap().clone();
            if matches!(res, Ok(default_editor::SetDefaultOutcome::SetImmediately)) {
                *self.0.status.lock().unwrap() = default_editor::DefaultEditorStatus::Default;
            }
            res
        }
    }

    fn settle_default_editor(rt: &mut Runtime<State>) {
        rt.state.flush_default_editor_for_test();
        rt.update(|s, tx| {
            poll_app(s, tx.clock(), tx);
        });
        rt.frame(0.0);
    }

    #[test]
    fn settings_general_section_switches_and_sets_default_md_editor_immediately() {
        let stub = StubDefaultEditor::new(
            default_editor::DefaultEditorStatus::NotDefault,
            Ok(default_editor::SetDefaultOutcome::SetImmediately),
        );
        for (vp, scale) in [(DEFAULT_WINDOW_SIZE, 1.0), (MIN_WINDOW_SIZE, 1.25)] {
            let env = Env {
                system_dark: false,
                scale,
            };
            let mut state = State::default();
            state.appearance.language = Language::Zh;
            let mut rt = Runtime::new(state, view, vp, env);
            rt.set_font_families(settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT);
            let backend_stub = Arc::clone(&stub);
            *backend_stub.status.lock().unwrap() = default_editor::DefaultEditorStatus::NotDefault;
            rt.update(move |s, _| {
                s.default_editor_backend = Arc::new(StubDefaultEditorBackend(backend_stub));
            });
            rt.frame(0.0);

            click(&mut rt, "settings-button");
            assert!(rt.find("settings-nav-general").is_some());
            click(&mut rt, "settings-nav-general");
            settle_default_editor(&mut rt);
            assert!(rt.find("setting-default-editor").is_some());
            let btn = element_info(&rt, "set-default-md-editor");
            assert_in_viewport(&btn, vp);
            for el in rt.elements() {
                if el.path.contains("settings-panel") && !el.truncate && el.text.is_some() {
                    assert!(
                        !el.text_cut,
                        "general settings text {:?} unexpectedly cut at {vp:?}@{scale}",
                        el.text
                    );
                }
            }

            click(&mut rt, "set-default-md-editor");
            settle_default_editor(&mut rt);
            assert!(rt.find("set-default-md-editor").is_none());
            assert!(rt.find("default-md-editor-status").is_some());
            assert!(rt.find("default-md-editor-feedback").is_none());
            let status_has_zh = rt.elements().into_iter().any(|el| {
                el.path.contains("default-md-editor-status")
                    && el.text.as_deref() == Some("已是默认")
            });
            assert!(status_has_zh, "expected ZH active default status text");

            rt.update(|s, _| s.appearance.language = Language::En);
            rt.frame(0.0);
            let status_has_en = rt.elements().into_iter().any(|el| {
                el.path.contains("default-md-editor-status")
                    && el.text.as_deref() == Some("Default")
            });
            assert!(status_has_en, "expected EN active default status text");
        }
    }

    #[test]
    fn settings_default_md_editor_opens_system_settings_and_refreshes_on_focus() {
        let stub = StubDefaultEditor::new(
            default_editor::DefaultEditorStatus::NotDefault,
            Ok(default_editor::SetDefaultOutcome::OpenedSystemSettings),
        );
        let mut rt = runtime();
        let backend_stub = Arc::clone(&stub);
        rt.update(move |s, _| {
            s.default_editor_backend = Arc::new(StubDefaultEditorBackend(backend_stub));
        });
        rt.frame(0.0);

        click(&mut rt, "settings-button");
        click(&mut rt, "settings-nav-general");
        settle_default_editor(&mut rt);
        click(&mut rt, "set-default-md-editor");
        settle_default_editor(&mut rt);

        assert!(rt.find("set-default-md-editor").is_some());
        let feedback = element_info(&rt, "default-md-editor-feedback");
        assert_eq!(
            feedback.text.as_deref(),
            Some(strings(Language::Zh).default_md_editor_opened_settings)
        );

        *stub.status.lock().unwrap() = default_editor::DefaultEditorStatus::Default;
        rt.update(|s, _| s.refresh_default_editor_status());
        settle_default_editor(&mut rt);

        assert!(rt.find("set-default-md-editor").is_none());
        assert!(rt.find("default-md-editor-status").is_some());
        assert!(rt.find("default-md-editor-feedback").is_none());
    }

    #[test]
    fn settings_default_md_editor_handles_error_and_unsupported_states() {
        let err = default_editor::DefaultEditorError::RegistryWrite {
            detail: "access denied".to_owned(),
        };
        let stub = StubDefaultEditor::new(
            default_editor::DefaultEditorStatus::NotDefault,
            Err(err.clone()),
        );
        let mut rt = runtime();
        let backend_stub = Arc::clone(&stub);
        rt.update(move |s, _| {
            s.default_editor_backend = Arc::new(StubDefaultEditorBackend(backend_stub));
        });
        rt.frame(0.0);

        click(&mut rt, "settings-button");
        click(&mut rt, "settings-nav-general");
        settle_default_editor(&mut rt);
        click(&mut rt, "set-default-md-editor");
        settle_default_editor(&mut rt);

        assert!(rt.find("set-default-md-editor").is_some());
        let feedback = element_info(&rt, "default-md-editor-feedback");
        assert_eq!(
            feedback.label.as_deref(),
            Some(crate::i18n::default_editor_error_message(
                Language::Zh,
                &err
            ))
            .as_deref()
        );
        assert!(
            !feedback
                .label
                .as_deref()
                .unwrap_or("")
                .contains("access denied"),
            "raw OS diagnostic must not appear in primary feedback headline"
        );

        *stub.status.lock().unwrap() = default_editor::DefaultEditorStatus::Unsupported;
        rt.update(|s, _| s.refresh_default_editor_status());
        settle_default_editor(&mut rt);

        assert!(rt.find("set-default-md-editor").is_none());
        let status = element_info(&rt, "default-md-editor-status");
        assert_eq!(
            status.text.as_deref(),
            Some(strings(Language::Zh).default_md_editor_unsupported)
        );
    }

    struct Gate {
        state: std::sync::Mutex<GateState>,
        cvar: std::sync::Condvar,
    }

    struct GateState {
        blocked: bool,
        permits: usize,
        entered: usize,
    }

    impl Gate {
        fn new(blocked: bool) -> Self {
            Self {
                state: std::sync::Mutex::new(GateState {
                    blocked,
                    permits: 0,
                    entered: 0,
                }),
                cvar: std::sync::Condvar::new(),
            }
        }

        fn set_blocked(&self, blocked: bool) {
            let mut st = self.state.lock().unwrap();
            st.blocked = blocked;
            self.cvar.notify_all();
        }

        fn release_one(&self) {
            let mut st = self.state.lock().unwrap();
            st.permits += 1;
            self.cvar.notify_all();
        }

        fn pass(&self) {
            let mut st = self.state.lock().unwrap();
            st.entered += 1;
            self.cvar.notify_all();
            while st.blocked && st.permits == 0 {
                st = self.cvar.wait(st).unwrap();
            }
            if st.blocked && st.permits > 0 {
                st.permits -= 1;
            }
        }

        fn wait_entered(&self, target: usize) {
            let mut st = self.state.lock().unwrap();
            while st.entered < target {
                st = self.cvar.wait(st).unwrap();
            }
        }
    }

    struct GatedDefaultEditor {
        status_queue:
            std::sync::Mutex<std::collections::VecDeque<default_editor::DefaultEditorStatus>>,
        default_status: std::sync::Mutex<default_editor::DefaultEditorStatus>,
        set_result: std::sync::Mutex<
            Result<default_editor::SetDefaultOutcome, default_editor::DefaultEditorError>,
        >,
        status_gate: Gate,
        set_gate: Gate,
        status_calls: std::sync::atomic::AtomicUsize,
        set_calls: std::sync::atomic::AtomicUsize,
    }

    struct GatedDefaultEditorBackend(Arc<GatedDefaultEditor>);

    impl default_editor::DefaultEditorBackend for GatedDefaultEditorBackend {
        fn status(&self) -> default_editor::DefaultEditorStatus {
            self.0
                .status_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let value = self
                .0
                .status_queue
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| *self.0.default_status.lock().unwrap());
            self.0.status_gate.pass();
            value
        }

        fn set_as_default(
            &self,
        ) -> Result<default_editor::SetDefaultOutcome, default_editor::DefaultEditorError> {
            self.0
                .set_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.0.set_gate.pass();
            let res = self.0.set_result.lock().unwrap().clone();
            if matches!(res, Ok(default_editor::SetDefaultOutcome::SetImmediately)) {
                *self.0.default_status.lock().unwrap() =
                    default_editor::DefaultEditorStatus::Default;
            }
            res
        }
    }

    #[test]
    fn settings_default_md_editor_offloads_status_and_set_as_default_without_blocking() {
        let gated = Arc::new(GatedDefaultEditor {
            status_queue: std::sync::Mutex::new(std::collections::VecDeque::new()),
            default_status: std::sync::Mutex::new(default_editor::DefaultEditorStatus::NotDefault),
            set_result: std::sync::Mutex::new(Ok(
                default_editor::SetDefaultOutcome::SetImmediately,
            )),
            status_gate: Gate::new(true),
            set_gate: Gate::new(true),
            status_calls: std::sync::atomic::AtomicUsize::new(0),
            set_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let mut rt = runtime();
        let backend_gated = Arc::clone(&gated);
        rt.update(move |s, _| {
            s.default_editor_backend = Arc::new(GatedDefaultEditorBackend(backend_gated));
        });
        rt.frame(0.0);

        // Opening settings must return immediately even while status() is blocked.
        click(&mut rt, "settings-button");
        click(&mut rt, "settings-nav-general");
        gated.status_gate.wait_entered(1);
        assert!(rt.find("set-default-md-editor").is_none());
        let loading = element_info(&rt, "default-md-editor-status");
        assert_eq!(
            loading.text.as_deref(),
            Some(strings(Language::Zh).default_md_editor_checking)
        );

        // Releasing status() and polling transitions to the actionable button.
        gated.status_gate.set_blocked(false);
        settle_default_editor(&mut rt);
        assert!(rt.find("set-default-md-editor").is_some());

        // Clicking Set as Default must not block and must prevent duplicate concurrent calls.
        click(&mut rt, "set-default-md-editor");
        gated.set_gate.wait_entered(1);
        assert!(rt.state.default_editor_worker.is_setting());
        let setting_has_label = rt.elements().into_iter().any(|el| {
            el.path.contains("set-default-md-editor")
                && el.text.as_deref() == Some(strings(Language::Zh).setting_default_md_editor)
        });
        assert!(setting_has_label, "expected in-flight setting label");

        // Duplicate clicks and focus refreshes while setting must be ignored.
        rt.update(|s, _| {
            s.set_as_default_md_editor();
            s.refresh_default_editor_status();
        });
        assert_eq!(gated.set_calls.load(std::sync::atomic::Ordering::SeqCst), 1);

        gated.set_gate.set_blocked(false);
        settle_default_editor(&mut rt);
        assert_eq!(gated.set_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(rt.find("set-default-md-editor").is_none());
        let status_has_zh = rt.elements().into_iter().any(|el| {
            el.path.contains("default-md-editor-status") && el.text.as_deref() == Some("已是默认")
        });
        assert!(status_has_zh, "expected ZH active default status text");
    }

    #[test]
    fn settings_default_md_editor_ignores_stale_responses_and_preserves_status_while_refreshing() {
        let gated = Arc::new(GatedDefaultEditor {
            status_queue: std::sync::Mutex::new(std::collections::VecDeque::from([
                default_editor::DefaultEditorStatus::NotDefault,
                default_editor::DefaultEditorStatus::Unsupported,
                default_editor::DefaultEditorStatus::Default,
            ])),
            default_status: std::sync::Mutex::new(default_editor::DefaultEditorStatus::Default),
            set_result: std::sync::Mutex::new(Ok(default_editor::SetDefaultOutcome::Unsupported)),
            status_gate: Gate::new(false),
            set_gate: Gate::new(false),
            status_calls: std::sync::atomic::AtomicUsize::new(0),
            set_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let mut rt = runtime();
        let backend_gated = Arc::clone(&gated);
        rt.update(move |s, _| {
            s.default_editor_backend = Arc::new(GatedDefaultEditorBackend(backend_gated));
        });
        rt.frame(0.0);

        click(&mut rt, "settings-button");
        click(&mut rt, "settings-nav-general");
        settle_default_editor(&mut rt);
        assert!(rt.find("set-default-md-editor").is_some());

        // Block the next status refresh; last known status (NotDefault) stays visible.
        gated.status_gate.set_blocked(true);
        rt.update(|s, _| s.refresh_default_editor_status());
        gated.status_gate.wait_entered(2);
        rt.frame(0.0);
        assert!(
            rt.find("set-default-md-editor").is_some(),
            "last known status should remain visible while refreshing"
        );

        // Issue a newer refresh while the earlier one is still in flight.
        rt.update(|s, _| s.refresh_default_editor_status());

        // Release only the stale request (call 2 -> Unsupported); call 3 remains blocked.
        // Once call 3 enters status(), call 2's response is already queued in resp_rx.
        gated.status_gate.release_one();
        gated.status_gate.wait_entered(3);
        let mut stale_applied = false;
        rt.update(|s, tx| {
            stale_applied = poll_app(s, tx.clock(), tx);
        });
        rt.frame(0.0);
        assert!(
            !stale_applied,
            "stale response from superseded generation must be ignored"
        );
        assert!(
            rt.find("set-default-md-editor").is_some(),
            "stale Unsupported response must not overwrite last known NotDefault status"
        );

        // Now release call 3 (Default) and settle; latest generation wins.
        gated.status_gate.set_blocked(false);
        settle_default_editor(&mut rt);
        assert!(rt.find("set-default-md-editor").is_none());
        let status_has_zh = rt.elements().into_iter().any(|el| {
            el.path.contains("default-md-editor-status") && el.text.as_deref() == Some("已是默认")
        });
        assert!(
            status_has_zh,
            "expected latest generation (Default) to win over stale Unsupported response"
        );
    }

    #[test]
    fn settings_switches_light_dark_and_system_themes() {
        for system_dark in [true, false] {
            let env = Env {
                system_dark,
                scale: 2.0,
            };
            let mut rt = Runtime::new(State::default(), view, DEFAULT_WINDOW_SIZE, env);
            rt.frame(0.0);

            click(&mut rt, "settings-button");
            let k_light = kit(false);
            assert_eq!(rt.state.appearance.theme, Theme::Light);
            assert!(rt.find("theme-card-light-check").is_some());
            assert!(rt.find("theme-card-dark-check").is_none());
            assert!(
                element_info(&rt, "theme-card-light")
                    .border_color
                    .is_some_and(|c| colors_close(c, k_light.c.border_focus)),
                "light card must use focus border when Light is selected"
            );
            assert!(
                element_info(&rt, "theme-card-dark")
                    .border_color
                    .is_some_and(|c| colors_close(c, k_light.c.border_base)),
                "dark card must use base border when Light is selected"
            );

            click(&mut rt, "theme-card-dark");
            let k_dark = kit(true);
            assert_eq!(rt.state.appearance.theme, Theme::Dark);
            assert!(rt.find("theme-card-light-check").is_none());
            assert!(rt.find("theme-card-dark-check").is_some());
            assert!(
                element_info(&rt, "theme-card-dark")
                    .border_color
                    .is_some_and(|c| colors_close(c, k_dark.c.border_focus)),
                "dark card must use focus border when Dark is selected"
            );
            assert!(
                element_info(&rt, "theme-card-light")
                    .border_color
                    .is_some_and(|c| colors_close(c, k_dark.c.border_base)),
                "light card must use base border when Dark is selected"
            );

            click(&mut rt, "theme-card-light");
            let k_explicit_light = kit(false);
            assert_eq!(rt.state.appearance.theme, Theme::Light);
            assert!(rt.find("theme-card-light-check").is_some());
            assert!(rt.find("theme-card-dark-check").is_none());
            assert!(
                element_info(&rt, "theme-card-light")
                    .border_color
                    .is_some_and(|c| colors_close(c, k_explicit_light.c.border_focus))
            );
            assert!(
                element_info(&rt, "theme-card-dark")
                    .border_color
                    .is_some_and(|c| colors_close(c, k_explicit_light.c.border_base))
            );

            click(&mut rt, "theme-system");
            let k_sys = kit(system_dark);
            assert_eq!(rt.state.appearance.theme, Theme::System);
            assert!(rt.state.appearance.theme.is_dark(true));
            assert!(!rt.state.appearance.theme.is_dark(false));
            assert!(rt.find("theme-card-light-check").is_none());
            assert!(rt.find("theme-card-dark-check").is_none());
            assert!(
                element_info(&rt, "theme-card-light")
                    .border_color
                    .is_some_and(|c| colors_close(c, k_sys.c.border_base)),
                "light card must not show focus border in System mode"
            );
            assert!(
                element_info(&rt, "theme-card-dark")
                    .border_color
                    .is_some_and(|c| colors_close(c, k_sys.c.border_base)),
                "dark card must not show focus border in System mode"
            );

            click(&mut rt, "theme-system");
            if system_dark {
                assert_eq!(rt.state.appearance.theme, Theme::Dark);
                assert!(rt.find("theme-card-light-check").is_none());
                assert!(rt.find("theme-card-dark-check").is_some());
            } else {
                assert_eq!(rt.state.appearance.theme, Theme::Light);
                assert!(rt.find("theme-card-light-check").is_some());
                assert!(rt.find("theme-card-dark-check").is_none());
            }
        }
    }

    #[test]
    fn key_capture_dispatch_routes_shortcuts_and_focused_input_consistently() {
        let mut rt = runtime();
        let cmd_mods = Mods {
            cmd: true,
            ..Mods::default()
        };

        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text(",".into()),
                mods: cmd_mods,
            },
        ));
        assert!(rt.find("settings-panel").is_some());

        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        assert!(rt.find("settings-panel").is_none());

        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("/".into()),
                mods: cmd_mods,
            },
        ));
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);
        assert!(rt.find("source-editor").is_some());

        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("/".into()),
                mods: cmd_mods,
            },
        ));
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Preview);

        let para_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        click(&mut rt, &format!("rich-block-{para_id}"));
        let before_len = open_document(&rt.state)
            .blocks
            .with_block(1, open_document(&rt.state).focused_block, |b| match b {
                EditorBlock::Rich { edit, .. } => edit.text.len(),
                _ => 0,
            })
            .unwrap();
        assert!(!dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("Z".into()),
                mods: Mods::default(),
            },
        ));
        let after_len = open_document(&rt.state)
            .blocks
            .with_block(1, open_document(&rt.state).focused_block, |b| match b {
                EditorBlock::Rich { edit, .. } => edit.text.len(),
                _ => 0,
            })
            .unwrap();
        assert_eq!(after_len, before_len + 1);

        assert!(!dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        ));
        assert!(open_document(&rt.state).focused_block.is_none());
    }

    #[test]
    fn core_scenes_satisfy_theme_contrast_and_viewport_invariants() {
        for (vp, scale) in [
            (DEFAULT_WINDOW_SIZE, 2.0),
            (MIN_WINDOW_SIZE, 1.0),
            ((960.0, 640.0), 1.25),
        ] {
            let env = Env {
                system_dark: false,
                scale,
            };
            let mut rt = Runtime::new(State::default(), view, vp, env);
            rt.set_font_families(settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT);
            rt.frame(0.0);

            assert_in_viewport(&element_info(&rt, "settings-button"), vp);
            assert_in_viewport(&element_info(&rt, "new-tab-button"), vp);
            assert_in_viewport(&element_info(&rt, "open-button"), vp);
            assert_in_viewport(&element_info(&rt, "new-document"), vp);
            for el in rt.elements() {
                if !el.truncate && el.text.is_some() {
                    assert!(
                        !el.text_cut,
                        "empty state text {:?} unexpectedly cut at {vp:?}@{scale}",
                        el.text
                    );
                }
            }

            rt.update(|s, _| {
                s.open_document_in_tab(OpenDocument::file(
                    TEST_SAMPLE.to_owned(),
                    PathBuf::from("README.md"),
                ));
            });
            rt.frame(0.0);
            let light_page_fill = element_info(&rt, "content-pane").fill;
            assert!(colors_close(light_page_fill, kit(false).c.page));
            assert_in_viewport(&element_info(&rt, "settings-button"), vp);
            assert_in_viewport(&element_info(&rt, "mode-toggle"), vp);
            assert_in_viewport(&element_info(&rt, "outline-toggle"), vp);

            rt.update(|s, _| s.appearance.theme = Theme::Dark);
            for _ in 0..30 {
                rt.frame(1.0 / 60.0);
            }
            let dark_page_fill = element_info(&rt, "content-pane").fill;
            assert!(colors_close(dark_page_fill, kit(true).c.page));
            assert!(
                !colors_close(light_page_fill, dark_page_fill),
                "dark theme must change page background fill"
            );
            let para_id = open_document(&rt.state).blocks.id_at(1).unwrap();
            let para_info = element_info(&rt, &format!("rich-block-{para_id}"));
            if let Some(tc) = para_info.text_color {
                assert!(
                    !colors_close(tc, dark_page_fill),
                    "dark mode paragraph text color must contrast with page fill"
                );
            }

            click(&mut rt, "outline-toggle");
            assert_in_viewport(&element_info(&rt, "outline-panel"), vp);
            assert_in_viewport(&element_info(&rt, "mode-toggle"), vp);

            click(&mut rt, "mode-toggle");
            assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);
            assert_in_viewport(&element_info(&rt, "source-editor"), vp);

            click(&mut rt, "settings-button");
            let settings_panel = element_info(&rt, "settings-panel");
            assert_in_viewport(&settings_panel, vp);
            assert!(colors_close(settings_panel.fill, kit(true).c.bg_base));
            for el in rt.elements() {
                if el.path.contains("settings-panel") && !el.truncate && el.text.is_some() {
                    assert!(
                        !el.text_cut,
                        "settings text {:?} unexpectedly cut at {vp:?}@{scale}",
                        el.text
                    );
                }
            }
        }
    }

    #[test]
    fn settings_font_pickers_update_font_families_and_escape_closes_picker_first() {
        let mut rt = runtime();
        click(&mut rt, "settings-button");

        click(&mut rt, "code-font-picker-trigger");
        settings::wait_for_system_fonts();
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state
                .settings
                .as_ref()
                .expect("settings open")
                .code_font_picker
                .is_open()
        );

        let first_code_font = rune::text::installed_families()
            .iter()
            .find(|f| f.monospace() && !f.name().trim().is_empty())
            .or_else(|| {
                rune::text::installed_families()
                    .iter()
                    .find(|f| !f.name().trim().is_empty())
            })
            .map(|f| f.name().to_owned());

        if let Some(font_name) = first_code_font {
            let opt_key = format!("code-font-picker-option-{font_name}");
            assert!(
                rt.find(&opt_key).is_some(),
                "expected option {opt_key} to be mounted in open code font picker"
            );
            click(&mut rt, &opt_key);
            assert_eq!(
                rt.state.appearance.code_font.as_deref(),
                Some(font_name.as_str())
            );
            assert!(rt.text.families().1.contains(&font_name));
        }

        click(&mut rt, "code-font-picker-trigger");
        let bundled_code_key = format!("code-font-picker-option-{}", settings::BUNDLED_CODE_FONT);
        assert!(
            rt.find(&bundled_code_key).is_some(),
            "expected bundled code font option {bundled_code_key} to be mounted"
        );
        click(&mut rt, &bundled_code_key);
        assert_eq!(
            rt.state.appearance.code_font.as_deref(),
            Some(settings::BUNDLED_CODE_FONT)
        );
        assert!(rt.text.families().1.contains(settings::BUNDLED_CODE_FONT));

        let first_base_font = rune::text::installed_families()
            .iter()
            .find(|f| !f.monospace() && !f.name().trim().is_empty())
            .or_else(|| {
                rune::text::installed_families()
                    .iter()
                    .find(|f| !f.name().trim().is_empty())
            })
            .map(|f| f.name().to_owned());

        click(&mut rt, "base-font-picker-trigger");
        assert!(
            rt.state
                .settings
                .as_ref()
                .expect("settings open")
                .base_font_picker
                .is_open()
        );
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(
            !rt.state
                .settings
                .as_ref()
                .expect("settings remain open after closing picker")
                .base_font_picker
                .is_open()
        );
        assert!(rt.find("settings-panel").is_some());

        click(&mut rt, "base-font-picker-trigger");
        let bundled_base_key = format!(
            "base-font-picker-option-{}",
            settings::BUNDLED_BASE_LATIN_FONT
        );
        assert!(
            rt.find(&bundled_base_key).is_some(),
            "expected bundled base font option {bundled_base_key} to be mounted"
        );
        click(&mut rt, &bundled_base_key);
        assert_eq!(
            rt.state.appearance.base_font.as_deref(),
            Some(settings::BUNDLED_BASE_LATIN_FONT)
        );
        assert!(
            rt.text
                .families()
                .0
                .contains(settings::BUNDLED_BASE_LATIN_FONT)
        );

        if let Some(font_name) = first_base_font {
            click(&mut rt, "base-font-picker-trigger");
            let opt_key = format!("base-font-picker-option-{font_name}");
            assert!(
                rt.find(&opt_key).is_some(),
                "expected option {opt_key} to be mounted in open base font picker"
            );
            click(&mut rt, &opt_key);
            assert_eq!(
                rt.state.appearance.base_font.as_deref(),
                Some(font_name.as_str())
            );
            assert!(rt.text.families().0.contains(&font_name));
        }

        click(&mut rt, "base-font-picker-trigger");
        click(&mut rt, "base-font-picker-option-");
        assert_eq!(rt.state.appearance.base_font, None);

        click(&mut rt, "code-font-picker-trigger");
        click(&mut rt, "code-font-picker-option-");
        assert_eq!(rt.state.appearance.code_font, None);
        assert_eq!(
            rt.text.families(),
            (settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT)
        );

        rt.update(|_, tx| {
            tx.set_font_families(settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT);
        });
        rt.frame(0.0);
    }

    #[test]
    fn bundled_default_font_stack_shapes_and_measures_latin_cjk_and_code() {
        settings::register_bundled_fonts();
        let mut text = rune::text::TextSystem::new(
            &[],
            (settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT),
        );

        assert_eq!(
            text.resolved_family(rune::Family::Sans).as_deref(),
            Some(settings::BUNDLED_BASE_LATIN_FONT)
        );
        assert_eq!(
            text.resolved_family(rune::Family::Mono).as_deref(),
            Some(settings::BUNDLED_CODE_FONT)
        );

        let sans_style = TextStyle::new(14.0, 400.0);
        let mono_style = TextStyle::new(12.5, 400.0).family(rune::Family::Mono);

        let latin_layout = text.layout_live("Hello macOS", sans_style, 2.0);
        let cjk_layout = text.layout_live("你好鸿蒙字体", sans_style, 2.0);
        let code_layout = text.layout_live("let x = 42;", mono_style, 2.0);

        assert_eq!(
            rune::text::resolved_family_of(&rune::text::TextLayout::Single(latin_layout))
                .as_deref(),
            Some(settings::BUNDLED_BASE_LATIN_FONT)
        );
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        assert!(
            rune::text::resolved_family_of(&rune::text::TextLayout::Single(cjk_layout)).is_some(),
            "expected system CJK fallback font on Windows/macOS"
        );
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let _ = cjk_layout;
        assert_eq!(
            rune::text::resolved_family_of(&rune::text::TextLayout::Single(code_layout)).as_deref(),
            Some(settings::BUNDLED_CODE_FONT)
        );

        let (latin_w, latin_h, cjk_w, cjk_h, code_w, code_h) = rune::text::lend(&mut text, || {
            let (lw, lh) = rune::text::measure("Hello macOS", &[], sans_style, None);
            let (cw, ch) = rune::text::measure("你好鸿蒙字体", &[], sans_style, None);
            let (mw, mh) = rune::text::measure("let x = 42;", &[], mono_style, None);
            (lw, lh, cw, ch, mw, mh)
        });
        assert!(latin_w > 0.0 && latin_h > 0.0);
        assert!(cjk_w > 0.0 && cjk_h > 0.0);
        assert!(code_w > 0.0 && code_h > 0.0);
    }

    #[test]
    fn settings_font_picker_closes_on_outside_clicks_without_leaking_or_closing_dialog() {
        let mut rt = runtime();
        click(&mut rt, "settings-button");
        click(&mut rt, "theme-card-dark");
        assert_eq!(rt.state.appearance.theme, Theme::Dark);

        // 1. Clicking inside the dialog outside the open picker closes only the picker
        //    and does not activate the underlying control.
        click(&mut rt, "code-font-picker-trigger");
        assert!(
            rt.state
                .settings
                .as_ref()
                .expect("settings open")
                .code_font_picker
                .is_open()
        );
        click(&mut rt, "theme-card-light");
        assert!(
            !rt.state
                .settings
                .as_ref()
                .expect("settings remain open")
                .code_font_picker
                .is_open()
        );
        assert!(rt.find("settings-panel").is_some());
        assert_eq!(
            rt.state.appearance.theme,
            Theme::Dark,
            "outside click must not pass through to theme-card-light"
        );

        // 2. Clicking the other font trigger while one picker is open closes the first
        //    without opening both simultaneously.
        click(&mut rt, "code-font-picker-trigger");
        assert!(
            rt.state
                .settings
                .as_ref()
                .expect("settings open")
                .code_font_picker
                .is_open()
        );
        click(&mut rt, "base-font-picker-trigger");
        let dialog = rt.state.settings.as_ref().expect("settings remain open");
        assert!(!dialog.code_font_picker.is_open());
        assert!(!dialog.base_font_picker.is_open());

        // 3. Clicking the outer window backdrop closes only the open picker first,
        //    then a second outer click closes the settings dialog.
        click(&mut rt, "code-font-picker-trigger");
        assert!(
            rt.state
                .settings
                .as_ref()
                .expect("settings open")
                .code_font_picker
                .is_open()
        );
        rt.pointer_down(10.0, 10.0);
        rt.pointer_up(10.0, 10.0);
        rt.frame(1.0 / 60.0);
        assert!(
            !rt.state
                .settings
                .as_ref()
                .expect("settings remain open after first backdrop click")
                .code_font_picker
                .is_open()
        );
        assert!(rt.find("settings-panel").is_some());

        rt.pointer_down(10.0, 10.0);
        rt.pointer_up(10.0, 10.0);
        rt.frame(1.0 / 60.0);
        assert!(rt.find("settings-panel").is_none());
    }

    #[test]
    fn settings_modal_font_picker_supports_typing_filter_and_selection() {
        let mut rt = runtime();
        click(&mut rt, "settings-button");
        click(&mut rt, "code-font-picker-trigger");
        settings::wait_for_system_fonts();
        rt.frame(1.0 / 60.0);

        let target_font = rune::text::installed_families()
            .iter()
            .find(|f| f.monospace() && !f.name().trim().is_empty())
            .or_else(|| {
                rune::text::installed_families()
                    .iter()
                    .find(|f| !f.name().trim().is_empty())
            })
            .map(|f| f.name().to_owned());

        if let Some(font_name) = target_font {
            let prefix: String = font_name.chars().take(4).collect();
            rt.key(KeyEvent {
                key: Key::Text(prefix),
                mods: Mods::default(),
            });
            rt.frame(1.0 / 60.0);

            let opt_key = format!("code-font-picker-option-{font_name}");
            assert!(
                rt.find(&opt_key).is_some(),
                "filtered option {opt_key} should be mounted"
            );
            click(&mut rt, &opt_key);
            assert_eq!(
                rt.state.appearance.code_font.as_deref(),
                Some(font_name.as_str())
            );
            assert!(rt.text.families().1.contains(&font_name));
        }

        rt.update(|s, tx| {
            s.appearance.code_font = None;
            s.appearance.base_font = None;
            tx.set_font_families(settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT);
        });
        rt.frame(0.0);
    }

    #[test]
    fn settings_dialog_only_builds_active_section_widgets() {
        let mut rt = runtime();
        click(&mut rt, "settings-button");

        // Appearance is active initially.
        assert!(rt.find("theme-card-light").is_some());
        assert!(rt.find("theme-card-dark").is_some());
        assert!(rt.find("code-font-picker-trigger").is_some());
        assert!(rt.find("base-font-picker-trigger").is_some());

        // Switching to General unmounts Appearance widgets and mounts General widgets.
        click(&mut rt, "settings-nav-general");
        assert!(rt.find("setting-default-editor").is_some());
        assert!(rt.find("theme-card-light").is_none());
        assert!(rt.find("theme-card-dark").is_none());
        assert!(rt.find("code-font-picker-trigger").is_none());
        assert!(rt.find("base-font-picker-trigger").is_none());

        // Switching to Shortcuts keeps Appearance widgets unmounted.
        click(&mut rt, "settings-nav-shortcuts");
        assert!(rt.find("shortcuts-reset-all").is_some());
        assert!(rt.find("theme-card-light").is_none());
        assert!(rt.find("code-font-picker-trigger").is_none());

        // Switching back to Appearance remounts them cleanly.
        click(&mut rt, "settings-nav-appearance");
        assert!(rt.find("theme-card-light").is_some());
        assert!(rt.find("code-font-picker-trigger").is_some());
        assert!(rt.find("base-font-picker-trigger").is_some());
    }

    #[test]
    fn outline_toggle_floats_without_reserving_a_sidebar_column() {
        let mut rt = runtime();
        assert!(rt.find("outline-rail").is_none());

        let pane_closed = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("content-pane"))
            .expect("content-pane mounted")
            .rect;
        assert_eq!(pane_closed[0], 0.0);
        assert_eq!(pane_closed[2], DEFAULT_WINDOW_WIDTH);

        let toggle_closed = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("outline-toggle"))
            .expect("outline-toggle mounted")
            .rect;

        click(&mut rt, "outline-toggle");
        assert!(rt.find("outline-panel").is_some());

        let toggle_open = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("outline-toggle"))
            .expect("outline-toggle remains mounted")
            .rect;
        assert_eq!(
            (toggle_open[0], toggle_open[1]),
            (toggle_closed[0], toggle_closed[1])
        );
    }

    #[test]
    fn merged_titlebar_and_tab_bar_share_one_row_and_clear_window_controls() {
        let mut rt = runtime();
        let caption_width = Titlebar::CAPTION_BUTTON_WIDTH * 3.0;
        let mut insets = ChromeInsets::default();
        insets.trailing = caption_width;
        insets.height = TITLEBAR_HEIGHT;
        rt.set_chrome_insets(insets);
        rt.frame(0.0);

        let bar = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("tab-bar"))
            .expect("tab-bar mounted")
            .rect;
        assert_eq!(bar[1], 0.0);
        assert_eq!(bar[3], TITLEBAR_HEIGHT);

        let tab_key = active_tab_key(&rt.state);
        let tab = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(tab_key.as_str()))
            .expect("active tab mounted")
            .rect;
        assert!(tab[1] >= 0.0 && tab[1] + tab[3] <= TITLEBAR_HEIGHT);

        let new_tab = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("new-tab-button"))
            .expect("new-tab-button mounted")
            .rect;
        assert!(new_tab[1] >= 0.0 && new_tab[1] + new_tab[3] <= TITLEBAR_HEIGHT);
        assert!(new_tab[0] + new_tab[2] <= DEFAULT_WINDOW_WIDTH - caption_width);

        let drag_x = (new_tab[0] + new_tab[2] + (DEFAULT_WINDOW_WIDTH - caption_width)) * 0.5;
        let drag_y = TITLEBAR_HEIGHT * 0.5;
        rt.pointer_down(drag_x, drag_y);
        rt.pointer_move(drag_x + 12.0, drag_y);
        rt.pointer_up(drag_x + 12.0, drag_y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.take_titlebar_action(), Some(TitlebarAction::Drag));

        let tab_text_x = tab[0] + 16.0;
        let tab_text_y = tab[1] + tab[3] * 0.5;
        rt.pointer_down(tab_text_x, tab_text_y);
        rt.pointer_up(tab_text_x, tab_text_y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.take_titlebar_action(), None);
        assert!(rt.find(&tab_key).is_some());

        close_active_tab_button(&mut rt);
        assert_eq!(rt.take_titlebar_action(), None);
        assert!(rt.find("empty-state").is_some());
        assert!(rt.find("theme-switch").is_none());

        let empty_new_tab = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("new-tab-button"))
            .expect("missing new-tab-button in empty state")
            .rect;
        let empty_drag_x =
            (empty_new_tab[0] + empty_new_tab[2] + (DEFAULT_WINDOW_WIDTH - caption_width)) * 0.5;
        let empty_drag_y = TITLEBAR_HEIGHT * 0.5;
        rt.pointer_down(empty_drag_x, empty_drag_y);
        rt.pointer_move(empty_drag_x + 12.0, empty_drag_y);
        rt.pointer_up(empty_drag_x + 12.0, empty_drag_y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.take_titlebar_action(), Some(TitlebarAction::Drag));
    }

    #[test]
    fn mode_toggle_floats_at_top_right_with_tooltip_and_toggles_source() {
        let mut rt = runtime();
        let preview_toggle = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("mode-toggle"))
            .expect("mode-toggle mounted in preview");
        assert_eq!(preview_toggle.role, "button");
        assert_eq!(preview_toggle.label.as_deref(), Some("源码"));
        assert!(
            preview_toggle
                .help
                .as_deref()
                .is_some_and(|h| h.contains("源码"))
        );
        assert_eq!(
            preview_toggle.rect,
            [DEFAULT_WINDOW_WIDTH - 46.0, 49.0, 32.0, 32.0]
        );

        click(&mut rt, "mode-toggle");
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);
        assert!(rt.find("source-editor").is_some());

        let source_toggle = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("mode-toggle"))
            .expect("mode-toggle mounted in source");
        assert_eq!(source_toggle.label.as_deref(), Some("预览"));
        assert!(
            source_toggle
                .help
                .as_deref()
                .is_some_and(|h| h.contains("预览"))
        );
        assert_eq!(
            source_toggle.rect,
            [DEFAULT_WINDOW_WIDTH - 46.0, 49.0, 32.0, 32.0]
        );

        let cmd_mods = Mods {
            cmd: true,
            ..Mods::default()
        };
        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text("/".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Preview);
        assert!(rt.find("markdown-preview").is_some());
    }

    #[test]
    fn settings_gear_floats_at_bottom_left_in_document_and_empty_states() {
        let mut rt = runtime();
        let assert_bottom_left = |rt: &Runtime<State>| {
            let gear = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("settings-button"))
                .expect("settings-button mounted")
                .rect;
            assert_eq!(gear, [10.0, DEFAULT_WINDOW_HEIGHT - 42.0, 32.0, 32.0]);
        };

        assert_bottom_left(&rt);
        click(&mut rt, "outline-toggle");
        assert!(rt.find("outline-panel").is_some());
        assert_bottom_left(&rt);

        close_active_tab_button(&mut rt);
        assert!(rt.find("empty-state").is_some());
        assert_bottom_left(&rt);

        click(&mut rt, "settings-button");
        assert!(rt.find("settings-panel").is_some());
        click(&mut rt, "settings-button");
        assert!(rt.find("settings-panel").is_none());
    }

    #[test]
    fn tabs_support_new_switch_open_dedup_reorder_and_close() {
        let path_a = temp_markdown("tabs-a", "# Alpha\n");
        let path_b = temp_markdown("tabs-b", "# Beta\n");
        let mut rt = runtime();

        assert_eq!(rt.state.tabs.len(), 1);
        assert!(rt.find("open-button").is_none());

        click(&mut rt, "new-tab-button");
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.tabs.len(), 2);
        assert_eq!(rt.state.active, 1);
        assert!(rt.find("empty-state").is_some());
        assert!(rt.find("open-button").is_some());
        let sample_key = format!("t-{}", rt.state.tabs[0].key_id());
        assert!(rt.find(&sample_key).is_some());

        rt.update(|s, _| load_file(s, &path_a));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.tabs.len(), 2);
        assert_eq!(open_document(&rt.state).path(), Some(path_a.as_path()));
        assert!(rt.find("open-button").is_none());

        click(&mut rt, &sample_key);
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.active, 0);
        click(&mut rt, "mode-toggle");
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);

        let key_a = format!("t-{}", rt.state.tabs[1].key_id());
        click(&mut rt, &key_a);
        assert_eq!(rt.state.active, 1);
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Preview);

        rt.update(|s, _| load_file(s, &path_b));
        rt.frame(0.0);
        assert_eq!(rt.state.tabs.len(), 3);
        assert_eq!(rt.state.active, 2);
        assert_eq!(open_document(&rt.state).path(), Some(path_b.as_path()));

        rt.update(|s, _| load_file(s, &path_a));
        rt.frame(0.0);
        assert_eq!(rt.state.tabs.len(), 3);
        assert_eq!(rt.state.active, 1);
        assert_eq!(open_document(&rt.state).path(), Some(path_a.as_path()));

        rt.update(|s, _| {
            s.reorder_tab(TabReorder {
                id: s.tabs[1].key_id(),
                from: 1,
                to: 0,
            });
        });
        rt.frame(0.0);
        assert_eq!(rt.state.active, 0);
        assert_eq!(open_document(&rt.state).path(), Some(path_a.as_path()));

        close_active_tab_button(&mut rt);
        assert_eq!(rt.state.tabs.len(), 2);
        assert_eq!(rt.state.active, 0);

        close_active_tab_button(&mut rt);
        assert_eq!(rt.state.tabs.len(), 1);
        close_active_tab_button(&mut rt);
        assert_eq!(rt.state.tabs.len(), 1);
        assert!(rt.state.tabs[0].is_empty());
        assert!(rt.find("open-button").is_some());

        let has_close_in_only_empty = rt
            .elements()
            .into_iter()
            .any(|e| e.role == "button" && e.label.as_deref() == Some("关闭标签页"));
        assert!(!has_close_in_only_empty);

        std::fs::remove_file(&path_a).unwrap();
        std::fs::remove_file(&path_b).unwrap();
    }

    #[test]
    fn tab_shortcuts_create_cycle_jump_and_close_tabs() {
        let path_b = temp_markdown("shortcut-tabs-b", "# Second\n");
        let mut rt = runtime();
        let cmd_mods = Mods {
            cmd: true,
            ..Mods::default()
        };
        let ctrl_mods = Mods {
            ctrl: true,
            ..Mods::default()
        };
        let ctrl_shift_mods = Mods {
            ctrl: true,
            shift: true,
            ..Mods::default()
        };

        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text("t".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert_eq!(rt.state.tabs.len(), 2);
        assert_eq!(rt.state.active, 1);

        rt.update(|s, _| load_file(s, &path_b));
        rt.frame(0.0);
        std::fs::remove_file(&path_b).unwrap();

        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text("1".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert_eq!(rt.state.active, 0);

        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text("9".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert_eq!(rt.state.active, 1);

        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Tab,
                mods: ctrl_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert_eq!(rt.state.active, 0);

        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Tab,
                mods: ctrl_shift_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert_eq!(rt.state.active, 1);

        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text("w".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert_eq!(rt.state.tabs.len(), 1);
    }

    #[test]
    fn clicking_a_preview_block_edits_directly_without_modal_or_raw_markdown() {
        let mut rt = runtime();
        assert!(!open_document(&rt.state).is_dirty());
        assert!(rt.find("active-block-input").is_none());

        let para_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        let para_key = format!("rich-block-{para_id}");
        click(&mut rt, &para_key);
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Text("（已就地编辑）".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(open_document(&rt.state).is_dirty());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("继续编辑。（已就地编辑）")
        );

        let doc = open_document(&rt.state);
        let fmt_para = (0..doc.blocks.len())
            .find_map(|i| {
                doc.blocks.with_block(i, None, |b| {
                    b.rich_edit()
                        .filter(|e| e.text.contains("段落支持"))
                        .map(|e| e.text.clone())
                })?
            })
            .expect("formatted paragraph");
        assert!(!fmt_para.contains("**"));
        assert!(!fmt_para.contains("`inline code`"));
    }

    #[test]
    fn clicking_a_code_block_opens_inline_code_editor_and_preserves_fences() {
        let mut rt = runtime();
        let (code_idx, code_id) = {
            let doc = open_document(&rt.state);
            (0..doc.blocks.len())
                .find(|&i| doc.blocks.is_code_at(i))
                .map(|i| (i, doc.blocks.id_at(i).unwrap()))
                .expect("sample has code block")
        };
        let block_key = preview_block_key(&rt.state, code_idx);
        rt.update(|_, tx| tx.scroll_key_to(block_key.clone(), 140.0));
        rt.frame(1.0 / 60.0);

        click(&mut rt, &format!("code-block-{code_id}"));
        assert!(rt.find(&format!("code-editor-{code_id}")).is_some());
        assert!(rt.find("finish-code-edit").is_some());

        rt.key(KeyEvent {
            key: Key::Text("\n// inline edited".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        click(&mut rt, "finish-code-edit");

        assert!(rt.find(&format!("code-editor-{code_id}")).is_none());
        let text = open_document(&rt.state).markdown_text();
        assert!(text.contains("```rust\n"));
        assert!(text.contains("// inline edited\n```"));
    }

    #[test]
    fn clicking_a_task_checkbox_toggles_markdown_source_directly() {
        let path = temp_markdown(
            "task-toggle",
            "# Tasks\n\n- [ ] First task\n- [x] Done task\n",
        );
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        assert!(!open_document(&rt.state).is_dirty());
        let task_id = {
            let doc = open_document(&rt.state);
            (0..doc.blocks.len())
                .find_map(|i| {
                    doc.blocks.with_block(i, None, |b| match b {
                        EditorBlock::Rich {
                            id,
                            kind: RichBlockKind::Task { checked: false, .. },
                            ..
                        } => Some(*id),
                        _ => None,
                    })?
                })
                .expect("unchecked task")
        };
        click(&mut rt, &format!("task-check-{task_id}"));

        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("- [x] First task")
        );
        assert!(open_document(&rt.state).is_dirty());
    }

    #[test]
    fn ctrl_s_saves_file_and_clears_dirty_indicator_and_prompts_for_untitled() {
        let path = temp_markdown("save-test", "# Original\n\nBody text.\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);

        let body_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        click(&mut rt, &format!("rich-block-{body_id}"));
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Text(" Updated".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(open_document(&rt.state).is_dirty());
        let cmd_mods = Mods {
            cmd: true,
            ..Mods::default()
        };
        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text("s".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.state.flush_document_saves_sync();
        rt.update(|s, tx| {
            s.apply_completed_document_saves(tx);
        });
        rt.frame(0.0);

        assert!(!open_document(&rt.state).is_dirty());
        let disk = std::fs::read_to_string(&path).unwrap();
        assert_eq!(disk, "# Original\n\nBody text. Updated\n");
        std::fs::remove_file(&path).unwrap();

        click(&mut rt, "new-tab-button");
        click(&mut rt, "new-document");
        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text("s".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert!(rt.file_dialog().is_some());
        rt.resolve_file_dialog(None).unwrap();
    }

    #[test]
    fn clicking_append_area_adds_new_paragraph_in_preview() {
        let path = temp_markdown("append-test", "# Title\n\nExisting.\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        click(&mut rt, "append-block-area");
        rt.key(KeyEvent {
            key: Key::Text("Appended line".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);

        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("Appended line")
        );
    }

    #[test]
    fn slash_menu_filters_navigates_and_converts_block_types() {
        let path = temp_markdown("slash-test", "# Top\n\nBody.\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        click_block_add(&mut rt, 0);
        rt.key(KeyEvent {
            key: Key::Text("/".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("slash-menu").is_some());
        assert!(rt.find("slash-item-h1").is_some());

        rt.key(KeyEvent {
            key: Key::Text("code".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("slash-item-code").is_some());
        assert!(rt.find("slash-item-h1").is_none());

        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("slash-menu").is_none());
        let code_id = open_document(&rt.state)
            .blocks
            .first_code_id()
            .expect("converted to code");
        assert!(rt.find(&format!("code-editor-{code_id}")).is_some());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("```\n```")
        );

        click_block_add(&mut rt, 0);
        rt.key(KeyEvent {
            key: Key::Text("/h2".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("slash-menu").is_none());
        let ok = open_document(&rt.state)
            .blocks
            .with_block(1, None, |heading| {
                matches!(
                    heading,
                    EditorBlock::Rich {
                        kind: RichBlockKind::Heading(2),
                        edit,
                        ..
                    } if edit.text.is_empty()
                )
            })
            .unwrap_or(false);
        assert!(ok);
    }

    #[test]
    fn input_rules_and_cross_block_enter_backspace_tab_flow_work_like_feishu() {
        let path = temp_markdown("feishu-flow", "# Top\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        click_block_add(&mut rt, 0);
        rt.key(KeyEvent {
            key: Key::Text("[] Watch".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(
            open_document(&rt.state)
                .blocks
                .with_block(1, None, |b| matches!(
                    b,
                    EditorBlock::Rich {
                        kind: RichBlockKind::Task { level: 0, checked: false },
                        edit,
                        ..
                    } if edit.text == "Watch"
                ))
                .unwrap_or(false)
        );
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("- [ ] Watch")
        );

        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(
            open_document(&rt.state)
                .blocks
                .with_block(1, None, |b| matches!(
                    b,
                    EditorBlock::Rich {
                        kind: RichBlockKind::Task { level: 1, .. },
                        ..
                    }
                ))
                .unwrap_or(false)
        );

        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(open_document(&rt.state).blocks.len(), 3);
        assert!(
            open_document(&rt.state)
                .blocks
                .with_block(2, None, |b| matches!(
                    b,
                    EditorBlock::Rich {
                        kind: RichBlockKind::Task {
                            level: 1,
                            checked: false
                        },
                        ..
                    }
                ))
                .unwrap_or(false)
        );

        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(
            open_document(&rt.state)
                .blocks
                .with_block(2, None, |b| matches!(
                    b,
                    EditorBlock::Rich {
                        kind: RichBlockKind::Paragraph,
                        ..
                    }
                ))
                .unwrap_or(false)
        );

        rt.key(KeyEvent {
            key: Key::Text("`fmt`".into()),
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Text(" **bold**".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(
            open_document(&rt.state)
                .blocks
                .with_block(2, None, |b| b.rich_edit().unwrap().text.clone())
                .unwrap(),
            "fmt bold"
        );
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("`fmt` **bold**")
        );

        click_block_add(&mut rt, 2);
        rt.key(KeyEvent {
            key: Key::Text("```rust".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("```rust\n```")
        );
    }

    #[test]
    fn block_add_button_inserts_new_paragraph_below_and_focuses_it() {
        let path = temp_markdown("block-add", "# First\n\nLast.\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        click_block_add(&mut rt, 0);
        rt.key(KeyEvent {
            key: Key::Text("Middle".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);

        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "# First\n\nMiddle\n\nLast.\n"
        );
    }

    #[test]
    fn block_handle_menu_converts_moves_duplicates_and_deletes_blocks() {
        let path = temp_markdown("block-menu-ops", "# First\n\nSecond.\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        click_block_drag(&mut rt, 1);
        assert!(rt.find("block-menu").is_some());
        click(&mut rt, "block-convert-h2");
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "# First\n\n## Second.\n"
        );

        click_block_drag(&mut rt, 1);
        click(&mut rt, "block-menu-up");
        assert!(rt.find("block-menu").is_none());
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "## Second.\n\n# First\n"
        );

        click_block_drag(&mut rt, 0);
        click(&mut rt, "block-menu-duplicate");
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "## Second.\n\n## Second.\n\n# First\n"
        );

        click_block_drag(&mut rt, 0);
        click(&mut rt, "block-menu-delete");
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "## Second.\n\n# First\n"
        );
    }

    #[test]
    fn dragging_block_handle_reorders_blocks_losslessly() {
        let path = temp_markdown("block-drag-reorder", "# First\n\nSecond.\n\nThird.\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        let drag0_key = block_drag_key(&rt.state, 0);
        let block1_key = preview_block_key(&rt.state, 1);
        let block2_key = preview_block_key(&rt.state, 2);
        let (x, y) = rt.find(&drag0_key).expect("block-drag-0 mounted");
        let b1_y = rt.find(&block1_key).expect("preview-block-1 mounted").1;
        let b2_y = rt.find(&block2_key).expect("preview-block-2 mounted").1;
        let drop_y = b2_y + 12.0;

        rt.pointer_down(x, y);
        rt.pointer_move(x, (y + b1_y) * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(x, drop_y);
        rt.frame(1.0 / 60.0);
        assert!(rt.find("block-drop-indicator").is_some());
        rt.pointer_up(x, drop_y);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        assert!(rt.find("block-drop-indicator").is_none());
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "Second.\n\nThird.\n\n# First\n"
        );
    }

    #[test]
    fn format_toolbar_mounts_on_selection_with_block_picker_marks_and_link_popover() {
        let mut rt = runtime();
        let para_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        click(&mut rt, &format!("rich-block-{para_id}"));
        assert!(rt.find("format-toolbar").is_none());

        rt.update(|s, _| {
            let doc = s.active_document_mut().unwrap();
            let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(1) else {
                panic!("expected rich block");
            };
            let pos = edit.text.find("Claude Desktop").unwrap();
            edit.set_selection(pos, pos + "Claude Desktop".len());
            edit.focused = true;
            doc.focused_block = Some(para_id);
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("format-toolbar").is_some());
        assert!(rt.find("format-block-type").is_some());

        click(&mut rt, "format-bold");
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("**Claude Desktop**")
        );
        assert!(rt.find("format-toolbar").is_some());

        click(&mut rt, "format-bold");
        assert!(
            !open_document(&rt.state)
                .markdown_text()
                .contains("**Claude Desktop**")
        );

        rt.key(KeyEvent {
            key: Key::Command('i'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("*Claude Desktop*")
        );

        rt.key(KeyEvent {
            key: Key::Command('e'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("*`Claude Desktop`*")
        );

        rt.key(KeyEvent {
            key: Key::Command('x'),
            mods: Mods {
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("*~~`Claude Desktop`~~*")
        );

        click(&mut rt, "format-block-type");
        assert!(rt.find("format-block-menu").is_some());
        click(&mut rt, "format-block-h2");
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("## 一个贴近 *~~`Claude Desktop`~~*")
        );

        click(&mut rt, "format-link");
        assert!(rt.find("link-popover").is_some());
        rt.key(KeyEvent {
            key: Key::Text("https://feishu.cn".into()),
            mods: Mods::default(),
        });
        click(&mut rt, "link-apply");
        assert!(rt.find("link-popover").is_none());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("[*~~`Claude Desktop`~~*](https://feishu.cn)")
        );
    }

    #[test]
    fn smart_paste_converts_url_to_rich_link_and_local_images_in_preview_editor() {
        let dir = std::env::temp_dir().join("mdx_smart_paste_test");
        let _ = std::fs::create_dir_all(dir.join("assets"));
        let doc_path = dir.join("note.md");
        let img_path = dir.join("assets").join("shot.png");
        std::fs::write(&doc_path, "Read the guide.\n").unwrap();

        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &doc_path));
        rt.frame(0.0);
        let _ = std::fs::remove_file(&doc_path);
        let _ = std::fs::remove_dir_all(&dir);

        let block_id = open_document(&rt.state).blocks.id_at(0).unwrap();
        click(&mut rt, &format!("rich-block-{block_id}"));
        rt.update(|s, _| {
            let doc = s.active_document_mut().unwrap();
            let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(0) else {
                panic!("expected rich block");
            };
            let pos = edit.text.find("guide").unwrap();
            edit.set_selection(pos, pos + "guide".len());
            edit.focused = true;
            doc.focused_block = Some(block_id);
        });
        rt.frame(1.0 / 60.0);

        rt.paste("https://example.com/docs");
        rt.frame(1.0 / 60.0);
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "Read the [guide](https://example.com/docs).\n"
        );

        rt.paste_content(rune::ClipboardContent::new("").with_files([img_path]));
        rt.frame(1.0 / 60.0);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("![shot](assets/shot.png)")
        );
    }

    #[test]
    fn inline_rich_table_renders_directly_shows_floating_toolbar_on_focus_and_supports_slash_table()
    {
        let mut rt = runtime();
        let table_id = open_document(&rt.state)
            .blocks
            .first_table_id()
            .expect("sample has table");
        assert!(rt.find(&format!("rich-table-{table_id}")).is_some());
        assert!(rt.find("table-toolbar").is_none());

        click(&mut rt, &table::cell_key(table_id, 1, 1));
        assert!(rt.find("table-toolbar").is_some());
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Text("-dev".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("`/var/lib/app-dev`")
        );

        click(&mut rt, "table-add-row");
        assert!(rt.find(&table::cell_key(table_id, 6, 0)).is_some());

        click(&mut rt, "table-add-col");
        assert!(rt.find(&table::cell_key(table_id, 0, 4)).is_some());

        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("table-toolbar").is_some());

        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("table-toolbar").is_none());

        click_block_add(&mut rt, 0);
        for ch in ["/t", "a", "b", "l", "e"] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
        }
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("table-toolbar").is_some());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("| 列 1 | 列 2 |")
        );
    }

    #[test]
    fn code_block_language_picker_changes_language_in_preview_and_editor() {
        let mut rt = runtime();
        let (code_idx, code_id) = {
            let doc = open_document(&rt.state);
            (0..doc.blocks.len())
                .find(|&i| doc.blocks.is_code_at(i))
                .map(|i| (i, doc.blocks.id_at(i).unwrap()))
                .expect("sample has code block")
        };
        let block_key = preview_block_key(&rt.state, code_idx);
        rt.update(|_, tx| tx.scroll_key_to(block_key, 140.0));
        rt.frame(1.0 / 60.0);

        click(&mut rt, &format!("code-lang-{code_id}"));
        assert!(rt.find("code-lang-picker").is_some());
        assert!(rt.find(&format!("code-editor-{code_id}")).is_none());

        for ch in ["g", "o"] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
        }
        rt.frame(0.0);
        click(&mut rt, "code-lang-opt-go");
        assert!(rt.find("code-lang-picker").is_none());
        assert!(rt.find(&format!("code-editor-{code_id}")).is_none());
        assert!(open_document(&rt.state).markdown_text().contains("```go\n"));
        assert!(open_document(&rt.state).is_dirty());

        click(&mut rt, &format!("code-block-{code_id}"));
        assert!(rt.find(&format!("code-editor-{code_id}")).is_some());
        click(&mut rt, &format!("code-lang-{code_id}"));
        assert!(rt.find("code-lang-picker").is_some());

        for ch in ["p", "y", "t", "h", "o", "n"] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
        }
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("code-lang-picker").is_none());
        assert!(rt.find(&format!("code-editor-{code_id}")).is_some());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("```python\n")
        );

        click(&mut rt, &format!("code-lang-{code_id}"));
        assert!(rt.find("code-lang-picker").is_some());
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("code-lang-picker").is_none());
        assert!(rt.find(&format!("code-editor-{code_id}")).is_some());

        click(&mut rt, &format!("code-lang-{code_id}"));
        click(&mut rt, "code-lang-opt-plain");
        assert!(rt.find("code-lang-picker").is_none());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("```\nfn main()")
        );
    }

    #[test]
    fn code_block_language_picker_supports_custom_language() {
        let path = temp_markdown("code-lang-custom", "```\nDISPLAY 'HI'.\n```\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        let code_id = open_document(&rt.state)
            .blocks
            .first_code_id()
            .expect("has code block");
        click(&mut rt, &format!("code-lang-{code_id}"));
        assert!(rt.find("code-lang-picker").is_some());

        for ch in ["c", "o", "b", "o", "l"] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
        }
        rt.frame(0.0);
        assert!(rt.find("code-lang-opt-custom").is_some());
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("code-lang-picker").is_none());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .starts_with("```cobol\nDISPLAY 'HI'.\n")
        );
    }

    #[test]
    fn tab_context_menu_closes_other_left_and_right_tabs_with_active_index_invariants() {
        let path_a = temp_markdown("ctx-a", "# Alpha\n");
        let path_b = temp_markdown("ctx-b", "# Beta\n");
        let path_c = temp_markdown("ctx-c", "# Gamma\n");
        let mut rt = runtime();

        rt.update(|s, _| load_file(s, &path_a));
        rt.update(|s, _| load_file(s, &path_b));
        rt.update(|s, _| load_file(s, &path_c));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        std::fs::remove_file(&path_a).unwrap();
        std::fs::remove_file(&path_b).unwrap();
        std::fs::remove_file(&path_c).unwrap();
        assert_eq!(rt.state.tabs.len(), 4);
        assert_eq!(rt.state.active, 3);

        // Middle tab (index 1) has both left and right enabled.
        let tab1_key = format!("t-{}", rt.state.tabs[1].key_id());
        let (x, y) = rt.find(&tab1_key).expect("tab1 mounted");
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.find("tab-context-menu").is_some());
        assert!(rt.find("tab-ctx-close").is_some());
        assert!(rt.find("tab-ctx-close-others").is_some());
        assert!(rt.find("tab-ctx-close-left").is_some());
        assert!(rt.find("tab-ctx-close-right").is_some());

        // Close tabs to the left of index 1 -> removes index 0, active shifts from 3 to 2.
        click(&mut rt, "tab-ctx-close-left");
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.find("tab-context-menu").is_none());
        assert_eq!(rt.state.tabs.len(), 3);
        assert_eq!(rt.state.active, 2);
        assert_eq!(open_document(&rt.state).path(), Some(path_c.as_path()));

        // Close tabs to the right of index 1 -> removes index 2, active clamps to 1.
        let tab1_key = format!("t-{}", rt.state.tabs[1].key_id());
        let (x, y) = rt.find(&tab1_key).expect("tab1 mounted");
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        click(&mut rt, "tab-ctx-close-right");
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.tabs.len(), 2);
        assert_eq!(rt.state.active, 1);
        assert_eq!(open_document(&rt.state).path(), Some(path_b.as_path()));

        // Right-click tab 0 (first tab): left is disabled, clicking disabled item is a no-op.
        let tab0_key = format!("t-{}", rt.state.tabs[0].key_id());
        let (x0, y0) = rt.find(&tab0_key).expect("tab0 mounted");
        rt.secondary_down(x0, y0);
        rt.secondary_up(x0, y0);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        click(&mut rt, "tab-ctx-close-left");
        assert_eq!(rt.state.tabs.len(), 2);

        // Close other tabs from tab 0 -> only tab 0 remains and becomes active.
        let (x0, y0) = rt.find(&tab0_key).expect("tab0 mounted");
        rt.secondary_down(x0, y0);
        rt.secondary_up(x0, y0);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        click(&mut rt, "tab-ctx-close-others");
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.tabs.len(), 1);
        assert_eq!(rt.state.active, 0);
        assert_eq!(open_document(&rt.state).path(), Some(path_a.as_path()));

        // Escape closes context menu.
        let (x0, y0) = rt.find(&tab0_key).expect("tab0 mounted");
        rt.secondary_down(x0, y0);
        rt.secondary_up(x0, y0);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.find("tab-context-menu").is_some());
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("tab-context-menu").is_none());
    }

    #[test]
    fn switching_language_updates_settings_chrome_empty_state_and_menus() {
        let mut rt = runtime();
        click(&mut rt, "settings-button");
        assert!(rt.find("lang-zh").is_some());
        assert!(rt.find("lang-en").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("语言")),
            "default language is Chinese"
        );

        click(&mut rt, "lang-en");
        assert_eq!(rt.state.appearance.language, Language::En);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Language")),
            "settings switches to English"
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Appearance")),
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Default")),
        );

        click(&mut rt, "settings-close");
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Copy")),
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref().is_some_and(|t| t.starts_with("Expand "))),
        );

        // Right-click tab in English mode
        let tab_key = active_tab_key(&rt.state);
        let (tx, ty) = rt.find(&tab_key).expect("tab mounted");
        rt.secondary_down(tx, ty);
        rt.secondary_up(tx, ty);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Close Other Tabs")),
        );
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);

        // Empty state in English mode
        close_active_tab_button(&mut rt);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Open File")),
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("New Document")),
        );
        assert!(rt.find("open-sample").is_none());

        // Switch back to Chinese
        click(&mut rt, "settings-button");
        click(&mut rt, "lang-zh");
        assert_eq!(rt.state.appearance.language, Language::Zh);
        click(&mut rt, "settings-close");
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("打开文件")),
        );
    }

    #[test]
    fn collapsed_code_block_renders_preview_slice_while_preserving_full_copy_and_expand() {
        let mut md = String::from("# Code Slice Test\n\n```rust\n");
        for i in 0..60 {
            md.push_str(&format!("let line_{i:02} = {i};\n"));
        }
        md.push_str("```\n");
        let path = temp_markdown("code-slice", &md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("展开 60 行")),
            "expand button displays true line count"
        );
        let joined_collapsed: String = rt
            .elements()
            .iter()
            .filter_map(|e| e.text.as_deref())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined_collapsed.contains("line_00"));
        assert!(
            !joined_collapsed.contains("line_59"),
            "collapsed preview only parses leading lines"
        );

        click(&mut rt, "copy-code-0");
        assert!(
            rt.copy_request
                .as_ref()
                .is_some_and(|w| w.content().text().contains("line_59")),
            "copying collapsed code block copies full unclipped source"
        );

        click(&mut rt, "expand-code-0");
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
        }
        let joined_expanded: String = rt
            .elements()
            .iter()
            .filter_map(|e| e.text.as_deref())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            joined_expanded.contains("line_59"),
            "expanding code block mounts full source"
        );
    }

    #[test]
    fn virtualized_large_document_mounts_bounded_elements_and_supports_outline_jump_and_table_edit()
    {
        let mut md = String::from("# Top Heading\n\n");
        for i in 0..75 {
            md.push_str(&format!(
                "Paragraph number {i} with some prose content for height.\n\n"
            ));
        }
        md.push_str(concat!(
            "## Bottom Section\n\n",
            "| Col A | Col B |\n",
            "|:--|:--|\n",
            "| val1 | val2 |\n",
        ));
        let path = temp_markdown("virtual-doc", &md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..15 {
            rt.frame(1.0 / 60.0);
        }

        let total_blocks = open_document(&rt.state).blocks.len();
        assert!(total_blocks > 75);
        let mounted_blocks = rt
            .elements()
            .iter()
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("preview-block-"))
            })
            .count();
        assert!(
            mounted_blocks < total_blocks,
            "virtual_rows mounted {mounted_blocks} of {total_blocks} blocks"
        );

        let bottom_key = open_document(&rt.state)
            .cached_headings
            .iter()
            .find(|h| h.text == "Bottom Section")
            .expect("bottom heading cached")
            .key
            .clone();
        assert!(
            rt.find(&bottom_key).is_none(),
            "offscreen bottom heading should not be mounted initially"
        );

        click(&mut rt, "outline-toggle");
        click(&mut rt, &format!("outline-row-{bottom_key}"));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.find(&bottom_key).is_some(),
            "outline jump scrolls to and mounts offscreen virtual heading"
        );

        let table_id = open_document(&rt.state)
            .blocks
            .first_table_id()
            .expect("trailing table present");
        let cell = table::cell_key(table_id, 1, 0);
        assert!(rt.find(&cell).is_some());
        click(&mut rt, &cell);
        assert!(rt.find("table-toolbar").is_some());
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Text("X".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(open_document(&rt.state).is_dirty());
        assert!(open_document(&rt.state).markdown_text().contains("val1X"));
    }

    #[test]
    fn toggling_outline_preserves_prose_width_and_avoids_reflow() {
        let mut rt = runtime();
        let block0_key = preview_block_key(&rt.state, 0);
        let w_closed = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(block0_key.as_str()))
            .expect("preview-block-0 mounted")
            .rect[2];
        assert!(
            (w_closed - 760.0).abs() < 0.5,
            "expected 760px prose width, got {w_closed}"
        );

        click(&mut rt, "outline-toggle");
        assert!(rt.find("outline-panel").is_some());
        assert!(rt.find("outline-divider").is_some());
        let w_open = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(block0_key.as_str()))
            .expect("preview-block-0 mounted with outline open")
            .rect[2];
        assert!(
            (w_open - w_closed).abs() < 0.5,
            "opening outline must keep prose width steady: closed={w_closed}, open={w_open}"
        );

        click(&mut rt, "outline-toggle");
        assert!(rt.find("outline-panel").is_none());
        let w_after_close = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(block0_key.as_str()))
            .expect("preview-block-0 mounted after outline close")
            .rect[2];
        assert!(
            (w_after_close - w_closed).abs() < 0.5,
            "closing outline must keep prose width steady: closed={w_closed}, after={w_after_close}"
        );
    }

    #[test]
    fn wide_table_columns_align_without_overlap_and_mount_horizontal_scrollbar() {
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
            "| `crates/runtime/src/memory/fault_handler.rs:774` | `handle_shared_fault()` | SHARED 缺页处理与写时回填逻辑 |\n",
        );
        let path = temp_markdown("wide-table", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..15 {
            rt.frame(1.0 / 60.0);
        }

        let tid = open_document(&rt.state)
            .blocks
            .first_table_id()
            .expect("wide table block exists");

        let elements = rt.elements();
        let rect_of = |key: &str| -> [f32; 4] {
            elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing element {key}"))
                .rect
        };

        for r in 1..=7 {
            for c in 0..3 {
                let h = rect_of(&format!("table-{tid}-wrap-0-{c}"));
                let b = rect_of(&format!("table-{tid}-wrap-{r}-{c}"));
                assert!(
                    (h[0] - b[0]).abs() < 0.5 && (h[2] - b[2]).abs() < 0.5,
                    "row {r} col {c} should match header column bounds: header={h:?}, body={b:?}"
                );
            }
            let c0 = rect_of(&format!("table-{tid}-wrap-{r}-0"));
            let c1 = rect_of(&format!("table-{tid}-wrap-{r}-1"));
            let c2 = rect_of(&format!("table-{tid}-wrap-{r}-2"));
            assert!(
                c0[0] + c0[2] <= c1[0] + 0.5,
                "row {r} col 0 overlaps col 1: c0={c0:?}, c1={c1:?}"
            );
            assert!(
                c1[0] + c1[2] <= c2[0] + 0.5,
                "row {r} col 1 overlaps col 2: c1={c1:?}, c2={c2:?}"
            );

            for c in 0..3 {
                let wrap = rect_of(&format!("table-{tid}-wrap-{r}-{c}"));
                let cell = rect_of(&format!("table-{tid}-cell-{r}-{c}"));
                assert!(
                    cell[0] + cell[2] <= wrap[0] + wrap[2] + 0.5,
                    "row {r} col {c} text overflows wrapper: cell={cell:?}, wrap={wrap:?}"
                );
            }
        }

        let grid = rect_of(&format!("table-grid-{tid}"));
        let scroll = rect_of(&format!("table-scroll-{tid}"));
        assert!(
            grid[2] > scroll[2] + 0.5,
            "wide table grid ({}) should overflow horizontal viewport ({})",
            grid[2],
            scroll[2]
        );
        assert!(
            rt.find("scroll-bar").is_some(),
            "wide table must mount a horizontal scroll bar"
        );

        let before_c2 = rect_of(&format!("table-{tid}-wrap-1-2"))[0];
        let scroll_key = format!("table-scroll-{tid}");
        rt.update(move |_, tx| tx.scroll_to_x(scroll_key, 200.0));
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        let after_c2 = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(&format!("table-{tid}-wrap-1-2")))
            .expect("cell wrap after scroll")
            .rect[0];
        assert!(
            after_c2 < before_c2 - 50.0,
            "horizontal scroll should shift col 2 left: before={before_c2}, after={after_c2}"
        );
    }

    #[test]
    fn narrow_table_fills_width_without_horizontal_overflow() {
        let md = "| A | B |\n|:--|:--|\n| 1 | 2 |\n";
        let path = temp_markdown("narrow-table", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let tid = open_document(&rt.state)
            .blocks
            .first_table_id()
            .expect("narrow table block exists");

        let elements = rt.elements();
        let grid = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(&format!("table-grid-{tid}")))
            .expect("table-grid")
            .rect;
        let scroll = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(&format!("table-scroll-{tid}")))
            .expect("table-scroll")
            .rect;
        assert!(
            grid[2] <= scroll[2] + 0.5,
            "narrow table grid ({}) should not overflow scroll viewport ({})",
            grid[2],
            scroll[2]
        );
    }

    #[test]
    fn long_unbroken_token_in_paragraph_and_table_wraps_inside_bounds() {
        let token = "x".repeat(120);
        let md = format!(
            "https://example.invalid/{token}\n\n| Key | Value |\n|:--|:--|\n| `{token}` | ok |\n"
        );
        let path = temp_markdown("long-tokens", &md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let (para_id, table_id) = {
            let doc = open_document(&rt.state);
            let pid = doc.blocks.id_at(0).unwrap();
            let tid = doc.blocks.id_at(1).unwrap();
            (pid, tid)
        };
        let elements = rt.elements();
        let para_rect = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(&format!("rich-block-{para_id}")))
            .expect("paragraph block")
            .rect;
        assert!(
            para_rect[2] <= 760.5,
            "unbroken URL paragraph width {} must stay inside 760pt prose column",
            para_rect[2]
        );

        let wrap0 = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(&format!("table-{table_id}-wrap-1-0")))
            .expect("wrap-1-0")
            .rect;
        let wrap1 = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(&format!("table-{table_id}-wrap-1-1")))
            .expect("wrap-1-1")
            .rect;
        let cell0 = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(&format!("table-{table_id}-cell-1-0")))
            .expect("cell-1-0")
            .rect;
        assert!(
            cell0[0] + cell0[2] <= wrap0[0] + wrap0[2] + 0.5
                && wrap0[0] + wrap0[2] <= wrap1[0] + 0.5,
            "long unbroken token in col 0 must wrap within col 0: cell0={cell0:?}, wrap0={wrap0:?}, wrap1={wrap1:?}"
        );
    }

    #[test]
    fn wide_preview_code_block_wraps_without_horizontal_scrollbar_and_clicks_to_edit() {
        let long_line = format!("let x = \"{}\";", "a".repeat(160));
        let md = format!("```rust\n{long_line}\n```\n");
        let path = temp_markdown("wide-code", &md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let code_id = open_document(&rt.state)
            .blocks
            .first_code_id()
            .expect("code block exists");
        let card_key = format!("code-block-{code_id}");
        let card_rect = element_rect(&mut rt, &card_key);
        assert!(
            rt.find("scroll-x").is_none(),
            "wrapped preview code block must not mount horizontal scroll viewport"
        );
        let code_rect = element_rect(&mut rt, "code");
        assert!(
            code_rect[2] <= card_rect[2] + 0.5,
            "preview code rect {code_rect:?} must fit inside card rect {card_rect:?}"
        );

        click(&mut rt, &card_key);
        assert!(
            rt.find(&format!("code-editor-{code_id}")).is_some(),
            "clicking wide code block still opens code editor"
        );
    }

    #[test]
    fn unfocused_rich_blocks_avoid_textbox_overhead_until_clicked() {
        let mut rt = runtime();
        let initial_textboxes = rt
            .elements()
            .into_iter()
            .filter(|e| e.role == "textbox")
            .count();
        assert_eq!(
            initial_textboxes, 0,
            "unfocused rich/table blocks must not mount live text_input widgets"
        );

        let para_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        click(&mut rt, &format!("rich-block-{para_id}"));
        let focused_textboxes = rt
            .elements()
            .into_iter()
            .filter(|e| e.role == "textbox")
            .count();
        assert_eq!(
            focused_textboxes, 1,
            "clicking a rich block promotes only that block to a live textbox"
        );
        rt.key(KeyEvent {
            key: Key::Text("!".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(open_document(&rt.state).markdown_text().contains('!'));
    }

    #[test]
    fn cached_row_heights_reflect_block_types() {
        let mut big_code = String::from("```rust\n");
        for i in 0..30 {
            big_code.push_str(&format!("let x_{i} = {i};\n"));
        }
        big_code.push_str("```\n\n");
        let md = format!(
            concat!(
                "# Heading\n\n",
                "Short paragraph.\n\n",
                "{code}",
                "| Col A | Col B |\n",
                "|:--|:--|\n",
                "| row 1 a | row 1 b |\n",
                "| row 2 a | row 2 b |\n",
                "| row 3 a | row 3 b |\n",
            ),
            code = big_code
        );
        let doc = OpenDocument::file(md, PathBuf::from("heights.md"));
        assert_eq!(doc.cached_row_heights.len(), doc.blocks.len());
        assert!(doc.cached_row_heights[0] > 20.0);
        assert!(doc.cached_row_heights[1] > 20.0);
        assert!(
            doc.cached_row_heights[2] > 180.0,
            "collapsed code block estimate should exceed 180 pt, got {}",
            doc.cached_row_heights[2]
        );
        assert!(
            doc.cached_row_heights[3] > 120.0,
            "4-row table estimate should exceed 120 pt, got {}",
            doc.cached_row_heights[3]
        );
    }

    #[test]
    fn brand_icons_and_app_icon_pngs_are_valid() {
        const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
        assert!(APP_ICON_LIGHT_PNG.starts_with(PNG_MAGIC));
        assert!(APP_ICON_DARK_PNG.starts_with(PNG_MAGIC));
        assert_eq!(MARKDOWN_MARK.view_box(), Some([0.0, 0.0, 64.0, 64.0]));
    }

    #[test]
    fn outline_sidebar_drawer_animates_smoothly_on_open_and_close() {
        let mut rt = runtime();
        let (tx, ty) = rt.find("outline-toggle").expect("outline-toggle mounted");

        rt.pointer_down(tx, ty);
        rt.pointer_up(tx, ty);
        for _ in 0..5 {
            rt.frame(1.0 / 60.0);
        }

        let target_w = OUTLINE_PANEL_WIDTH + OUTLINE_DIVIDER_WIDTH;
        let (slot_mid, _) = rt
            .presented("outline-slot")
            .expect("outline-slot presented mid-open");
        let (pane_mid, _) = rt
            .presented("content-pane")
            .expect("content-pane presented mid-open");
        assert!(
            slot_mid[2] > 1.0 && slot_mid[2] < target_w - 1.0,
            "expected outline-slot mid-open width between 1 and {target_w}, got {}",
            slot_mid[2]
        );
        assert!(
            (pane_mid[0] - slot_mid[2]).abs() < 1.0,
            "content-pane x {} must track outline-slot width {} without gaps",
            pane_mid[0],
            slot_mid[2]
        );

        for _ in 0..40 {
            rt.frame(1.0 / 60.0);
        }
        let (slot_open, _) = rt
            .presented("outline-slot")
            .expect("outline-slot settled open");
        let (panel_open, _) = rt
            .presented("outline-panel")
            .expect("outline-panel settled open");
        assert!(
            (slot_open[2] - target_w).abs() < 0.5,
            "expected settled outline-slot width {target_w}, got {}",
            slot_open[2]
        );
        assert!(
            (panel_open[2] - OUTLINE_PANEL_WIDTH).abs() < 0.5,
            "expected settled outline-panel width {OUTLINE_PANEL_WIDTH}, got {}",
            panel_open[2]
        );

        rt.pointer_down(tx, ty);
        rt.pointer_up(tx, ty);
        rt.frame(1.0 / 60.0);
        assert!(
            rt.find("outline-panel").is_none(),
            "outline-panel should exit immediately after close toggle"
        );

        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
        let (slot_close_mid, _) = rt
            .presented("outline-slot")
            .expect("outline-slot presented mid-close");
        assert!(
            slot_close_mid[2] > 1.0 && slot_close_mid[2] < target_w - 1.0,
            "expected outline-slot mid-close width between 1 and {target_w}, got {}",
            slot_close_mid[2]
        );

        for _ in 0..40 {
            rt.frame(1.0 / 60.0);
        }
        let (slot_closed, _) = rt
            .presented("outline-slot")
            .expect("outline-slot settled closed");
        assert!(
            slot_closed[2] < 0.5,
            "expected settled outline-slot width 0, got {}",
            slot_closed[2]
        );
    }

    #[test]
    fn outline_divider_hover_highlights_blue_and_drag_resizes_sidebar() {
        let mut rt = runtime();
        click(&mut rt, "outline-toggle");
        for _ in 0..15 {
            rt.frame(1.0 / 60.0);
        }

        let (hx, hy) = rt
            .find("outline-resize-handle")
            .expect("outline-resize-handle mounted");
        rt.pointer_move(hx, hy);
        for _ in 0..12 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.cursor(), Cursor::ResizeColumn);
        let (_, hovered_opacity) = rt
            .presented("outline-resize-indicator")
            .expect("outline-resize-indicator presented on hover");
        assert!(
            hovered_opacity > 0.9,
            "expected hovered indicator opacity > 0.9, got {hovered_opacity}"
        );

        rt.pointer_move(hx + 120.0, hy);
        for _ in 0..15 {
            rt.frame(1.0 / 60.0);
        }
        let (_, idle_opacity) = rt
            .presented("outline-resize-indicator")
            .expect("outline-resize-indicator presented after unhover");
        assert!(
            idle_opacity < 0.1,
            "expected unhovered indicator opacity < 0.1, got {idle_opacity}"
        );

        let (hx, hy) = rt
            .find("outline-resize-handle")
            .expect("outline-resize-handle mounted");
        rt.pointer_move(hx, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_down(hx, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(hx + 80.0, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(hx + 80.0, hy);
        rt.frame(1.0 / 60.0);

        let (panel_rect, _) = rt
            .presented("outline-panel")
            .expect("outline-panel resized");
        let (pane_rect, _) = rt.presented("content-pane").expect("content-pane shifted");
        assert!(
            (panel_rect[2] - 316.0).abs() < 0.5,
            "expected resized outline width 316.0, got {}",
            panel_rect[2]
        );
        assert!(
            (pane_rect[0] - 317.0).abs() < 0.5,
            "expected content-pane x 317.0, got {}",
            pane_rect[0]
        );

        let (hx, hy) = rt.find("outline-resize-handle").unwrap();
        rt.pointer_move(hx, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_down(hx, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(hx - 300.0, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(hx - 300.0, hy);
        rt.frame(1.0 / 60.0);
        let (min_panel, _) = rt.presented("outline-panel").unwrap();
        assert!(
            (min_panel[2] - OUTLINE_MIN_WIDTH).abs() < 0.5,
            "expected clamped min outline width {OUTLINE_MIN_WIDTH}, got {}",
            min_panel[2]
        );

        let (hx, hy) = rt.find("outline-resize-handle").unwrap();
        rt.pointer_move(hx, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_down(hx, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(hx + 500.0, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(hx + 500.0, hy);
        rt.frame(1.0 / 60.0);
        let (max_panel, _) = rt.presented("outline-panel").unwrap();
        let (max_pane, _) = rt.presented("content-pane").unwrap();
        assert!(
            (max_panel[2] - OUTLINE_MAX_WIDTH).abs() < 0.5,
            "expected clamped max outline width {OUTLINE_MAX_WIDTH}, got {}",
            max_panel[2]
        );
        assert!(
            max_pane[2] >= OUTLINE_MIN_CONTENT_WIDTH - 0.5,
            "expected content-pane width >= {OUTLINE_MIN_CONTENT_WIDTH}, got {}",
            max_pane[2]
        );

        let before_escape_w = max_panel[2];
        let (hx, hy) = rt.find("outline-resize-handle").unwrap();
        rt.pointer_move(hx, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_down(hx, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(hx - 100.0, hy);
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        rt.pointer_up(hx - 100.0, hy);
        rt.frame(1.0 / 60.0);
        let (after_escape, _) = rt.presented("outline-panel").unwrap();
        assert!(
            (after_escape[2] - before_escape_w).abs() < 0.5,
            "expected Escape to cancel drag and restore {before_escape_w}, got {}",
            after_escape[2]
        );

        let (hx, hy) = rt.find("outline-resize-handle").unwrap();
        rt.pointer_move(hx, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_down(hx, hy);
        rt.pointer_up(hx, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_down(hx, hy);
        rt.pointer_up(hx, hy);
        for _ in 0..45 {
            rt.frame(1.0 / 60.0);
        }
        let (reset_panel, _) = rt.presented("outline-panel").unwrap();
        assert!(
            (reset_panel[2] - OUTLINE_PANEL_WIDTH).abs() < 0.5,
            "expected double-click to reset outline width to {OUTLINE_PANEL_WIDTH}, got {}",
            reset_panel[2]
        );
    }

    #[test]
    fn outline_minimap_expands_on_hover_jumps_to_heading_and_hides_when_sidebar_opens() {
        let mut md = String::from("# Top Heading\n\nIntro paragraph.\n\n## Section One\n\n");
        for i in 0..15 {
            md.push_str(&format!(
                "Paragraph one-{i} with enough text for scrolling.\n\n"
            ));
        }
        md.push_str("## Target Section\n\n");
        for i in 0..20 {
            md.push_str(&format!("Trailing paragraph two-{i} below target.\n\n"));
        }
        md.push_str("### Subsection Detail\n\nFinal detail paragraph.\n");

        let path = temp_markdown("outline-minimap", &md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..5 {
            rt.frame(1.0 / 60.0);
        }

        let headings = open_document(&rt.state).cached_headings.clone();
        assert_eq!(headings.len(), 4);

        assert!(rt.find("outline-minimap").is_some());
        assert!(rt.find("outline-minimap-card").is_none());
        for h in &headings {
            assert!(
                rt.find(&format!("minimap-dash-{}", h.key)).is_some(),
                "missing minimap dash for {}",
                h.text
            );
        }
        assert_eq!(
            open_document(&rt.state).active_heading_key(),
            Some(headings[0].key.as_str())
        );

        let (mx, my) = rt.find("outline-minimap").expect("outline-minimap center");
        rt.pointer_move(mx, my);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.find("outline-minimap-card").is_some(),
            "hovering outline-minimap should expand floating card"
        );
        for h in &headings {
            assert!(
                rt.find(&format!("minimap-row-{}", h.key)).is_some(),
                "missing minimap row for {}",
                h.text
            );
        }

        let target_key = headings[2].key.clone();
        click(&mut rt, &format!("minimap-row-{target_key}"));
        assert_eq!(
            open_document(&rt.state).active_heading_key(),
            Some(target_key.as_str())
        );

        rt.pointer_move(900.0, 400.0);
        for _ in 0..15 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.find("outline-minimap-card").is_none(),
            "moving pointer away should collapse minimap card"
        );
        assert!(rt.find("outline-minimap").is_some());

        click(&mut rt, "outline-toggle");
        assert!(rt.find("outline-panel").is_some());
        assert!(
            rt.find("outline-minimap-anchor").is_none(),
            "minimap should hide while sidebar drawer is open"
        );

        click(&mut rt, "outline-toggle");
        assert!(rt.find("outline-minimap-anchor").is_some());
        assert!(rt.find("outline-minimap").is_some());
    }

    #[test]
    fn outline_minimap_memoizes_collapsed_and_expanded_subtrees() {
        let md_a = "# Alpha\n\nIntro paragraph.\n\n## Section One\n\nBody one.\n\n## Section Two\n\nBody two.\n";
        let md_b = "# Beta\n\nBeta intro.\n\n## Beta Section\n\nBeta body.\n";

        settings::register_bundled_fonts();
        let env = Env {
            system_dark: false,
            scale: 2.0,
        };
        let mut state = State::default();
        state.open_document_in_tab(OpenDocument::file(md_a.to_owned(), PathBuf::from("a.md")));
        reset_outline_minimap_rebuild_counts();
        let mut rt = Runtime::new(state, view, DEFAULT_WINDOW_SIZE, env);
        rt.set_font_families(settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT);
        rt.frame(0.0);

        assert!(rt.find("outline-minimap").is_some());
        assert!(rt.find("outline-minimap-card").is_none());
        let heading_count_a = open_document(&rt.state).cached_headings.len();
        assert_eq!(heading_count_a, 3);
        let (dashes, rows) = outline_minimap_rebuild_counts();
        assert_eq!(
            dashes, heading_count_a,
            "initial collapsed render should build each visible dash once"
        );
        assert_eq!(rows, 0, "collapsed mode must not build expanded rows");

        // Steady-state frames + pointer moves + window resize must not rebuild dashes.
        reset_outline_minimap_rebuild_counts();
        for i in 0..10 {
            rt.pointer_move(900.0 + i as f32, 400.0);
            rt.update(|_, _| {});
            rt.frame(1.0 / 60.0);
        }
        rt.set_window_pixels(Some((1280 * 2, 720 * 2)));
        rt.frame(1.0 / 60.0);
        rt.set_window_pixels(Some((1280 * 2, 820 * 2)));
        rt.frame(1.0 / 60.0);
        assert_eq!(
            outline_minimap_rebuild_counts(),
            (0, 0),
            "steady-state frames and window resizes must not rebuild collapsed dashes"
        );

        // Language change does not affect collapsed dashes (no text labels).
        reset_outline_minimap_rebuild_counts();
        rt.update(|s, _| s.appearance.language = Language::En);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            outline_minimap_rebuild_counts(),
            (0, 0),
            "language change should not rebuild collapsed dashes"
        );

        // Active heading change rebuilds only the two affected collapsed dashes.
        let second_key = open_document(&rt.state).cached_headings[1].key.clone();
        reset_outline_minimap_rebuild_counts();
        rt.update(|s, _| {
            if let Some(doc) = s.active_document_mut() {
                doc.active_heading = Some(second_key.clone());
            }
        });
        rt.frame(1.0 / 60.0);
        let (active_dashes, active_rows) = outline_minimap_rebuild_counts();
        assert!(
            active_dashes <= 2 && active_dashes > 0,
            "active heading change should rebuild at most 2 collapsed dashes, got {active_dashes}"
        );
        assert_eq!(active_rows, 0);

        // structure_rev edit rebuilds all visible collapsed dashes once.
        reset_outline_minimap_rebuild_counts();
        rt.update(|s, _| {
            if let Some(doc) = s.active_document_mut() {
                let updated = "# Alpha Renamed\n\nIntro paragraph.\n\n## Section One\n\nBody one.\n\n## Section Two\n\nBody two.\n";
                doc.blocks = BlockStore::from_markdown(updated.to_owned(), &mut doc.next_block_id);
                doc.refresh_block_metadata();
            }
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            outline_minimap_rebuild_counts(),
            (heading_count_a, 0),
            "heading structure_rev change should rebuild visible collapsed dashes once"
        );

        // Theme toggle rebuilds all visible collapsed dashes once.
        reset_outline_minimap_rebuild_counts();
        rt.update(|s, _| s.appearance.theme = Theme::Dark);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            outline_minimap_rebuild_counts(),
            (heading_count_a, 0),
            "theme toggle should rebuild visible collapsed dashes once"
        );

        // Expand minimap and verify expanded rows memoization.
        reset_outline_minimap_rebuild_counts();
        rt.update(|s, _| s.outline_minimap_open = true);
        rt.frame(1.0 / 60.0);
        assert!(rt.find("outline-minimap-card").is_some());
        assert_eq!(
            outline_minimap_rebuild_counts(),
            (0, heading_count_a),
            "initial expanded render should build each visible row once"
        );

        // Steady-state frames and window resizes must not rebuild expanded rows.
        reset_outline_minimap_rebuild_counts();
        let (cx, cy) = rt
            .find("outline-minimap-card")
            .expect("outline-minimap-card center");
        for i in 0..10 {
            rt.pointer_move(cx + (i % 3) as f32, cy);
            rt.update(|_, _| {});
            rt.frame(1.0 / 60.0);
        }
        rt.set_window_pixels(Some((1280 * 2, 700 * 2)));
        rt.frame(1.0 / 60.0);
        rt.set_window_pixels(Some((1280 * 2, 820 * 2)));
        rt.frame(1.0 / 60.0);
        assert_eq!(
            outline_minimap_rebuild_counts(),
            (0, 0),
            "steady-state frames and window resizes must not rebuild expanded rows"
        );

        // Active heading change rebuilds only the two affected expanded rows.
        let third_key = open_document(&rt.state).cached_headings[2].key.clone();
        reset_outline_minimap_rebuild_counts();
        rt.update(|s, _| {
            if let Some(doc) = s.active_document_mut() {
                doc.active_heading = Some(third_key.clone());
            }
        });
        rt.frame(1.0 / 60.0);
        let (exp_active_dashes, exp_active_rows) = outline_minimap_rebuild_counts();
        assert_eq!(exp_active_dashes, 0);
        assert!(
            exp_active_rows <= 2 && exp_active_rows > 0,
            "active heading change should rebuild at most 2 expanded rows, got {exp_active_rows}"
        );

        // structure_rev edit rebuilds all visible expanded rows once.
        reset_outline_minimap_rebuild_counts();
        rt.update(|s, _| {
            if let Some(doc) = s.active_document_mut() {
                let updated = "# Alpha Again\n\nIntro paragraph.\n\n## Section One\n\nBody one.\n\n## Section Two\n\nBody two.\n";
                doc.blocks = BlockStore::from_markdown(updated.to_owned(), &mut doc.next_block_id);
                doc.refresh_block_metadata();
            }
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            outline_minimap_rebuild_counts(),
            (0, heading_count_a),
            "structure_rev edit should rebuild visible expanded rows once"
        );

        // Theme toggle rebuilds all visible expanded rows once.
        reset_outline_minimap_rebuild_counts();
        rt.update(|s, _| s.appearance.theme = Theme::Light);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            outline_minimap_rebuild_counts(),
            (0, heading_count_a),
            "theme toggle should rebuild visible expanded rows once"
        );

        // Language change rebuilds all visible expanded rows once (updates jump_to_heading labels).
        reset_outline_minimap_rebuild_counts();
        rt.update(|s, _| s.appearance.language = Language::Zh);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            outline_minimap_rebuild_counts(),
            (0, heading_count_a),
            "language change should rebuild visible expanded rows once"
        );

        // Tab switch uses a separate per-tab memo key and builds once for the new tab.
        reset_outline_minimap_rebuild_counts();
        rt.update(|s, _| {
            s.open_document_in_tab(OpenDocument::file(md_b.to_owned(), PathBuf::from("b.md")));
        });
        rt.frame(1.0 / 60.0);
        let heading_count_b = open_document(&rt.state).cached_headings.len();
        assert_eq!(heading_count_b, 2);
        assert_eq!(
            outline_minimap_rebuild_counts(),
            (heading_count_b, 0),
            "opening a new tab should build collapsed dashes once for that tab"
        );
        assert!(
            rt.find(&format!(
                "minimap-dash-{}",
                open_document(&rt.state).cached_headings[0].key
            ))
            .is_some()
        );

        reset_outline_minimap_rebuild_counts();
        rt.update(|_, _| {});
        rt.frame(1.0 / 60.0);
        assert_eq!(
            outline_minimap_rebuild_counts(),
            (0, 0),
            "steady-state frame on second tab should not rebuild dashes"
        );

        // Switching tabs in expanded mode builds at most the visible rows for the new tab and stays cached.
        rt.update(|s, _| s.outline_minimap_open = true);
        rt.frame(1.0 / 60.0);
        reset_outline_minimap_rebuild_counts();
        rt.update(|s, _| {
            s.active = 0;
            s.outline_minimap_open = true;
        });
        rt.frame(1.0 / 60.0);
        let (_, tab_switch_rows) = outline_minimap_rebuild_counts();
        assert!(
            tab_switch_rows <= heading_count_a,
            "switching back to tab 0 should rebuild at most {heading_count_a} rows, got {tab_switch_rows}"
        );
        reset_outline_minimap_rebuild_counts();
        rt.update(|_, _| {});
        rt.frame(1.0 / 60.0);
        assert_eq!(
            outline_minimap_rebuild_counts(),
            (0, 0),
            "steady-state frame after tab switch should not rebuild rows"
        );
    }

    #[test]
    fn outline_panel_and_minimap_virtualize_500_headings_and_rebuild_only_changed_active_rows() {
        let mut md = String::with_capacity(64 * 1024);
        for i in 0..500 {
            let hashes = match i % 3 {
                0 => "#",
                1 => "##",
                _ => "###",
            };
            md.push_str(&format!(
                "{hashes} Heading {i:03} Section Overview\n\nBody paragraph for heading {i:03}.\n\n"
            ));
        }

        settings::register_bundled_fonts();
        let env = Env {
            system_dark: false,
            scale: 2.0,
        };
        let mut state = State::default();
        state.open_document_in_tab(OpenDocument::file(md, PathBuf::from("500-headings.md")));
        let mut rt = Runtime::new(state, view, DEFAULT_WINDOW_SIZE, env);
        rt.set_font_families(settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT);
        for _ in 0..5 {
            rt.frame(1.0 / 60.0);
        }

        let heading_keys: Vec<String> = open_document(&rt.state)
            .cached_headings
            .iter()
            .map(|h| h.key.clone())
            .collect();
        assert_eq!(heading_keys.len(), 500);

        // 1. Collapsed minimap dashes are bounded strictly below 500 and active-heading changes rebuild <= 2.
        let mounted_dashes = rt
            .elements()
            .iter()
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("minimap-dash-"))
            })
            .count();
        assert!(
            mounted_dashes > 0 && mounted_dashes < 500,
            "collapsed minimap should mount a bounded subset of 500 dashes, got {mounted_dashes}"
        );

        reset_outline_minimap_rebuild_counts();
        rt.update(|s, _| {
            if let Some(doc) = s.active_document_mut() {
                doc.active_heading = Some(heading_keys[1].clone());
            }
        });
        rt.frame(1.0 / 60.0);
        let (dash_rebuilds, _) = outline_minimap_rebuild_counts();
        assert!(
            dash_rebuilds <= 2 && dash_rebuilds > 0,
            "collapsed minimap active heading change should rebuild at most 2 dashes, got {dash_rebuilds}"
        );

        // 2. Expanded minimap virtualizes rows strictly below 500 and active-heading changes rebuild <= 2.
        rt.update(|s, _| s.outline_minimap_open = true);
        for _ in 0..5 {
            rt.frame(1.0 / 60.0);
        }
        let mounted_minimap_rows = rt
            .elements()
            .iter()
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("minimap-row-"))
            })
            .count();
        assert!(
            mounted_minimap_rows > 0 && mounted_minimap_rows < 500,
            "expanded minimap should virtualize 500 rows, got {mounted_minimap_rows}"
        );

        reset_outline_minimap_rebuild_counts();
        rt.update(|s, _| {
            if let Some(doc) = s.active_document_mut() {
                doc.active_heading = Some(heading_keys[2].clone());
            }
        });
        rt.frame(1.0 / 60.0);
        let (_, minimap_row_rebuilds) = outline_minimap_rebuild_counts();
        assert!(
            minimap_row_rebuilds <= 2 && minimap_row_rebuilds > 0,
            "expanded minimap active heading change should rebuild at most 2 rows, got {minimap_row_rebuilds}"
        );

        // 3. Outline sidebar virtualizes rows strictly below 500 and active-heading changes rebuild <= 2.
        rt.update(|s, _| {
            s.outline_minimap_open = false;
            s.sidebar_open = true;
        });
        for _ in 0..15 {
            rt.frame(1.0 / 60.0);
        }
        let mounted_outline_rows = rt
            .elements()
            .iter()
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("outline-row-"))
            })
            .count();
        assert!(
            mounted_outline_rows > 0 && mounted_outline_rows < 500,
            "outline sidebar should virtualize 500 rows, got {mounted_outline_rows}"
        );

        reset_outline_panel_rebuild_count();
        rt.update(|s, _| {
            if let Some(doc) = s.active_document_mut() {
                doc.active_heading = Some(heading_keys[3].clone());
            }
        });
        rt.frame(1.0 / 60.0);
        let outline_row_rebuilds = outline_panel_rebuild_count();
        assert!(
            outline_row_rebuilds <= 2 && outline_row_rebuilds > 0,
            "outline sidebar active heading change should rebuild at most 2 rows, got {outline_row_rebuilds}"
        );
    }

    #[test]
    fn open_outline_minimap_keyboard_scrolls_and_focuses_offscreen_active_heading() {
        let mut md = String::with_capacity(64 * 1024);
        for i in 0..500 {
            md.push_str(&format!("## Heading {i:03}\n\nParagraph {i:03}.\n\n"));
        }

        let mut rt = runtime();
        rt.update(|s, _| {
            s.appearance.language = Language::En;
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(md, PathBuf::from("minimap-offscreen-focus.md")),
            )];
            s.active = 0;
        });
        for _ in 0..5 {
            rt.frame(1.0 / 60.0);
        }

        let target_heading_key = open_document(&rt.state).cached_headings[250].key.clone();
        let target_row_key = format!("minimap-row-{target_heading_key}");

        rt.update(|s, tx| {
            if let Some(doc) = s.active_document_mut() {
                doc.active_heading = Some(target_heading_key.clone());
            }
            tx.focus("outline-minimap", true);
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(focused_key(&rt).as_deref(), Some("outline-minimap"));

        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        assert!(rt.state.outline_minimap_open);
        assert!(
            rt.find(&target_row_key).is_some(),
            "keyboard activation should scroll and mount offscreen active heading row"
        );
        assert_eq!(
            focused_key(&rt).as_deref(),
            Some(target_row_key.as_str()),
            "keyboard activation should focus the offscreen active minimap row"
        );
    }

    #[test]
    fn active_heading_key_index_tracks_edits_reloads_and_direct_mutations() {
        let mut doc = OpenDocument::file(
            "# Alpha\n\nBody.\n\n## Beta\n\nTail.\n".to_owned(),
            PathBuf::from("index-check.md"),
        );
        let first_key = doc.cached_headings[0].key.clone();
        let second_key = doc.cached_headings[1].key.clone();
        let second_block_id = doc.cached_headings[1].block_id;

        assert_eq!(doc.active_heading_key(), Some(first_key.as_str()));

        // Direct active_heading mutation resolves in O(1) via cached_heading_keys.
        doc.active_heading = Some(second_key.clone());
        assert_eq!(doc.active_heading_key(), Some(second_key.as_str()));

        // Invalid direct mutation falls back to the first heading.
        doc.active_heading = Some("h2-nonexistent-0".to_owned());
        assert_eq!(doc.active_heading_key(), Some(first_key.as_str()));

        // Single-block heading rename updates cached_heading_keys in place.
        doc.active_heading = Some(second_key.clone());
        if let Some(EditorBlock::Rich { edit, .. }) =
            doc.blocks.materialize_by_id_mut(second_block_id)
        {
            edit.text = "Beta Renamed".to_owned();
        }
        doc.refresh_single_block_metadata(second_block_id);
        let renamed_key = doc.cached_headings[1].key.clone();
        assert_ne!(renamed_key, second_key);
        assert!(doc.cached_heading_keys.contains(&renamed_key));
        assert!(!doc.cached_heading_keys.contains(&second_key));
        assert_eq!(
            doc.active_heading_key(),
            Some(first_key.as_str()),
            "stale active_heading after rename should fall back to first heading"
        );
        doc.active_heading = Some(renamed_key.clone());
        assert_eq!(doc.active_heading_key(), Some(renamed_key.as_str()));

        // Reload in Preview mode replaces cached_heading_keys cleanly.
        let prepared = PreparedReload::from_contents(
            "# Gamma\n\nNew content.\n".to_owned(),
            DocumentMode::Preview,
            doc.next_block_id,
            doc.cached_text_scale,
        );
        let _retired = doc.apply_prepared_reload(prepared);
        let gamma_key = doc.cached_headings[0].key.clone();
        assert_eq!(doc.cached_heading_keys.len(), 1);
        assert!(doc.cached_heading_keys.contains(&gamma_key));
        assert_eq!(doc.active_heading_key(), Some(gamma_key.as_str()));

        // Reload in Source mode clears cached_heading_keys.
        let prepared_src = PreparedReload::from_contents(
            "# Source\n".to_owned(),
            DocumentMode::Source,
            doc.next_block_id,
            doc.cached_text_scale,
        );
        let _retired_src = doc.apply_prepared_reload(prepared_src);
        assert!(doc.cached_heading_keys.is_empty());
        assert_eq!(doc.active_heading_key(), None);
    }

    #[test]
    #[ignore = "repeatable performance benchmark; run with --ignored --nocapture"]
    fn outline_500_headings_scroll_spy_crossing_benchmark() {
        let mut md = String::with_capacity(64 * 1024);
        for i in 0..500 {
            let hashes = match i % 3 {
                0 => "#",
                1 => "##",
                _ => "###",
            };
            md.push_str(&format!(
                "{hashes} Heading {i:03} Section Overview\n\nBody paragraph for heading {i:03}.\n\n"
            ));
        }

        settings::register_bundled_fonts();
        let env = Env {
            system_dark: false,
            scale: 2.0,
        };
        let mut state = State::default();
        state.open_document_in_tab(OpenDocument::file(
            md,
            PathBuf::from("bench-500-scroll-spy.md"),
        ));
        let mut rt = Runtime::new(state, view, DEFAULT_WINDOW_SIZE, env);
        rt.set_font_families(settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        let keys: Vec<String> = open_document(&rt.state)
            .cached_headings
            .iter()
            .map(|h| h.key.clone())
            .collect();
        assert_eq!(keys.len(), 500);

        let measure_crossings = |rt: &mut Runtime<State>| -> (f64, f64, usize) {
            let mut samples_us = Vec::with_capacity(60);
            for i in 0..60 {
                let next_key = keys[i % 20].clone();
                let t0 = std::time::Instant::now();
                rt.update(|s, _| {
                    if let Some(doc) = s.active_document_mut() {
                        doc.active_heading = Some(next_key.clone());
                    }
                });
                rt.frame(1.0 / 60.0);
                samples_us.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
            }
            samples_us.sort_by(|a, b| a.total_cmp(b));
            let mean_us = samples_us.iter().sum::<f64>() / samples_us.len() as f64;
            let p95_idx = ((samples_us.len() as f64 * 0.95).ceil() as usize)
                .saturating_sub(1)
                .min(samples_us.len() - 1);
            (mean_us, samples_us[p95_idx], rt.elements().len())
        };

        let (c_mean, c_p95, c_els) = measure_crossings(&mut rt);

        rt.update(|s, _| s.outline_minimap_open = true);
        for _ in 0..5 {
            rt.frame(1.0 / 60.0);
        }
        let (e_mean, e_p95, e_els) = measure_crossings(&mut rt);

        rt.update(|s, _| {
            s.outline_minimap_open = false;
            s.sidebar_open = true;
        });
        for _ in 0..15 {
            rt.frame(1.0 / 60.0);
        }
        let (p_mean, p_p95, p_els) = measure_crossings(&mut rt);

        println!(
            "outline_500_headings_scroll_spy_crossing: collapsed mean={c_mean:.1}us p95={c_p95:.1}us els={c_els} | expanded mean={e_mean:.1}us p95={e_p95:.1}us els={e_els} | panel mean={p_mean:.1}us p95={p_p95:.1}us els={p_els}"
        );
    }

    #[test]
    #[ignore = "repeatable performance benchmark; run with --ignored --nocapture"]
    fn outline_minimap_500_headings_steady_state_benchmark() {
        let mut md = String::with_capacity(64 * 1024);
        for i in 0..500 {
            let hashes = match i % 3 {
                0 => "#",
                1 => "##",
                _ => "###",
            };
            md.push_str(&format!(
                "{hashes} Heading {i:03} Section Overview\n\nBody paragraph for heading {i:03}.\n\n"
            ));
        }

        settings::register_bundled_fonts();
        let env = Env {
            system_dark: false,
            scale: 2.0,
        };
        let mut state = State::default();
        state.open_document_in_tab(OpenDocument::file(
            md,
            PathBuf::from("bench-500-headings.md"),
        ));
        let mut rt = Runtime::new(state, view, DEFAULT_WINDOW_SIZE, env);
        rt.set_font_families(settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(open_document(&rt.state).cached_headings.len(), 500);
        assert!(rt.find("outline-minimap").is_some());
        assert!(rt.find("outline-minimap-card").is_none());

        let measure = |rt: &mut Runtime<State>, x_base: f32, y_base: f32| -> (f64, f64) {
            let mut samples_us = Vec::with_capacity(200);
            for i in 0..200 {
                let offset = (i % 5) as f32;
                let t0 = std::time::Instant::now();
                rt.pointer_move(x_base + offset, y_base + offset);
                rt.update(|_, _| {});
                rt.frame(1.0 / 60.0);
                samples_us.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
            }
            samples_us.sort_by(|a, b| a.total_cmp(b));
            let mean_us = samples_us.iter().sum::<f64>() / samples_us.len() as f64;
            let p95_idx = ((samples_us.len() as f64 * 0.95).ceil() as usize)
                .saturating_sub(1)
                .min(samples_us.len() - 1);
            (mean_us, samples_us[p95_idx])
        };

        // Warmup collapsed steady-state frames
        for i in 0..10 {
            rt.pointer_move(900.0 + (i % 3) as f32, 400.0);
            rt.frame(1.0 / 60.0);
        }
        let (collapsed_mean_us, collapsed_p95_us) = measure(&mut rt, 900.0, 400.0);

        // Expand minimap by hovering it
        let (mx, my) = rt.find("outline-minimap").expect("outline-minimap center");
        rt.pointer_move(mx, my);
        for _ in 0..15 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.find("outline-minimap-card").is_some());

        // Warmup expanded steady-state frames (moving pointer within card)
        let (cx, cy) = rt
            .find("outline-minimap-card")
            .expect("outline-minimap-card center");
        for i in 0..10 {
            rt.pointer_move(cx + (i % 3) as f32, cy);
            rt.frame(1.0 / 60.0);
        }
        let (expanded_mean_us, expanded_p95_us) = measure(&mut rt, cx, cy);

        println!(
            "outline_minimap_500_headings: collapsed mean={collapsed_mean_us:.1}us p95={collapsed_p95_us:.1}us | expanded mean={expanded_mean_us:.1}us p95={expanded_p95_us:.1}us"
        );
    }

    #[test]
    fn dual_mode_single_source_of_truth_and_fingerprint_dirty_tracking() {
        let initial = "# Heading\n\nInitial paragraph.\n";
        let path = temp_markdown("single-source", initial);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);

        {
            let doc = open_document(&rt.state);
            assert_eq!(doc.mode, DocumentMode::Preview);
            assert!(doc.edit.text.is_empty());
            assert!(!doc.blocks.is_empty());
            assert!(!doc.is_dirty());
        }

        click(&mut rt, "mode-toggle");
        {
            let doc = open_document(&rt.state);
            assert_eq!(doc.mode, DocumentMode::Source);
            assert_eq!(doc.edit.text, initial);
            assert!(doc.blocks.is_empty());
            assert!(!doc.is_dirty());
        }

        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.edit.text.push_str("\nExtra line\n");
            doc.update_dirty_flag();
        });
        assert!(open_document(&rt.state).is_dirty());

        click(&mut rt, "mode-toggle");
        {
            let doc = open_document(&rt.state);
            assert_eq!(doc.mode, DocumentMode::Preview);
            assert!(doc.edit.text.is_empty());
            assert!(doc.is_dirty());
            assert!(doc.markdown_text().contains("Extra line"));
        }

        let last_idx = open_document(&rt.state).blocks.len() - 1;
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.delete_editor_block(last_idx);
        });
        assert!(!open_document(&rt.state).is_dirty());

        rt.update(|s, _| {
            let doc = open_document_mut(s);
            if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(1) {
                edit.text.push_str(" Saved.");
            }
            doc.mark_blocks_modified();
        });
        assert!(open_document(&rt.state).is_dirty());

        rt.update(|s, _| write_document_to_path(s, path.clone()));
        assert!(!open_document(&rt.state).is_dirty());
        let saved_disk = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(saved_disk.contains("Initial paragraph. Saved."));
    }

    #[test]
    fn large_document_initial_mount_keeps_materialized_blocks_bounded() {
        let mut md = String::from("# Big Doc\n\n");
        for i in 0..420 {
            md.push_str(&format!("Paragraph item {i} in a very long document.\n\n"));
        }
        let path = temp_markdown("lazy-large-doc", &md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
        }

        let doc = open_document(&rt.state);
        assert!(doc.blocks.len() > 400);
        assert!(
            doc.blocks.materialized_count() < 80,
            "initial viewport should materialize far fewer than 80 blocks, got {}",
            doc.blocks.materialized_count()
        );
    }

    #[test]
    fn mermaid_diagrams_render_edit_live_preview_handle_errors_and_switch_via_slash_and_picker() {
        let md = concat!(
            "# Diagrams\n\n",
            "```mermaid\n",
            "flowchart LR\n",
            "    A[Client] --> B[Server]\n",
            "```\n\n",
            "```mermaid\n",
            "kanban\n",
            "    col[Invalid]\n",
            "```\n",
        );
        let path = temp_markdown("mermaid-suite", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
        }

        let (valid_id, invalid_id) = {
            let doc = open_document(&rt.state);
            (
                doc.blocks.id_at(1).expect("valid mermaid block"),
                doc.blocks.id_at(2).expect("invalid mermaid block"),
            )
        };
        assert!(rt.find(&format!("mermaid-diagram-{valid_id}")).is_some());
        assert!(rt.find(&format!("mermaid-error-{invalid_id}")).is_some());
        assert!(rt.find("edit-code-0").is_some());
        assert!(rt.find("expand-code-0").is_none());

        rt.update(|s, _| s.appearance.theme = Theme::Dark);
        rt.frame(1.0 / 60.0);
        assert!(rt.find(&format!("mermaid-diagram-{valid_id}")).is_some());
        rt.update(|s, _| s.appearance.theme = Theme::Light);
        rt.frame(1.0 / 60.0);

        click(&mut rt, "edit-code-0");
        assert!(rt.find(&format!("code-editor-{valid_id}")).is_some());
        assert!(
            rt.find(&format!("mermaid-live-preview-{valid_id}"))
                .is_some()
        );
        assert!(rt.find(&format!("mermaid-diagram-{valid_id}")).is_some());

        rt.key(KeyEvent {
            key: Key::Text("\n    B --> C[DB]".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find(&format!("mermaid-diagram-{valid_id}")).is_some());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("B --> C[DB]")
        );

        click(&mut rt, "finish-code-edit");
        assert!(rt.find(&format!("code-editor-{valid_id}")).is_none());
        assert!(rt.find(&format!("mermaid-diagram-{valid_id}")).is_some());

        click(&mut rt, &format!("code-lang-{valid_id}"));
        for ch in ["r", "u", "s", "t"] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
        }
        rt.frame(0.0);
        click(&mut rt, "code-lang-opt-rust");
        assert!(rt.find(&format!("mermaid-diagram-{valid_id}")).is_none());

        click(&mut rt, &format!("code-lang-{valid_id}"));
        for ch in ["m", "m", "d"] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
        }
        rt.frame(0.0);
        click(&mut rt, "code-lang-opt-mermaid");
        assert!(rt.find(&format!("mermaid-diagram-{valid_id}")).is_some());

        click_block_add(&mut rt, 0);
        for ch in ["/", "m", "e", "r", "m", "a", "i", "d"] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
        }
        rt.frame(0.0);
        assert!(rt.find("slash-item-mermaid").is_some());
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);

        let inserted_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        assert!(rt.find(&format!("code-editor-{inserted_id}")).is_some());
        assert!(
            rt.find(&format!("mermaid-live-preview-{inserted_id}"))
                .is_some()
        );
        assert!(rt.find(&format!("mermaid-diagram-{inserted_id}")).is_some());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("```mermaid\nflowchart LR")
        );
    }

    #[test]
    fn mermaid_focused_editor_memoizes_live_preview_across_frames_and_caret_moves() {
        let mut diagram = String::from("flowchart LR\n");
        for i in 1..20 {
            diagram.push_str(&format!(
                "    N{i}[Node {i}] --> N{}[Node {}]\n",
                i + 1,
                i + 1
            ));
        }
        let md = format!("# Diagrams\n\n```mermaid\n{diagram}```\n");
        let path = temp_markdown("mermaid-focus-memo", &md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
        }

        let block_id = open_document(&rt.state)
            .blocks
            .id_at(1)
            .expect("mermaid block");
        assert!(rt.find(&format!("mermaid-diagram-{block_id}")).is_some());

        crate::mermaid::reset_mermaid_draw_count();
        click(&mut rt, "edit-code-0");
        assert!(rt.find(&format!("code-editor-{block_id}")).is_some());
        assert!(
            rt.find(&format!("mermaid-live-preview-{block_id}"))
                .is_some()
        );
        assert!(rt.find(&format!("mermaid-diagram-{block_id}")).is_some());
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            1,
            "entering edit mode should render the live preview once"
        );

        let (editor_x, editor_y) = rt
            .find(&format!("code-editor-{block_id}"))
            .expect("code editor center");
        for frame in 0..60 {
            let key = match frame % 4 {
                0 => Key::Left,
                1 => Key::Right,
                2 => Key::Up,
                _ => Key::Down,
            };
            let mods = if frame % 6 == 0 {
                Mods {
                    shift: true,
                    ..Mods::default()
                }
            } else {
                Mods::default()
            };
            rt.key(KeyEvent { key, mods });
            let hover_x = editor_x + (frame % 10) as f32 * 4.0;
            let hover_y = editor_y + (frame % 5) as f32 * 3.0;
            rt.pointer_move(hover_x, hover_y);
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            1,
            "unchanged focused Mermaid block must not re-render during 60 frames of caret moves, selections, and hovers"
        );

        // Equal-length edit is debounced on the immediate frame and invalidates after the debounce window.
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Left,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        });
        rt.key(KeyEvent {
            key: Key::Text("X".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            1,
            "text edit must remain debounced during the debounce window"
        );
        rt.frame(MERMAID_PREVIEW_DEBOUNCE_SECS + 0.05);
        rt.update(|s, tx| {
            assert!(
                poll_app(s, tx.clock(), tx),
                "poll_app should fire once the Mermaid preview debounce deadline expires"
            );
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            2,
            "text edit must invalidate live preview memo after debounce window expires"
        );

        // Width change must invalidate the cached diagram.
        rt.set_viewport((600.0, 800.0), 2.0);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            3,
            "viewport width change must invalidate live preview memo"
        );

        // Theme switch must invalidate the cached diagram.
        rt.update(|s, _| s.appearance.theme = Theme::Dark);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            4,
            "switching to dark theme must invalidate live preview memo"
        );

        rt.update(|s, _| s.appearance.theme = Theme::Light);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            5,
            "switching back to light theme must invalidate live preview memo"
        );
    }

    #[test]
    fn mermaid_readonly_card_memoizes_across_header_flag_toggles() {
        let md = concat!(
            "# Diagrams\n\n",
            "```mermaid\n",
            "flowchart LR\n",
            "    A[Client] --> B[Server]\n",
            "```\n",
        );
        let path = temp_markdown("mermaid-readonly-memo", md);
        let mut rt = runtime();
        crate::mermaid::reset_mermaid_draw_count();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
        }

        let block_id = open_document(&rt.state)
            .blocks
            .id_at(1)
            .expect("mermaid block");
        assert!(rt.find(&format!("mermaid-diagram-{block_id}")).is_some());
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            1,
            "initial read-only render should draw the diagram once"
        );

        // Toggle Copy button flag.
        click(&mut rt, "copy-code-0");
        assert_eq!(open_document(&rt.state).copied_block, Some(block_id));
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            1,
            "toggling copied_here on a read-only Mermaid card must not re-render the diagram"
        );

        // Toggle language picker flag open and closed.
        click(&mut rt, &format!("code-lang-{block_id}"));
        assert!(open_document(&rt.state).code_lang_picker.is_some());
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            1,
            "opening lang_picker_here on a read-only Mermaid card must not re-render the diagram"
        );
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            1,
            "closing lang_picker_here on a read-only Mermaid card must not re-render the diagram"
        );

        // Toggle block menu flag open and closed.
        rt.update(|s, _| {
            if let Some(doc) = s.active_document_mut() {
                doc.block_menu = Some(1);
            }
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            1,
            "toggling menu_open_here on a read-only Mermaid card must not re-render the diagram"
        );
        rt.update(|s, _| {
            if let Some(doc) = s.active_document_mut() {
                doc.block_menu = None;
            }
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            1,
            "closing menu_open_here on a read-only Mermaid card must not re-render the diagram"
        );

        // Theme switch must invalidate the read-only card memo.
        rt.update(|s, _| s.appearance.theme = Theme::Dark);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            2,
            "theme switch must invalidate read-only Mermaid card memo"
        );

        // Editing text must invalidate the read-only card memo.
        rt.update(|s, _| {
            if let Some(doc) = s.active_document_mut() {
                if let Some(edit) = find_code_block_mut(&mut doc.blocks, block_id) {
                    edit.text.push_str("\n    B --> C[DB]");
                }
                doc.bump_block_rev(block_id);
            }
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            3,
            "text edit must invalidate read-only Mermaid card memo"
        );
    }

    #[test]
    fn mermaid_live_preview_debounces_rapid_typing_and_flushes_on_exit() {
        let md = concat!(
            "# Debounce\n\n",
            "```mermaid\n",
            "flowchart LR\n",
            "    A[Start] --> B[End]\n",
            "```\n",
        );
        let path = temp_markdown("mermaid-debounce", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let block_id = open_document(&rt.state)
            .blocks
            .id_at(1)
            .expect("mermaid block");

        crate::mermaid::reset_mermaid_draw_count();
        click(&mut rt, "edit-code-0");
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            1,
            "entering edit mode should render the live preview once"
        );

        // Move caret to end and type 20 characters across consecutive 16ms frames.
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        let burst = "    B --> C[Service]";
        assert_eq!(burst.len(), 20);
        for ch in burst.chars() {
            rt.key(KeyEvent {
                key: Key::Text(ch.to_string()),
                mods: Mods::default(),
            });
            rt.frame(0.016);
            rt.update(|s, tx| {
                poll_app(s, tx.clock(), tx);
            });
        }
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            1,
            "typing 20 characters across consecutive 16ms frames must keep mermaid_draw_count constant"
        );
        assert!(
            open_document(&rt.state)
                .mermaid_preview_debounce
                .contains_key(&block_id),
            "pending debounce entry should exist during typing burst"
        );

        // Advance past the 200ms debounce window and poll.
        rt.frame(MERMAID_PREVIEW_DEBOUNCE_SECS + 0.02);
        rt.update(|s, tx| {
            assert!(poll_app(s, tx.clock(), tx));
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            2,
            "live preview must redraw exactly once after the 200ms debounce window expires"
        );

        // Theme switch during debounce must bypass edit debounce on the next frame.
        rt.key(KeyEvent {
            key: Key::Text(" ".into()),
            mods: Mods::default(),
        });
        rt.frame(0.016);
        assert_eq!(crate::mermaid::mermaid_draw_count(), 2);
        rt.update(|s, _| s.appearance.theme = Theme::Dark);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            3,
            "theme switch must bypass edit debounce and update on the next frame"
        );
        rt.update(|s, _| s.appearance.theme = Theme::Light);
        rt.frame(1.0 / 60.0);
        assert_eq!(crate::mermaid::mermaid_draw_count(), 4);

        // Language switch during debounce must also bypass edit debounce on the next frame.
        rt.key(KeyEvent {
            key: Key::Text(" ".into()),
            mods: Mods::default(),
        });
        rt.frame(0.016);
        assert_eq!(crate::mermaid::mermaid_draw_count(), 4);
        rt.update(|s, _| s.appearance.language = Language::En);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            5,
            "UI language switch must bypass edit debounce and update on the next frame"
        );

        // Pressing Escape before 200ms immediately flushes and updates the read-only Mermaid card.
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        for ch in "    C --> D[Esc]".chars() {
            rt.key(KeyEvent {
                key: Key::Text(ch.to_string()),
                mods: Mods::default(),
            });
            rt.frame(0.016);
        }
        let draws_before_esc = crate::mermaid::mermaid_draw_count();
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(
            open_document(&rt.state).active_code_block.is_none(),
            "Escape should exit code editor"
        );
        assert!(
            open_document(&rt.state).mermaid_preview_debounce.is_empty(),
            "Escape must flush pending Mermaid preview debounce immediately"
        );
        assert!(
            crate::mermaid::mermaid_draw_count() > draws_before_esc,
            "exiting via Escape must immediately render the updated read-only Mermaid card"
        );
        assert!(rt.find(&format!("mermaid-diagram-{block_id}")).is_some());

        // Pressing Done before 200ms also immediately flushes and updates the read-only Mermaid card.
        click(&mut rt, "edit-code-0");
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        for ch in "    D --> E[Done]".chars() {
            rt.key(KeyEvent {
                key: Key::Text(ch.to_string()),
                mods: Mods::default(),
            });
            rt.frame(0.016);
        }
        let draws_before_done = crate::mermaid::mermaid_draw_count();
        click(&mut rt, "finish-code-edit");
        assert!(
            open_document(&rt.state).active_code_block.is_none(),
            "Done button should exit code editor"
        );
        assert!(
            open_document(&rt.state).mermaid_preview_debounce.is_empty(),
            "Done button must flush pending Mermaid preview debounce immediately"
        );
        assert!(
            crate::mermaid::mermaid_draw_count() > draws_before_done,
            "exiting via Done must immediately render the updated read-only Mermaid card"
        );
        assert!(rt.find(&format!("mermaid-diagram-{block_id}")).is_some());
    }

    #[test]
    fn mermaid_narrow_resize_quantizes_width_into_32px_buckets() {
        // Verify quantize_mermaid_width floors downward and clamps to [240.0, 758.0].
        assert_eq!(crate::mermaid::quantize_mermaid_width(180.0), 240.0);
        assert_eq!(crate::mermaid::quantize_mermaid_width(240.0), 240.0);
        assert_eq!(crate::mermaid::quantize_mermaid_width(271.0), 240.0);
        assert_eq!(crate::mermaid::quantize_mermaid_width(272.0), 272.0);
        assert_eq!(crate::mermaid::quantize_mermaid_width(758.0), 758.0);
        assert_eq!(crate::mermaid::quantize_mermaid_width(900.0), 758.0);
        for w in 240..=758 {
            let wf = w as f32;
            let q = crate::mermaid::quantize_mermaid_width(wf);
            assert!(
                (240.0..=wf).contains(&q),
                "quantized width {q} must be in [240.0, {wf}] so diagrams never clip"
            );
        }

        let mut md = String::from("# Five Diagrams\n\n");
        for i in 0..5 {
            md.push_str(&format!(
                "```mermaid\nflowchart LR\n    A{i}[Node {i}] --> B{i}[Target {i}]\n```\n\n"
            ));
        }

        let mut rt = runtime();
        rt.set_viewport((640.0, 2600.0), 2.0);
        rt.frame(1.0 / 60.0);
        crate::mermaid::reset_mermaid_draw_count();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(md.clone(), PathBuf::from("five-mermaid.md")),
            )];
            s.active = 0;
        });
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            5,
            "all 5 Mermaid blocks should be visible and drawn once at 640px"
        );

        // Resize viewport in 1px steps from 640px down to 580px.
        crate::mermaid::reset_mermaid_draw_count();
        for w in (580..640).rev() {
            rt.set_viewport((w as f32, 2600.0), 2.0);
            rt.frame(1.0 / 60.0);
        }
        let resize_draws = crate::mermaid::mermaid_draw_count();
        assert!(
            resize_draws <= 2 * 5,
            "resizing 640px -> 580px in 1px steps with 5 visible Mermaid blocks must trigger at most 2 layout passes per block (<= 10), got {resize_draws}"
        );
    }

    #[test]
    fn mermaid_find_in_page_skips_valid_diagram_redraws_and_highlights_invalid_fallback() {
        let md = concat!(
            "# Search Diagrams\n\n",
            "Client overview paragraph.\n\n",
            "```mermaid\n",
            "flowchart LR\n",
            "    A[Client] --> B[Server]\n",
            "```\n\n",
            "```mermaid\n",
            "flowchart LR\n",
            "    C[Client] --> D[Database]\n",
            "```\n\n",
            "```mermaid\n",
            "not valid mermaid Client syntax --> ???\n",
            "```\n",
        );
        let mut rt = runtime();
        rt.set_viewport((960.0, 2000.0), 2.0);
        crate::mermaid::reset_mermaid_draw_count();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(md.to_owned(), PathBuf::from("find-mermaid.md")),
            )];
            s.active = 0;
        });
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let (valid_1, valid_2, invalid_id) = {
            let doc = open_document(&rt.state);
            (
                doc.blocks.id_at(2).unwrap(),
                doc.blocks.id_at(3).unwrap(),
                doc.blocks.id_at(4).unwrap(),
            )
        };
        assert!(rt.find(&format!("mermaid-diagram-{valid_1}")).is_some());
        assert!(rt.find(&format!("mermaid-diagram-{valid_2}")).is_some());
        assert!(rt.find(&format!("mermaid-error-{invalid_id}")).is_some());
        assert_eq!(crate::mermaid::mermaid_draw_count(), 3);

        // Open Find-in-page, query "Client", and step across every match.
        crate::mermaid::reset_mermaid_draw_count();
        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            doc.open_find_replace(false, tx);
            doc.find_replace.query = rune::TextEdit::new("Client");
            doc.refresh_find_matches();
        });
        rt.frame(1.0 / 60.0);

        let match_count = open_document(&rt.state).find_replace.matches.len();
        assert!(
            match_count >= 4,
            "expected at least 4 matches for 'Client' across prose, valid, and invalid Mermaid blocks, got {match_count}"
        );
        assert!(
            !open_document(&rt.state)
                .find_replace
                .rich_or_code_ranges_for(invalid_id)
                .is_empty(),
            "invalid Mermaid block must receive Find highlight ranges"
        );

        for _ in 0..(match_count + 2) {
            rt.update(|s, tx| {
                open_document_mut(s).find_next(tx);
            });
            rt.frame(1.0 / 60.0);
        }

        // Change query to "Server" and step again.
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.find_replace.query = rune::TextEdit::new("Server");
            doc.refresh_find_matches();
        });
        rt.frame(1.0 / 60.0);
        rt.update(|s, tx| {
            open_document_mut(s).find_next(tx);
        });
        rt.frame(1.0 / 60.0);

        assert_eq!(
            crate::mermaid::mermaid_draw_count(),
            0,
            "Find-in-page query updates and next_match steps must trigger 0 mermaid_draw_count increments"
        );
        assert!(rt.find(&format!("mermaid-diagram-{valid_1}")).is_some());
        assert!(rt.find(&format!("mermaid-diagram-{valid_2}")).is_some());
        assert!(rt.find(&format!("mermaid-error-{invalid_id}")).is_some());
    }

    #[test]
    fn mermaid_debounce_quantize_and_find_memo_benchmark() {
        use std::time::Instant;

        // 1. 30-keystroke typing burst benchmark.
        let edit_md = concat!(
            "# Bench Edit\n\n",
            "```mermaid\n",
            "flowchart TD\n",
            "    A[Gateway] --> B[Auth]\n",
            "    B --> C[Router]\n",
            "    C --> D[Worker1]\n",
            "    C --> E[Worker2]\n",
            "    D --> F[Cache]\n",
            "    E --> F\n",
            "    F --> G[PrimaryDB]\n",
            "```\n",
        );
        let mut rt_edit = runtime();
        rt_edit.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(edit_md.to_owned(), PathBuf::from("bench-edit.md")),
            )];
            s.active = 0;
        });
        for _ in 0..3 {
            rt_edit.frame(1.0 / 60.0);
        }
        click(&mut rt_edit, "edit-code-0");
        rt_edit.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        rt_edit.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });

        // Baseline: simulate pre-optimization behavior (same 30 frames + synchronous redraw on every keystroke).
        let mut large_diagram = String::from("flowchart TD\n");
        for i in 0..24 {
            large_diagram.push_str(&format!(
                "    N{i}[ServiceNode{i}] --> N{}[ServiceNode{}]\n",
                i + 1,
                i + 1
            ));
        }
        let bench_kit = rune_kit::Kit::neutral(false);
        let t_extra_edit = Instant::now();
        for _ in 0..29 {
            let _ = crate::mermaid::render_mermaid_drawing(
                900,
                &large_diagram,
                758.0,
                Language::En,
                &bench_kit,
            );
        }
        let extra_edit_elapsed = t_extra_edit.elapsed();

        crate::mermaid::reset_mermaid_draw_count();
        let t_opt_edit = Instant::now();
        let keys = "    G --> H[AnalyticsReplica1]";
        assert_eq!(keys.len(), 30);
        for ch in keys.chars() {
            rt_edit.key(KeyEvent {
                key: Key::Text(ch.to_string()),
                mods: Mods::default(),
            });
            rt_edit.frame(0.016);
            rt_edit.update(|s, tx| {
                poll_app(s, tx.clock(), tx);
            });
        }
        rt_edit.frame(MERMAID_PREVIEW_DEBOUNCE_SECS + 0.02);
        rt_edit.update(|s, tx| {
            poll_app(s, tx.clock(), tx);
        });
        rt_edit.frame(1.0 / 60.0);
        let opt_edit_elapsed = t_opt_edit.elapsed();
        let opt_edit_draws = crate::mermaid::mermaid_draw_count();
        let base_edit_elapsed = opt_edit_elapsed + extra_edit_elapsed;
        assert_eq!(
            opt_edit_draws, 1,
            "30-keystroke burst must trigger at most 1 synchronous draw after debounce"
        );

        // 2. 60-frame narrow resize sweep over 6 visible Mermaid blocks.
        let mut resize_md = String::from("# Bench Resize\n\n");
        for i in 0..6 {
            resize_md.push_str(&format!(
                "```mermaid\nflowchart LR\n    A{i}[Client {i}] --> B{i}[Service {i}] --> C{i}[Store {i}]\n```\n\n"
            ));
        }
        let mut rt_resize = runtime();
        rt_resize.set_viewport((640.0, 3200.0), 2.0);
        rt_resize.frame(1.0 / 60.0);
        rt_resize.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(resize_md.clone(), PathBuf::from("bench-resize.md")),
            )];
            s.active = 0;
        });
        for _ in 0..3 {
            rt_resize.frame(1.0 / 60.0);
        }

        crate::mermaid::reset_mermaid_draw_count();
        let t_opt_resize = Instant::now();
        for w in (580..640).rev() {
            rt_resize.set_viewport((w as f32, 3200.0), 2.0);
            rt_resize.frame(1.0 / 60.0);
        }
        let opt_resize_elapsed = t_opt_resize.elapsed();
        let opt_resize_draws = crate::mermaid::mermaid_draw_count();
        assert!(
            opt_resize_draws <= 12,
            "60-frame narrow resize over 6 Mermaid blocks must trigger <= 12 draws, got {opt_resize_draws}"
        );

        let avoided_resize_draws = 360usize.saturating_sub(opt_resize_draws);
        let t_extra_resize = Instant::now();
        for step in 0..avoided_resize_draws {
            let w = (514 - (step % 60)) as f32;
            let _ = crate::mermaid::render_mermaid_drawing(
                910 + (step % 6) as u64,
                &large_diagram,
                w,
                Language::En,
                &bench_kit,
            );
        }
        let extra_resize_elapsed = t_extra_resize.elapsed();
        let base_resize_elapsed = opt_resize_elapsed + extra_resize_elapsed;

        // 3. 20 Find-in-page match steps across valid Mermaid blocks.
        rt_resize.set_viewport((960.0, 3200.0), 2.0);
        rt_resize.frame(1.0 / 60.0);
        crate::mermaid::reset_mermaid_draw_count();
        let t_opt_find = Instant::now();
        rt_resize.update(|s, tx| {
            let doc = open_document_mut(s);
            doc.open_find_replace(false, tx);
            doc.find_replace.query = rune::TextEdit::new("Client");
            doc.refresh_find_matches();
        });
        rt_resize.frame(1.0 / 60.0);
        for _ in 0..20 {
            rt_resize.update(|s, tx| {
                open_document_mut(s).find_next(tx);
            });
            rt_resize.frame(1.0 / 60.0);
        }
        let opt_find_elapsed = t_opt_find.elapsed();
        let opt_find_draws = crate::mermaid::mermaid_draw_count();
        assert_eq!(
            opt_find_draws, 0,
            "20 Find-in-page steps must trigger 0 Mermaid diagram draws"
        );

        let t_extra_find = Instant::now();
        for _ in 0..20 {
            let _ = crate::mermaid::render_mermaid_drawing(
                920,
                &large_diagram,
                758.0,
                Language::En,
                &bench_kit,
            );
        }
        let extra_find_elapsed = t_extra_find.elapsed();
        let base_find_elapsed = opt_find_elapsed + extra_find_elapsed;

        eprintln!(
            "BENCH mermaid_edit_30_keys: before={base_edit_elapsed:?} (30 draws) vs after={opt_edit_elapsed:?} ({opt_edit_draws} draw, saved {extra_edit_elapsed:?})"
        );
        eprintln!(
            "BENCH mermaid_resize_60x6: before={base_resize_elapsed:?} (360 draws) vs after={opt_resize_elapsed:?} ({opt_resize_draws} draws, saved {extra_resize_elapsed:?})"
        );
        eprintln!(
            "BENCH mermaid_find_20_steps: before={base_find_elapsed:?} (20 draws) vs after={opt_find_elapsed:?} ({opt_find_draws} draws, saved {extra_find_elapsed:?})"
        );
        assert!(
            opt_edit_elapsed < base_edit_elapsed
                && opt_resize_elapsed < base_resize_elapsed
                && opt_find_elapsed < base_find_elapsed,
            "optimized paths must save measurable UI-thread time across edit, resize, and Find"
        );
    }

    #[test]
    fn updater_indicator_and_dialogs_transition_across_all_phases() {
        let mut rt = runtime();
        assert!(rt.find("update-indicator").is_none());

        let release = scene_release_info();
        rt.update(|s, tx| {
            tx.animated();
            s.updater.set_available(release.clone());
        });
        rt.frame(1.0 / 60.0);

        assert!(rt.find("update-indicator").is_some());
        assert!(rt.find("update-glyph-available").is_some());

        click(&mut rt, "update-indicator");
        assert!(rt.find("update-dialog").is_some());
        assert!(rt.find("update-confirm-start").is_some());

        click(&mut rt, "update-confirm-start");
        assert!(rt.find("update-dialog").is_none());
        assert!(matches!(
            rt.state.updater.phase,
            updater::UpdatePhase::Downloading { .. }
        ));
        assert!(rt.find("update-glyph-progress").is_some());

        rt.update(|s, tx| {
            tx.animated();
            s.updater.set_downloading_for_test(release.clone(), 0.44);
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("update-glyph-progress").is_some());

        click(&mut rt, "update-indicator");
        assert!(rt.find("update-dialog").is_some());
        assert!(rt.find("update-dialog-progress-bar").is_some());
        click(&mut rt, "update-download-hide");
        assert!(rt.find("update-dialog").is_none());

        rt.update(|s, tx| {
            tx.animated();
            s.updater.set_ready_for_test(release.clone());
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("update-glyph-ready").is_some());
        assert!(rt.find("update-indicator").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.key.as_deref() == Some("update-indicator"))
        );

        // Edit active doc so content fingerprint diverges and restart prompt shows unsaved warning.
        rt.update(|s, _| {
            if let Some(doc) = s.active_document_mut() {
                if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(1) {
                    edit.insert(" dirty");
                }
                doc.mark_blocks_modified();
            }
        });
        rt.frame(0.0);

        click(&mut rt, "update-indicator");
        assert!(rt.find("update-dialog").is_some());
        assert!(rt.find("update-confirm-restart").is_some());
        assert!(rt.find("update-unsaved-warning").is_some());

        click(&mut rt, "update-restart-later");
        assert!(rt.find("update-dialog").is_none());
        assert!(rt.find("update-glyph-ready").is_some());
    }

    #[test]
    fn updater_confirm_restart_ui_shows_restarting_state_blocks_duplicates_and_quits_on_success() {
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let mut rt = runtime();
        let release = scene_release_info();
        let (started_tx, started_rx) = mpsc::channel();
        let (gate_tx, gate_rx) = mpsc::channel::<Result<(), String>>();
        let gate_rx = Arc::new(Mutex::new(gate_rx));
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = Arc::clone(&calls);
        let gate_rx_clone = Arc::clone(&gate_rx);

        rt.update(|s, tx| {
            tx.animated();
            s.updater.set_ready_for_test(release.clone());
            s.updater
                .set_current_exe_for_test(PathBuf::from("/tmp/fake-mdx"));
            s.updater.set_restart_runner_for_test(move |_, _, _, _| {
                calls_clone.fetch_add(1, Ordering::SeqCst);
                let _ = started_tx.send(());
                gate_rx_clone
                    .lock()
                    .unwrap()
                    .recv()
                    .unwrap_or_else(|_| Err("gate closed".to_owned()))
            });
        });
        rt.frame(1.0 / 60.0);

        click(&mut rt, "update-indicator");
        assert!(rt.find("update-confirm-restart").is_some());

        click(&mut rt, "update-confirm-restart");
        assert!(matches!(
            rt.state.updater.phase,
            updater::UpdatePhase::Restarting { .. }
        ));
        assert!(!rt.quitted());
        assert!(rt.take_shell_request().is_none());
        assert!(rt.find("update-glyph-restarting").is_some());
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("restart worker should start");

        // Clicking confirm or later while restarting must not trigger a second apply or close dialog.
        click(&mut rt, "update-confirm-restart");
        click(&mut rt, "update-restart-later");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            rt.state.updater.dialog,
            Some(updater::UpdateDialogKind::ConfirmRestart)
        );

        gate_tx.send(Ok(())).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut quit_requested = false;
        while Instant::now() < deadline && !quit_requested {
            rt.update(|s, tx| {
                updater::poll_updater(s, 1.0, tx);
            });
            if rt.take_shell_request().is_some() {
                quit_requested = true;
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        assert!(quit_requested, "successful restart must request clean exit");
        assert_eq!(rt.state.updater.dialog, None);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn updater_confirm_restart_ui_surfaces_error_without_quitting_on_failure() {
        use std::time::{Duration, Instant};

        let mut rt = runtime();
        let release = scene_release_info();
        rt.update(|s, tx| {
            tx.animated();
            s.updater.set_ready_for_test(release.clone());
            s.updater
                .set_current_exe_for_test(PathBuf::from("/tmp/fake-mdx"));
            s.updater
                .set_restart_runner_for_test(|_, _, _, _| Err("permission denied".to_owned()));
        });
        rt.frame(1.0 / 60.0);

        click(&mut rt, "update-indicator");
        click(&mut rt, "update-confirm-restart");
        assert!(matches!(
            rt.state.updater.phase,
            updater::UpdatePhase::Restarting { .. }
        ));

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline
            && !matches!(rt.state.updater.phase, updater::UpdatePhase::Failed { .. })
        {
            rt.update(|s, tx| {
                updater::poll_updater(s, 1.0, tx);
            });
            std::thread::sleep(Duration::from_millis(5));
        }
        rt.frame(1.0 / 60.0);

        assert!(
            rt.take_shell_request().is_none(),
            "failed restart must not quit the app"
        );
        assert_eq!(
            rt.state.updater.dialog,
            Some(updater::UpdateDialogKind::Error)
        );
        assert!(rt.find("update-error-retry").is_some());
    }

    #[test]
    fn updater_confirm_restart_detects_background_window_dirty_tabs_and_preserves_single_window_close()
     {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let mut rt = runtime();
        let release = scene_release_info();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = Arc::clone(&calls);

        rt.update(|s, tx| {
            tx.animated();
            s.appearance.language = Language::En;
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(
                    "clean active\n".to_owned(),
                    PathBuf::from("active-clean.md"),
                ),
            )];
            s.active = 0;

            let mut bg_dirty =
                OpenDocument::file("initial\n".to_owned(), PathBuf::from("bg-dirty.md"));
            bg_dirty.switch_to_source();
            bg_dirty.edit.text = "modified in background\n".to_owned();
            bg_dirty.edit_rev += 1;
            bg_dirty.cached_dirty = true;

            attach_open_other_window(
                s,
                "win-2",
                vec![
                    Tab::document(
                        10,
                        large_dirty_reconcile_doc(
                            Some(PathBuf::from("bg-reverted.md")),
                            true,
                            false,
                        ),
                    ),
                    Tab::document(11, bg_dirty),
                ],
            );

            // Closed background window with dirty tab must be ignored.
            let mut closed_dirty =
                OpenDocument::file("closed\n".to_owned(), PathBuf::from("closed-dirty.md"));
            closed_dirty.switch_to_source();
            closed_dirty.edit.text = "closed edit\n".to_owned();
            closed_dirty.edit_rev += 1;
            closed_dirty.cached_dirty = true;
            s.other_windows.insert(
                "win-closed".to_owned(),
                windows::WindowSlot::with_tabs(vec![Tab::document(20, closed_dirty)], 0),
            );
            s.window_meta.insert(
                "win-closed".to_owned(),
                windows::WindowMeta {
                    open: false,
                    ..Default::default()
                },
            );

            s.updater.set_ready_for_test(release.clone());
            s.updater
                .set_current_exe_for_test(PathBuf::from("/tmp/fake-mdx"));
            s.updater.set_restart_runner_for_test(move |_, _, _, _| {
                calls_clone.fetch_add(1, Ordering::SeqCst);
                Ok(())
            });
        });
        rt.frame(1.0 / 60.0);

        // Single-window close on the clean active window must still close without prompting.
        let mut close_tx = Tx::default();
        assert_eq!(
            handle_close_request(&mut rt.state, &mut close_tx),
            CloseResponse::Close
        );
        assert!(!rt.state.has_unsaved_documents());
        assert!(rt.state.has_unsaved_documents_any_window());

        // Opening ConfirmRestart reconciles background dirty flags and displays the unsaved warning.
        click(&mut rt, "update-indicator");
        assert_eq!(
            rt.state.updater.dialog,
            Some(updater::UpdateDialogKind::ConfirmRestart)
        );
        assert!(
            !rt.state.other_windows["win-2"].tabs[0]
                .as_document()
                .unwrap()
                .needs_dirty_reconcile()
        );
        assert!(
            !rt.state.other_windows["win-2"].tabs[0]
                .as_document()
                .unwrap()
                .is_dirty()
        );
        assert!(
            rt.find("update-unsaved-warning").is_some(),
            "ConfirmRestart must show unsaved warning when a background window has dirty tabs"
        );

        // Clicking Restart Now opens unsaved_confirm_dialog instead of restarting immediately.
        click(&mut rt, "update-confirm-restart");
        assert_eq!(rt.state.updater.dialog, None);
        assert_eq!(
            rt.state.unsaved_confirm,
            Some(UnsavedConfirmAction::RestartForUpdate)
        );
        assert!(matches!(
            rt.state.updater.phase,
            updater::UpdatePhase::ReadyToRestart { .. }
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(rt.find("unsaved-confirm-cancel").is_some());
        assert!(rt.find("unsaved-confirm-discard").is_some());
        assert!(rt.find("unsaved-confirm-save").is_some());
        assert_eq!(
            rt.state
                .dirty_tabs_for(UnsavedConfirmAction::RestartForUpdate),
            vec![11]
        );
    }

    #[test]
    fn updater_restart_save_all_across_windows_and_untitled_then_restarts() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().expect("tempdir");
        let active_path = dir.path().join("active.md");
        let bg_path = dir.path().join("bg.md");
        let untitled_path = dir.path().join("untitled-saved.md");
        std::fs::write(&active_path, "old active\n").expect("seed active");
        std::fs::write(&bg_path, "old bg\n").expect("seed bg");

        let mut rt = runtime();
        let release = scene_release_info();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = Arc::clone(&calls);

        rt.update(|s, tx| {
            tx.animated();
            let mut active_doc = OpenDocument::file("old active\n".to_owned(), active_path.clone());
            active_doc.switch_to_source();
            active_doc.edit.text = "new active\n".to_owned();
            active_doc.edit_rev += 1;
            active_doc.cached_dirty = true;
            s.tabs = vec![Tab::document(1, active_doc)];
            s.active = 0;

            let mut bg_doc = OpenDocument::file("old bg\n".to_owned(), bg_path.clone());
            bg_doc.switch_to_source();
            bg_doc.edit.text = "new bg\n".to_owned();
            bg_doc.edit_rev += 1;
            bg_doc.cached_dirty = true;

            let mut bg_untitled = OpenDocument::blank();
            bg_untitled.switch_to_source();
            bg_untitled.edit.text = "new untitled\n".to_owned();
            bg_untitled.edit_rev += 1;
            bg_untitled.cached_dirty = true;

            attach_open_other_window(
                s,
                "win-2",
                vec![Tab::document(10, bg_doc), Tab::document(11, bg_untitled)],
            );

            s.updater.set_ready_for_test(release.clone());
            s.updater
                .set_current_exe_for_test(PathBuf::from("/tmp/fake-mdx"));
            s.updater.set_restart_runner_for_test(move |_, _, _, _| {
                calls_clone.fetch_add(1, Ordering::SeqCst);
                Ok(())
            });
        });
        rt.frame(1.0 / 60.0);

        click(&mut rt, "update-indicator");
        click(&mut rt, "update-confirm-restart");
        assert_eq!(
            rt.state.unsaved_confirm,
            Some(UnsavedConfirmAction::RestartForUpdate)
        );

        // Selecting Save enqueues file-backed saves across active + background windows first.
        click(&mut rt, "unsaved-confirm-save");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(matches!(
            rt.state.updater.phase,
            updater::UpdatePhase::ReadyToRestart { .. }
        ));
        let pending = rt
            .state
            .pending_after_save
            .as_ref()
            .expect("pending_after_save should track file-backed saves");
        assert_eq!(pending.action, UnsavedConfirmAction::RestartForUpdate);
        assert_eq!(pending.waiting_saves.len(), 2);
        assert!(!pending.awaiting_save_as);

        // Complete file-backed saves -> advances to Save As for untitled tab in win-2.
        rt.update(|s, tx| {
            s.doc_save_worker.flush();
            assert!(s.apply_completed_document_saves(tx));
        });
        assert_eq!(
            std::fs::read_to_string(&active_path).unwrap(),
            "new active\n"
        );
        assert_eq!(std::fs::read_to_string(&bg_path).unwrap(), "new bg\n");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(matches!(
            rt.state.updater.phase,
            updater::UpdatePhase::ReadyToRestart { .. }
        ));
        let pending = rt
            .state
            .pending_after_save
            .as_ref()
            .expect("pending_after_save should await Save As for untitled tab");
        assert!(pending.waiting_saves.is_empty());
        assert!(pending.awaiting_save_as);
        assert_eq!(rt.state.other_windows["win-2"].active, 1);

        // Resolve Save As -> completes untitled save -> invokes confirm_restart.
        rt.update(|s, tx| {
            save_dialog_result_for_tab(s, 11, Ok(Some(untitled_path.clone())), tx);
            s.doc_save_worker.flush();
            assert!(s.apply_completed_document_saves(tx));
        });
        assert_eq!(
            std::fs::read_to_string(&untitled_path).unwrap(),
            "new untitled\n"
        );
        assert!(rt.state.pending_after_save.is_none());
        assert!(matches!(
            rt.state.updater.phase,
            updater::UpdatePhase::Restarting { .. }
        ));

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut quit_requested = false;
        while Instant::now() < deadline && !quit_requested {
            rt.update(|s, tx| {
                updater::poll_updater(s, 1.0, tx);
            });
            if rt.take_shell_request().is_some() {
                quit_requested = true;
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        assert!(quit_requested, "restart must quit after all saves succeed");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn updater_restart_discard_invokes_confirm_restart_immediately_without_saving() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().expect("tempdir");
        let bg_path = dir.path().join("discard-bg.md");
        std::fs::write(&bg_path, "original\n").expect("seed file");

        let mut rt = runtime();
        let release = scene_release_info();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = Arc::clone(&calls);

        rt.update(|s, tx| {
            tx.animated();
            let mut bg_doc = OpenDocument::file("original\n".to_owned(), bg_path.clone());
            bg_doc.switch_to_source();
            bg_doc.edit.text = "unsaved edits\n".to_owned();
            bg_doc.edit_rev += 1;
            bg_doc.cached_dirty = true;
            attach_open_other_window(s, "win-2", vec![Tab::document(10, bg_doc)]);

            s.updater.set_ready_for_test(release.clone());
            s.updater
                .set_current_exe_for_test(PathBuf::from("/tmp/fake-mdx"));
            s.updater.set_restart_runner_for_test(move |_, _, _, _| {
                calls_clone.fetch_add(1, Ordering::SeqCst);
                Ok(())
            });
        });
        rt.frame(1.0 / 60.0);

        click(&mut rt, "update-indicator");
        click(&mut rt, "update-confirm-restart");
        click(&mut rt, "unsaved-confirm-discard");

        assert!(matches!(
            rt.state.updater.phase,
            updater::UpdatePhase::Restarting { .. }
        ));
        assert_eq!(std::fs::read_to_string(&bg_path).unwrap(), "original\n");

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut quit_requested = false;
        while Instant::now() < deadline && !quit_requested {
            rt.update(|s, tx| {
                updater::poll_updater(s, 1.0, tx);
            });
            if rt.take_shell_request().is_some() {
                quit_requested = true;
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        assert!(quit_requested, "discard must trigger restart and quit");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn updater_restart_cancel_save_as_cancel_and_save_error_preserve_ready_state() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempfile::tempdir().expect("tempdir");
        let blocker_file = dir.path().join("blocker");
        std::fs::write(&blocker_file, "x").expect("seed blocker");
        let bad_path = blocker_file.join("cannot-write.md");

        let mut rt = runtime();
        let release = scene_release_info();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = Arc::clone(&calls);

        rt.update(|s, tx| {
            tx.animated();
            let mut untitled = OpenDocument::blank();
            untitled.switch_to_source();
            untitled.edit.text = "keep me\n".to_owned();
            untitled.edit_rev += 1;
            untitled.cached_dirty = true;
            s.tabs = vec![Tab::document(1, untitled)];
            s.active = 0;

            s.updater.set_ready_for_test(release.clone());
            s.updater
                .set_current_exe_for_test(PathBuf::from("/tmp/fake-mdx"));
            s.updater.set_restart_runner_for_test(move |_, _, _, _| {
                calls_clone.fetch_add(1, Ordering::SeqCst);
                Ok(())
            });
        });
        rt.frame(1.0 / 60.0);

        // 1. Cancel in unsaved_confirm_dialog restores focus and keeps ReadyToRestart.
        click(&mut rt, "update-indicator");
        click(&mut rt, "update-confirm-restart");
        click(&mut rt, "unsaved-confirm-cancel");
        assert_eq!(rt.state.unsaved_confirm, None);
        assert!(rt.state.pending_after_save.is_none());
        assert!(matches!(
            rt.state.updater.phase,
            updater::UpdatePhase::ReadyToRestart { .. }
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(focused_key(&rt).as_deref(), Some("update-indicator"));
        assert_eq!(rt.state.active_document().unwrap().edit.text, "keep me\n");

        // 2. Canceling Save As clears pending_after_save and preserves ReadyToRestart + edits.
        click(&mut rt, "update-indicator");
        click(&mut rt, "update-confirm-restart");
        click(&mut rt, "unsaved-confirm-save");
        assert!(
            rt.state
                .pending_after_save
                .as_ref()
                .is_some_and(|p| p.awaiting_save_as)
        );
        rt.update(|s, tx| {
            save_dialog_result_for_tab(s, 1, Ok(None), tx);
        });
        assert!(rt.state.pending_after_save.is_none());
        assert!(matches!(
            rt.state.updater.phase,
            updater::UpdatePhase::ReadyToRestart { .. }
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(rt.state.active_document().unwrap().edit.text, "keep me\n");

        // 3. File save error clears pending_after_save, sets error, and keeps ReadyToRestart.
        rt.update(|s, _| {
            let mut bad_doc = OpenDocument::file("old\n".to_owned(), bad_path.clone());
            bad_doc.switch_to_source();
            bad_doc.edit.text = "unsaved bad\n".to_owned();
            bad_doc.edit_rev += 1;
            bad_doc.cached_dirty = true;
            s.tabs = vec![Tab::document(2, bad_doc)];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);
        click(&mut rt, "update-indicator");
        click(&mut rt, "update-confirm-restart");
        click(&mut rt, "unsaved-confirm-save");
        rt.update(|s, tx| {
            s.doc_save_worker.flush();
            assert!(s.apply_completed_document_saves(tx));
        });
        assert!(!rt.state.errors.is_empty());
        assert!(rt.state.pending_after_save.is_none());
        assert!(matches!(
            rt.state.updater.phase,
            updater::UpdatePhase::ReadyToRestart { .. }
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(rt.take_shell_request().is_none());
    }

    #[test]
    fn typing_hash_then_numbered_list_creates_heading_list_and_continues_on_enter() {
        let path = temp_markdown("heading-list-flow", "# Doc\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        click_block_add(&mut rt, 0);
        for ch in ["#", "#", " ", "1", ".", " ", "First"] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
        }
        rt.frame(0.0);
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "# Doc\n\n1. ## First\n"
        );

        // Tab indents while preserving heading level and refreshing numbering.
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(
            open_document(&rt.state)
                .blocks
                .with_block(1, None, |b| matches!(
                    b,
                    EditorBlock::Rich {
                        kind: RichBlockKind::Numbered {
                            level: 1,
                            heading: Some(2)
                        },
                        ..
                    }
                ))
                .unwrap_or(false)
        );

        // Shift+Tab back to level 0, then Enter continues with another H2 numbered item.
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        });
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Text("Second".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "# Doc\n\n1. ## First\n2. ## Second\n"
        );

        // Backspace at offset 0 strips list container first (leaving Heading(2)), then reverts to Paragraph.
        rt.key(KeyEvent {
            key: Key::Home,
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Backspace,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(
            open_document(&rt.state)
                .blocks
                .with_block(2, None, |b| matches!(
                    b,
                    EditorBlock::Rich {
                        kind: RichBlockKind::Heading(2),
                        ..
                    }
                ))
                .unwrap_or(false)
        );
        rt.key(KeyEvent {
            key: Key::Backspace,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(
            open_document(&rt.state)
                .blocks
                .with_block(2, None, |b| matches!(
                    b,
                    EditorBlock::Rich {
                        kind: RichBlockKind::Paragraph,
                        ..
                    }
                ))
                .unwrap_or(false)
        );
    }

    #[test]
    fn block_menu_uses_compact_widths_and_escape_works_on_empty_slash_and_dirty_reopen_keeps_edits()
    {
        let path = temp_markdown(
            "compact-menu-and-guard",
            "# Top\n\nBody.\n\n```rust\nlet x = 1;\n```\n",
        );
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);

        // Rich block menu: 156px compact width with 2x4 conversion grid.
        click_block_drag(&mut rt, 1);
        let rich_menu = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("block-menu"))
            .expect("rich block-menu mounted");
        assert!(
            (rich_menu.rect[2] - 156.0).abs() < 1.0,
            "expected ~156px rich block menu, got {}",
            rich_menu.rect[2]
        );
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("block-menu").is_none());

        // Code block menu: 140px compact width without conversion grid.
        click_block_drag(&mut rt, 2);
        let code_menu = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("block-menu"))
            .expect("code block-menu mounted");
        assert!(
            (code_menu.rect[2] - 140.0).abs() < 1.0,
            "expected ~140px code block menu, got {}",
            code_menu.rect[2]
        );
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);

        // Slash query with zero matching commands still dismisses cleanly on Escape without blurring.
        click_block_add(&mut rt, 0);
        rt.key(KeyEvent {
            key: Key::Text("/nomatch".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("slash-menu").is_some());
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("slash-menu").is_none());
        assert!(open_document(&rt.state).focused_block.is_some());

        // Re-opening an already open dirty file switches to it instead of overwriting unsaved edits.
        let edited_md = open_document(&rt.state).markdown_text();
        assert!(edited_md.contains("/nomatch"));
        rt.update(|s, _| s.new_empty_tab());
        rt.frame(0.0);
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("/nomatch")
        );
        std::fs::remove_file(&path).unwrap();

        // Global shortcuts accept Key::Command (the variant Rune emits on native desktops).
        let cmd_mods = Mods {
            cmd: true,
            ..Mods::default()
        };
        rt.update(|s, tx| {
            assert!(handle_key(
                s,
                &KeyEvent {
                    key: Key::Command('/'),
                    mods: cmd_mods
                },
                tx
            ));
        });
        rt.frame(0.0);
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);

        rt.update(|s, tx| {
            assert!(handle_key(
                s,
                &KeyEvent {
                    key: Key::Command(','),
                    mods: cmd_mods
                },
                tx
            ));
        });
        rt.frame(0.0);
        assert!(rt.find("settings-panel").is_some());
    }

    #[test]
    fn cancelled_block_drag_does_not_reorder_blocks() {
        let path = temp_markdown("cancel-drag", "# First\n\nSecond.\n\nThird.\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        let drag0_key = block_drag_key(&rt.state, 0);
        let block2_key = preview_block_key(&rt.state, 2);
        let (x, y) = rt.find(&drag0_key).expect("block-drag-0 mounted");
        let b2_y = rt.find(&block2_key).expect("preview-block-2").1;
        rt.pointer_down(x, y);
        rt.pointer_move(x, b2_y + 12.0);
        rt.frame(1.0 / 60.0);
        assert!(rt.find("block-drop-indicator").is_some());

        // Pressing Escape mid-drag cancels the pointer gesture; blocks must remain unchanged.
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("block-drop-indicator").is_none());
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "# First\n\nSecond.\n\nThird.\n"
        );
    }

    #[test]
    fn typing_in_table_cell_keeps_other_columns_locked_without_squeezing_left() {
        let md = concat!(
            "## 环境\n\n",
            "| 项 | 值 |\n",
            "|:--|:--|\n",
            "| 平台 | Linux / ARM64 |\n",
            "| CPU | Cortex-A55, ARMv8-A, 4 核, 最高 2.0GHz, 当前 1.8GHz |\n",
        );
        let path = temp_markdown("table-col-lock", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let tid = open_document(&rt.state)
            .blocks
            .first_table_id()
            .expect("table exists");
        let left_key = format!("table-{tid}-wrap-2-0");
        let left_before = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(left_key.as_str()))
            .expect("left wrap mounted")
            .rect;

        click(&mut rt, &table::cell_key(tid, 2, 1));
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Text("dddddddddddd".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);

        let left_after = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(left_key.as_str()))
            .expect("left wrap still mounted")
            .rect;
        assert!(
            (left_after[2] - left_before[2]).abs() < 0.01,
            "left column width squeezed from {} to {}",
            left_before[2],
            left_after[2]
        );
    }

    #[test]
    fn activating_h3_minimap_row_does_not_shift_its_text_left() {
        let md = "# Root\n\n## Section\n\n### Subsection A\n\n### Subsection B\n";
        let path = temp_markdown("minimap-h3-align", md);
        let mut rt = runtime();
        rt.update(|s, _| {
            load_file(s, &path);
            s.outline_minimap_open = true;
        });
        std::fs::remove_file(&path).unwrap();
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }

        let h2_key = open_document(&rt.state).cached_headings[1].key.clone();
        let h3_key = open_document(&rt.state).cached_headings[2].key.clone();
        let inside = |row_rect: [f32; 4], elem_rect: [f32; 4]| {
            elem_rect[0] >= row_rect[0]
                && elem_rect[0] < row_rect[0] + row_rect[2]
                && elem_rect[1] >= row_rect[1]
                && elem_rect[1] < row_rect[1] + row_rect[3]
        };

        let elems_before = rt.elements();
        let h2_row_rect = elems_before
            .iter()
            .find(|e| e.key.as_deref() == Some(format!("minimap-row-{h2_key}").as_str()))
            .expect("H2 minimap row mounted")
            .rect;
        let h3_row_rect = elems_before
            .iter()
            .find(|e| e.key.as_deref() == Some(format!("minimap-row-{h3_key}").as_str()))
            .expect("H3 minimap row mounted")
            .rect;
        let h2_text_x = elems_before
            .iter()
            .find(|e| e.text.as_deref() == Some("Section") && inside(h2_row_rect, e.rect))
            .expect("H2 minimap text mounted")
            .rect[0];
        let h3_before_x = elems_before
            .iter()
            .find(|e| e.text.as_deref() == Some("Subsection A") && inside(h3_row_rect, e.rect))
            .expect("H3 minimap text mounted")
            .rect[0];
        assert!(
            h3_before_x > h2_text_x + 5.0,
            "expected H3 text ({h3_before_x}) indented past H2 text ({h2_text_x})"
        );

        click(&mut rt, &format!("minimap-row-{h3_key}"));

        let elems_after = rt.elements();
        let h3_row_after = elems_after
            .iter()
            .find(|e| e.key.as_deref() == Some(format!("minimap-row-{h3_key}").as_str()))
            .expect("H3 minimap row still mounted")
            .rect;
        let h3_after_x = elems_after
            .iter()
            .find(|e| e.text.as_deref() == Some("Subsection A") && inside(h3_row_after, e.rect))
            .expect("H3 minimap text still mounted")
            .rect[0];
        assert!(
            (h3_after_x - h3_before_x).abs() < 0.01,
            "H3 minimap text jumped horizontally from {h3_before_x} to {h3_after_x}"
        );
    }

    #[test]
    fn clicking_unfocused_rich_block_places_caret_at_clicked_position() {
        let md = "1. `msync(MS_INVALIDATE)` **按源码应该丢掉已装入的物理页，但在这台设备上返回 0、实际什么都没做。**\n";
        let path = temp_markdown("click-rich-caret", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let id = open_document(&rt.state).blocks.id_at(0).unwrap();
        let key = format!("rich-block-{id}");
        let rect = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()))
            .expect("unfocused rich block mounted")
            .rect;

        let click_x = rect[0] + rect[2] * 0.42;
        let click_y = rect[1] + rect[3] * 0.5;
        rt.pointer_down(click_x, click_y);
        rt.pointer_up(click_x, click_y);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let doc = open_document(&rt.state);
        assert_eq!(doc.focused_block, Some(id));
        let edit = doc
            .blocks
            .with_block_by_id(id, doc.focused_block, |b| {
                b.rich_edit().expect("rich edit").clone()
            })
            .unwrap();
        assert_eq!(edit.anchor, edit.focus);
        let caret = edit.focus;
        let min_pos = "msync(MS_INVALIDATE) ".len();
        let max_pos = edit.text.find("但在这台设备上").unwrap();
        assert!(
            caret > min_pos && caret < max_pos,
            "expected caret strictly in the clicked middle region ({min_pos}..{max_pos}), got {caret} in {:?}",
            edit.text
        );

        rt.key(KeyEvent {
            key: Key::Text("X".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);

        let doc_after = open_document(&rt.state);
        let text_after = doc_after
            .blocks
            .with_block_by_id(id, doc_after.focused_block, |b| {
                b.rich_edit().expect("rich edit").text.clone()
            })
            .unwrap();
        assert_eq!(
            text_after.find('X'),
            Some(caret),
            "expected typed char inserted at clicked caret {caret}, got {:?}",
            text_after
        );
    }

    #[test]
    fn clicking_wrapped_unfocused_rich_block_distinguishes_lines() {
        let md = "This is a deliberately long paragraph containing many words so that it wraps cleanly onto at least two full lines and keeps plenty of horizontal content across the entire second line too.\n";
        let path = temp_markdown("click-wrapped-caret", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let id = open_document(&rt.state).blocks.id_at(0).unwrap();
        let key = format!("rich-block-{id}");
        let rect = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()))
            .expect("unfocused wrapped block mounted")
            .rect;
        assert!(
            rect[3] >= 40.0,
            "expected wrapped multi-line height, got {}",
            rect[3]
        );

        rt.pointer_down(rect[0] + rect[2] * 0.5, rect[1] + 10.0);
        rt.pointer_up(rect[0] + rect[2] * 0.5, rect[1] + 10.0);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let caret_line1 = {
            let doc = open_document(&rt.state);
            doc.blocks
                .with_block_by_id(id, doc.focused_block, |b| {
                    b.rich_edit().expect("rich edit").focus
                })
                .unwrap()
        };

        rt.update(|s, tx| {
            if let Some(doc) = s.active_document_mut() {
                doc.clear_editor_focus();
            }
            tx.blur();
        });
        rt.frame(1.0 / 60.0);

        let rect2 = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()))
            .expect("unfocused wrapped block remounted")
            .rect;
        rt.pointer_down(rect2[0] + rect2[2] * 0.35, rect2[1] + rect2[3] - 10.0);
        rt.pointer_up(rect2[0] + rect2[2] * 0.35, rect2[1] + rect2[3] - 10.0);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let (caret_line2, text_len) = {
            let doc = open_document(&rt.state);
            doc.blocks
                .with_block_by_id(id, doc.focused_block, |b| {
                    let e = b.rich_edit().expect("rich edit");
                    (e.focus, e.text.len())
                })
                .unwrap()
        };

        assert!(
            0 < caret_line1 && caret_line1 < caret_line2 && caret_line2 < text_len,
            "expected 0 < {caret_line1} < {caret_line2} < {text_len}"
        );
    }

    #[test]
    fn clicking_unfocused_table_cell_places_caret_at_clicked_position() {
        let md = "| Item | Value |\n| --- | --- |\n| CPU | Cortex-A55, ARMv8-A, 4 cores, max 2.0GHz, current 1.8GHz |\n";
        let path = temp_markdown("click-table-caret", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let tid = open_document(&rt.state).blocks.id_at(0).unwrap();
        let cell_key = table::cell_key(tid, 1, 1);
        let rect = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(cell_key.as_str()))
            .expect("unfocused table cell mounted")
            .rect;

        rt.pointer_down(rect[0] + rect[2] * 0.25, rect[1] + rect[3] * 0.5);
        rt.pointer_up(rect[0] + rect[2] * 0.25, rect[1] + rect[3] * 0.5);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let doc = open_document(&rt.state);
        let (caret, len) = doc
            .blocks
            .with_block_by_id(tid, doc.focused_block, |b| {
                let EditorBlock::Table { table, .. } = b else {
                    panic!("expected table block");
                };
                let cell = table.cell(1, 1).expect("target cell");
                (cell.focus, cell.text.len())
            })
            .unwrap();
        assert!(
            0 < caret && caret < len,
            "expected table caret strictly inside cell (0..{len}), got {caret}"
        );
    }

    fn element_rect(rt: &mut Runtime<State>, key: &str) -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("expected element {key:?} mounted"))
            .rect
    }

    fn send_key(rt: &mut Runtime<State>, ev: KeyEvent) {
        let mut handled = false;
        rt.update(|s, tx| handled = handle_key(s, &ev, tx));
        if !handled {
            rt.key(ev);
        }
    }

    #[test]
    fn dragging_from_focused_block_into_following_blocks_creates_multi_block_selection_and_copies()
    {
        let md = "First paragraph here.\n\nSecond paragraph here.\n\nThird paragraph here.\n";
        let path = temp_markdown("drag-focused-multi", md);
        let mut rt = runtime();
        let cb = rune::clipboard::memory();
        rt.use_clipboard(&cb);
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let (id0, id1, id2) = {
            let doc = open_document(&rt.state);
            (
                doc.blocks.id_at(0).unwrap(),
                doc.blocks.id_at(1).unwrap(),
                doc.blocks.id_at(2).unwrap(),
            )
        };
        let r0 = element_rect(&mut rt, &format!("rich-block-{id0}"));
        rt.pointer_down(r0[0] + 60.0, r0[1] + r0[3] * 0.5);
        rt.pointer_up(r0[0] + 60.0, r0[1] + r0[3] * 0.5);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(open_document(&rt.state).focused_block, Some(id0));

        let r0 = element_rect(&mut rt, &format!("rich-block-{id0}"));
        let r1 = element_rect(&mut rt, &format!("rich-block-{id1}"));
        let r2 = element_rect(&mut rt, &format!("rich-block-{id2}"));
        rt.pointer_down(r0[0] + 60.0, r0[1] + r0[3] * 0.5);
        rt.pointer_move(r1[0] + 60.0, r1[1] + r1[3] * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(r2[0] + 60.0, r2[1] + r2[3] * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(r2[0] + 60.0, r2[1] + r2[3] * 0.5);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let expected = {
            let doc = open_document(&rt.state);
            assert_eq!(doc.focused_block, None);
            let sel = doc
                .selection
                .and_then(|s| s.blocks_sel())
                .expect("expected block selection after cross-block drag");
            let ((start_idx, start_pt), (end_idx, end_pt)) = sel.ordered(&doc.blocks).unwrap();
            assert_eq!((start_idx, end_idx), (0, 2));
            let len0 = doc
                .blocks
                .with_block(0, doc.focused_block, |b| b.rich_edit().unwrap().text.len())
                .unwrap();
            let len2 = doc
                .blocks
                .with_block(2, doc.focused_block, |b| b.rich_edit().unwrap().text.len())
                .unwrap();
            assert!(0 < start_pt.offset && start_pt.offset < len0);
            assert!(0 < end_pt.offset && end_pt.offset < len2);
            selection::extract_selected_markdown(&doc.blocks, sel).unwrap()
        };

        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("c".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
        );
        rt.frame(1.0 / 60.0);

        assert!(expected.contains("Second paragraph here."));
        let copied = cb.text();
        assert_eq!(
            copied.as_deref().map(String::as_str),
            Some(expected.as_str())
        );
    }

    #[test]
    fn dragging_from_unfocused_block_across_multiple_blocks_selects_and_deletes_merging_edges() {
        let md = "Alpha prefix trailing.\n\nMiddle block to delete.\n\nLeading third suffix.\n";
        let path = temp_markdown("drag-unfocused-delete", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let (id0, id1, id2) = {
            let doc = open_document(&rt.state);
            assert_eq!(doc.focused_block, None);
            (
                doc.blocks.id_at(0).unwrap(),
                doc.blocks.id_at(1).unwrap(),
                doc.blocks.id_at(2).unwrap(),
            )
        };
        let r0 = element_rect(&mut rt, &format!("rich-block-{id0}"));
        let r1 = element_rect(&mut rt, &format!("rich-block-{id1}"));
        let r2 = element_rect(&mut rt, &format!("rich-block-{id2}"));

        rt.pointer_down(r0[0] + 60.0, r0[1] + r0[3] * 0.5);
        rt.pointer_move(r1[0] + 60.0, r1[1] + r1[3] * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(r2[0] + 60.0, r2[1] + r2[3] * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(r2[0] + 60.0, r2[1] + r2[3] * 0.5);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let (expected_prefix, expected_suffix) = {
            let doc = open_document(&rt.state);
            let sel = doc
                .selection
                .and_then(|s| s.blocks_sel())
                .expect("expected block selection across 3 blocks");
            let ((start_idx, start_pt), (end_idx, end_pt)) = sel.ordered(&doc.blocks).unwrap();
            assert_eq!((start_idx, end_idx), (0, 2));
            let t0 = doc
                .blocks
                .with_block(0, doc.focused_block, |b| {
                    b.rich_edit().unwrap().text.clone()
                })
                .unwrap();
            let t2 = doc
                .blocks
                .with_block(2, doc.focused_block, |b| {
                    b.rich_edit().unwrap().text.clone()
                })
                .unwrap();
            (
                t0[..start_pt.offset].to_owned(),
                t2[end_pt.offset..].to_owned(),
            )
        };

        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Backspace,
                mods: Mods::default(),
            },
        );
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let doc = open_document(&rt.state);
        assert_eq!(doc.selection, None);
        assert_eq!(doc.blocks.len(), 1);
        assert_eq!(doc.focused_block, Some(id0));
        let edit = doc
            .blocks
            .with_block(0, doc.focused_block, |b| b.rich_edit().unwrap().clone())
            .unwrap();
        assert_eq!(edit.text, format!("{expected_prefix}{expected_suffix}"));
        assert_eq!(edit.anchor, expected_prefix.len());
        assert_eq!(edit.focus, expected_prefix.len());
    }

    #[test]
    fn dragging_within_unfocused_block_selects_text_on_first_gesture() {
        let md = "Drag across this unfocused single paragraph.\n";
        let path = temp_markdown("drag-within-unfocused", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let id0 = open_document(&rt.state).blocks.id_at(0).unwrap();
        let r0 = element_rect(&mut rt, &format!("rich-block-{id0}"));

        rt.pointer_down(r0[0] + 40.0, r0[1] + r0[3] * 0.5);
        rt.pointer_move(r0[0] + 160.0, r0[1] + r0[3] * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(r0[0] + 160.0, r0[1] + r0[3] * 0.5);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let doc = open_document(&rt.state);
        assert_eq!(doc.selection, None);
        assert_eq!(doc.focused_block, Some(id0));
        let edit = doc
            .blocks
            .with_block(0, doc.focused_block, |b| b.rich_edit().unwrap().clone())
            .unwrap();
        assert!(
            edit.anchor < edit.focus,
            "expected non-empty selection, got {}..{}",
            edit.anchor,
            edit.focus
        );
    }

    #[test]
    fn shift_click_and_ctrl_a_select_across_multiple_blocks() {
        let md = "First block text.\n\nSecond block text.\n\nThird block text.\n";
        let path = temp_markdown("shift-click-ctrl-a", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let (id0, id2) = {
            let doc = open_document(&rt.state);
            (doc.blocks.id_at(0).unwrap(), doc.blocks.id_at(2).unwrap())
        };
        let r0 = element_rect(&mut rt, &format!("rich-block-{id0}"));
        rt.pointer_down(r0[0] + 40.0, r0[1] + r0[3] * 0.5);
        rt.pointer_up(r0[0] + 40.0, r0[1] + r0[3] * 0.5);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(open_document(&rt.state).focused_block, Some(id0));

        let r2 = element_rect(&mut rt, &format!("rich-block-{id2}"));
        rt.physical_input(rune::PhysicalInput::Modifiers(Mods {
            shift: true,
            ..Mods::default()
        }));
        rt.pointer_down(r2[0] + 60.0, r2[1] + r2[3] * 0.5);
        rt.pointer_up(r2[0] + 60.0, r2[1] + r2[3] * 0.5);
        rt.physical_input(rune::PhysicalInput::Modifiers(Mods::default()));
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        {
            let doc = open_document(&rt.state);
            let sel = doc
                .selection
                .and_then(|s| s.blocks_sel())
                .expect("Shift+Click should create cross-block selection");
            let ((start_idx, _), (end_idx, _)) = sel.ordered(&doc.blocks).unwrap();
            assert_eq!((start_idx, end_idx), (0, 2));
        }

        // Clear and test double Cmd/Ctrl+A: first selects Block 0, second selects all blocks.
        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        rt.frame(1.0 / 60.0);
        let r0 = element_rect(&mut rt, &format!("rich-block-{id0}"));
        rt.pointer_down(r0[0] + 40.0, r0[1] + r0[3] * 0.5);
        rt.pointer_up(r0[0] + 40.0, r0[1] + r0[3] * 0.5);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        let select_all = KeyEvent {
            key: Key::Command('a'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        };
        send_key(&mut rt, select_all.clone());
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).selection, None);
        send_key(&mut rt, select_all);
        rt.frame(1.0 / 60.0);

        {
            let doc = open_document(&rt.state);
            let sel = doc
                .selection
                .and_then(|s| s.blocks_sel())
                .expect("second Cmd/Ctrl+A should select all blocks");
            let ((start_idx, start_pt), (end_idx, end_pt)) = sel.ordered(&doc.blocks).unwrap();
            let len2 = doc
                .blocks
                .with_block(2, doc.focused_block, |b| b.rich_edit().unwrap().text.len())
                .unwrap();
            assert_eq!((start_idx, start_pt.offset), (0, 0));
            assert_eq!((end_idx, end_pt.offset), (2, len2));
        }

        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("Replaced".into()),
                mods: Mods::default(),
            },
        );
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let doc = open_document(&rt.state);
        assert_eq!(doc.selection, None);
        assert_eq!(doc.blocks.len(), 1);
        assert_eq!(doc.blocks.to_markdown().trim_end(), "Replaced");
    }

    #[test]
    fn focusing_rich_block_preserves_pixel_alignment_without_shift() {
        let md = "3. `msync(MS_INVALIDATE)` **按源码应该丢掉已装入的物理页，但在这台设备上返回 0、实际什么都没做。**\n";
        let path = temp_markdown("focus-pixel-alignment", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let id = open_document(&rt.state).blocks.id_at(0).unwrap();
        let key = format!("rich-block-{id}");
        let rect_before = element_rect(&mut rt, &key);

        rt.pointer_down(
            rect_before[0] + rect_before[2] * 0.42,
            rect_before[1] + rect_before[3] * 0.5,
        );
        rt.pointer_up(
            rect_before[0] + rect_before[2] * 0.42,
            rect_before[1] + rect_before[3] * 0.5,
        );
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        assert_eq!(open_document(&rt.state).focused_block, Some(id));
        let rect_after = element_rect(&mut rt, &key);
        for i in 0..4 {
            assert!(
                (rect_before[i] - rect_after[i]).abs() < 0.01,
                "expected rect[{i}] unchanged on focus: before={rect_before:?}, after={rect_after:?}"
            );
        }
    }

    #[test]
    fn code_blocks_wrap_long_lines_in_preview_and_inline_editor_with_aligned_gutter() {
        let line1 = "func test() bool {";
        let line2 = "    fmt.Printf(\"  [INFO] mmap immediately reflects new data (no bug on this platform) - extra padding to guarantee soft wrap\\n\")";
        let line3 = format!("    url := \"https://example.com/{}\"", "a".repeat(120));
        let line4 = "    return true";
        let body = format!("{line1}\n{line2}\n{line3}\n{line4}");
        let md = format!("```go\n{body}\n```\n");
        let path = temp_markdown("code-block-wrap", &md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let code_id = open_document(&rt.state).blocks.id_at(0).unwrap();
        let card_key = format!("code-block-{code_id}");
        let card_rect = element_rect(&mut rt, &card_key);
        assert!(
            rt.find("scroll-x").is_none(),
            "wrapped preview code block must not create horizontal scroll viewport"
        );
        let code_rect = element_rect(&mut rt, "code");
        assert!(
            code_rect[2] <= card_rect[2] + 0.5,
            "preview code rect {code_rect:?} must fit inside card rect {card_rect:?}"
        );
        assert!(
            code_rect[3] >= 6.0 * 20.0 - 0.5,
            "4 logical lines with 2 long lines must wrap to >= 6 visual rows, got height {}",
            code_rect[3]
        );

        click(&mut rt, &card_key);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let editor_key = format!("code-editor-{code_id}");
        assert!(rt.find(&editor_key).is_some());
        assert!(
            rt.find("scroll-x").is_none(),
            "wrapped inline code editor must not create horizontal scroll viewport"
        );
        let card_edit_rect = element_rect(&mut rt, &card_key);
        let input_rect = element_rect(&mut rt, "input");
        assert!(
            input_rect[2] <= card_edit_rect[2] + 0.5,
            "editor input {input_rect:?} must fit inside card {card_edit_rect:?}"
        );

        let gutter_text = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("gutter-numbers"))
            .and_then(|e| e.text)
            .expect("gutter-numbers mounted");
        assert!(
            gutter_text.contains("\n\n"),
            "expected continuation blank lines in wrapped gutter, got {gutter_text:?}"
        );
        assert!(
            gutter_text.ends_with("\n4"),
            "expected gutter to end with line 4, got {gutter_text:?}"
        );

        let line2_off = line1.len() + 1;
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            if let Some(edit) = find_code_block_mut(&mut doc.blocks, code_id) {
                edit.set_caret(line2_off);
            }
            doc.bump_block_rev(code_id);
        });
        for _ in 0..2 {
            rt.frame(1.0 / 60.0);
        }

        let active_line2 = element_rect(&mut rt, "active-line");
        let gutter_active_line2 = element_rect(&mut rt, "gutter-active-line");
        assert!(
            (gutter_active_line2[1] - active_line2[1]).abs() < 0.5
                && (gutter_active_line2[3] - active_line2[3]).abs() < 0.5,
            "gutter active band {gutter_active_line2:?} must match code active band {active_line2:?}"
        );
        assert!(
            active_line2[3] >= 2.0 * 20.0 - 0.5,
            "wrapped line 2 active band must span >= 2 visual rows, got {:?}",
            active_line2
        );

        let line4_off = body.rfind("return true").unwrap();
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            if let Some(edit) = find_code_block_mut(&mut doc.blocks, code_id) {
                edit.set_caret(line4_off);
            }
            doc.bump_block_rev(code_id);
        });
        for _ in 0..2 {
            rt.frame(1.0 / 60.0);
        }

        let active_line4 = element_rect(&mut rt, "active-line");
        assert!(
            (active_line4[3] - 20.0).abs() < 0.5,
            "unwrapped line 4 active band must be 1 visual row tall, got {:?}",
            active_line4
        );
        assert!(
            active_line4[1] >= active_line2[1] + active_line2[3] + 20.0 - 0.5,
            "line 4 active band {active_line4:?} must sit below wrapped line 2 {active_line2:?} and wrapped line 3"
        );

        click(&mut rt, "finish-code-edit");
        rt.frame(1.0 / 60.0);
        assert!(rt.find(&editor_key).is_none());
        assert!(rt.find("scroll-x").is_none());
    }

    #[test]
    fn dragging_across_table_and_into_table_top_row_selects_and_copies_markdown_and_html() {
        let md = concat!(
            "Intro paragraph.\n\n",
            "| Item | Value |\n",
            "|:--|:--|\n",
            "| CPU | Cortex-A55 |\n",
            "| RAM | 4GB |\n",
            "| FS | ext4 |\n\n",
            "Outro paragraph.\n"
        );
        let path = temp_markdown("drag-across-table", md);
        let mut rt = runtime();
        let cb = rune::clipboard::memory();
        rt.use_clipboard(&cb);
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let (id0, id_tbl, id2) = {
            let doc = open_document(&rt.state);
            (
                doc.blocks.id_at(0).unwrap(),
                doc.blocks.id_at(1).unwrap(),
                doc.blocks.id_at(2).unwrap(),
            )
        };
        let r0 = element_rect(&mut rt, &format!("rich-block-{id0}"));
        let r_tbl = element_rect(&mut rt, &format!("rich-table-{id_tbl}"));
        let r2 = element_rect(&mut rt, &format!("rich-block-{id2}"));

        // Case 1: drag from Block 0 across the entire Table into Block 2.
        rt.pointer_down(r0[0] + 20.0, r0[1] + r0[3] * 0.5);
        rt.pointer_move(r_tbl[0] + 40.0, r_tbl[1] + r_tbl[3] * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(r2[0] + 40.0, r2[1] + r2[3] * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(r2[0] + 40.0, r2[1] + r2[3] * 0.5);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        {
            let doc = open_document(&rt.state);
            let sel = doc
                .selection
                .expect("expected cross-block selection spanning table");
            assert!(matches!(sel, selection::PreviewSelection::Blocks(_)));
            assert_eq!(
                sel.table_visual_for(&doc.blocks, 1, id_tbl),
                selection::TableVisualSelection::WholeBlock
            );
        }

        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("c".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
        );
        rt.frame(1.0 / 60.0);

        let copied_md = cb.text().expect("copied markdown across table");
        assert!(copied_md.contains("| Item | Value |"), "got {copied_md:?}");
        assert!(copied_md.contains("| FS | ext4 |"), "got {copied_md:?}");
        let copied_html = cb.content().and_then(|c| c.html().map(str::to_owned));
        assert!(
            copied_html
                .as_deref()
                .is_some_and(|h| h.contains("<table>") && h.contains("<td>ext4</td>")),
            "expected semantic HTML table, got {copied_html:?}"
        );

        // Case 2: drag from Block 0 and stop strictly in the top row (well above vertical midpoint).
        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        rt.frame(1.0 / 60.0);

        let r0 = element_rect(&mut rt, &format!("rich-block-{id0}"));
        let r_tbl = element_rect(&mut rt, &format!("rich-table-{id_tbl}"));
        let top_row_y = r_tbl[1] + 10.0;
        assert!(top_row_y < r_tbl[1] + r_tbl[3] * 0.25);

        rt.pointer_down(r0[0] + 20.0, r0[1] + r0[3] * 0.5);
        rt.pointer_move(r_tbl[0] + 40.0, top_row_y);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(r_tbl[0] + 40.0, top_row_y);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        {
            let doc = open_document(&rt.state);
            let sel = doc
                .selection
                .expect("stopping inside top row of table must still select it");
            assert_eq!(
                sel.table_visual_for(&doc.blocks, 1, id_tbl),
                selection::TableVisualSelection::WholeBlock
            );
        }

        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("c".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
        );
        rt.frame(1.0 / 60.0);

        let top_copied = cb.text().expect("copied markdown when ending in top row");
        assert!(
            top_copied.contains("| Item | Value |"),
            "got {top_copied:?}"
        );
        assert!(top_copied.contains("| FS | ext4 |"), "got {top_copied:?}");
    }

    #[test]
    fn dragging_across_table_cells_selects_subtable_copies_and_clears() {
        let md = "| H1 | H2 |\n|:--|:--|\n| **a** | `b` |\n| c | d |\n";
        let path = temp_markdown("drag-table-cells", md);
        let mut rt = runtime();
        let cb = rune::clipboard::memory();
        rt.use_clipboard(&cb);
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let tid = open_document(&rt.state).blocks.id_at(0).unwrap();
        let w00 = element_rect(&mut rt, &format!("table-{tid}-wrap-0-0"));
        let w11 = element_rect(&mut rt, &format!("table-{tid}-wrap-1-1"));

        rt.pointer_down(w00[0] + w00[2] * 0.5, w00[1] + w00[3] * 0.5);
        rt.pointer_move(w11[0] + w11[2] * 0.5, w11[1] + w11[3] * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(w11[0] + w11[2] * 0.5, w11[1] + w11[3] * 0.5);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        {
            let doc = open_document(&rt.state);
            assert_eq!(
                doc.selection,
                Some(selection::PreviewSelection::TableCells(
                    selection::TableCellSelection {
                        block_id: tid,
                        anchor: (0, 0),
                        focus: (1, 1),
                    }
                ))
            );
        }

        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("c".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
        );
        rt.frame(1.0 / 60.0);

        assert_eq!(
            cb.text().as_deref().map(String::as_str),
            Some("| H1 | H2 |\n|:--|:--|\n| **a** | `b` |")
        );
        let html = cb.content().and_then(|c| c.html().map(str::to_owned));
        assert!(
            html.as_deref().is_some_and(|h| h.contains(
                "<table><thead><tr><th>H1</th><th>H2</th></tr></thead><tbody><tr><td><strong>a</strong></td><td><code>b</code></td></tr></tbody></table>"
            )),
            "unexpected subtable html: {html:?}"
        );

        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Backspace,
                mods: Mods::default(),
            },
        );
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let doc = open_document(&rt.state);
        assert_eq!(doc.selection, None);
        assert_eq!(doc.blocks.len(), 1);
        doc.blocks.with_block(0, doc.focused_block, |b| {
            let EditorBlock::Table { table, .. } = b else {
                panic!("table block must remain");
            };
            assert_eq!(table.cell(0, 0).unwrap().text, "");
            assert_eq!(table.cell(1, 1).unwrap().text, "");
            assert_eq!(table.cell(2, 0).unwrap().text, "c");
            assert_eq!(table.cell(2, 1).unwrap().text, "d");
        });
    }

    #[test]
    fn dragging_out_of_table_into_adjacent_blocks_upgrades_to_multi_block_selection() {
        let md = "| H1 | H2 |\n|:--|:--|\n| a | b |\n\nParagraph below table.\n";
        let path = temp_markdown("drag-out-of-table", md);
        let mut rt = runtime();
        let cb = rune::clipboard::memory();
        rt.use_clipboard(&cb);
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let (tid, pid) = {
            let doc = open_document(&rt.state);
            (doc.blocks.id_at(0).unwrap(), doc.blocks.id_at(1).unwrap())
        };
        let w00 = element_rect(&mut rt, &format!("table-{tid}-wrap-0-0"));
        let r_para = element_rect(&mut rt, &format!("rich-block-{pid}"));

        rt.pointer_down(w00[0] + w00[2] * 0.5, w00[1] + w00[3] * 0.5);
        rt.pointer_move(r_para[0] + 50.0, r_para[1] + r_para[3] * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(r_para[0] + 50.0, r_para[1] + r_para[3] * 0.5);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        {
            let doc = open_document(&rt.state);
            let sel = doc
                .selection
                .and_then(|s| s.blocks_sel())
                .expect("dragging out of table should upgrade to Blocks selection");
            let ((start_idx, _), (end_idx, _)) = sel.ordered(&doc.blocks).unwrap();
            assert_eq!((start_idx, end_idx), (0, 1));
            assert!(sel.covers_non_rich(&doc.blocks, 0));
        }

        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("c".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
        );
        rt.frame(1.0 / 60.0);

        let copied = cb.text().expect("copied table + paragraph");
        assert!(copied.contains("| H1 | H2 |"), "got {copied:?}");
        assert!(copied.contains("Par"), "got {copied:?}");
    }

    #[test]
    fn table_copy_button_and_three_stage_ctrl_a_work() {
        let md = "Intro.\n\n| H1 | H2 |\n|:--|:--|\n| alpha | beta |\n\nOutro.\n";
        let path = temp_markdown("table-copy-3stage", md);
        let mut rt = runtime();
        let cb = rune::clipboard::memory();
        rt.use_clipboard(&cb);
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let tid = open_document(&rt.state).blocks.id_at(1).unwrap();
        click(&mut rt, &table::cell_key(tid, 1, 0));
        click(&mut rt, "table-copy");
        rt.frame(1.0 / 60.0);

        let copied = cb.text().expect("table-copy clipboard text");
        assert!(copied.contains("| H1 | H2 |"), "got {copied:?}");
        assert!(copied.contains("| alpha | beta |"), "got {copied:?}");
        let html = cb.content().and_then(|c| c.html().map(str::to_owned));
        assert!(html.as_deref().is_some_and(|h| h.contains("<table>")));

        // Re-focus cell (1, 0) and press Cmd/Ctrl+A 3 times: cell -> whole table -> whole doc.
        click(&mut rt, &table::cell_key(tid, 1, 0));
        let select_all = KeyEvent {
            key: Key::Command('a'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        };
        // 1st press: inside cell only.
        send_key(&mut rt, select_all.clone());
        rt.frame(1.0 / 60.0);
        {
            let doc = open_document(&rt.state);
            assert_eq!(doc.selection, None);
            assert_eq!(doc.focused_block, Some(tid));
            doc.blocks.with_block(1, doc.focused_block, |b| {
                let EditorBlock::Table { table, .. } = b else {
                    panic!("expected table");
                };
                assert_eq!(table.cell(1, 0).unwrap().range(), (0, "alpha".len()));
            });
        }

        // 2nd press: whole table.
        send_key(&mut rt, select_all.clone());
        rt.frame(1.0 / 60.0);
        assert_eq!(
            open_document(&rt.state).selection,
            Some(selection::PreviewSelection::TableCells(
                selection::TableCellSelection {
                    block_id: tid,
                    anchor: (0, 0),
                    focus: (1, 1),
                }
            ))
        );

        // 3rd press: whole document.
        send_key(&mut rt, select_all);
        rt.frame(1.0 / 60.0);
        let doc = open_document(&rt.state);
        let sel = doc
            .selection
            .and_then(|s| s.blocks_sel())
            .expect("3rd Cmd/Ctrl+A must select whole document");
        let ((start_idx, start_pt), (end_idx, end_pt)) = sel.ordered(&doc.blocks).unwrap();
        assert_eq!((start_idx, start_pt.offset), (0, 0));
        assert_eq!((end_idx, end_pt.offset), (2, "Outro.".len()));
    }

    #[test]
    fn single_rich_block_and_block_menu_copy_preserve_markdown_syntax() {
        let md = "Prefix **bold** and `code` suffix.\n\n| K | V |\n|:--|:--|\n| 1 | 2 |\n";
        let path = temp_markdown("single-and-menu-copy", md);
        let mut rt = runtime();
        let cb = rune::clipboard::memory();
        rt.use_clipboard(&cb);
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let id0 = open_document(&rt.state).blocks.id_at(0).unwrap();
        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            doc.focus_rich_block(id0, None);
            if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(id0) {
                let start = "Prefix ".len();
                let end = "Prefix bold and code".len();
                edit.set_selection(start, end);
                edit.focused = true;
            }
            doc.bump_block_rev(id0);
            tx.focus(format!("rich-block-{id0}"), false);
        });
        for _ in 0..2 {
            rt.frame(1.0 / 60.0);
        }

        rt.key(KeyEvent {
            key: Key::Command('c'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);

        assert_eq!(
            cb.text().as_deref().map(String::as_str),
            Some("**bold** and `code`")
        );
        let rich_html = cb.content().and_then(|c| c.html().map(str::to_owned));
        assert!(
            rich_html.as_deref().is_some_and(
                |h| h.contains("<strong>bold</strong>") && h.contains("<code>code</code>")
            ),
            "expected semantic inline html, got {rich_html:?}"
        );

        // Open block menu on the table (block 1) and click "Copy Markdown".
        click_block_drag(&mut rt, 1);
        assert!(rt.find("block-menu-copy").is_some());
        click(&mut rt, "block-menu-copy");
        rt.frame(1.0 / 60.0);

        assert_eq!(
            cb.text().as_deref().map(String::as_str),
            Some("| K | V |\n|:--|:--|\n| 1 | 2 |")
        );
        let tbl_html = cb.content().and_then(|c| c.html().map(str::to_owned));
        assert!(
            tbl_html.as_deref().is_some_and(|h| h.contains("<table>")),
            "expected table html from block-menu-copy, got {tbl_html:?}"
        );
    }

    #[test]
    fn dragging_from_code_block_into_paragraph_creates_multi_block_selection() {
        let md = "```rust\nlet x = 1;\n```\n\nParagraph after code.\n";
        let path = temp_markdown("drag-from-code", md);
        let mut rt = runtime();
        let cb = rune::clipboard::memory();
        rt.use_clipboard(&cb);
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let (cid, pid) = {
            let doc = open_document(&rt.state);
            (doc.blocks.id_at(0).unwrap(), doc.blocks.id_at(1).unwrap())
        };
        let r_code = element_rect(&mut rt, &format!("code-block-{cid}"));
        let r_para = element_rect(&mut rt, &format!("rich-block-{pid}"));

        rt.pointer_down(r_code[0] + 40.0, r_code[1] + r_code[3] * 0.5);
        rt.pointer_move(r_para[0] + 80.0, r_para[1] + r_para[3] * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(r_para[0] + 80.0, r_para[1] + r_para[3] * 0.5);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        {
            let doc = open_document(&rt.state);
            assert_eq!(doc.active_code_block, None);
            let sel = doc
                .selection
                .and_then(|s| s.blocks_sel())
                .expect("dragging from code block into paragraph must create Blocks selection");
            let ((start_idx, _), (end_idx, _)) = sel.ordered(&doc.blocks).unwrap();
            assert_eq!((start_idx, end_idx), (0, 1));
            assert!(sel.covers_non_rich(&doc.blocks, 0));
        }

        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("c".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
        );
        rt.frame(1.0 / 60.0);

        let copied = cb.text().expect("copied fenced code + paragraph");
        assert!(
            copied.contains("```rust\nlet x = 1;\n```"),
            "got {copied:?}"
        );
        assert!(copied.contains("Paragraph"), "got {copied:?}");
        let html = cb.content().and_then(|c| c.html().map(str::to_owned));
        assert!(
            html.as_deref()
                .is_some_and(|h| h.contains("<pre><code class=\"language-rust\">let x = 1;")),
            "expected pre/code html, got {html:?}"
        );
    }

    #[test]
    fn p0_config_persists_theme_language_fonts_outline_width_and_recent_across_restart() {
        let dir = std::env::temp_dir().join(format!("mdx-state-cfg-{}", std::process::id()));
        let cfg_path = dir.join("config.json");
        let doc_path = temp_markdown("persist-recent", "# Persisted\n");

        let env = Env {
            system_dark: false,
            scale: 2.0,
        };
        let mut rt = Runtime::new(State::default(), view, DEFAULT_WINDOW_SIZE, env);
        rt.update(|s, tx| {
            s.load_config(cfg_path.clone(), Some(tx));
            load_file(s, &doc_path);
        });
        rt.frame(0.0);

        click(&mut rt, "settings-button");
        click(&mut rt, "theme-card-dark");
        click(&mut rt, "lang-en");
        click(&mut rt, "settings-close");

        click(&mut rt, "outline-toggle");
        let (hx, hy) = rt.find("outline-resize-handle").expect("resize handle");
        rt.pointer_down(hx, hy);
        rt.pointer_move(hx + 64.0, hy);
        rt.pointer_up(hx + 64.0, hy);
        rt.frame(1.0 / 60.0);
        let expected_outline_w = rt.state.outline_width;
        rt.state.flush_config_sync();

        let mut restored = State::default();
        restored.load_config(cfg_path.clone(), None);
        assert_eq!(restored.appearance.theme, Theme::Dark);
        assert_eq!(restored.appearance.language, Language::En);
        assert_eq!(restored.outline_width, expected_outline_w);
        assert_eq!(restored.recent, vec![doc_path.clone()]);

        let _ = std::fs::remove_file(&doc_path);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn p0_closing_dirty_tab_or_window_prompts_and_handles_cancel_discard_save() {
        let path = temp_markdown("dirty-close", "Initial\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);

        // Make the loaded file tab dirty.
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.switch_to_source();
            doc.edit.text.push_str("Updated line\n");
            doc.update_dirty_flag();
            assert!(doc.is_dirty());
        });
        rt.frame(0.0);

        // 1. Cmd+W on dirty tab shows confirmation and Cancel preserves edits.
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("w".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
        ));
        assert!(rt.find("unsaved-confirm-cancel").is_some());
        assert!(rt.find("unsaved-confirm-discard").is_some());
        assert!(rt.find("unsaved-confirm-save").is_some());

        click(&mut rt, "unsaved-confirm-cancel");
        assert!(rt.find("unsaved-confirm-cancel").is_none());
        assert_eq!(rt.state.tabs.len(), 2);
        assert!(open_document(&rt.state).is_dirty());

        // 2. Window close / quit requests defer when dirty, close when clean.
        let mut close_resp = CloseResponse::Close;
        let mut quit_resp = QuitResponse::Quit;
        rt.update(|s, tx| {
            close_resp = handle_close_request(s, tx);
        });
        assert_eq!(close_resp, CloseResponse::Defer);
        rt.frame(0.0);
        assert!(rt.find("unsaved-confirm-save").is_some());

        // 3. Save saves dirty file to disk and proceeds; closing remaining clean tab works.
        click(&mut rt, "unsaved-confirm-cancel");
        rt.update(|s, tx| {
            quit_resp = handle_quit_request(s, tx);
        });
        assert_eq!(quit_resp, QuitResponse::Defer);
        rt.frame(0.0);
        click(&mut rt, "unsaved-confirm-cancel");

        close_active_tab_button(&mut rt);
        assert!(rt.find("unsaved-confirm-save").is_some());
        click(&mut rt, "unsaved-confirm-save");
        rt.state.flush_document_saves_sync();
        rt.update(|s, tx| {
            s.apply_completed_document_saves(tx);
        });
        rt.frame(0.0);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "Initial\nUpdated line\n"
        );
        assert_eq!(rt.state.tabs.len(), 1);
        assert!(!rt.state.has_unsaved_documents());

        rt.update(|s, tx| {
            close_resp = handle_close_request(s, tx);
            quit_resp = handle_quit_request(s, tx);
        });
        assert_eq!(close_resp, CloseResponse::Close);
        assert_eq!(quit_resp, QuitResponse::Quit);

        // 4. Discard closes a dirty untitled document without saving.
        click(&mut rt, "new-tab-button");
        click(&mut rt, "new-document");
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.edit.insert("Scratch");
            doc.update_dirty_flag();
        });
        rt.frame(0.0);
        close_active_tab_button(&mut rt);
        assert!(rt.find("unsaved-confirm-discard").is_some());
        click(&mut rt, "unsaved-confirm-discard");
        assert_eq!(rt.state.tabs.len(), 1);
        assert!(!rt.state.has_unsaved_documents());

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn p0_open_initial_paths_opens_multiple_cli_files_without_empty_tab() {
        let p1 = temp_markdown("cli-one", "# One\n");
        let p2 = temp_markdown("cli-two", "# Two\n");
        let mut s = State::default();
        open_initial_paths(
            &mut s,
            &[PathBuf::from("--nonexistent-flag"), p1.clone(), p2.clone()],
        );
        assert_eq!(s.tabs.len(), 2);
        assert_eq!(
            s.tabs[0].as_document().and_then(OpenDocument::path),
            Some(p1.as_path())
        );
        assert_eq!(
            s.tabs[1].as_document().and_then(OpenDocument::path),
            Some(p2.as_path())
        );
        let _ = std::fs::remove_file(&p1);
        let _ = std::fs::remove_file(&p2);
    }

    #[test]
    fn p0_save_as_binds_target_tab_deduplicates_open_tabs_and_preserves_file_on_write_error() {
        let out_a = std::env::temp_dir().join(format!("mdx-save-a-{}.md", std::process::id()));
        let path_b = temp_markdown("save-b", "Content B\n");
        let _ = std::fs::remove_file(&out_a);

        let mut rt = runtime();
        close_active_tab_button(&mut rt);

        // Tab A: untitled document with content A.
        click(&mut rt, "new-document");
        let tab_a_id = rt.state.active_tab().key_id();
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.edit.insert("Content A\n");
            doc.update_dirty_flag();
        });

        // Tab B: loaded file with content B.
        rt.update(|s, _| load_file(s, &path_b));
        let tab_b_id = rt.state.active_tab().key_id();
        rt.frame(0.0);

        // Switch back to Tab A and trigger Save As.
        rt.update(|s, tx| {
            s.select_tab_by_id(&tab_a_id);
            request_save_as(s, tx);
        });
        assert!(rt.file_dialog().is_some());

        // Switch to Tab B while Save As dialog is open!
        rt.update(|s, _| s.select_tab_by_id(&tab_b_id));
        assert_eq!(rt.state.active_tab().key_id(), tab_b_id);

        rt.resolve_file_dialog(Some(out_a.clone())).unwrap();
        rt.frame(0.0);
        rt.state.flush_document_saves_sync();
        rt.update(|s, tx| {
            s.apply_completed_document_saves(tx);
        });
        rt.frame(0.0);

        // Must have written Tab A's content, not Tab B's.
        assert_eq!(std::fs::read_to_string(&out_a).unwrap(), "Content A\n");
        assert_eq!(open_document(&rt.state).path(), Some(path_b.as_path()));

        // Saving Tab A over already-open path_b deduplicates Tab B.
        rt.update(|s, tx| {
            s.select_tab_by_id(&tab_a_id);
            request_save_as(s, tx);
        });
        rt.resolve_file_dialog(Some(path_b.clone())).unwrap();
        rt.frame(0.0);
        rt.state.flush_document_saves_sync();
        rt.update(|s, tx| {
            s.apply_completed_document_saves(tx);
        });
        rt.frame(0.0);
        assert_eq!(rt.state.tabs.len(), 1);
        assert_eq!(std::fs::read_to_string(&path_b).unwrap(), "Content A\n");

        // Failing atomic write preserves existing file contents.
        let bad_target = path_b.join("cannot-create-inside-file.md");
        rt.update(|s, _| {
            let tab_id = s.active_tab().id;
            assert!(write_document_to_path_for_tab(s, tab_id, bad_target));
        });
        rt.state.flush_document_saves_sync();
        rt.update(|s, tx| {
            assert!(s.apply_completed_document_saves(tx));
            assert!(!s.errors.is_empty());
        });
        assert_eq!(std::fs::read_to_string(&path_b).unwrap(), "Content A\n");

        let _ = std::fs::remove_file(&out_a);
        let _ = std::fs::remove_file(&path_b);
    }

    #[test]
    fn p0_window_size_and_maximized_persist_debounced_and_restore_on_startup() {
        let dir = std::env::temp_dir().join(format!("mdx-win-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg_path = dir.join("config.json");

        let env = Env {
            system_dark: false,
            scale: 2.0,
        };
        let mut rt = Runtime::new(State::default(), view, DEFAULT_WINDOW_SIZE, env);
        rt.update(|s, tx| s.load_config(cfg_path.clone(), Some(tx)));
        rt.frame(0.0);

        // Initial default size sync should not schedule a write.
        rt.update(|s, tx| {
            let changed = handle_window_placement(
                s,
                WindowPlacement {
                    content_size: (2560, 1600),
                    scale: 2.0,
                    ..Default::default()
                },
                tx,
            );
            assert!(!changed);
        });
        assert_eq!(rt.state.window_size, Some(DEFAULT_WINDOW_SIZE));
        assert!(rt.state.window_config_save_at.is_none());
        assert!(settings::load_config_from(&cfg_path).is_missing());

        // Dragging resize across multiple frames within 0.5s debounces disk writes.
        rt.frame(0.2);
        rt.update(|s, tx| {
            assert!(!handle_window_placement(
                s,
                WindowPlacement {
                    content_size: (2100, 1350), // scale 1.5 -> (1400, 900)
                    scale: 1.5,
                    ..Default::default()
                },
                tx,
            ));
        });
        assert_eq!(rt.state.window_size, Some((1400.0, 900.0)));
        assert!(rt.state.window_config_save_at.is_some());

        rt.frame(0.3);
        rt.update(|s, tx| {
            poll_app(s, tx.clock(), tx);
        });
        assert!(rt.state.window_config_save_at.is_some());
        assert!(settings::load_config_from(&cfg_path).is_missing());

        // Another resize resets the debounce timer.
        rt.update(|s, tx| {
            assert!(!handle_window_placement(
                s,
                WindowPlacement {
                    content_size: (3000, 1900), // scale 2.0 -> (1500, 950)
                    scale: 2.0,
                    ..Default::default()
                },
                tx,
            ));
        });
        rt.frame(0.3);
        rt.update(|s, tx| {
            poll_app(s, tx.clock(), tx);
        });
        assert!(settings::load_config_from(&cfg_path).is_missing());

        // Advancing past debounce flushes to disk.
        rt.frame(0.25);
        rt.update(|s, tx| {
            poll_app(s, tx.clock(), tx);
        });
        assert!(rt.state.window_config_save_at.is_none());
        rt.state.flush_config_sync();
        let saved = settings::load_config_from(&cfg_path)
            .into_loaded()
            .expect("debounced config saved");
        assert_eq!(saved.window_width, Some(1500.0));
        assert_eq!(saved.window_height, Some(950.0));
        assert!(!saved.window_maximized);
        assert_eq!(
            startup_window_config(Some(&saved)),
            ((1500.0, 950.0), false)
        );

        // Maximizing without OS restore rect keeps the last normal window size.
        rt.update(|s, tx| {
            handle_window_placement(
                s,
                WindowPlacement {
                    content_size: (3840, 2100),
                    scale: 2.0,
                    maximized: true,
                    restore: None,
                    ..Default::default()
                },
                tx,
            );
        });
        assert_eq!(rt.state.window_size, Some((1500.0, 950.0)));
        assert!(rt.state.window_maximized);

        // Maximizing with Windows restore rect adopts its logical restored size.
        rt.update(|s, tx| {
            handle_window_placement(
                s,
                WindowPlacement {
                    content_size: (3840, 2100),
                    scale: 2.0,
                    maximized: true,
                    restore: Some(((100, 100), (2640, 1720))),
                    ..Default::default()
                },
                tx,
            );
        });
        assert_eq!(rt.state.window_size, Some((1320.0, 860.0)));
        assert!(rt.state.window_maximized);

        // Minimizing (0x0) or entering full screen must not clobber saved bounds or maximized flag.
        rt.update(|s, tx| {
            handle_window_placement(
                s,
                WindowPlacement {
                    content_size: (0, 0),
                    scale: 2.0,
                    minimized: true,
                    maximized: false,
                    ..Default::default()
                },
                tx,
            );
            handle_window_placement(
                s,
                WindowPlacement {
                    content_size: (3840, 2160),
                    scale: 2.0,
                    full_screen: true,
                    maximized: false,
                    ..Default::default()
                },
                tx,
            );
        });
        assert_eq!(rt.state.window_size, Some((1320.0, 860.0)));
        assert!(rt.state.window_maximized);

        rt.frame(0.55);
        rt.update(|s, tx| {
            poll_app(s, tx.clock(), tx);
        });
        rt.state.flush_config_sync();
        let saved_max = settings::load_config_from(&cfg_path)
            .into_loaded()
            .expect("maximized config saved");
        assert_eq!(
            startup_window_config(Some(&saved_max)),
            ((1320.0, 860.0), true)
        );

        // Restoring back to a normal window clears window_maximized.
        rt.update(|s, tx| {
            handle_window_placement(
                s,
                WindowPlacement {
                    content_size: (2400, 1500),
                    scale: 2.0,
                    maximized: false,
                    ..Default::default()
                },
                tx,
            );
        });
        assert_eq!(rt.state.window_size, Some((1200.0, 750.0)));
        assert!(!rt.state.window_maximized);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wayland_geometry_samples_and_window_size_sanitization() {
        let env = Env {
            system_dark: false,
            scale: 1.0,
        };
        let mut rt = Runtime::new(State::default(), view, DEFAULT_WINDOW_SIZE, env);
        rt.frame(0.0);

        rt.update(|s, tx| {
            s.config_path = Some(std::env::temp_dir().join("mdx-unused-wayland-test.json"));
            s.record_window_geometry_sample((1366, 768), 1.0, false, false, tx);
            assert_eq!(s.window_size, Some((1366.0, 768.0)));
            assert!(!s.window_maximized);

            // Maximizing preserves normal logical size and records maximized state.
            s.record_window_geometry_sample((2560, 1440), 1.0, true, false, tx);
            assert_eq!(s.window_size, Some((1366.0, 768.0)));
            assert!(s.window_maximized);

            // Full screen and zero sizes are ignored.
            s.record_window_geometry_sample((2560, 1440), 1.0, false, true, tx);
            s.record_window_geometry_sample((0, 0), 1.0, false, false, tx);
            assert_eq!(s.window_size, Some((1366.0, 768.0)));
            assert!(s.window_maximized);
        });

        assert_eq!(sanitize_window_size(None, Some(800.0)), None);
        assert_eq!(sanitize_window_size(Some(1000.0), None), None);
        assert_eq!(sanitize_window_size(Some(-10.0), Some(800.0)), None);
        assert_eq!(sanitize_window_size(Some(0.0), Some(800.0)), None);
        assert_eq!(sanitize_window_size(Some(f32::NAN), Some(800.0)), None);
        assert_eq!(
            sanitize_window_size(Some(1000.0), Some(f32::INFINITY)),
            None
        );
        assert_eq!(
            sanitize_window_size(Some(300.0), Some(200.0)),
            Some(MIN_WINDOW_SIZE)
        );
        assert_eq!(
            sanitize_window_size(Some(25_000.0), Some(30_000.0)),
            Some(MAX_WINDOW_SIZE)
        );

        let invalid_cfg = settings::PersistedConfig {
            window_width: Some(-100.0),
            window_height: Some(700.0),
            window_maximized: true,
            ..Default::default()
        };
        assert_eq!(
            startup_window_config(Some(&invalid_cfg)),
            (DEFAULT_WINDOW_SIZE, true)
        );
        assert_eq!(startup_window_config(None), (DEFAULT_WINDOW_SIZE, false));
    }

    #[test]
    fn p0_upgrade_changelog_dialog_shows_once_fits_viewports_and_dismisses() {
        let dir = std::env::temp_dir().join(format!("mdx-changelog-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg_path = dir.join("config.json");

        let pending = updater::PendingChangelog {
            from_version: Some("0.1.2".to_owned()),
            version: "0.2.0".to_owned(),
            tag: "v0.2.0".to_owned(),
            notes: "## What's New\n\n- Remember window size\n- Show changelog after upgrade\n\n```rust\nprintln!(\"hello\");\n```".to_owned(),
            html_url: "https://github.com/kurerere/mdx/releases/tag/v0.2.0".to_owned(),
        };
        let initial_cfg = settings::PersistedConfig {
            last_seen_version: Some("0.1.2".to_owned()),
            pending_changelog: Some(pending.clone()),
            ..Default::default()
        };
        settings::save_config_to(&cfg_path, &initial_cfg).expect("save initial config");

        for vp in [DEFAULT_WINDOW_SIZE, MIN_WINDOW_SIZE] {
            let mut state = State::default();
            state.load_config(cfg_path.clone(), None);
            let mut rt = Runtime::new(
                state,
                view,
                vp,
                Env {
                    system_dark: false,
                    scale: 2.0,
                },
            );
            rt.update(|s, tx| {
                if vp == DEFAULT_WINDOW_SIZE {
                    match s.consume_startup_changelog("0.2.0") {
                        updater::StartupChangelogAction::ShowImmediate(changelog) => {
                            s.updater.show_changelog(changelog, tx);
                        }
                        other => panic!("expected ShowImmediate, got {other:?}"),
                    }
                } else {
                    s.updater.show_changelog(pending.clone(), tx);
                }
            });
            rt.frame(1.0 / 60.0);

            let dialog = element_info(&rt, "changelog-dialog");
            assert_in_viewport(&dialog, vp);
            assert!(rt.find("changelog-notes").is_some());
            assert!(rt.find("changelog-open-release").is_some());
            assert!(rt.find("changelog-dismiss").is_some());

            // Shortcuts must be suppressed while changelog dialog is open.
            rt.update(|s, tx| {
                let intercepted = handle_key(
                    s,
                    &KeyEvent {
                        key: Key::Text(",".into()),
                        mods: Mods {
                            cmd: true,
                            ..Mods::default()
                        },
                    },
                    tx,
                );
                assert!(!intercepted);
                assert!(s.settings.is_none());
            });

            click(&mut rt, "changelog-dismiss");
            rt.frame(1.0 / 60.0);
            assert!(rt.find("changelog-dialog").is_none());
            assert!(!rt.state.updater.has_open_dialog());
        }

        // Persisted state should have cleared pending_changelog and updated last_seen_version.
        let reloaded_cfg = settings::load_config_from(&cfg_path)
            .into_loaded()
            .expect("reload config");
        assert_eq!(reloaded_cfg.last_seen_version.as_deref(), Some("0.2.0"));
        assert_eq!(reloaded_cfg.pending_changelog, None);

        // Next launch on the same version must not show changelog again.
        let mut second_launch = State::default();
        second_launch.load_config(cfg_path.clone(), None);
        assert_eq!(
            second_launch.consume_startup_changelog("0.2.0"),
            updater::StartupChangelogAction::None
        );

        // External upgrade (without pending_changelog) returns FetchRemoteTag and respects active dialogs.
        let ext_cfg = settings::PersistedConfig {
            last_seen_version: Some("0.1.2".to_owned()),
            pending_changelog: None,
            ..Default::default()
        };
        settings::save_config_to(&cfg_path, &ext_cfg).expect("save external upgrade config");
        let mut rt_ext = Runtime::new(
            State::default(),
            view,
            DEFAULT_WINDOW_SIZE,
            Env {
                system_dark: false,
                scale: 2.0,
            },
        );
        rt_ext.update(|s, tx| {
            s.load_config(cfg_path.clone(), Some(tx));
            assert_eq!(
                s.consume_startup_changelog("0.2.0"),
                updater::StartupChangelogAction::FetchRemoteTag {
                    from_version: "0.1.2".to_owned(),
                    version: "0.2.0".to_owned(),
                    tag: "v0.2.0".to_owned(),
                }
            );
            // Does not override an already open updater dialog.
            s.updater.set_available(scene_release_info());
            s.updater.dialog = Some(updater::UpdateDialogKind::ConfirmUpdate);
            s.updater.show_changelog_if_idle(pending.clone(), tx);
            assert!(s.updater.changelog.is_none());

            // Shows when idle.
            s.updater.dialog = None;
            s.updater.show_changelog_if_idle(pending.clone(), tx);
            assert_eq!(s.updater.changelog, Some(pending.clone()));
        });

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn large_document_hot_paths_use_prefix_offsets_incremental_heading_and_deferred_dirty() {
        let mut md = String::new();
        for i in 0..250 {
            md.push_str(&format!("# Heading {i}\n\nParagraph body {i} line.\n\n"));
        }
        let mut doc = OpenDocument::file(md, PathBuf::from("large.md"));
        assert_eq!(doc.blocks.len(), 500);
        assert_eq!(doc.cached_row_offsets.len(), 501);
        let mut expected_sum = 0.0f32;
        for (i, h) in doc.cached_row_heights.iter().enumerate() {
            assert!((doc.cached_row_offsets[i] - expected_sum).abs() < 0.001);
            expected_sum += *h;
        }
        assert!((doc.cached_row_offsets[500] - expected_sum).abs() < 0.001);

        let target_id = doc.blocks.id_at(100).unwrap();
        let initial_struct_rev = doc.structure_rev;
        if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(target_id) {
            edit.text.push_str(" Updated");
        }
        doc.bump_block_rev(target_id);
        doc.refresh_single_block_metadata(target_id);
        doc.mark_blocks_modified();

        assert!(doc.is_dirty());
        assert!(doc.dirty_reconcile_pending);
        assert!(doc.structure_rev > initial_struct_rev);
        assert_eq!(doc.cached_headings[50].text, "Heading 50 Updated");

        doc.canvas_y = TITLEBAR_HEIGHT - doc.cached_row_offsets[100] - 10.0;
        assert!(doc.update_active_heading_from_scroll());
        assert_eq!(
            doc.active_heading.as_deref(),
            Some(doc.cached_headings[50].key.as_str())
        );

        let mut st = State {
            tabs: vec![Tab::document(1, doc)],
            active: 0,
            ..Default::default()
        };
        let mut tx = Tx::default();
        poll_app(&mut st, 1.0, &mut tx);
        assert!(open_document(&st).dirty_reconcile_pending);
        poll_app(&mut st, 1.0 + DIRTY_RECONCILE_DEBOUNCE_SECS + 0.05, &mut tx);
        assert!(!open_document(&st).dirty_reconcile_pending);
        assert!(open_document(&st).is_dirty());
    }

    #[test]
    fn async_dirty_reconcile_preview_and_source_lf_and_crlf() {
        for (line_sep, expected_ending) in [("\n", LineEnding::Lf), ("\r\n", LineEnding::CrLf)] {
            // 1. Large Preview document (> 64 blocks): edit then manually revert back to saved.
            let mut md = String::new();
            for i in 0..80 {
                if i > 0 {
                    md.push_str(line_sep);
                    md.push_str(line_sep);
                }
                md.push_str(&format!("# Heading {i}"));
            }
            md.push_str(line_sep);
            let mut doc = OpenDocument::file(md, PathBuf::from("large-preview.md"));
            assert_eq!(doc.line_ending, expected_ending);
            assert!(!doc.is_dirty());

            let target_id = doc.blocks.id_at(10).unwrap();
            if let Some(EditorBlock::Rich { edit, .. }) =
                doc.blocks.materialize_by_id_mut(target_id)
            {
                edit.text.push_str(" extra");
            }
            doc.mark_blocks_modified();
            assert!(doc.is_dirty());
            assert!(doc.dirty_reconcile_pending);

            // Manually revert the text without undo so saved_rev != Some(edit_rev).
            if let Some(EditorBlock::Rich { edit, .. }) =
                doc.blocks.materialize_by_id_mut(target_id)
            {
                edit.text.truncate(edit.text.len() - " extra".len());
            }
            doc.mark_blocks_modified();
            assert!(doc.is_dirty());
            assert!(doc.dirty_reconcile_pending);

            let mut st = State {
                tabs: vec![Tab::document(1, doc)],
                active: 0,
                ..Default::default()
            };
            let mut tx = Tx::default();
            poll_app(&mut st, 1.0, &mut tx);
            assert!(open_document(&st).dirty_reconcile_pending);

            // Debounce expires -> dispatched to background worker.
            poll_app(&mut st, 1.0 + DIRTY_RECONCILE_DEBOUNCE_SECS + 0.05, &mut tx);
            assert!(!open_document(&st).dirty_reconcile_pending);
            assert!(st.dirty_worker.has_worker());

            // Wait for worker completion and poll to apply result.
            st.dirty_worker.flush();
            let flipped = poll_app(&mut st, 1.0 + DIRTY_RECONCILE_DEBOUNCE_SECS + 0.1, &mut tx);
            assert!(
                flipped,
                "dirty flag should flip back to false for {expected_ending:?}"
            );
            assert!(!open_document(&st).is_dirty());
            assert_eq!(
                open_document(&st).saved_rev,
                Some(open_document(&st).edit_rev)
            );
            assert!(open_document(&st).dirty_reconcile_in_flight.is_none());

            // 2. Large Source document (> 8 KiB): edit, stay dirty, then revert and become clean.
            let mut src = String::new();
            for i in 0..400 {
                src.push_str(&format!(
                    "Line {i:03} with enough content to exceed 8 KiB.{line_sep}"
                ));
            }
            assert!(src.len() > INLINE_FINGERPRINT_MAX_BYTES);
            let mut sdoc = OpenDocument::file(src, PathBuf::from("large-source.md"));
            sdoc.switch_to_source();
            assert_eq!(sdoc.line_ending, expected_ending);
            assert!(!sdoc.is_dirty());

            sdoc.edit.text.push_str("modified");
            sdoc.mark_source_modified();
            assert!(sdoc.is_dirty());
            assert_eq!(
                sdoc.dirty_reconcile_pending,
                expected_ending == LineEnding::CrLf
            );

            let mut st2 = State {
                tabs: vec![Tab::document(2, sdoc)],
                active: 0,
                ..Default::default()
            };
            let mut tx2 = Tx::default();
            poll_app(&mut st2, 2.0, &mut tx2);
            poll_app(
                &mut st2,
                2.0 + DIRTY_RECONCILE_DEBOUNCE_SECS + 0.05,
                &mut tx2,
            );
            st2.dirty_worker.flush();
            let flipped_dirty = poll_app(
                &mut st2,
                2.0 + DIRTY_RECONCILE_DEBOUNCE_SECS + 0.1,
                &mut tx2,
            );
            assert!(!flipped_dirty, "still dirty, so no flip");
            assert!(open_document(&st2).is_dirty());

            // Now revert source edit manually.
            {
                let d = open_document_mut(&mut st2);
                let len = d.edit.text.len();
                d.edit.text.truncate(len - "modified".len());
                d.mark_source_modified();
            }
            poll_app(&mut st2, 3.0, &mut tx2);
            poll_app(
                &mut st2,
                3.0 + DIRTY_RECONCILE_DEBOUNCE_SECS + 0.05,
                &mut tx2,
            );
            st2.dirty_worker.flush();
            let flipped_clean = poll_app(
                &mut st2,
                3.0 + DIRTY_RECONCILE_DEBOUNCE_SECS + 0.1,
                &mut tx2,
            );
            assert!(flipped_clean);
            assert!(!open_document(&st2).is_dirty());
            assert_eq!(
                open_document(&st2).saved_rev,
                Some(open_document(&st2).edit_rev)
            );
        }
    }

    #[test]
    fn async_dirty_reconcile_undo_back_to_saved_and_sync_close_check() {
        let mut md = String::new();
        for i in 0..80 {
            if i > 0 {
                md.push_str("\n\n");
            }
            md.push_str(&format!("# Heading {i}"));
        }
        md.push('\n');
        let mut doc = OpenDocument::file(md, PathBuf::from("large-undo.md"));
        let target_id = doc.blocks.id_at(5).unwrap();
        doc.ensure_edit_snapshot(target_id, None);
        if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(target_id) {
            edit.text.push_str(" Changed");
        }
        doc.mark_blocks_modified();
        doc.commit_edit_snapshot(target_id, None, false);
        assert!(doc.is_dirty());
        assert!(doc.dirty_reconcile_pending);

        // Undo back to saved clears dirty immediately without needing async worker.
        let mut tx = Tx::default();
        assert!(doc.apply_undo(&mut tx));
        assert!(!doc.is_dirty());
        assert!(!doc.dirty_reconcile_pending);
        assert!(doc.dirty_reconcile_in_flight.is_none());

        // Redo marks dirty again.
        assert!(doc.apply_redo(&mut tx));
        assert!(doc.is_dirty());
        assert!(doc.dirty_reconcile_pending);

        // Revert manually, dispatch async reconcile, then immediately invoke
        // reconcile_all_dirty_flags() before draining worker results to verify
        // close/quit confirmation (`dirty_tabs_for`) is synchronously accurate.
        if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(target_id) {
            edit.text.truncate(edit.text.len() - " Changed".len());
        }
        doc.mark_blocks_modified();
        let mut st = State {
            tabs: vec![Tab::document(1, doc)],
            active: 0,
            ..Default::default()
        };
        poll_app(&mut st, 1.0, &mut tx);
        poll_app(&mut st, 1.0 + DIRTY_RECONCILE_DEBOUNCE_SECS + 0.05, &mut tx);
        // Even if the async job is in-flight, reconcile_all_dirty_flags resolves accurately.
        st.reconcile_all_dirty_flags();
        assert!(
            st.dirty_tabs_for(UnsavedConfirmAction::CloseTab(1))
                .is_empty()
        );
        assert!(!open_document(&st).is_dirty());
        assert!(!open_document(&st).needs_dirty_reconcile());
    }

    #[test]
    fn async_dirty_reconcile_discards_stale_results_and_coalesces_worker() {
        let mut md = String::new();
        for i in 0..80 {
            if i > 0 {
                md.push_str("\n\n");
            }
            md.push_str(&format!("Paragraph {i}"));
        }
        md.push('\n');
        let mut doc = OpenDocument::file(md, PathBuf::from("stale.md"));
        let target_id = doc.blocks.id_at(0).unwrap();

        // Edit then revert so the dispatched snapshot matches saved_fingerprint.
        if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(target_id) {
            edit.text.push_str(" tmp");
        }
        doc.mark_blocks_modified();
        if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(target_id) {
            edit.text.truncate(edit.text.len() - " tmp".len());
        }
        doc.mark_blocks_modified();

        let mut st = State {
            tabs: vec![Tab::document(1, doc)],
            active: 0,
            ..Default::default()
        };
        let mut tx = Tx::default();
        poll_app(&mut st, 1.0, &mut tx);
        // Dispatch snapshot for edit_rev = 2 (which is actually clean).
        poll_app(&mut st, 1.0 + DIRTY_RECONCILE_DEBOUNCE_SECS + 0.05, &mut tx);
        let (dispatched_rev, dispatched_gen) = open_document(&st)
            .dirty_reconcile_in_flight
            .expect("job should be in flight");
        st.dirty_worker.flush();

        // Before applying the completed result, a newer edit arrives!
        {
            let d = open_document_mut(&mut st);
            if let Some(EditorBlock::Rich { edit, .. }) = d.blocks.materialize_by_id_mut(target_id)
            {
                edit.text.push_str(" newer");
            }
            d.mark_blocks_modified();
        }
        assert!(open_document(&st).edit_rev > dispatched_rev);

        // Applying the stale completed result must be discarded and keep doc dirty.
        assert!(!st.apply_completed_dirty_reconciles());
        assert!(open_document(&st).is_dirty());
        assert!(open_document(&st).dirty_reconcile_pending);

        // Generation guard: even if a stale result somehow arrives with the same edit_rev
        // but an older generation (e.g. after undo + different edit), it must be discarded.
        {
            let d = open_document_mut(&mut st);
            let cur_rev = d.edit_rev;
            let saved_fp = d.saved_fingerprint;
            assert!(!d.apply_dirty_fingerprint(cur_rev, dispatched_gen, saved_fp));
            assert!(d.is_dirty());
        }

        // Bounded/coalesced worker: enqueueing many rapid jobs for the same tab uses a single worker.
        let before_completed = st.dirty_worker.jobs_completed();
        for i in 0..20u64 {
            st.dirty_worker.enqueue(DirtyReconcileJob {
                tab_id: 999,
                edit_rev: i + 1,
                generation: i + 1,
                snapshot: FingerprintSnapshot::Source {
                    text: std::sync::Arc::from(format!("snapshot {i}")),
                    line_ending: LineEnding::Lf,
                },
                wake_handle: None,
            });
        }
        st.dirty_worker.flush();
        assert!(st.dirty_worker.has_worker());
        assert!(st.dirty_worker.jobs_completed() > before_completed);
        let results = st.dirty_worker.drain_completed();
        assert!(!results.is_empty());
        assert_eq!(results.last().unwrap().edit_rev, 20);
    }

    fn large_dirty_reconcile_doc(
        path: Option<PathBuf>,
        revert_to_saved: bool,
        in_flight: bool,
    ) -> OpenDocument {
        let mut md = String::new();
        for i in 0..80 {
            if i > 0 {
                md.push_str("\n\n");
            }
            md.push_str(&format!("# Heading {i}"));
        }
        md.push('\n');
        let mut doc = match path {
            Some(path) => OpenDocument::file(md, path),
            None => {
                let mut d = OpenDocument::blank();
                d.mode = DocumentMode::Source;
                d.line_ending = LineEnding::CrLf;
                d.edit.text = md.repeat(10);
                d.mark_source_modified();
                if in_flight {
                    let _ = d.prepare_async_dirty_reconcile();
                }
                assert!(d.needs_dirty_reconcile());
                return d;
            }
        };
        let target_id = doc.blocks.id_at(0).unwrap();
        if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(target_id) {
            edit.text.push_str(" Changed");
        }
        doc.mark_blocks_modified();
        if revert_to_saved {
            if let Some(EditorBlock::Rich { edit, .. }) =
                doc.blocks.materialize_by_id_mut(target_id)
            {
                edit.text.truncate(edit.text.len() - " Changed".len());
            }
            doc.mark_blocks_modified();
        }
        if in_flight {
            let _ = doc.prepare_async_dirty_reconcile();
        }
        assert!(doc.needs_dirty_reconcile());
        doc
    }

    fn attach_open_other_window(st: &mut State, key: &str, tabs: Vec<Tab>) {
        st.other_windows
            .insert(key.to_owned(), windows::WindowSlot::with_tabs(tabs, 0));
        st.window_meta.insert(
            key.to_owned(),
            windows::WindowMeta {
                open: true,
                ..Default::default()
            },
        );
    }

    #[test]
    fn scoped_dirty_reconcile_close_tab_by_id_and_edge_cases() {
        // 1. Closing a reverted-to-saved tab reconciles only that tab and closes it immediately,
        //    leaving unrelated pending/in-flight tabs in self.tabs and other_windows untouched.
        let mut st = State {
            tabs: vec![
                Tab::document(
                    1,
                    large_dirty_reconcile_doc(Some(PathBuf::from("close-clean.md")), true, false),
                ),
                Tab::document(
                    2,
                    large_dirty_reconcile_doc(Some(PathBuf::from("bg-pending.md")), false, false),
                ),
                Tab::document(
                    3,
                    large_dirty_reconcile_doc(Some(PathBuf::from("bg-inflight.md")), false, true),
                ),
            ],
            active: 0,
            ..Default::default()
        };
        attach_open_other_window(
            &mut st,
            "win-2",
            vec![
                Tab::document(
                    10,
                    large_dirty_reconcile_doc(
                        Some(PathBuf::from("other-pending.md")),
                        false,
                        false,
                    ),
                ),
                Tab::document(
                    11,
                    large_dirty_reconcile_doc(
                        Some(PathBuf::from("other-inflight.md")),
                        false,
                        true,
                    ),
                ),
            ],
        );

        let key1 = st.tabs[0].key_id();
        st.request_close_tab_by_id(&key1);
        assert!(st.unsaved_confirm.is_none());
        assert_eq!(st.tabs.len(), 2);
        assert_eq!(st.tabs[0].id, 2);
        assert_eq!(st.tabs[1].id, 3);
        assert!(st.tabs[0].as_document().unwrap().needs_dirty_reconcile());
        assert!(st.tabs[1].as_document().unwrap().needs_dirty_reconcile());
        let other = &st.other_windows["win-2"];
        assert!(other.tabs[0].as_document().unwrap().needs_dirty_reconcile());
        assert!(other.tabs[1].as_document().unwrap().needs_dirty_reconcile());

        // 2. Closing a truly dirty tab reconciles only that tab and opens the unsaved prompt.
        let key2 = st.tabs[0].key_id();
        st.request_close_tab_by_id(&key2);
        assert_eq!(st.unsaved_confirm, Some(UnsavedConfirmAction::CloseTab(2)));
        assert!(!st.tabs[0].as_document().unwrap().needs_dirty_reconcile());
        assert!(st.tabs[0].as_document().unwrap().is_dirty());
        assert!(st.tabs[1].as_document().unwrap().needs_dirty_reconcile());
        let other = &st.other_windows["win-2"];
        assert!(other.tabs[0].as_document().unwrap().needs_dirty_reconcile());
        assert!(other.tabs[1].as_document().unwrap().needs_dirty_reconcile());

        // 3. Missing tab ID returns early without draining completed reconciles or hashing.
        st.unsaved_confirm = None;
        let (edit_rev, generation, snapshot) = st.tabs[1]
            .as_document_mut()
            .unwrap()
            .prepare_async_dirty_reconcile();
        st.dirty_worker.enqueue(DirtyReconcileJob {
            tab_id: 3,
            edit_rev,
            generation,
            snapshot,
            wake_handle: None,
        });
        st.dirty_worker.flush();
        st.request_close_tab_by_id("tab-9999");
        assert!(st.tabs[1].as_document().unwrap().needs_dirty_reconcile());
        st.apply_completed_dirty_reconciles();
        assert!(!st.tabs[1].as_document().unwrap().needs_dirty_reconcile());

        // 4. Closing a single empty tab produces an empty affected list and hashes nothing.
        let mut empty_st = State {
            tabs: vec![Tab::empty(1)],
            active: 0,
            ..Default::default()
        };
        attach_open_other_window(
            &mut empty_st,
            "win-2",
            vec![Tab::document(
                20,
                large_dirty_reconcile_doc(Some(PathBuf::from("other-empty.md")), true, false),
            )],
        );
        let empty_key = empty_st.tabs[0].key_id();
        empty_st.request_close_tab_by_id(&empty_key);
        assert!(
            empty_st.other_windows["win-2"].tabs[0]
                .as_document()
                .unwrap()
                .needs_dirty_reconcile()
        );
    }

    #[test]
    fn scoped_dirty_reconcile_bulk_tab_close_actions() {
        // CloseOtherTabs: anchor tab and other_windows keep needs_dirty_reconcile() == true.
        let mut st = State {
            tabs: vec![
                Tab::document(
                    1,
                    large_dirty_reconcile_doc(Some(PathBuf::from("left-clean.md")), true, false),
                ),
                Tab::document(
                    2,
                    large_dirty_reconcile_doc(Some(PathBuf::from("anchor.md")), false, false),
                ),
                Tab::document(
                    3,
                    large_dirty_reconcile_doc(Some(PathBuf::from("right-dirty.md")), false, true),
                ),
            ],
            active: 1,
            ..Default::default()
        };
        attach_open_other_window(
            &mut st,
            "win-2",
            vec![Tab::document(
                10,
                large_dirty_reconcile_doc(Some(PathBuf::from("other-win.md")), false, true),
            )],
        );
        let anchor_key = st.tabs[1].key_id();
        st.request_close_other_tabs(&anchor_key);
        assert_eq!(
            st.unsaved_confirm,
            Some(UnsavedConfirmAction::CloseOtherTabs(2))
        );
        // Affected tabs (1 and 3) were reconciled; anchor tab (2) and other_windows (10) were not.
        assert!(!st.tabs[0].as_document().unwrap().needs_dirty_reconcile());
        assert!(!st.tabs[0].as_document().unwrap().is_dirty());
        assert!(st.tabs[1].as_document().unwrap().needs_dirty_reconcile());
        assert!(!st.tabs[2].as_document().unwrap().needs_dirty_reconcile());
        assert!(st.tabs[2].as_document().unwrap().is_dirty());
        assert!(
            st.other_windows["win-2"].tabs[0]
                .as_document()
                .unwrap()
                .needs_dirty_reconcile()
        );

        // CloseTabsToLeft: only tabs strictly left of anchor are reconciled.
        let mut st_left = State {
            tabs: vec![
                Tab::document(
                    1,
                    large_dirty_reconcile_doc(Some(PathBuf::from("left-clean.md")), true, false),
                ),
                Tab::document(
                    2,
                    large_dirty_reconcile_doc(Some(PathBuf::from("anchor.md")), false, false),
                ),
                Tab::document(
                    3,
                    large_dirty_reconcile_doc(Some(PathBuf::from("right-pending.md")), false, true),
                ),
            ],
            active: 1,
            ..Default::default()
        };
        attach_open_other_window(
            &mut st_left,
            "win-2",
            vec![Tab::document(
                10,
                large_dirty_reconcile_doc(Some(PathBuf::from("other-win.md")), false, false),
            )],
        );
        let left_anchor = st_left.tabs[1].key_id();
        st_left.request_close_tabs_to_left(&left_anchor);
        assert!(st_left.unsaved_confirm.is_none());
        assert_eq!(st_left.tabs.len(), 2);
        assert_eq!(st_left.tabs[0].id, 2);
        assert_eq!(st_left.tabs[1].id, 3);
        assert!(
            st_left.tabs[0]
                .as_document()
                .unwrap()
                .needs_dirty_reconcile()
        );
        assert!(
            st_left.tabs[1]
                .as_document()
                .unwrap()
                .needs_dirty_reconcile()
        );
        assert!(
            st_left.other_windows["win-2"].tabs[0]
                .as_document()
                .unwrap()
                .needs_dirty_reconcile()
        );

        // CloseTabsToRight: only tabs strictly right of anchor are reconciled.
        let mut st_right = State {
            tabs: vec![
                Tab::document(
                    1,
                    large_dirty_reconcile_doc(Some(PathBuf::from("left-pending.md")), false, true),
                ),
                Tab::document(
                    2,
                    large_dirty_reconcile_doc(Some(PathBuf::from("anchor.md")), false, false),
                ),
                Tab::document(
                    3,
                    large_dirty_reconcile_doc(Some(PathBuf::from("right-clean.md")), true, true),
                ),
            ],
            active: 1,
            ..Default::default()
        };
        attach_open_other_window(
            &mut st_right,
            "win-2",
            vec![Tab::document(
                10,
                large_dirty_reconcile_doc(Some(PathBuf::from("other-win.md")), false, false),
            )],
        );
        let right_anchor = st_right.tabs[1].key_id();
        st_right.request_close_tabs_to_right(&right_anchor);
        assert!(st_right.unsaved_confirm.is_none());
        assert_eq!(st_right.tabs.len(), 2);
        assert_eq!(st_right.tabs[0].id, 1);
        assert_eq!(st_right.tabs[1].id, 2);
        assert!(
            st_right.tabs[0]
                .as_document()
                .unwrap()
                .needs_dirty_reconcile()
        );
        assert!(
            st_right.tabs[1]
                .as_document()
                .unwrap()
                .needs_dirty_reconcile()
        );
        assert!(
            st_right.other_windows["win-2"].tabs[0]
                .as_document()
                .unwrap()
                .needs_dirty_reconcile()
        );
    }

    #[test]
    fn scoped_dirty_reconcile_reload_active_document() {
        let mut tx = Tx::default();

        // 1. File-backed active tab that was reverted to saved reconciles to clean and reloads,
        //    leaving background tabs and other_windows untouched.
        let path = temp_markdown("scoped-reload-clean", "# Reloaded\n");
        let active_doc = large_dirty_reconcile_doc(Some(path.clone()), true, false);
        let mut st = State {
            tabs: vec![
                Tab::document(1, active_doc),
                Tab::document(
                    2,
                    large_dirty_reconcile_doc(Some(PathBuf::from("bg-pending.md")), false, false),
                ),
                Tab::document(
                    3,
                    large_dirty_reconcile_doc(Some(PathBuf::from("bg-inflight.md")), false, true),
                ),
            ],
            active: 0,
            ..Default::default()
        };
        attach_open_other_window(
            &mut st,
            "win-2",
            vec![Tab::document(
                10,
                large_dirty_reconcile_doc(Some(PathBuf::from("other-win.md")), false, true),
            )],
        );

        assert!(request_reload_active_document(&mut st, &mut tx));
        let _ = std::fs::remove_file(&path);
        assert!(st.unsaved_confirm.is_none());
        assert!(!st.tabs[0].as_document().unwrap().needs_dirty_reconcile());
        assert!(!st.tabs[0].as_document().unwrap().is_dirty());
        assert!(st.tabs[1].as_document().unwrap().needs_dirty_reconcile());
        assert!(st.tabs[2].as_document().unwrap().needs_dirty_reconcile());
        assert!(
            st.other_windows["win-2"].tabs[0]
                .as_document()
                .unwrap()
                .needs_dirty_reconcile()
        );

        // 2. Untitled active document returns true immediately without reconciling any tab.
        let mut untitled_st = State {
            tabs: vec![
                Tab::document(1, large_dirty_reconcile_doc(None, false, false)),
                Tab::document(
                    2,
                    large_dirty_reconcile_doc(Some(PathBuf::from("bg-pending.md")), false, true),
                ),
            ],
            active: 0,
            ..Default::default()
        };
        attach_open_other_window(
            &mut untitled_st,
            "win-2",
            vec![Tab::document(
                10,
                large_dirty_reconcile_doc(Some(PathBuf::from("other-win.md")), false, false),
            )],
        );

        assert!(request_reload_active_document(&mut untitled_st, &mut tx));
        assert!(untitled_st.unsaved_confirm.is_none());
        assert!(
            untitled_st.tabs[0]
                .as_document()
                .unwrap()
                .needs_dirty_reconcile()
        );
        assert!(
            untitled_st.tabs[1]
                .as_document()
                .unwrap()
                .needs_dirty_reconcile()
        );
        assert!(
            untitled_st.other_windows["win-2"].tabs[0]
                .as_document()
                .unwrap()
                .needs_dirty_reconcile()
        );
    }

    #[test]
    fn scoped_dirty_reconcile_close_window_and_quit_app() {
        let mut tx = Tx::default();

        // handle_close_request reconciles self.tabs only, leaving open other_windows untouched.
        let mut st = State {
            tabs: vec![
                Tab::document(
                    1,
                    large_dirty_reconcile_doc(Some(PathBuf::from("win1-clean.md")), true, false),
                ),
                Tab::document(
                    2,
                    large_dirty_reconcile_doc(Some(PathBuf::from("win1-clean2.md")), true, true),
                ),
            ],
            active: 0,
            ..Default::default()
        };
        attach_open_other_window(
            &mut st,
            "win-2",
            vec![
                Tab::document(
                    10,
                    large_dirty_reconcile_doc(Some(PathBuf::from("win2-pending.md")), true, false),
                ),
                Tab::document(
                    11,
                    large_dirty_reconcile_doc(Some(PathBuf::from("win2-inflight.md")), false, true),
                ),
            ],
        );

        assert_eq!(handle_close_request(&mut st, &mut tx), CloseResponse::Close);
        assert!(!st.tabs[0].as_document().unwrap().needs_dirty_reconcile());
        assert!(!st.tabs[1].as_document().unwrap().needs_dirty_reconcile());
        assert!(
            st.other_windows["win-2"].tabs[0]
                .as_document()
                .unwrap()
                .needs_dirty_reconcile()
        );
        assert!(
            st.other_windows["win-2"].tabs[1]
                .as_document()
                .unwrap()
                .needs_dirty_reconcile()
        );

        // handle_quit_request reconciles all open windows (both self.tabs and other_windows).
        assert_eq!(handle_quit_request(&mut st, &mut tx), QuitResponse::Defer);
        assert_eq!(st.unsaved_confirm, Some(UnsavedConfirmAction::QuitApp));
        assert!(
            !st.other_windows["win-2"].tabs[0]
                .as_document()
                .unwrap()
                .needs_dirty_reconcile()
        );
        assert!(
            !st.other_windows["win-2"].tabs[0]
                .as_document()
                .unwrap()
                .is_dirty()
        );
        assert!(
            !st.other_windows["win-2"].tabs[1]
                .as_document()
                .unwrap()
                .needs_dirty_reconcile()
        );
        assert!(
            st.other_windows["win-2"].tabs[1]
                .as_document()
                .unwrap()
                .is_dirty()
        );
    }

    #[test]
    fn scoped_dirty_reconcile_single_tab_close_latency_measurement() {
        let make_heavy_pending_doc = |name: &str| {
            let mut md = String::new();
            for i in 0..1500 {
                if i > 0 {
                    md.push_str("\n\n");
                }
                md.push_str(&format!(
                    "Paragraph {i}: The quick brown fox jumps over the lazy dog."
                ));
            }
            md.push('\n');
            let mut doc = OpenDocument::file(md, PathBuf::from(name));
            let target_id = doc.blocks.id_at(0).unwrap();
            if let Some(EditorBlock::Rich { edit, .. }) =
                doc.blocks.materialize_by_id_mut(target_id)
            {
                edit.text.push_str(" edited");
            }
            doc.mark_blocks_modified();
            assert!(doc.needs_dirty_reconcile());
            doc
        };

        let build_state = || {
            let mut st = State {
                tabs: vec![
                    Tab::document(
                        1,
                        OpenDocument::file("# Small\n".to_owned(), PathBuf::from("small.md")),
                    ),
                    Tab::document(2, make_heavy_pending_doc("bg-1.md")),
                    Tab::document(3, make_heavy_pending_doc("bg-2.md")),
                    Tab::document(4, make_heavy_pending_doc("bg-3.md")),
                ],
                active: 0,
                ..Default::default()
            };
            attach_open_other_window(
                &mut st,
                "win-2",
                vec![
                    Tab::document(10, make_heavy_pending_doc("win2-1.md")),
                    Tab::document(11, make_heavy_pending_doc("win2-2.md")),
                    Tab::document(12, make_heavy_pending_doc("win2-3.md")),
                ],
            );
            st
        };

        let mut baseline_st = build_state();
        let baseline_start = std::time::Instant::now();
        baseline_st.reconcile_all_dirty_flags();
        let baseline_elapsed = baseline_start.elapsed();

        let mut scoped_st = build_state();
        let close_key = scoped_st.tabs[0].key_id();
        let scoped_start = std::time::Instant::now();
        scoped_st.request_close_tab_by_id(&close_key);
        let scoped_elapsed = scoped_start.elapsed();

        eprintln!(
            "single-tab close dirty reconcile latency: full_workspace={baseline_elapsed:?}, scoped={scoped_elapsed:?}"
        );

        assert_eq!(scoped_st.tabs.len(), 3);
        for tab in &scoped_st.tabs {
            assert!(tab.as_document().unwrap().needs_dirty_reconcile());
        }
        for tab in &scoped_st.other_windows["win-2"].tabs {
            assert!(tab.as_document().unwrap().needs_dirty_reconcile());
        }
    }

    #[test]
    fn document_undo_and_redo_work_across_typing_splits_selections_slash_tables_and_source() {
        let initial = "# Title\n\nFirst para\n\nSecond para\n\n| A | B |\n|:--|:--|\n| 1 | 2 |\n";
        let path = temp_markdown("undo-redo", initial);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let send_undo = |rt: &mut Runtime<State>| {
            dispatch_key(
                rt,
                KeyEvent {
                    key: Key::Text("z".into()),
                    mods: Mods {
                        cmd: true,
                        ..Mods::default()
                    },
                },
            );
        };
        let send_redo = |rt: &mut Runtime<State>| {
            dispatch_key(
                rt,
                KeyEvent {
                    key: Key::Text("z".into()),
                    mods: Mods {
                        cmd: true,
                        shift: true,
                        ..Mods::default()
                    },
                },
            );
        };

        // 1. Typing burst in rich block -> undo -> redo -> undo clears dirty flag!
        let p1_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        click(&mut rt, &format!("rich-block-{p1_id}"));
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        for ch in ["!", "?"] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
            rt.frame(1.0 / 60.0);
        }
        assert!(open_document(&rt.state).is_dirty());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("First para!?")
        );

        send_undo(&mut rt);
        assert_eq!(open_document(&rt.state).markdown_text(), initial);
        assert!(!open_document(&rt.state).is_dirty());

        send_redo(&mut rt);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("First para!?")
        );
        assert!(open_document(&rt.state).is_dirty());

        // 2. Enter split -> undo restores block count & content -> redo splits again.
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).blocks.len(), 5);
        send_undo(&mut rt);
        assert_eq!(open_document(&rt.state).blocks.len(), 4);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("First para!?")
        );

        // 3. Multi-block selection delete -> undo -> redo.
        let p2_id = open_document(&rt.state).blocks.id_at(2).unwrap();
        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            doc.selection = Some(selection::PreviewSelection::Blocks(
                selection::MultiBlockSelection {
                    anchor: selection::DocPoint {
                        block_id: p1_id,
                        offset: 6,
                    },
                    focus: selection::DocPoint {
                        block_id: p2_id,
                        offset: 6,
                    },
                },
            ));
            doc.delete_selection(tx);
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).blocks.len(), 3);
        send_undo(&mut rt);
        assert_eq!(open_document(&rt.state).blocks.len(), 4);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("Second para")
        );

        // 4. Move, duplicate, delete, slash command -> undo restores cleanly.
        let before_struct = open_document(&rt.state).markdown_text();
        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            doc.move_block_slot(1, 3);
            doc.duplicate_editor_block(1);
            doc.delete_editor_block(2);
            let id = doc.blocks.id_at(1).unwrap();
            doc.apply_slash_command(id, SlashCommand::Heading2, Language::En, tx);
        });
        assert_ne!(open_document(&rt.state).markdown_text(), before_struct);
        for _ in 0..4 {
            send_undo(&mut rt);
        }
        assert_eq!(open_document(&rt.state).markdown_text(), before_struct);

        // 5. Table cell edit & add row -> undo -> redo.
        let tid = open_document(&rt.state).blocks.first_table_id().unwrap();
        click(&mut rt, &table::cell_key(tid, 1, 0));
        rt.key(KeyEvent {
            key: Key::Text("9".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        click(&mut rt, "table-add-row");
        assert!(open_document(&rt.state).markdown_text().contains("|  |  |"));
        send_undo(&mut rt);
        assert!(!open_document(&rt.state).markdown_text().contains("|  |  |"));
        send_undo(&mut rt);
        assert_eq!(open_document(&rt.state).markdown_text(), before_struct);
        send_undo(&mut rt);
        assert_eq!(open_document(&rt.state).markdown_text(), initial);
        assert!(!open_document(&rt.state).is_dirty());

        // 6. Source mode undo / redo.
        click(&mut rt, "mode-toggle");
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.ensure_source_snapshot();
            doc.edit.text.push_str("\nAppended line\n");
            doc.commit_source_snapshot();
        });
        assert!(open_document(&rt.state).is_dirty());
        send_undo(&mut rt);
        assert_eq!(open_document(&rt.state).markdown_text(), initial);
        assert!(!open_document(&rt.state).is_dirty());
        send_redo(&mut rt);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("Appended line")
        );
    }

    #[test]
    fn multi_block_delete_cleans_up_metadata_and_round_trips_undo_redo() {
        let md = "\
# Heading

First paragraph

```rust
let a = 1;
```

Middle paragraph

```rust
let b = 2;
```

Last paragraph

```rust
let c = 3;
```
";
        let mut doc = OpenDocument::file(md.to_owned(), PathBuf::from("batch-del.md"));
        let initial_md = doc.markdown_text();
        let initial_len = doc.blocks.len();
        assert_eq!(initial_len, 7);

        let p1_id = doc.blocks.id_at(1).unwrap();
        let code1_id = doc.blocks.id_at(2).unwrap();
        let mid_id = doc.blocks.id_at(3).unwrap();
        let code2_id = doc.blocks.id_at(4).unwrap();
        let p_last_id = doc.blocks.id_at(5).unwrap();
        let code3_id = doc.blocks.id_at(6).unwrap();

        doc.expanded_code = vec![code1_id, code2_id, code3_id];
        doc.focused_block = Some(mid_id);
        doc.active_code_block = Some(code1_id);
        doc.copied_block = Some(code2_id);

        doc.selection = Some(selection::PreviewSelection::Blocks(
            selection::MultiBlockSelection {
                anchor: selection::DocPoint {
                    block_id: p1_id,
                    offset: 5,
                },
                focus: selection::DocPoint {
                    block_id: p_last_id,
                    offset: 4,
                },
            },
        ));
        let mut tx = Tx::default();
        let focus_target = doc.delete_selection(&mut tx);

        assert_eq!(focus_target, Some((p1_id, 5)));
        assert_eq!(doc.blocks.len(), 3);
        assert_eq!(doc.focused_block, Some(p1_id));
        assert_eq!(doc.active_code_block, None);
        assert_eq!(doc.copied_block, None);
        assert_eq!(doc.expanded_code, vec![code3_id]);
        assert!(doc.markdown_text().contains("First paragraph"));
        assert!(!doc.markdown_text().contains("let a = 1;"));
        assert!(!doc.markdown_text().contains("Middle paragraph"));
        assert!(!doc.markdown_text().contains("let b = 2;"));
        assert!(doc.markdown_text().contains("let c = 3;"));

        // Undo restores original blocks and markdown; redo re-applies the deletion.
        assert!(doc.apply_undo(&mut tx));
        assert_eq!(doc.blocks.len(), initial_len);
        assert_eq!(doc.markdown_text(), initial_md);

        assert!(doc.apply_redo(&mut tx));
        assert_eq!(doc.blocks.len(), 3);
        assert!(!doc.markdown_text().contains("Middle paragraph"));

        // Adjacent rich block + uncovered non-rich block exercises the `lo > hi` guard.
        let mut adj_doc = OpenDocument::file(
            "Alpha beta\n\n```rust\nlet x = 1;\n```\n".to_owned(),
            PathBuf::from("adj.md"),
        );
        let alpha_id = adj_doc.blocks.id_at(0).unwrap();
        let code_id = adj_doc.blocks.id_at(1).unwrap();
        adj_doc.selection = Some(selection::PreviewSelection::Blocks(
            selection::MultiBlockSelection {
                anchor: selection::DocPoint {
                    block_id: alpha_id,
                    offset: 5,
                },
                focus: selection::DocPoint {
                    block_id: code_id,
                    offset: 0,
                },
            },
        ));
        adj_doc.delete_selection(&mut tx);
        assert_eq!(adj_doc.blocks.len(), 2);
        assert!(adj_doc.markdown_text().contains("let x = 1;"));

        // Direct check that splice_blocks returns drained IDs in order and cleanup_removed_blocks
        // handles empty slices without clearing live state.
        let mut store_doc =
            OpenDocument::file("A\n\nB\n\nC\n\nD\n".to_owned(), PathBuf::from("s.md"));
        let b_id = store_doc.blocks.id_at(1).unwrap();
        let c_id = store_doc.blocks.id_at(2).unwrap();
        let d_id = store_doc.blocks.id_at(3).unwrap();
        store_doc.focused_block = Some(d_id);
        store_doc.cleanup_removed_blocks(&[]);
        assert_eq!(store_doc.focused_block, Some(d_id));
        let drained = store_doc.blocks.splice_blocks(1, 2, Vec::new());
        assert_eq!(drained, vec![b_id, c_id]);
        assert_eq!(store_doc.blocks.len(), 2);
    }

    #[test]
    fn multi_line_paste_handles_empty_lines_utf8_caret_and_undo_redo() {
        let mut doc = OpenDocument::file(
            "前缀[替换]后缀\n\n尾部段落\n".to_owned(),
            PathBuf::from("paste.md"),
        );
        let initial_md = doc.markdown_text();
        let p0_id = doc.blocks.id_at(0).unwrap();
        let start_off = "前缀".len();
        let end_off = "前缀[替换]".len();

        doc.selection = Some(selection::PreviewSelection::Blocks(
            selection::MultiBlockSelection {
                anchor: selection::DocPoint {
                    block_id: p0_id,
                    offset: start_off,
                },
                focus: selection::DocPoint {
                    block_id: p0_id,
                    offset: end_off,
                },
            },
        ));
        let mut tx = Tx::default();
        let pasted = "首行\n\n中间行🚀\n尾行✨";
        assert!(doc.replace_selection_with_text(pasted, &mut tx));

        // 2 original blocks + 3 inserted blocks = 5 blocks.
        assert_eq!(doc.blocks.len(), 5);
        let text_at = |d: &OpenDocument, idx: usize| -> String {
            d.blocks
                .with_block(idx, d.focused_block, |b| {
                    b.rich_edit().map(|e| e.text.clone()).unwrap_or_default()
                })
                .unwrap_or_default()
        };
        assert_eq!(text_at(&doc, 0), "前缀首行");
        assert_eq!(text_at(&doc, 1), "");
        assert_eq!(text_at(&doc, 2), "中间行🚀");
        assert_eq!(text_at(&doc, 3), "尾行✨后缀");
        assert_eq!(text_at(&doc, 4), "尾部段落");

        let end_id = doc.blocks.id_at(3).unwrap();
        assert_eq!(doc.focused_block, Some(end_id));
        let caret = doc
            .blocks
            .with_block(3, doc.focused_block, |b| {
                b.rich_edit().map(|e| (e.anchor, e.focus))
            })
            .flatten();
        assert_eq!(caret, Some(("尾行✨".len(), "尾行✨".len())));

        // Undo restores initial markdown; redo restores pasted blocks.
        assert!(doc.apply_undo(&mut tx));
        assert_eq!(doc.blocks.len(), 2);
        assert_eq!(doc.markdown_text(), initial_md);

        assert!(doc.apply_redo(&mut tx));
        assert_eq!(doc.blocks.len(), 5);
        assert_eq!(text_at(&doc, 3), "尾行✨后缀");

        // Trailing newline produces an empty last_line with caret at 0 on the new end block.
        let p4_id = doc.blocks.id_at(4).unwrap();
        doc.selection = Some(selection::PreviewSelection::Blocks(
            selection::MultiBlockSelection {
                anchor: selection::DocPoint {
                    block_id: p4_id,
                    offset: 0,
                },
                focus: selection::DocPoint {
                    block_id: p4_id,
                    offset: "尾部".len(),
                },
            },
        ));
        assert!(doc.replace_selection_with_text("LineA\n", &mut tx));
        assert_eq!(doc.blocks.len(), 6);
        assert_eq!(text_at(&doc, 4), "LineA");
        assert_eq!(text_at(&doc, 5), "段落");
        let trailing_end_id = doc.blocks.id_at(5).unwrap();
        assert_eq!(doc.focused_block, Some(trailing_end_id));
        let trailing_caret = doc
            .blocks
            .with_block(5, doc.focused_block, |b| {
                b.rich_edit().map(|e| (e.anchor, e.focus))
            })
            .flatten();
        assert_eq!(trailing_caret, Some((0, 0)));
    }

    #[test]
    fn large_doc_batch_delete_and_paste_stay_fast_and_consistent() {
        use std::fmt::Write as _;
        use std::time::Instant;

        let block_count = 3_000;
        let delete_count = 2_500;
        let paste_lines = 1_000;

        let mut md = String::with_capacity(block_count * 24);
        for i in 0..block_count {
            let _ = writeln!(md, "Paragraph line {i}\n");
        }
        let mut doc = OpenDocument::file(md, PathBuf::from("large-batch.md"));
        assert_eq!(doc.blocks.len(), block_count);

        let start_id = doc.blocks.id_at(1).unwrap();
        let end_id = doc.blocks.id_at(1 + delete_count).unwrap();
        doc.selection = Some(selection::PreviewSelection::Blocks(
            selection::MultiBlockSelection {
                anchor: selection::DocPoint {
                    block_id: start_id,
                    offset: 4,
                },
                focus: selection::DocPoint {
                    block_id: end_id,
                    offset: 4,
                },
            },
        ));
        let mut tx = Tx::default();
        let t_del = Instant::now();
        doc.delete_selection(&mut tx);
        let del_elapsed = t_del.elapsed();
        assert_eq!(doc.blocks.len(), block_count - delete_count);
        assert!(
            del_elapsed.as_secs_f64() < 5.0,
            "batch multi-block delete took too long: {del_elapsed:?}"
        );

        assert!(doc.apply_undo(&mut tx));
        assert_eq!(doc.blocks.len(), block_count);

        let mut pasted = String::with_capacity(paste_lines * 16);
        for i in 0..paste_lines {
            if i > 0 {
                pasted.push('\n');
            }
            let _ = write!(pasted, "Pasted line {i}");
        }
        let target_id = doc.blocks.id_at(1).unwrap();
        doc.selection = Some(selection::PreviewSelection::Blocks(
            selection::MultiBlockSelection {
                anchor: selection::DocPoint {
                    block_id: target_id,
                    offset: 2,
                },
                focus: selection::DocPoint {
                    block_id: target_id,
                    offset: 6,
                },
            },
        ));
        let t_paste = Instant::now();
        assert!(doc.replace_selection_with_text(&pasted, &mut tx));
        let paste_elapsed = t_paste.elapsed();
        assert_eq!(doc.blocks.len(), block_count + paste_lines - 1);
        assert!(
            paste_elapsed.as_secs_f64() < 5.0,
            "batch multi-line paste took too long: {paste_elapsed:?}"
        );

        assert!(doc.apply_undo(&mut tx));
        assert_eq!(doc.blocks.len(), block_count);
    }

    #[test]
    fn crlf_line_endings_survive_preview_edits_and_atomic_save() {
        let crlf_initial = "# Title\r\n\r\nFirst line.\r\n\r\nSecond line.\r\n";
        let path = temp_markdown("crlf-save", crlf_initial);
        std::fs::write(&path, crlf_initial).unwrap();

        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        assert_eq!(open_document(&rt.state).line_ending, LineEnding::CrLf);
        assert!(!open_document(&rt.state).is_dirty());

        let first_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(first_id)
            {
                edit.text.push_str(" Edited.");
            }
            doc.bump_block_rev(first_id);
            doc.mark_blocks_modified();
        });
        assert!(open_document(&rt.state).is_dirty());

        rt.update(|s, _| write_document_to_path(s, path.clone()));
        assert!(!open_document(&rt.state).is_dirty());

        let saved_bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let saved_text = String::from_utf8(saved_bytes).unwrap();
        assert_eq!(
            saved_text,
            "# Title\r\n\r\nFirst line. Edited.\r\n\r\nSecond line.\r\n"
        );
        for (idx, b) in saved_text.as_bytes().iter().enumerate() {
            if *b == b'\n' {
                assert!(idx > 0 && saved_text.as_bytes()[idx - 1] == b'\r');
            }
        }
    }

    #[test]
    fn preview_find_and_replace_shortcuts_highlights_navigation_and_undo() {
        let mut long_code = String::from("```rust\n");
        for i in 0..14 {
            long_code.push_str(&format!("let line_{i} = {i};\n"));
        }
        long_code.push_str("let found = \"target\";\n```\n");

        let md = format!(
            "# Heading target\n\n\
            Normal **target** and plain Target.\n\n\
            | Col A | Col B |\n\
            |:--|:--|\n\
            | target cell | other |\n\n\
            {long_code}"
        );
        let mut rt = runtime();
        rt.update(|s, _| {
            s.open_document_in_tab(OpenDocument::file(md.clone(), PathBuf::from("find.md")));
        });
        rt.frame(1.0 / 60.0);

        let cmd_mods = Mods {
            cmd: true,
            ..Mods::default()
        };
        let cmd_shift = Mods {
            cmd: true,
            shift: true,
            ..Mods::default()
        };

        // Prefill from single-line selection inside a rich block.
        let p_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        click(&mut rt, &format!("rich-block-{p_id}"));
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(p_id) {
                edit.set_selection(7, 13); // "target"
            }
        });
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('f'),
                mods: cmd_mods,
            },
        ));
        assert!(rt.find("find-replace-bar").is_some());
        assert!(rt.find("find-input").is_some());
        assert!(rt.find("replace-input").is_none());
        assert_eq!(open_document(&rt.state).find_replace.query.text, "target");
        // Heading + bold target + plain Target + table cell + code block = 5 matches.
        assert_eq!(open_document(&rt.state).find_replace.matches.len(), 5);
        assert_eq!(open_document(&rt.state).find_replace.current, 0);

        // Ctrl+A inside find-input must not trigger preview block select-all.
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('a'),
                mods: cmd_mods,
            },
        );
        assert!(open_document(&rt.state).selection.is_none());

        // Navigate with Enter / F3 / Ctrl+G and Shift variants, wrapping around and expanding code.
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Enter,
                mods: Mods::default(),
            },
        );
        assert_eq!(open_document(&rt.state).find_replace.current, 1);

        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Function(3),
                mods: Mods::default(),
            },
        );
        assert_eq!(open_document(&rt.state).find_replace.current, 2);

        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('g'),
                mods: cmd_mods,
            },
        );
        assert_eq!(open_document(&rt.state).find_replace.current, 3);

        // Next match is in collapsed code block (index 4); navigating there auto-expands it.
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('g'),
                mods: cmd_mods,
            },
        );
        assert_eq!(open_document(&rt.state).find_replace.current, 4);
        let code_id = open_document(&rt.state).blocks.first_code_id().unwrap();
        assert!(open_document(&rt.state).expanded_code.contains(&code_id));

        // Wrap forward -> 0, then backward -> 4, then back to 1 (bold **target**).
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Function(3),
                mods: Mods::default(),
            },
        );
        assert_eq!(open_document(&rt.state).find_replace.current, 0);
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Function(3),
                mods: Mods {
                    shift: true,
                    ..Mods::default()
                },
            },
        );
        assert_eq!(open_document(&rt.state).find_replace.current, 4);
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('g'),
                mods: cmd_shift,
            },
        );
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('g'),
                mods: cmd_shift,
            },
        );
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('g'),
                mods: cmd_shift,
            },
        );
        assert_eq!(open_document(&rt.state).find_replace.current, 1);

        // Open replace row via Ctrl/Cmd+H.
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('h'),
                mods: cmd_mods,
            },
        ));
        assert!(rt.find("replace-input").is_some());
        assert!(open_document(&rt.state).find_replace.replacement.focused);

        for ch in "updated".chars() {
            rt.key(KeyEvent {
                key: Key::Text(ch.to_string()),
                mods: Mods::default(),
            });
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(
            open_document(&rt.state).find_replace.replacement.text,
            "updated"
        );

        // Single replace via Enter in replace-input preserves bold mark on match 1.
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Enter,
                mods: Mods::default(),
            },
        );
        let after_single = open_document(&rt.state).markdown_text();
        assert!(after_single.contains("**updated**"));
        assert_eq!(open_document(&rt.state).find_replace.matches.len(), 4);

        // Ctrl+Z while replace-input is focused must stay inside replace-input (not undo the document).
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('z'),
                mods: cmd_mods,
            },
        );
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("**updated**")
        );
        assert_eq!(open_document(&rt.state).find_replace.replacement.text, "");
        // Redo inside replace-input restores "updated" without touching document history.
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('z'),
                mods: cmd_shift,
            },
        );
        assert_eq!(
            open_document(&rt.state).find_replace.replacement.text,
            "updated"
        );

        // Close find bar with Esc, then undo single replace with Ctrl+Z.
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        ));
        assert!(!open_document(&rt.state).find_replace_open());
        assert!(rt.find("find-replace-bar").is_none());

        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('z'),
                mods: cmd_mods,
            },
        ));
        assert!(!open_document(&rt.state).is_dirty());

        // Re-open Replace via Ctrl/Cmd+H and test Replace All + atomic Undo / Redo.
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('h'),
                mods: cmd_mods,
            },
        ));
        assert!(open_document(&rt.state).find_replace.replace_open);
        assert_eq!(open_document(&rt.state).find_replace.matches.len(), 5);
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Enter,
                mods: cmd_mods,
            },
        );
        let after_all = open_document(&rt.state).markdown_text();
        assert!(
            !after_all.to_lowercase().contains("target"),
            "after_all={after_all:?}"
        );
        assert!(after_all.contains("**updated**"), "after_all={after_all:?}");
        assert!(after_all.contains("| updated cell |"));
        assert!(after_all.contains("let found = \"updated\";"));
        assert_eq!(open_document(&rt.state).find_replace.matches.len(), 0);

        // Esc closes bar, single Ctrl+Z reverts all 5 replacements atomically, Ctrl+Shift+Z redoes.
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('z'),
                mods: cmd_mods,
            },
        );
        assert!(!open_document(&rt.state).is_dirty());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("Heading target")
        );

        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('z'),
                mods: cmd_shift,
            },
        );
        assert!(open_document(&rt.state).is_dirty());
        assert!(
            !open_document(&rt.state)
                .markdown_text()
                .contains("Heading target")
        );
    }

    #[test]
    fn source_mode_find_replace_and_mode_switch_sync() {
        let md = "# Alpha\n\nalpha beta Alpha.\n";
        let mut rt = runtime();
        rt.update(|s, _| {
            s.open_document_in_tab(OpenDocument::file(md.to_owned(), PathBuf::from("src.md")));
        });
        rt.frame(1.0 / 60.0);

        let cmd_mods = Mods {
            cmd: true,
            ..Mods::default()
        };
        let cmd_shift = Mods {
            cmd: true,
            shift: true,
            ..Mods::default()
        };

        // Open find in Preview, then switch to Source while bar remains open.
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('f'),
                mods: cmd_mods,
            },
        );
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.find_replace.query = rune::TextEdit::new("alpha");
            doc.refresh_find_matches();
        });
        assert_eq!(open_document(&rt.state).find_replace.matches.len(), 3);

        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("/".into()),
                mods: cmd_mods,
            },
        );
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);
        assert!(open_document(&rt.state).find_replace_open());
        assert_eq!(open_document(&rt.state).find_replace.matches.len(), 3);

        // Toggle whole-word & case-sensitive, replace single, then replace all + undo.
        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            doc.find_replace.replace_open = true;
            doc.find_replace.case_sensitive = true;
            doc.find_replace.whole_word = true;
            doc.find_replace.replacement = rune::TextEdit::new("gamma");
            doc.refresh_find_matches();
            assert_eq!(doc.find_replace.matches.len(), 1);
            assert!(doc.replace_current_match(tx));
        });
        assert_eq!(
            open_document(&rt.state).edit.text,
            "# Alpha\n\ngamma beta Alpha.\n"
        );
        assert_eq!(open_document(&rt.state).find_replace.matches.len(), 0);

        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            doc.find_replace.case_sensitive = false;
            doc.refresh_find_matches();
            assert_eq!(doc.find_replace.matches.len(), 2);
            assert_eq!(doc.replace_all_matches(tx), 2);
        });
        assert_eq!(
            open_document(&rt.state).edit.text,
            "# gamma\n\ngamma beta gamma.\n"
        );

        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('z'),
                mods: cmd_mods,
            },
        );
        assert_eq!(
            open_document(&rt.state).edit.text,
            "# Alpha\n\ngamma beta Alpha.\n"
        );
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('z'),
                mods: cmd_mods,
            },
        );
        assert_eq!(open_document(&rt.state).edit.text, md);
        assert!(!open_document(&rt.state).is_dirty());
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('z'),
                mods: cmd_shift,
            },
        );
        assert_eq!(
            open_document(&rt.state).edit.text,
            "# Alpha\n\ngamma beta Alpha.\n"
        );
    }

    #[test]
    fn regex_find_and_replace_capture_groups_across_source_and_preview_with_undo_redo() {
        let md = concat!(
            "# Title item-1\n\n",
            "Prefix **item-2** and *item-300*.\n\n",
            "```rust\nlet a = \"item-4\";\n```\n\n",
            "<div>item-5</div>\n\n",
            "| Col |\n",
            "|:---|\n",
            "| item-6 |\n",
        );
        let mut rt = runtime();
        rt.update(|s, _| {
            s.open_document_in_tab(OpenDocument::file(md.to_owned(), PathBuf::from("regex.md")));
        });
        rt.frame(1.0 / 60.0);

        let cmd_mods = Mods {
            cmd: true,
            ..Mods::default()
        };
        let cmd_shift = Mods {
            cmd: true,
            shift: true,
            ..Mods::default()
        };

        // Open Replace bar via default Ctrl/Cmd+H shortcut.
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('h'),
                mods: cmd_mods,
            },
        ));
        assert!(open_document(&rt.state).find_replace_open());
        assert!(open_document(&rt.state).find_replace.replace_open);
        assert!(rt.find("find-regex-toggle").is_some());

        // Toggle regex mode via UI click.
        assert!(!open_document(&rt.state).find_replace.use_regex);
        click(&mut rt, "find-regex-toggle");
        assert!(open_document(&rt.state).find_replace.use_regex);

        // Invalid regex sets regex_error and returns zero matches without losing focus or panicking.
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.find_replace.query.focused = true;
            doc.find_replace.query.text = "(unclosed".to_owned();
            doc.refresh_find_matches();
        });
        rt.frame(1.0 / 60.0);
        assert!(open_document(&rt.state).find_replace.regex_error.is_some());
        assert!(open_document(&rt.state).find_replace.matches.is_empty());
        assert!(open_document(&rt.state).find_replace.query.focused);

        // Zero-length regex pattern returns zero matches safely.
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.find_replace.query.text = "^".to_owned();
            doc.refresh_find_matches();
        });
        assert!(open_document(&rt.state).find_replace.regex_error.is_none());
        assert!(open_document(&rt.state).find_replace.matches.is_empty());

        // Valid regex with capture groups in Preview mode across Rich, Code, Html, and TableCell.
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.find_replace.query.text = r"item-(\d+)".to_owned();
            doc.find_replace.replacement.text = "[$0:#$1]".to_owned();
            doc.refresh_find_matches();
        });
        assert!(open_document(&rt.state).find_replace.regex_error.is_none());
        assert_eq!(open_document(&rt.state).find_replace.matches.len(), 6);

        // Replace single match (heading item-1 -> [item-1:#1]); since $0 still matches item-(\d+),
        // match count remains 6 while current advances past the replacement to match index 1.
        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            assert!(doc.replace_current_match(tx));
        });
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("# Title [item-1:#1]")
        );
        assert_eq!(open_document(&rt.state).find_replace.matches.len(), 6);
        assert_eq!(open_document(&rt.state).find_replace.current, 1);

        // Undo single replace, then Replace All across all 6 matches (Rich, Code, Html, TableCell).
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('z'),
                mods: cmd_mods,
            },
        );
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("# Title item-1")
        );
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('h'),
                mods: cmd_mods,
            },
        ));
        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            doc.refresh_find_matches();
            assert_eq!(doc.find_replace.matches.len(), 6);
            assert_eq!(doc.replace_all_matches(tx), 6);
        });
        let after_preview_all = open_document(&rt.state).markdown_text();
        assert!(
            after_preview_all.contains("# Title [item-1:#1]"),
            "after_preview_all={after_preview_all:?}"
        );
        assert!(
            after_preview_all.contains("**[item-2:#2]**"),
            "after_preview_all={after_preview_all:?}"
        );
        assert!(
            after_preview_all.contains("*[item-300:#300]*"),
            "after_preview_all={after_preview_all:?}"
        );
        assert!(
            after_preview_all.contains("let a = \"[item-4:#4]\";"),
            "after_preview_all={after_preview_all:?}"
        );
        assert!(
            after_preview_all.contains("<div>[item-5:#5]</div>"),
            "after_preview_all={after_preview_all:?}"
        );
        assert!(
            after_preview_all.contains("| [item-6:#6] |"),
            "after_preview_all={after_preview_all:?}"
        );

        // Close find bar and verify undo/redo in Preview mode.
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('z'),
                mods: cmd_mods,
            },
        );
        let after_undo_all = open_document(&rt.state).markdown_text();
        assert!(after_undo_all.contains("# Title item-1"));
        assert!(after_undo_all.contains("**item-2**"));
        assert!(after_undo_all.contains("| item-6 |"));

        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('z'),
                mods: cmd_shift,
            },
        );
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("**[item-2:#2]**")
        );

        // Switch to Source mode and verify regex capture-group replace + undo/redo there as well.
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("/".into()),
                mods: cmd_mods,
            },
        );
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('h'),
                mods: cmd_mods,
            },
        ));
        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            doc.find_replace.use_regex = true;
            doc.find_replace.query.text = r"\[item-(\d+):#\d+\]".to_owned();
            doc.find_replace.replacement.text = "v$1".to_owned();
            doc.refresh_find_matches();
            assert_eq!(doc.find_replace.matches.len(), 6);
            assert_eq!(doc.replace_all_matches(tx), 6);
        });
        let source_after = open_document(&rt.state).edit.text.clone();
        assert!(
            source_after.contains("# Title v1"),
            "source_after={source_after:?}"
        );
        assert!(
            source_after.contains("**v2**"),
            "source_after={source_after:?}"
        );
        assert!(
            source_after.contains("*v300*"),
            "source_after={source_after:?}"
        );
        assert!(
            source_after.contains("| v6 |"),
            "source_after={source_after:?}"
        );

        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('z'),
                mods: cmd_mods,
            },
        );
        assert!(
            open_document(&rt.state)
                .edit
                .text
                .contains("# Title [item-1:#1]")
        );
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('z'),
                mods: cmd_shift,
            },
        );
        assert!(open_document(&rt.state).edit.text.contains("# Title v1"));
    }

    #[test]
    fn refresh_shortcut_reloads_clean_dirty_missing_and_untitled_documents() {
        let initial = "# Old Title\n\nOld body alpha.\n";
        let path = temp_markdown("refresh-reload", initial);
        std::fs::write(&path, initial).unwrap();

        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(1.0 / 60.0);

        let cmd_mods = Mods {
            cmd: true,
            ..Mods::default()
        };

        // Open outline and Find bar so we can verify both survive reload cleanly.
        rt.update(|s, _| {
            s.sidebar_open = true;
            let doc = open_document_mut(s);
            doc.find_replace.open = true;
            doc.find_replace.query = rune::TextEdit::new("alpha");
            doc.refresh_find_matches();
        });
        assert_eq!(open_document(&rt.state).find_replace.matches.len(), 1);

        // 1. Clean reload via Ctrl/Cmd+R loads updated disk contents and updates find matches.
        let disk_v2 = "# New Title\n\nUpdated body alpha and alpha.\n";
        std::fs::write(&path, disk_v2).unwrap();
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('r'),
                mods: cmd_mods,
            },
        ));
        assert!(rt.state.unsaved_confirm.is_none());
        assert!(!open_document(&rt.state).is_dirty());
        assert!(rt.state.sidebar_open);
        assert_eq!(open_document(&rt.state).markdown_text(), disk_v2);
        assert_eq!(open_document(&rt.state).find_replace.matches.len(), 2);

        // 2. Dirty document + Ctrl/Cmd+R opens reload confirmation dialog; Cancel preserves local edits.
        let first_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(first_id)
            {
                edit.text = "Unsaved local edit".to_owned();
            }
            doc.bump_block_rev(first_id);
            doc.mark_blocks_modified();
        });
        assert!(open_document(&rt.state).is_dirty());

        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('r'),
                mods: cmd_mods,
            },
        ));
        assert!(matches!(
            rt.state.unsaved_confirm,
            Some(UnsavedConfirmAction::ReloadTab(_))
        ));
        assert!(rt.find("unsaved-confirm-cancel").is_some());
        assert!(rt.find("unsaved-confirm-reload").is_some());

        click(&mut rt, "unsaved-confirm-cancel");
        assert!(rt.state.unsaved_confirm.is_none());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("Unsaved local edit")
        );

        // 3. Confirm Reload discards dirty edits and loads latest disk content (also switch to Source first).
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("/".into()),
                mods: cmd_mods,
            },
        );
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);
        let disk_v3 = "# Reloaded V3\n\nFresh content.\n";
        std::fs::write(&path, disk_v3).unwrap();
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('r'),
                mods: cmd_mods,
            },
        ));
        click(&mut rt, "unsaved-confirm-reload");
        assert!(rt.state.unsaved_confirm.is_none());
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);
        assert!(!open_document(&rt.state).is_dirty());
        assert_eq!(open_document(&rt.state).edit.text, disk_v3);

        // 4. Missing file on disk queues an error without destroying current buffer.
        let _ = std::fs::remove_file(&path);
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('r'),
                mods: cmd_mods,
            },
        ));
        assert!(!rt.state.errors.is_empty());
        assert_eq!(open_document(&rt.state).edit.text, disk_v3);

        // 5. Untitled document ignores reload gracefully without error.
        rt.state.errors.clear();
        rt.update(|s, _| open_blank_document(s));
        rt.update(|s, _| {
            open_document_mut(s).edit.text = "draft".to_owned();
        });
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('r'),
                mods: cmd_mods,
            },
        ));
        assert!(rt.state.errors.is_empty());
        assert_eq!(open_document(&rt.state).edit.text, "draft");
    }

    #[test]
    fn right_action_rail_buttons_mount_below_mode_toggle_and_trigger_find_replace_reload() {
        let initial = "# Rail Test\n\nAlpha line.\n";
        let path = temp_markdown("action-rail", initial);
        std::fs::write(&path, initial).unwrap();

        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(1.0 / 60.0);

        let vp = DEFAULT_WINDOW_SIZE;
        let toggle = element_info(&rt, "mode-toggle");
        let rail = element_info(&rt, "document-action-rail");
        let find_btn = element_info(&rt, "action-find");
        let replace_btn = element_info(&rt, "action-replace");
        let reload_btn = element_info(&rt, "action-reload");

        for info in [&toggle, &rail, &find_btn, &replace_btn, &reload_btn] {
            assert_in_viewport(info, vp);
        }
        assert!((toggle.rect[0] - find_btn.rect[0]).abs() <= 0.5);
        assert!(find_btn.rect[1] >= toggle.rect[1] + toggle.rect[3] + 4.0);
        assert!(replace_btn.rect[1] >= find_btn.rect[1] + find_btn.rect[3] + 4.0);
        assert!(reload_btn.rect[1] >= replace_btn.rect[1] + replace_btn.rect[3] + 4.0);

        // Clicking Find toggles find-only bar, without overlapping the right rail.
        click(&mut rt, "action-find");
        assert!(open_document(&rt.state).find_replace_open());
        assert!(!open_document(&rt.state).find_replace.replace_open);
        let bar = element_info(&rt, "find-replace-bar");
        assert_in_viewport(&bar, vp);
        assert!(bar.rect[0] + bar.rect[2] <= rail.rect[0] - 2.0);
        click(&mut rt, "action-find");
        assert!(!open_document(&rt.state).find_replace_open());

        // Clicking Replace toggles replace bar.
        click(&mut rt, "action-replace");
        assert!(open_document(&rt.state).find_replace_open());
        assert!(open_document(&rt.state).find_replace.replace_open);
        assert!(rt.find("replace-input").is_some());
        click(&mut rt, "action-replace");
        assert!(!open_document(&rt.state).find_replace_open());

        // Clicking Reload refreshes clean disk content.
        let updated = "# Rail Test\n\nReloaded via rail.\n";
        std::fs::write(&path, updated).unwrap();
        click(&mut rt, "action-reload");
        assert_eq!(open_document(&rt.state).markdown_text(), updated);
        let _ = std::fs::remove_file(&path);

        // On an untitled document, action-reload is disabled and clicking it is a no-op.
        rt.update(|s, _| open_blank_document(s));
        rt.frame(1.0 / 60.0);
        let reload_untitled = element_info(&rt, "action-reload");
        assert!(!reload_untitled.focusable);
        click(&mut rt, "action-reload");
        assert!(rt.state.errors.is_empty());
    }

    #[test]
    fn settings_shortcuts_page_records_detects_conflicts_persists_and_resets() {
        let dir = std::env::temp_dir().join(format!("mdx-shortcuts-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg_path = dir.join("config.json");
        let doc_path = dir.join("note.md");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&doc_path, "# Shortcuts\n\nInitial.\n").unwrap();

        let mut rt = runtime();
        rt.update(|s, tx| {
            s.load_config(cfg_path.clone(), Some(tx));
            load_file(s, &doc_path);
        });
        rt.frame(1.0 / 60.0);

        let cmd_mods = Mods {
            cmd: true,
            ..Mods::default()
        };

        // Open Settings via Ctrl/Cmd+, and navigate to Shortcuts page.
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command(','),
                mods: cmd_mods,
            },
        ));
        click(&mut rt, "settings-nav-shortcuts");
        assert!(rt.find("shortcuts-instructions").is_some());
        assert!(rt.find("shortcut-row-find").is_some());
        assert!(rt.find("shortcut-row-replace").is_some());
        assert!(rt.find("shortcut-row-reload").is_some());
        assert!(!element_info(&rt, "shortcuts-reset-all").focusable);

        // Start recording Reload shortcut and verify accessible recording label.
        click(&mut rt, "shortcut-bind-reload");
        assert_eq!(
            rt.state.settings.as_ref().unwrap().recording_shortcut,
            Some(crate::shortcuts::ShortcutAction::Reload)
        );
        let lang = rt.state.appearance.language;
        let reload_label = crate::shortcuts::ShortcutAction::Reload.label(lang);
        assert_eq!(
            element_info(&rt, "shortcut-bind-reload").label.as_deref(),
            Some(crate::i18n::shortcut_recording_label(lang, reload_label).as_str())
        );

        // Pure modifier key press stays in recording mode without showing an error.
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Modifier {
                    modifier: rune::Modifier::ControlLeft,
                    pressed: true,
                },
                mods: Mods {
                    ctrl: true,
                    ..Mods::default()
                },
            },
        ));
        assert!(rt.find("shortcut-conflict").is_none());
        assert!(rt.find("shortcut-invalid").is_none());
        assert_eq!(
            rt.state.settings.as_ref().unwrap().recording_shortcut,
            Some(crate::shortcuts::ShortcutAction::Reload)
        );

        // Attempting to bind Ctrl+F (assigned to Find) reports conflict and keeps recording.
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('f'),
                mods: cmd_mods,
            },
        ));
        assert!(rt.find("shortcut-conflict").is_some());
        assert_eq!(
            rt.state.settings.as_ref().unwrap().recording_shortcut,
            Some(crate::shortcuts::ShortcutAction::Reload)
        );
        assert_eq!(
            rt.state
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::Reload),
            "mod+r"
        );

        // Bare letter without modifier reports invalid-key error and keeps recording active.
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("k".into()),
                mods: Mods::default(),
            },
        ));
        assert!(rt.find("shortcut-conflict").is_none());
        let invalid_banner = element_info(&rt, "shortcut-invalid");
        assert_eq!(invalid_banner.role, "alert");
        assert!(!invalid_banner.focusable);
        assert_eq!(
            invalid_banner.label.as_deref(),
            Some(crate::i18n::shortcut_invalid_key_message(lang, reload_label).as_str())
        );
        assert_eq!(
            rt.state.settings.as_ref().unwrap().recording_shortcut,
            Some(crate::shortcuts::ShortcutAction::Reload)
        );
        assert_eq!(
            rt.state
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::Reload),
            "mod+r"
        );

        // Shift-only key also reports invalid-key error and keeps recording active.
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("K".into()),
                mods: Mods {
                    shift: true,
                    ..Mods::default()
                },
            },
        ));
        assert!(rt.find("shortcut-invalid").is_some());
        assert_eq!(
            rt.state.settings.as_ref().unwrap().recording_shortcut,
            Some(crate::shortcuts::ShortcutAction::Reload)
        );

        // Unmodified Tab cancels recording, clears errors, and returns false so focus can move.
        assert!(!dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Tab,
                mods: Mods::default(),
            },
        ));
        assert!(rt.state.settings.is_some());
        assert_eq!(rt.state.settings.as_ref().unwrap().recording_shortcut, None);
        assert!(rt.find("shortcut-invalid").is_none());
        assert!(rt.find("shortcut-conflict").is_none());
        let reload_caps = rt
            .state
            .shortcuts
            .keycaps(crate::shortcuts::ShortcutAction::Reload);
        assert_eq!(
            element_info(&rt, "shortcut-bind-reload").label.as_deref(),
            Some(crate::i18n::shortcut_binding_label(lang, reload_label, &reload_caps).as_str())
        );

        // Shift+Tab also cancels recording, clears errors, and returns false.
        click(&mut rt, "shortcut-bind-reload");
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("k".into()),
                mods: Mods::default(),
            },
        ));
        assert!(rt.find("shortcut-invalid").is_some());
        assert!(!dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Tab,
                mods: Mods {
                    shift: true,
                    ..Mods::default()
                },
            },
        ));
        assert_eq!(rt.state.settings.as_ref().unwrap().recording_shortcut, None);
        assert!(rt.find("shortcut-invalid").is_none());

        // Pressing Escape cancels recording, clears errors, and returns true without closing Settings.
        click(&mut rt, "shortcut-bind-reload");
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("k".into()),
                mods: Mods::default(),
            },
        ));
        assert!(rt.find("shortcut-invalid").is_some());
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        ));
        assert!(rt.state.settings.is_some());
        assert_eq!(rt.state.settings.as_ref().unwrap().recording_shortcut, None);
        assert!(rt.find("shortcut-invalid").is_none());
        assert!(rt.find("shortcut-conflict").is_none());

        // Modified Tab (Alt+Tab) is still captured as a shortcut chord rather than focus exit.
        click(&mut rt, "shortcut-bind-reload");
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Tab,
                mods: Mods {
                    alt: true,
                    ..Mods::default()
                },
            },
        ));
        assert_eq!(rt.state.settings.as_ref().unwrap().recording_shortcut, None);
        assert_eq!(
            rt.state
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::Reload),
            "alt+tab"
        );

        // Re-record Reload to F5 after an invalid key and verify error clears and binding persists.
        click(&mut rt, "shortcut-bind-reload");
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("k".into()),
                mods: Mods::default(),
            },
        ));
        assert!(rt.find("shortcut-invalid").is_some());
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Function(5),
                mods: Mods::default(),
            },
        ));
        assert_eq!(rt.state.settings.as_ref().unwrap().recording_shortcut, None);
        assert!(rt.find("shortcut-invalid").is_none());
        assert_eq!(
            rt.state
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::Reload),
            "f5"
        );
        assert!(rt.find("shortcut-reset-reload").is_some());
        assert!(element_info(&rt, "shortcuts-reset-all").focusable);

        // Close Settings and test that F5 reloads while old Ctrl+R no longer triggers reload.
        click(&mut rt, "settings-close");
        assert!(rt.state.settings.is_none());

        std::fs::write(&doc_path, "# Shortcuts\n\nDisk V2.\n").unwrap();
        assert!(!dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('r'),
                mods: cmd_mods,
            },
        ));
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("Initial.")
        );

        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Function(5),
                mods: Mods::default(),
            },
        ));
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("Disk V2.")
        );

        // Verify persisted config loads back with custom Reload = f5.
        rt.state.flush_config_sync();
        let mut reloaded_state = State::default();
        reloaded_state.load_config(cfg_path.clone(), None);
        assert_eq!(
            reloaded_state
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::Reload),
            "f5"
        );

        // Reset Reload via single reset, then customize Find and test Reset All.
        click(&mut rt, "settings-button");
        click(&mut rt, "settings-nav-shortcuts");
        click(&mut rt, "shortcut-reset-reload");
        assert_eq!(
            rt.state
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::Reload),
            "mod+r"
        );
        assert!(rt.find("shortcut-reset-reload").is_none());

        click(&mut rt, "shortcut-bind-find");
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Function(6),
                mods: Mods::default(),
            },
        );
        assert_eq!(
            rt.state
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::Find),
            "f6"
        );
        click(&mut rt, "shortcuts-reset-all");
        assert!(rt.state.shortcuts.is_all_default());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_shortcuts_unbind_via_clear_button_and_backspace_delete() {
        let dir =
            std::env::temp_dir().join(format!("mdx-shortcuts-unbind-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg_path = dir.join("config.json");
        std::fs::create_dir_all(&dir).unwrap();

        let mut rt = runtime();
        rt.update(|s, tx| {
            s.load_config(cfg_path.clone(), Some(tx));
        });
        rt.frame(1.0 / 60.0);

        click(&mut rt, "settings-button");
        click(&mut rt, "settings-nav-shortcuts");

        // 1. Clicking Clear on a bound row stores "none", updates row to unset, and persists.
        assert!(rt.find("shortcut-clear-reload").is_some());
        click(&mut rt, "shortcut-clear-reload");
        assert_eq!(
            rt.state
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::Reload),
            "none"
        );
        assert!(
            rt.state
                .shortcuts
                .chord(crate::shortcuts::ShortcutAction::Reload)
                .is_none()
        );
        assert!(rt.find("shortcut-clear-reload").is_none());
        assert!(rt.find("shortcut-reset-reload").is_some());
        let lang = rt.state.appearance.language;
        let reload_label = crate::shortcuts::ShortcutAction::Reload.label(lang);
        assert_eq!(
            element_info(&rt, "shortcut-bind-reload").label.as_deref(),
            Some(crate::i18n::shortcut_binding_label(lang, reload_label, &[]).as_str())
        );

        rt.state.flush_config_sync();
        let mut reloaded = State::default();
        reloaded.load_config(cfg_path.clone(), None);
        assert_eq!(
            reloaded
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::Reload),
            "none"
        );
        assert!(
            reloaded
                .shortcuts
                .chord(crate::shortcuts::ShortcutAction::Reload)
                .is_none()
        );

        // 2. Bare Backspace during recording clears the binding and exits recording.
        click(&mut rt, "shortcut-reset-reload");
        assert_eq!(
            rt.state
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::Reload),
            "mod+r"
        );
        click(&mut rt, "shortcut-bind-reload");
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Backspace,
                mods: Mods::default(),
            },
        ));
        assert_eq!(rt.state.settings.as_ref().unwrap().recording_shortcut, None);
        assert!(rt.find("shortcut-invalid").is_none());
        assert_eq!(
            rt.state
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::Reload),
            "none"
        );

        // 3. Bare Delete during recording also clears the binding and exits recording.
        click(&mut rt, "shortcut-reset-reload");
        click(&mut rt, "shortcut-bind-reload");
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Delete,
                mods: Mods::default(),
            },
        ));
        assert_eq!(rt.state.settings.as_ref().unwrap().recording_shortcut, None);
        assert!(rt.find("shortcut-invalid").is_none());
        assert_eq!(
            rt.state
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::Reload),
            "none"
        );

        // 4. Modified Backspace (Ctrl/Cmd+Backspace) still records as a chord.
        click(&mut rt, "shortcut-bind-reload");
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Backspace,
                mods: Mods {
                    cmd: cfg!(target_os = "macos"),
                    ctrl: !cfg!(target_os = "macos"),
                    ..Mods::default()
                },
            },
        ));
        assert_eq!(rt.state.settings.as_ref().unwrap().recording_shortcut, None);
        assert_eq!(
            rt.state
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::Reload),
            "mod+backspace"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_shortcuts_inline_errors_and_conflict_replace_and_swap() {
        let dir = std::env::temp_dir().join(format!(
            "mdx-shortcuts-conflict-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg_path = dir.join("config.json");
        std::fs::create_dir_all(&dir).unwrap();

        let mut rt = runtime();
        rt.update(|s, tx| {
            s.load_config(cfg_path.clone(), Some(tx));
        });
        rt.frame(1.0 / 60.0);

        let cmd_mods = Mods {
            cmd: cfg!(target_os = "macos"),
            ctrl: !cfg!(target_os = "macos"),
            ..Mods::default()
        };

        click(&mut rt, "settings-button");
        click(&mut rt, "settings-nav-shortcuts");

        // Scroll settings-content down to the bottom of the View group.
        rt.update(|_, tx| tx.scroll_into_view_in("settings-content", "shortcut-row-open-settings"));
        rt.frame(1.0 / 60.0);

        // Start recording on the lowest row in the View group (OpenSettings).
        click(&mut rt, "shortcut-bind-open-settings");
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("x".into()),
                mods: Mods::default(),
            },
        ));
        let row_info = element_info(&rt, "shortcut-row-open-settings");
        let invalid_info = element_info(&rt, "shortcut-invalid");
        assert!(
            invalid_info.rect[1] >= row_info.rect[1] + row_info.rect[3] - 1.0
                && invalid_info.rect[1] <= row_info.rect[1] + row_info.rect[3] + 24.0,
            "inline invalid notice must render directly beneath the edited row: row={:?}, invalid={:?}",
            row_info.rect,
            invalid_info.rect
        );
        rt.update(|_, tx| tx.scroll_into_view_in("settings-content", "shortcut-invalid"));
        rt.frame(1.0 / 60.0);
        let invalid_visible = element_info(&rt, "shortcut-invalid");
        assert!(invalid_visible.visible[3] > 0.0);

        // Trigger a conflict with Find (mod+f) while OpenSettings is bound (mod+comma).
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('f'),
                mods: cmd_mods,
            },
        ));
        rt.update(|_, tx| tx.scroll_into_view_in("settings-content", "shortcut-conflict"));
        rt.frame(1.0 / 60.0);
        let row_info = element_info(&rt, "shortcut-row-open-settings");
        let conflict_info = element_info(&rt, "shortcut-conflict");
        assert!(
            conflict_info.rect[1] >= row_info.rect[1] + row_info.rect[3] - 1.0
                && conflict_info.rect[1] <= row_info.rect[1] + row_info.rect[3] + 24.0,
            "inline conflict notice must render directly beneath the edited row: row={:?}, conflict={:?}",
            row_info.rect,
            conflict_info.rect
        );
        assert!(rt.find("shortcut-conflict-replace").is_some());
        assert!(rt.find("shortcut-conflict-swap").is_some());

        // Clicking Swap exchanges OpenSettings and Find bindings, clears error, and persists.
        click(&mut rt, "shortcut-conflict-swap");
        assert_eq!(
            rt.state
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::OpenSettings),
            "mod+f"
        );
        assert_eq!(
            rt.state
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::Find),
            "mod+comma"
        );
        assert_eq!(rt.state.settings.as_ref().unwrap().recording_shortcut, None);
        assert!(rt.find("shortcut-conflict").is_none());

        rt.state.flush_config_sync();
        let mut reloaded = State::default();
        reloaded.load_config(cfg_path.clone(), None);
        assert_eq!(
            reloaded
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::OpenSettings),
            "mod+f"
        );
        assert_eq!(
            reloaded
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::Find),
            "mod+comma"
        );

        // Unbind OpenSettings, then trigger a conflict with Reload (mod+r): Swap must be hidden.
        click(&mut rt, "shortcut-clear-open-settings");
        assert_eq!(
            rt.state
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::OpenSettings),
            "none"
        );
        click(&mut rt, "shortcut-bind-open-settings");
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('r'),
                mods: cmd_mods,
            },
        ));
        rt.update(|_, tx| tx.scroll_into_view_in("settings-content", "shortcut-conflict"));
        rt.frame(1.0 / 60.0);
        assert!(rt.find("shortcut-conflict").is_some());
        assert!(rt.find("shortcut-conflict-replace").is_some());
        assert!(rt.find("shortcut-conflict-swap").is_none());

        // Clicking Replace assigns mod+r to OpenSettings, unbinds Reload, clears error, and persists.
        click(&mut rt, "shortcut-conflict-replace");
        assert_eq!(
            rt.state
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::OpenSettings),
            "mod+r"
        );
        assert_eq!(
            rt.state
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::Reload),
            "none"
        );
        assert_eq!(rt.state.settings.as_ref().unwrap().recording_shortcut, None);
        assert!(rt.find("shortcut-conflict").is_none());

        rt.state.flush_config_sync();
        let mut reloaded2 = State::default();
        reloaded2.load_config(cfg_path.clone(), None);
        assert_eq!(
            reloaded2
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::OpenSettings),
            "mod+r"
        );
        assert_eq!(
            reloaded2
                .shortcuts
                .spec(crate::shortcuts::ShortcutAction::Reload),
            "none"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn toggle_outline_shortcut_works_and_appears_in_settings_and_tooltip() {
        let mut rt = runtime();
        rt.update(|s, _| {
            s.open_document_in_tab(OpenDocument::file(
                "# Title\n\n## Section\n\nBody text.\n".to_owned(),
                PathBuf::from("outline-shortcut.md"),
            ));
        });
        rt.frame(1.0 / 60.0);

        let outline_btn = element_info(&rt, "outline-toggle");
        assert!(
            outline_btn.help.is_some(),
            "outline-toggle must have tooltip help text"
        );
        assert!(
            !rt.state
                .shortcuts
                .help_keys(crate::shortcuts::ShortcutAction::ToggleOutline)
                .is_empty()
        );

        let outline_mods = Mods {
            cmd: cfg!(target_os = "macos"),
            ctrl: !cfg!(target_os = "macos"),
            shift: true,
            ..Mods::default()
        };

        // Press mod+shift+o to open outline in preview mode, then again to close it.
        assert!(!rt.state.sidebar_open);
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('o'),
                mods: outline_mods,
            },
        ));
        assert!(rt.state.sidebar_open);

        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('o'),
                mods: outline_mods,
            },
        ));
        assert!(!rt.state.sidebar_open);

        // From Source mode, pressing the outline shortcut switches to Preview and opens outline.
        rt.update(|s, _| toggle_document_mode(s));
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('o'),
                mods: outline_mods,
            },
        ));
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Preview);
        assert!(rt.state.sidebar_open);

        // Verify the row appears under the View group in Settings -> Shortcuts.
        click(&mut rt, "settings-button");
        click(&mut rt, "settings-nav-shortcuts");
        let mode_row = element_info(&rt, "shortcut-row-toggle-mode");
        let outline_row = element_info(&rt, "shortcut-row-toggle-outline");
        let zoom_row = element_info(&rt, "shortcut-row-zoom-in");
        assert!(outline_row.rect[1] > mode_row.rect[1]);
        assert!(outline_row.rect[1] < zoom_row.rect[1]);
    }

    #[test]
    fn blockquote_renders_left_border_instead_of_top_border() {
        let env = Env {
            system_dark: false,
            scale: 2.0,
        };
        let mut state = State::default();
        state.open_document_in_tab(OpenDocument::file(
            "> 接口定义\n> `Datagram /transfer/status/report` (Normal Datagram)\n\n> 请求参数\n"
                .to_owned(),
            PathBuf::from("quote.md"),
        ));
        let mut rt = Runtime::new(state, view, DEFAULT_WINDOW_SIZE, env);
        let out = rt.frame_snapshot(0.0);

        let quote_id = open_document(&rt.state)
            .blocks
            .id_at(0)
            .expect("quote block");
        let quote_key = format!("rich-quote-{quote_id}");
        let quote_idx = rt
            .elements()
            .iter()
            .position(|e| e.key.as_deref() == Some(quote_key.as_str()))
            .expect("quote element");
        let widths = out
            .snapshot
            .commands
            .iter()
            .find_map(|cmd| match cmd {
                PaintCommand::Border {
                    element_index,
                    widths,
                    ..
                } if *element_index == Some(quote_idx) => Some(*widths),
                _ => None,
            })
            .expect("quote border paint command");
        assert_eq!(widths, [0.0, 0.0, 0.0, 3.0]);
    }

    fn multi_window_runtime() -> Runtime<State> {
        settings::register_bundled_fonts();
        let env = Env {
            system_dark: false,
            scale: 1.0,
        };
        let app = App::new(AppSpec {
            scenes: &[],
            families: (settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT),
            min_size: Some(MIN_WINDOW_SIZE),
            poll: Some(poll_app),
            ..AppSpec::new("mdx", DEFAULT_WINDOW_SIZE, State::default, view)
        })
        .titlebar(Titlebar::new(TITLEBAR_HEIGHT))
        .turn_scope_with_key(windows::enter_window_turn, windows::leave_window_turn)
        .on_key_capture(crate::input::handle_key)
        .on_focus(windows::handle_window_focus)
        .on_placement(handle_window_placement)
        .on_close_request(handle_close_request)
        .on_quit_request(handle_quit_request)
        .on_close(windows::handle_window_close);
        let mut rt = app.headless_runtime(DEFAULT_WINDOW_SIZE, env);
        rt.set_window_pixels(Some((0, 0)));
        rt.update(|s, tx| {
            handle_window_placement(
                s,
                WindowPlacement {
                    position: (0, 0),
                    content_position: (0, 0),
                    content_size: (DEFAULT_WINDOW_WIDTH as u32, DEFAULT_WINDOW_HEIGHT as u32),
                    scale: 1.0,
                    ..Default::default()
                },
                tx,
            );
        });
        rt.frame(0.0);
        rt
    }

    fn tear_tab_to_desktop(rt: &mut Runtime<State>, tab_key: &str, dy: f32) {
        let rect = element_info(rt, tab_key).rect;
        let (x, y) = (rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_move(x, y + 10.0);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(x, y + dy);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(x, y + dy);
        rt.frame(1.0 / 60.0);
    }

    #[test]
    fn tab_tear_out_opens_secondary_window_and_preserves_unsaved_edits() {
        let mut rt = multi_window_runtime();
        let path_a = temp_markdown("mw-tear-a", "# Alpha\n");
        let path_b = temp_markdown("mw-tear-b", "# Beta\n");

        rt.update(|s, _| {
            load_file(s, &path_a);
            load_file(s, &path_b);
            let doc_b = open_document_mut(s);
            doc_b.switch_to_source();
            doc_b.edit.insert("\nEdited in beta");
            doc_b.update_dirty_flag();
        });
        rt.frame(0.0);
        assert_eq!(rt.state.tabs.len(), 2);
        let tab_b_key = active_tab_key(&rt.state);

        tear_tab_to_desktop(&mut rt, &tab_b_key, 120.0);

        assert_eq!(rt.shared_window_keys(), vec!["win-2"]);
        assert_eq!(rt.state.tabs.len(), 1);
        assert_eq!(
            rt.state.tabs[0].as_document().and_then(OpenDocument::path),
            Some(path_a.as_path())
        );

        let (sec_tabs, sec_dirty, sec_text) = rt
            .with_window("win-2", |w| {
                w.frame(0.0);
                let mut res = None;
                w.update(|s, _| {
                    let doc = open_document(s);
                    res = Some((s.tabs.len(), doc.is_dirty(), doc.markdown_text()));
                });
                res.unwrap()
            })
            .expect("win-2 open");
        assert_eq!(sec_tabs, 1);
        assert!(sec_dirty);
        assert!(sec_text.contains("Edited in beta"));

        let _ = std::fs::remove_file(&path_a);
        let _ = std::fs::remove_file(&path_b);
    }

    #[test]
    fn dragging_sole_tab_onto_another_window_tab_bar_merges_and_closes_source_window() {
        let mut rt = multi_window_runtime();
        let path_a = temp_markdown("mw-merge-a", "# A\n");
        let path_b = temp_markdown("mw-merge-b", "# B\n");

        rt.update(|s, _| {
            load_file(s, &path_a);
            load_file(s, &path_b);
        });
        rt.frame(0.0);
        let tab_b_key = active_tab_key(&rt.state);

        tear_tab_to_desktop(&mut rt, &tab_b_key, 120.0);
        assert_eq!(rt.shared_window_keys(), vec!["win-2"]);

        rt.with_window("win-2", |w| {
            w.set_window_pixels(Some((2000, 0)));
            w.update(|s, tx| {
                handle_window_placement(
                    s,
                    WindowPlacement {
                        position: (2000, 0),
                        content_position: (2000, 0),
                        content_size: (DEFAULT_WINDOW_WIDTH as u32, DEFAULT_WINDOW_HEIGHT as u32),
                        scale: 1.0,
                        ..Default::default()
                    },
                    tx,
                );
            });
            w.frame(0.0);
        })
        .expect("win-2 setup");

        rt.frame(0.0);

        // Drag sole tab from win-2 (at x=2000) onto main window's tab bar at screen (120, 18).
        rt.with_window("win-2", |w| {
            let rect = element_info(w, &tab_b_key).rect;
            let (sx, sy) = (rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5);
            w.pointer_move(sx, sy);
            w.pointer_down(sx, sy);
            w.pointer_move(sx, sy + 60.0);
            w.frame(1.0 / 60.0);
            w.pointer_move(-1880.0, 18.0);
            w.frame(1.0 / 60.0);
        })
        .expect("win-2 drag move");

        rt.frame(1.0 / 60.0);

        rt.with_window("win-2", |w| {
            w.pointer_up(-1880.0, 18.0);
            w.frame(1.0 / 60.0);
        })
        .expect("win-2 drag drop");

        assert!(rt.shared_window_keys().is_empty());
        assert!(!rt.state.is_window_open("win-2"));
        assert_eq!(rt.state.tabs.len(), 2);
        assert!(rt.state.tabs.iter().any(|t| {
            t.as_document()
                .and_then(OpenDocument::path)
                .is_some_and(|p| p == path_b.as_path())
        }));
        assert_ne!(rt.take_shell_request(), Some(Shell::Quit));

        let _ = std::fs::remove_file(&path_a);
        let _ = std::fs::remove_file(&path_b);
    }

    #[test]
    fn closing_primary_window_while_secondary_is_open_keeps_app_alive_and_closing_last_quits() {
        let mut rt = multi_window_runtime();
        let path_a = temp_markdown("mw-close-a", "# A\n");
        let path_b = temp_markdown("mw-close-b", "# B\n");

        rt.update(|s, _| {
            load_file(s, &path_a);
            load_file(s, &path_b);
        });
        rt.frame(0.0);
        let tab_b_key = active_tab_key(&rt.state);
        tear_tab_to_desktop(&mut rt, &tab_b_key, 120.0);
        assert_eq!(rt.shared_window_keys(), vec!["win-2"]);

        let close_resp = rt.request_close();
        assert_eq!(close_resp, CloseResponse::Close);
        assert!(!rt.state.is_window_open(windows::PRIMARY_WINDOW_KEY));
        assert_eq!(rt.shared_window_keys(), vec!["win-2"]);
        assert_eq!(rt.take_shell_request(), None);

        assert!(rt.request_close_window("win-2"));
        assert!(rt.shared_window_keys().is_empty());
        assert_eq!(rt.state.open_window_count(), 0);
        assert_eq!(rt.take_shell_request(), Some(Shell::Quit));

        let _ = std::fs::remove_file(&path_a);
        let _ = std::fs::remove_file(&path_b);
    }

    #[test]
    fn quit_request_detects_dirty_tab_in_secondary_window() {
        let mut rt = multi_window_runtime();
        let path_a = temp_markdown("mw-quit-a", "# A\n");
        let path_b = temp_markdown("mw-quit-b", "# B\n");

        rt.update(|s, _| {
            load_file(s, &path_a);
            load_file(s, &path_b);
        });
        rt.frame(0.0);
        let tab_b_key = active_tab_key(&rt.state);
        tear_tab_to_desktop(&mut rt, &tab_b_key, 120.0);

        rt.with_window("win-2", |w| {
            w.update(|s, _| {
                let doc = open_document_mut(s);
                doc.switch_to_source();
                doc.edit.insert("\nUnsaved in secondary");
                doc.update_dirty_flag();
            });
        })
        .expect("win-2 edit");

        assert_eq!(rt.request_quit(QuitReason::User), QuitResponse::Defer);
        rt.frame(0.0);
        assert!(rt.find("unsaved-confirm-save").is_some());

        // Close primary cleanly while secondary remains dirty, then quit again:
        // prompt moves to the open secondary window.
        click(&mut rt, "unsaved-confirm-cancel");
        assert_eq!(rt.request_close(), CloseResponse::Close);
        assert_eq!(rt.request_quit(QuitReason::User), QuitResponse::Defer);
        let has_prompt_in_secondary = rt
            .with_window("win-2", |w| {
                w.frame(0.0);
                w.find("unsaved-confirm-discard").is_some()
            })
            .expect("win-2 prompt");
        assert!(has_prompt_in_secondary);

        rt.with_window("win-2", |w| {
            click(w, "unsaved-confirm-discard");
        })
        .expect("win-2 discard");
        assert_eq!(rt.take_shell_request(), Some(Shell::Quit));

        let _ = std::fs::remove_file(&path_a);
        let _ = std::fs::remove_file(&path_b);
    }

    #[test]
    fn single_instance_open_args_opens_new_tabs_and_deduplicates_across_windows() {
        let mut rt = multi_window_runtime();
        let dir = std::env::temp_dir().join(format!("mdx-open-args-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p1 = dir.join("one.md");
        let p2 = dir.join("two.md");
        let p3 = dir.join("three.md");
        std::fs::write(&p1, "# One\n").unwrap();
        std::fs::write(&p2, "# Two\n").unwrap();
        std::fs::write(&p3, "# Three\n").unwrap();

        rt.update(|s, _| {
            load_file(s, &p1);
            load_file(s, &p2);
        });
        rt.frame(0.0);
        let tab_2_key = active_tab_key(&rt.state);
        tear_tab_to_desktop(&mut rt, &tab_2_key, 120.0);
        assert_eq!(rt.shared_window_keys(), vec!["win-2"]);

        // Make primary the most recently focused window.
        rt.window_focus(true);
        rt.frame(0.0);

        // Open flags, URL scheme, already-open relative path (in win-2), and new file p3.
        let launch = LaunchArgs::new(
            vec![
                "--flag".into(),
                "mdx://open/something".into(),
                "two.md".into(),
                p3.as_os_str().to_os_string(),
            ],
            Some(dir.clone()),
        );
        rt.update(|s, tx| {
            windows::handle_open_args(s, launch, tx);
        });
        rt.frame(0.0);

        assert_eq!(rt.state.tabs.len(), 2);
        assert_eq!(
            rt.state.active_document().and_then(OpenDocument::path),
            Some(p3.as_path())
        );
        let win2_tabs = rt
            .with_window("win-2", |w| {
                let mut count = 0;
                w.update(|s, _| count = s.tabs.len());
                count
            })
            .expect("win-2 open");
        assert_eq!(win2_tabs, 1);

        // Sending only two.md focuses win-2 without opening a duplicate in main.
        let launch_dup = LaunchArgs::new(vec!["two.md".into()], Some(dir.clone()));
        rt.update(|s, tx| {
            windows::handle_open_args(s, launch_dup, tx);
        });
        rt.frame(0.0);

        assert_eq!(rt.state.tabs.len(), 2);
        assert_eq!(rt.focused_window_key(), Some("win-2"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore]
    fn bench_batch_multi_block_delete_and_paste() {
        use std::fmt::Write as _;
        use std::time::{Duration, Instant};

        fn build_doc(block_count: usize) -> OpenDocument {
            let mut md = String::with_capacity(block_count * 24);
            for i in 0..block_count {
                let _ = writeln!(md, "Paragraph line {i}\n");
            }
            OpenDocument::file(md, PathBuf::from("bench.md"))
        }

        fn median_ms(samples: &mut [Duration]) -> f64 {
            samples.sort();
            samples[samples.len() / 2].as_secs_f64() * 1000.0
        }

        let runs = 7;
        for (doc_blocks, delete_count, paste_lines) in [(1_000, 900, 1_000), (5_000, 4_500, 1_000)]
        {
            let mut delete_samples = Vec::with_capacity(runs);
            for _ in 0..runs {
                let mut doc = build_doc(doc_blocks);
                let start_id = doc.blocks.id_at(1).unwrap();
                let end_id = doc.blocks.id_at(1 + delete_count).unwrap();
                doc.selection = Some(selection::PreviewSelection::Blocks(
                    selection::MultiBlockSelection {
                        anchor: selection::DocPoint {
                            block_id: start_id,
                            offset: 4,
                        },
                        focus: selection::DocPoint {
                            block_id: end_id,
                            offset: 4,
                        },
                    },
                ));
                let mut tx = Tx::default();
                let t0 = Instant::now();
                doc.delete_selection(&mut tx);
                delete_samples.push(t0.elapsed());
                assert_eq!(doc.blocks.len(), doc_blocks - delete_count);
            }

            let mut pasted = String::with_capacity(paste_lines * 16);
            for i in 0..paste_lines {
                if i > 0 {
                    pasted.push('\n');
                }
                let _ = write!(pasted, "Pasted line {i}");
            }
            let mut paste_samples = Vec::with_capacity(runs);
            for _ in 0..runs {
                let mut doc = build_doc(doc_blocks);
                let target_id = doc.blocks.id_at(1).unwrap();
                doc.selection = Some(selection::PreviewSelection::Blocks(
                    selection::MultiBlockSelection {
                        anchor: selection::DocPoint {
                            block_id: target_id,
                            offset: 2,
                        },
                        focus: selection::DocPoint {
                            block_id: target_id,
                            offset: 6,
                        },
                    },
                ));
                let mut tx = Tx::default();
                let t0 = Instant::now();
                assert!(doc.replace_selection_with_text(&pasted, &mut tx));
                paste_samples.push(t0.elapsed());
                assert_eq!(doc.blocks.len(), doc_blocks + paste_lines - 1);
            }

            println!(
                "blocks={doc_blocks} delete({delete_count}) median={:.3}ms | paste({paste_lines}) median={:.3}ms",
                median_ms(&mut delete_samples),
                median_ms(&mut paste_samples),
            );
        }
    }

    #[test]
    fn shared_focus_helpers_return_expected_colors_and_gutter_visibility() {
        for dark in [false, true] {
            let k = kit(dark);
            let hairline = k.alpha(k.c.text_base, if dark { 0.16 } else { 0.10 });
            assert!(colors_close(
                focus_border_color(true, hairline, &k),
                k.c.border_focus
            ));
            assert!(colors_close(
                focus_border_color(false, hairline, &k),
                hairline
            ));
        }

        assert!(gutter_focus_visibility(Some(7), None, 7));
        assert!(gutter_focus_visibility(None, Some(7), 7));
        assert!(gutter_focus_visibility(Some(3), Some(7), 7));
        assert!(!gutter_focus_visibility(Some(3), Some(5), 7));
        assert!(!gutter_focus_visibility(None, None, 7));
    }

    #[test]
    fn popover_text_inputs_switch_border_color_on_focus_and_blur() {
        let mut rt = runtime();
        let k = kit(false);
        let control_border = crate::ui::control_border(&k);

        // 1. Link popover (`link-url-input`): focus -> border_focus, blur -> control_border.
        let para_id = open_document(&rt.state)
            .blocks
            .id_at(1)
            .expect("paragraph block");
        rt.update(|s, _| {
            let doc = s.active_document_mut().expect("active doc");
            doc.focus_rich_block(para_id, None);
            if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(para_id)
            {
                edit.set_selection(0, 6);
            }
        });
        rt.frame(0.0);
        click(&mut rt, "format-link");

        let link_info = element_info(&rt, "link-url-input");
        assert!(
            link_info
                .border_color
                .is_some_and(|c| colors_close(c, k.c.border_focus)),
            "focused link-url-input must use border_focus, got {:?} (expected {:?}, focused={})",
            link_info.border_color,
            k.c.border_focus,
            open_document(&rt.state)
                .link_popover
                .as_ref()
                .map(|lp| lp.url_edit.focused)
                .unwrap_or(false)
        );

        rt.update(|_, tx| tx.focus("settings-button", true));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            !open_document(&rt.state)
                .link_popover
                .as_ref()
                .expect("link popover still open")
                .url_edit
                .focused
        );
        assert!(
            element_info(&rt, "link-url-input")
                .border_color
                .is_some_and(|c| colors_close(c, control_border)),
            "blurred link-url-input must revert to control_border"
        );

        rt.update(|_, tx| tx.focus("link-url-input", true));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            element_info(&rt, "link-url-input")
                .border_color
                .is_some_and(|c| colors_close(c, k.c.border_focus)),
            "refocused link-url-input must use border_focus"
        );

        // 2. Code language picker (`code-lang-search`): mounting modal focuses input via
        // `on_focus_change`, updating `query.focused` from false -> true and using `border_focus`.
        let code_id = (0..open_document(&rt.state).blocks.len())
            .find_map(|i| {
                let doc = open_document(&rt.state);
                let id = doc.blocks.id_at(i)?;
                doc.blocks.with_block(i, doc.focused_block, |b| {
                    matches!(b, EditorBlock::Code { .. }).then_some(id)
                })?
            })
            .expect("code block");
        rt.update(|s, tx| {
            let doc = s.active_document_mut().expect("active doc");
            doc.link_popover = None;
            let mut picker = crate::code_lang::CodeLangPickerState::new(code_id);
            picker.query.focused = false;
            doc.code_lang_picker = Some(picker);
            tx.blur();
        });
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            open_document(&rt.state)
                .code_lang_picker
                .as_ref()
                .expect("code lang picker still open")
                .query
                .focused,
            "focusing code-lang-search must set query.focused via on_focus_change"
        );
        assert!(
            element_info(&rt, "code-lang-search")
                .border_color
                .is_some_and(|c| colors_close(c, k.c.border_focus)),
            "focused code-lang-search must use border_focus"
        );
    }

    #[test]
    fn gutter_handle_keyboard_focus_reveals_unfocused_block_handles() {
        let mut rt = runtime();
        let block1_id = open_document(&rt.state)
            .blocks
            .id_at(1)
            .expect("second block");
        assert_eq!(open_document(&rt.state).focused_block, None);
        assert_eq!(open_document(&rt.state).focused_gutter_block, None);

        let add1_key = block_add_key(&rt.state, 1);
        let drag1_key = block_drag_key(&rt.state, 1);
        let (_, initial_opacity) = rt.presented(&add1_key).expect("block-add-1 presented");
        assert!(
            initial_opacity < 0.05,
            "unfocused block gutter handle should start hidden, got opacity {initial_opacity}"
        );

        let add1_focus = add1_key.clone();
        rt.update(|_, tx| tx.focus(add1_focus, true));
        rt.frame(0.0);
        assert_eq!(
            open_document(&rt.state).focused_gutter_block,
            Some(block1_id)
        );
        let (_, add_focused_opacity) = rt
            .presented(&add1_key)
            .expect("block-add-1 presented while focused");
        assert!(
            add_focused_opacity > 0.95,
            "focused block-add handle should raise gutter opacity to 1.0, got {add_focused_opacity}"
        );

        // Tab from block-add-1 to block-drag-1 on the same block must keep handles visible.
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Tab,
                mods: Mods::NONE,
            },
        );
        rt.frame(0.0);
        assert_eq!(
            open_document(&rt.state).focused_gutter_block,
            Some(block1_id),
            "moving focus from block-add to block-drag on the same block must keep focused_gutter_block set"
        );
        let (_, drag_focused_opacity) = rt
            .presented(&drag1_key)
            .expect("block-drag-1 presented while focused");
        assert!(
            drag_focused_opacity > 0.95,
            "focused block-drag handle should keep gutter opacity at 1.0, got {drag_focused_opacity}"
        );

        // Moving focus outside the gutter clears focused_gutter_block and hides the handle again.
        rt.update(|_, tx| tx.focus("settings-button", true));
        for _ in 0..15 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(open_document(&rt.state).focused_gutter_block, None);
        let (_, blurred_opacity) = rt
            .presented(&add1_key)
            .expect("block-add-1 presented after blur");
        assert!(
            blurred_opacity < 0.05,
            "gutter handle should hide again after blur, got {blurred_opacity}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_document_to_path_ignores_temp_symlinks_and_preserves_target_symlink_and_mode() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().expect("tempdir");
        let real_doc = dir.path().join("real.md");
        std::fs::write(&real_doc, "Initial content\n").expect("seed real doc");
        std::fs::set_permissions(&real_doc, std::fs::Permissions::from_mode(0o640))
            .expect("set permissions");

        let link_doc = dir.path().join("link.md");
        symlink(&real_doc, &link_doc).expect("create target symlink");

        let canary = dir.path().join("canary.txt");
        let pid = std::process::id();
        for seq in 1..=4 {
            let decoy = dir.path().join(format!(".mdx-save-{pid}-{seq}.tmp"));
            symlink(&canary, &decoy).expect("plant dangling temp symlink");
        }

        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &link_doc));
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.mode = DocumentMode::Source;
            doc.edit.text = "Updated content\n".to_owned();
            doc.edit_rev += 1;
        });
        rt.update(|s, _| write_document_to_path(s, link_doc.clone()));

        assert!(
            rt.state.errors.is_empty(),
            "save should succeed: {:?}",
            rt.state.errors.items()
        );
        assert!(
            !canary.exists(),
            "dangling temp symlink must not be followed"
        );
        assert!(
            std::fs::symlink_metadata(&link_doc)
                .expect("link metadata")
                .file_type()
                .is_symlink(),
            "target symlink itself should be preserved"
        );
        assert_eq!(
            std::fs::read_to_string(&real_doc).expect("read real doc"),
            "Updated content\n"
        );
        let mode = std::fs::metadata(&real_doc)
            .expect("real doc metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o640, "target file permissions should be preserved");
    }

    fn focus_and_press(rt: &mut Runtime<State>, key: &str, press_key: Key) {
        rt.update(|_, tx| tx.focus(key, true));
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: press_key,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
    }

    #[test]
    fn accessible_custom_buttons_support_keyboard_focus_activation_and_disabled_state() {
        // 1. Task checkbox: focusable and toggles via Enter and Space.
        let mut rt = runtime();
        rt.update(|s, _| {
            s.open_document_in_tab(OpenDocument::file(
                "- [ ] Ship keyboard focus\n\nAlpha beta alpha.\n".into(),
                PathBuf::from("tasks.md"),
            ));
        });
        rt.frame(1.0 / 60.0);
        let task_id = open_document(&rt.state).blocks.id_at(0).unwrap();
        let task_key = format!("task-check-{task_id}");
        assert!(element_info(&rt, &task_key).focusable);
        assert_eq!(element_info(&rt, &task_key).role, "checkbox");

        focus_and_press(&mut rt, &task_key, Key::Enter);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("- [x] Ship keyboard focus")
        );
        focus_and_press(&mut rt, &task_key, Key::Text(" ".into()));
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("- [ ] Ship keyboard focus")
        );

        // 2. Format toolbar, block picker, and link popover buttons.
        let para_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        rt.update(|s, _| {
            let doc = s.active_document_mut().unwrap();
            let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(1) else {
                panic!("expected rich block");
            };
            let pos = edit.text.find("beta").unwrap();
            edit.set_selection(pos, pos + "beta".len());
            edit.focused = true;
            doc.focused_block = Some(para_id);
        });
        rt.frame(1.0 / 60.0);
        for key in [
            "format-block-type",
            "format-bold",
            "format-italic",
            "format-strike",
            "format-code",
            "format-link",
        ] {
            let info = element_info(&rt, key);
            assert!(info.focusable, "{key} should be focusable");
            assert_eq!(info.role, "button");
        }
        focus_and_press(&mut rt, "format-bold", Key::Enter);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("**beta**")
        );
        focus_and_press(&mut rt, "format-block-type", Key::Text(" ".into()));
        assert!(rt.find("format-block-menu").is_some());
        assert!(element_info(&rt, "format-block-h2").focusable);
        focus_and_press(&mut rt, "format-block-h2", Key::Enter);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("## Alpha **beta** alpha.")
        );

        focus_and_press(&mut rt, "format-link", Key::Enter);
        assert!(rt.find("link-popover").is_some());
        assert!(element_info(&rt, "link-apply").focusable);
        rt.key(KeyEvent {
            key: Key::Text("https://example.com".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        focus_and_press(&mut rt, "link-apply", Key::Enter);
        assert!(rt.find("link-popover").is_none());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("[**beta**](https://example.com)")
        );

        // Re-select the linked text and re-open link popover to verify link-remove.
        rt.update(|s, _| {
            let doc = s.active_document_mut().unwrap();
            let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(1) else {
                panic!("expected rich block");
            };
            let pos = edit.text.find("beta").unwrap();
            edit.set_selection(pos, pos + "beta".len());
            edit.focused = true;
            doc.focused_block = Some(para_id);
        });
        rt.frame(1.0 / 60.0);
        focus_and_press(&mut rt, "format-link", Key::Text(" ".into()));
        assert!(rt.find("link-popover").is_some());
        assert!(element_info(&rt, "link-remove").focusable);
        focus_and_press(&mut rt, "link-remove", Key::Text(" ".into()));
        assert!(rt.find("link-popover").is_none());
        assert!(
            !open_document(&rt.state)
                .markdown_text()
                .contains("https://example.com")
        );

        // 3. Find & replace bar buttons: disabled state vs enabled keyboard activation.
        rt.update(|s, tx| {
            if let Some(doc) = s.active_document_mut() {
                doc.open_find_replace(true, tx);
            }
        });
        rt.frame(1.0 / 60.0);
        for key in [
            "find-toggle-replace",
            "find-case-toggle",
            "find-word-toggle",
            "find-regex-toggle",
            "find-close",
        ] {
            assert!(
                element_info(&rt, key).focusable,
                "{key} should be focusable"
            );
        }
        // With empty query (no matches), prev/next/replace buttons must be disabled and non-focusable.
        for key in [
            "find-prev",
            "find-next",
            "find-replace-one",
            "find-replace-all",
        ] {
            assert!(
                !element_info(&rt, key).focusable,
                "disabled {key} must stay out of Tab order"
            );
        }
        let before_disabled_replace = open_document(&rt.state).markdown_text();
        focus_and_press(&mut rt, "find-replace-all", Key::Enter);
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            before_disabled_replace
        );

        // Toggle case option via keyboard.
        assert!(!open_document(&rt.state).find_replace.case_sensitive);
        focus_and_press(&mut rt, "find-case-toggle", Key::Text(" ".into()));
        assert!(open_document(&rt.state).find_replace.case_sensitive);
        focus_and_press(&mut rt, "find-case-toggle", Key::Enter);
        assert!(!open_document(&rt.state).find_replace.case_sensitive);

        // Enter a matching query and replacement so prev/next/replace become focusable and activatable.
        rt.update(|s, _| {
            let doc = s.active_document_mut().unwrap();
            doc.find_replace.query.text = "alpha".into();
            doc.find_replace.replacement.text = "gamma".into();
            doc.refresh_find_matches();
        });
        rt.frame(1.0 / 60.0);
        for key in [
            "find-prev",
            "find-next",
            "find-replace-one",
            "find-replace-all",
        ] {
            assert!(
                element_info(&rt, key).focusable,
                "enabled {key} should be focusable"
            );
        }
        focus_and_press(&mut rt, "find-next", Key::Enter);
        focus_and_press(&mut rt, "find-replace-one", Key::Text(" ".into()));
        assert!(open_document(&rt.state).markdown_text().contains("gamma"));
        focus_and_press(&mut rt, "find-close", Key::Enter);
        assert!(!open_document(&rt.state).find_replace_open());

        // 4. Slash menu items: focusable and keyboard-activatable.
        let mut rt_slash = runtime();
        click_block_add(&mut rt_slash, 0);
        rt_slash.key(KeyEvent {
            key: Key::Text("/".into()),
            mods: Mods::default(),
        });
        rt_slash.frame(1.0 / 60.0);
        assert!(rt_slash.find("slash-item-h1").is_some());
        assert!(element_info(&rt_slash, "slash-item-h1").focusable);
        focus_and_press(&mut rt_slash, "slash-item-h1", Key::Enter);
        assert!(rt_slash.find("slash-item-h1").is_none());

        // 5. Code language picker options: focusable and keyboard-activatable.
        let mut rt_code = runtime();
        let (code_idx, code_id) = {
            let doc = open_document(&rt_code.state);
            (0..doc.blocks.len())
                .find(|&i| doc.blocks.is_code_at(i))
                .map(|i| (i, doc.blocks.id_at(i).unwrap()))
                .expect("sample has code block")
        };
        let code_block_key = preview_block_key(&rt_code.state, code_idx);
        rt_code.update(|_, tx| tx.scroll_key_to(code_block_key, 140.0));
        rt_code.frame(1.0 / 60.0);
        click(&mut rt_code, &format!("code-lang-{code_id}"));
        assert!(rt_code.find("code-lang-opt-go").is_some());
        assert!(element_info(&rt_code, "code-lang-opt-go").focusable);
        focus_and_press(&mut rt_code, "code-lang-opt-go", Key::Text(" ".into()));
        assert!(rt_code.find("code-lang-picker").is_none());
        assert!(
            open_document(&rt_code.state)
                .markdown_text()
                .contains("```go\n")
        );

        // 6. Table toolbar buttons: enabled focusable/activatable, disabled non-focusable.
        let mut rt_tbl = runtime();
        rt_tbl.update(|s, _| {
            s.open_document_in_tab(OpenDocument::file(
                "| H1 |\n|:--|\n| R1 |\n".into(),
                PathBuf::from("mini-table.md"),
            ));
        });
        rt_tbl.frame(1.0 / 60.0);
        let table_id = open_document(&rt_tbl.state).blocks.id_at(0).unwrap();
        click(&mut rt_tbl, &table::cell_key(table_id, 0, 0));
        assert!(rt_tbl.find("table-toolbar").is_some());
        // Minimal 2-row, 1-col table disables delete row and delete col.
        assert!(!element_info(&rt_tbl, "table-del-row").focusable);
        assert!(!element_info(&rt_tbl, "table-del-col").focusable);
        for key in [
            "table-add-row",
            "table-add-col",
            "table-align-col",
            "table-copy",
        ] {
            assert!(
                element_info(&rt_tbl, key).focusable,
                "{key} should be focusable"
            );
        }
        // Disabled delete row ignores keyboard activation.
        focus_and_press(&mut rt_tbl, "table-del-row", Key::Enter);
        assert!(rt_tbl.find(&table::cell_key(table_id, 1, 0)).is_some());

        // Add row and column via keyboard, enabling delete buttons.
        focus_and_press(&mut rt_tbl, "table-add-row", Key::Enter);
        assert!(rt_tbl.find(&table::cell_key(table_id, 2, 0)).is_some());
        focus_and_press(&mut rt_tbl, "table-add-col", Key::Text(" ".into()));
        assert!(rt_tbl.find(&table::cell_key(table_id, 0, 1)).is_some());
        assert!(element_info(&rt_tbl, "table-del-row").focusable);
        assert!(element_info(&rt_tbl, "table-del-col").focusable);
    }

    #[test]
    fn unfocused_editor_surfaces_support_keyboard_focus_and_activation() {
        let mut rt = runtime();
        rt.update(|s, _| {
            s.open_document_in_tab(OpenDocument::file(
                "# Title\n\nParagraph text.\n\n```rust\nlet x = 1;\n```\n\n| A | B |\n|:--|:--|\n| 1 | 2 |\n"
                    .into(),
                PathBuf::from("surfaces.md"),
            ));
        });
        rt.frame(1.0 / 60.0);

        let (para_id, code_id, table_id) = {
            let doc = open_document(&rt.state);
            (
                doc.blocks.id_at(1).unwrap(),
                doc.blocks.id_at(2).unwrap(),
                doc.blocks.id_at(3).unwrap(),
            )
        };

        // 1. Unfocused rich block: focusable, enters edit mode on Enter & Space, exits on Escape.
        let rich_key = format!("rich-block-{para_id}");
        assert!(element_info(&rt, &rich_key).focusable);
        focus_and_press(&mut rt, &rich_key, Key::Enter);
        assert_eq!(open_document(&rt.state).focused_block, Some(para_id));
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        assert_eq!(open_document(&rt.state).focused_block, None);

        focus_and_press(&mut rt, &rich_key, Key::Text(" ".into()));
        assert_eq!(open_document(&rt.state).focused_block, Some(para_id));
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        assert_eq!(open_document(&rt.state).focused_block, None);

        // 2. Unfocused code block: focusable, enters code editor on Enter & Space.
        let code_key = format!("code-block-{code_id}");
        assert!(element_info(&rt, &code_key).focusable);
        focus_and_press(&mut rt, &code_key, Key::Enter);
        assert_eq!(open_document(&rt.state).active_code_block, Some(code_id));
        assert!(rt.find(&format!("code-editor-{code_id}")).is_some());
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        assert_eq!(open_document(&rt.state).active_code_block, None);

        focus_and_press(&mut rt, &code_key, Key::Text(" ".into()));
        assert_eq!(open_document(&rt.state).active_code_block, Some(code_id));
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        assert_eq!(open_document(&rt.state).active_code_block, None);

        // 3. Unfocused table cell: focusable, enters cell edit mode on Enter & Space.
        let cell_key = table::cell_key(table_id, 1, 1);
        assert!(element_info(&rt, &cell_key).focusable);
        focus_and_press(&mut rt, &cell_key, Key::Enter);
        assert_eq!(open_document(&rt.state).focused_block, Some(table_id));
        assert!(rt.find("table-toolbar").is_some());
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        assert_eq!(open_document(&rt.state).focused_block, None);

        focus_and_press(&mut rt, &cell_key, Key::Text(" ".into()));
        assert_eq!(open_document(&rt.state).focused_block, Some(table_id));
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        assert_eq!(open_document(&rt.state).focused_block, None);

        // 4. append-block-area: focusable, appends a new block on Enter.
        let before_len = open_document(&rt.state).blocks.len();
        assert!(element_info(&rt, "append-block-area").focusable);
        focus_and_press(&mut rt, "append-block-area", Key::Enter);
        assert_eq!(open_document(&rt.state).blocks.len(), before_len + 1);
        assert!(open_document(&rt.state).focused_block.is_some());
    }

    #[test]
    fn updater_release_notes_scroller_accepts_keyboard_focus_and_scrolls() {
        let mut rt = runtime();
        let long_notes = (1..=60)
            .map(|i| format!("- Release change item #{i}: detailed description of keyboard accessibility improvements."))
            .collect::<Vec<_>>()
            .join("\n");
        let changelog = updater::PendingChangelog {
            from_version: Some("0.1.9".into()),
            version: "0.2.0".into(),
            tag: "v0.2.0".into(),
            notes: long_notes,
            html_url: "https://github.com/kurerere/mdx/releases/tag/v0.2.0".into(),
        };
        rt.update(|s, tx| {
            s.updater.show_changelog(changelog, tx);
        });
        rt.frame(1.0 / 60.0);

        let scroller_key = "changelog-notes-scroll";
        let scroller = element_info(&rt, scroller_key);
        assert!(
            scroller.focusable,
            "release notes scroller must be focusable"
        );

        let (_, max_y) = rt
            .scroll_max_f64(scroller_key)
            .expect("changelog-notes-scroll should have scroll metrics");
        assert!(max_y > 0.0, "long release notes should overflow vertically");
        let (_, start_y) = rt.scroll_offset_f64(scroller_key).unwrap_or((0.0, 0.0));
        assert_eq!(start_y, 0.0);

        rt.update(|_, tx| tx.focus(scroller_key, true));
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: Key::PageDown,
            mods: Mods::default(),
        });
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        let (_, after_page_down) = rt.scroll_offset_f64(scroller_key).unwrap_or((0.0, 0.0));
        assert!(
            after_page_down > start_y,
            "PageDown should scroll focused release notes container (start={start_y}, after={after_page_down})"
        );
    }

    #[test]
    fn active_table_cell_renders_focus_border_in_light_and_dark_themes_without_shifting_geometry() {
        for dark in [false, true] {
            settings::register_bundled_fonts();
            let env = Env {
                system_dark: dark,
                scale: 2.0,
            };
            let mut state = State::default();
            state.appearance.theme = if dark { Theme::Dark } else { Theme::Light };
            state.open_document_in_tab(OpenDocument::file(
                TEST_SAMPLE.to_owned(),
                PathBuf::from("README.md"),
            ));
            let mut rt = Runtime::new(state, view, DEFAULT_WINDOW_SIZE, env);
            rt.set_font_families(settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT);
            rt.frame(0.0);

            let table_id = (0..open_document(&rt.state).blocks.len())
                .find_map(|i| {
                    let doc = open_document(&rt.state);
                    let id = doc.blocks.id_at(i)?;
                    doc.blocks.with_block(i, doc.focused_block, |b| {
                        matches!(b, EditorBlock::Table { .. }).then_some(id)
                    })?
                })
                .expect("table block");
            let active_wrap_key = format!("table-{table_id}-wrap-1-0");
            let sibling_wrap_key = format!("table-{table_id}-wrap-1-1");
            let unfocused_rect = element_info(&rt, &active_wrap_key).rect;

            rt.update(|s, tx| {
                let doc = s.active_document_mut().expect("active doc");
                if let Some(EditorBlock::Table { table, .. }) =
                    doc.blocks.materialize_by_id_mut(table_id)
                {
                    table.active_cell = (1, 0);
                    if let Some(cell) = table.cell_mut(1, 0) {
                        cell.focused = true;
                    }
                }
                doc.focused_block = Some(table_id);
                tx.focus(format!("table-{table_id}-cell-1-0"), false);
            });
            for _ in 0..30 {
                rt.frame(1.0 / 60.0);
            }
            let out = rt.frame_snapshot(0.0);

            let k = kit(dark);
            let active_info = element_info(&rt, &active_wrap_key);
            assert!(
                active_info
                    .border_color
                    .is_some_and(|c| colors_close(c, k.c.border_focus)),
                "active table cell must draw border_focus (dark={dark}), got {:?} (expected {:?}, focused_block={:?})",
                active_info.border_color,
                k.c.border_focus,
                open_document(&rt.state).focused_block
            );
            assert!(
                (active_info.rect[2] - unfocused_rect[2]).abs() <= 0.5,
                "active table cell border must not shift column width (dark={dark}): before={}, after={}",
                unfocused_rect[2],
                active_info.rect[2]
            );

            let active_idx = rt
                .elements()
                .iter()
                .position(|e| e.key.as_deref() == Some(active_wrap_key.as_str()))
                .expect("active wrap element index");
            let border_widths = out
                .snapshot
                .commands
                .iter()
                .find_map(|cmd| match cmd {
                    PaintCommand::Border {
                        element_index,
                        widths,
                        ..
                    } if *element_index == Some(active_idx) => Some(*widths),
                    _ => None,
                })
                .expect("active table cell border paint command");
            assert_eq!(border_widths, [1.5, 1.5, 1.5, 1.5]);

            assert!(
                element_info(&rt, &sibling_wrap_key).border_color.is_none(),
                "inactive sibling table cell must not draw focus border (dark={dark})"
            );
        }
    }

    #[test]
    fn incremental_single_block_find_refresh_matches_full_refresh_for_rich_code_and_table() {
        let md = concat!(
            "# Alpha Heading\n\n",
            "Intro paragraph with **alpha** and [alpha link][ref1].\n\n",
            "```rust\nlet alpha = 1;\nlet beta = alpha + 2;\n```\n\n",
            "| Col A | Col B |\n",
            "| --- | --- |\n",
            "| alpha cell | beta cell |\n",
            "| gamma | alpha end |\n\n",
            "Trailing paragraph without match.\n\n",
            "[ref1]: https://example.com\n"
        );
        let mut doc = OpenDocument::new(md.to_owned(), DocumentOrigin::Untitled);
        doc.switch_to_preview();
        doc.find_replace.open = true;
        doc.find_replace.query = rune::TextEdit::new("alpha");
        doc.refresh_find_matches();

        let rich_id = doc.blocks.id_at(1).unwrap();
        let code_id = doc.blocks.id_at(2).unwrap();
        let table_id = doc.blocks.id_at(3).unwrap();
        let trailing_id = doc.blocks.id_at(4).unwrap();

        // 1. Edit rich block: change match count and positions.
        if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(rich_id) {
            edit.text = "Edited alpha one, alpha two, alpha three".to_owned();
        }
        doc.blocks.reset_searchable_block_visit_count();
        doc.refresh_find_matches_for_block(rich_id);
        assert_eq!(doc.blocks.searchable_block_visit_count(), 1);
        let incremental_rich = doc.find_replace.matches.clone();
        doc.refresh_find_matches();
        assert_eq!(incremental_rich, doc.find_replace.matches);

        // 2. Edit code block: remove all matches in code block.
        if let Some(EditorBlock::Code { edit, .. }) = doc.blocks.materialize_by_id_mut(code_id) {
            edit.text = "let x = 42;\n".to_owned();
        }
        doc.blocks.reset_searchable_block_visit_count();
        doc.refresh_find_matches_for_block(code_id);
        assert_eq!(doc.blocks.searchable_block_visit_count(), 1);
        let incremental_code = doc.find_replace.matches.clone();
        doc.refresh_find_matches();
        assert_eq!(incremental_code, doc.find_replace.matches);

        // 3. Edit table cell: add matches in a previously non-matching cell.
        if let Some(EditorBlock::Table { table, .. }) = doc.blocks.materialize_by_id_mut(table_id)
            && let Some(cell) = table.cell_mut(1, 1)
        {
            cell.text = "beta alpha alpha".to_owned();
        }
        doc.blocks.reset_searchable_block_visit_count();
        doc.refresh_find_matches_for_block(table_id);
        assert_eq!(doc.blocks.searchable_block_visit_count(), 1);
        let incremental_table = doc.find_replace.matches.clone();
        doc.refresh_find_matches();
        assert_eq!(incremental_table, doc.find_replace.matches);

        // 4. Add a match to a trailing block that previously had zero matches.
        if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(trailing_id)
        {
            edit.text = "Now trailing has alpha!".to_owned();
        }
        doc.blocks.reset_searchable_block_visit_count();
        doc.refresh_find_matches_for_block(trailing_id);
        assert_eq!(doc.blocks.searchable_block_visit_count(), 1);
        let incremental_trailing = doc.find_replace.matches.clone();
        doc.refresh_find_matches();
        assert_eq!(incremental_trailing, doc.find_replace.matches);
    }

    #[test]
    fn benchmark_find_and_single_block_edit_on_large_document() {
        let mut md = String::with_capacity(200_000);
        for i in 0..250 {
            md.push_str(&format!(
                "Paragraph {i} with **bold markdown** and [reference link][docs] plus 中文搜索文本。\n\n"
            ));
            md.push_str(&format!(
                "```rust\nfn sample_{i}() {{ let s = \"markdown\"; println!(\"{{s}}\"); }}\n```\n\n"
            ));
            md.push_str(&format!(
                "| Key {i} | Value |\n| --- | --- |\n| markdown item | 中文条目 {i} |\n\n"
            ));
            md.push_str(&format!(
                "Plain paragraph {i} describing markdown rendering and incremental updates.\n\n"
            ));
        }
        md.push_str("[docs]: https://example.com/markdown-docs\n");

        let mut doc = OpenDocument::new(md, DocumentOrigin::Untitled);
        doc.switch_to_preview();
        assert_eq!(doc.blocks.len(), 1000);
        doc.find_replace.open = true;

        // Workload A: sequential Find bar typing "m".."markdown".
        let queries = [
            "m", "ma", "mar", "mark", "markd", "markdo", "markdow", "markdown",
        ];
        doc.blocks.reset_raw_materialization_count();
        let t_a = std::time::Instant::now();
        let mut keystroke_1_mats = 0usize;
        let mut keystrokes_2_to_8_mats = 0usize;
        for (step, q) in queries.iter().enumerate() {
            doc.blocks.reset_raw_materialization_count();
            doc.find_replace.query = rune::TextEdit::new(*q);
            doc.refresh_find_matches();
            let mats = doc.blocks.raw_materialization_count();
            if step == 0 {
                keystroke_1_mats = mats;
            } else {
                keystrokes_2_to_8_mats += mats;
            }
        }
        let elapsed_a = t_a.elapsed();
        assert!(keystroke_1_mats > 0);
        assert_eq!(
            keystrokes_2_to_8_mats, 0,
            "keystrokes 2..8 should trigger zero raw block materializations"
        );
        assert_eq!(doc.find_replace.matches.len(), 1000);

        // Workload B: 20 single-block Preview edits with Find open on "markdown".
        let target_id = doc.blocks.id_at(500).unwrap();
        let t_b = std::time::Instant::now();
        let mut total_visits = 0usize;
        for edit_idx in 0..20 {
            if let Some(EditorBlock::Rich { edit, .. }) =
                doc.blocks.materialize_by_id_mut(target_id)
            {
                edit.text =
                    format!("Edited paragraph {edit_idx} with markdown and another markdown match");
            }
            doc.blocks.reset_searchable_block_visit_count();
            doc.mark_block_modified(target_id);
            let visits = doc.blocks.searchable_block_visit_count();
            assert_eq!(visits, 1, "each single-block edit should scan only 1 block");
            total_visits += visits;
        }
        let elapsed_b = t_b.elapsed();
        let after_incremental = doc.find_replace.matches.clone();
        doc.refresh_find_matches();
        assert_eq!(after_incremental, doc.find_replace.matches);
        assert_eq!(total_visits, 20);

        eprintln!(
            "[bench] Workload A (8 keystrokes, 1000 blocks): {:.2} ms (keystroke1_mats={}, keystrokes2..8_mats={})",
            elapsed_a.as_secs_f64() * 1000.0,
            keystroke_1_mats,
            keystrokes_2_to_8_mats,
        );
        eprintln!(
            "[bench] Workload B (20 single-block edits, 1000 blocks): {:.2} ms (blocks_scanned_per_edit={})",
            elapsed_b.as_secs_f64() * 1000.0,
            total_visits / 20,
        );
    }

    #[test]
    fn numbered_list_typing_coalesces_undo_and_skips_full_metadata_refresh() {
        let initial = "1. First item\n2. Second item\n3. Third item\n";
        let path = temp_markdown("numbered-coalesce", initial);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let send_undo = |rt: &mut Runtime<State>| {
            dispatch_key(
                rt,
                KeyEvent {
                    key: Key::Text("z".into()),
                    mods: Mods {
                        cmd: true,
                        ..Mods::default()
                    },
                },
            );
        };

        let first_id = open_document(&rt.state).blocks.id_at(0).unwrap();
        let initial_nums = open_document(&rt.state).cached_ordered_nums.clone();
        assert_eq!(initial_nums, vec![Some(1), Some(2), Some(3)]);

        click(&mut rt, &format!("rich-block-{first_id}"));
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });

        let nums_ptr_before = open_document(&rt.state).cached_ordered_nums.as_ptr();
        let keys_ptr_before = open_document(&rt.state).cached_row_keys.as_ptr();

        for ch in [" ", "a", "b", "c"] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
            rt.frame(1.0 / 60.0);
        }

        let doc = open_document(&rt.state);
        assert_eq!(doc.history.undo_len(), 1);
        assert_eq!(doc.cached_ordered_nums, initial_nums);
        assert_eq!(doc.cached_ordered_nums.as_ptr(), nums_ptr_before);
        assert_eq!(doc.cached_row_keys.as_ptr(), keys_ptr_before);
        assert_eq!(
            doc.markdown_text(),
            "1. First item abc\n2. Second item\n3. Third item\n"
        );

        send_undo(&mut rt);
        let doc = open_document(&rt.state);
        assert_eq!(doc.markdown_text(), initial);
        assert_eq!(doc.cached_ordered_nums, initial_nums);
        assert!(!doc.is_dirty());
    }

    #[test]
    fn converting_paragraph_to_numbered_list_refreshes_ordered_numbers() {
        let initial = "Intro\n\n1. Next item\n2. Last item\n";
        let path = temp_markdown("numbered-convert", initial);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        assert_eq!(
            open_document(&rt.state).cached_ordered_nums,
            vec![None, Some(1), Some(2)]
        );

        let intro_id = open_document(&rt.state).blocks.id_at(0).unwrap();
        click(&mut rt, &format!("rich-block-{intro_id}"));
        rt.key(KeyEvent {
            key: Key::Home,
            mods: Mods::default(),
        });

        for ch in ["1", ".", " "] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
            rt.frame(1.0 / 60.0);
        }

        let doc = open_document(&rt.state);
        assert_eq!(doc.cached_ordered_nums, vec![Some(1), Some(2), Some(3)]);
        assert_eq!(
            doc.markdown_text(),
            "1. Intro\n2. Next item\n3. Last item\n"
        );
    }

    #[test]
    fn editing_numbered_heading_updates_headings_and_row_keys_without_full_refresh() {
        let initial = "1. ## Alpha\n2. Beta\n";
        let path = temp_markdown("numbered-heading", initial);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let first_id = open_document(&rt.state).blocks.id_at(0).unwrap();
        assert_eq!(
            open_document(&rt.state).blocks.with_block(0, None, |b| {
                match b {
                    EditorBlock::Rich { kind, .. } => Some(*kind),
                    _ => None,
                }
            }),
            Some(Some(RichBlockKind::Numbered {
                level: 0,
                heading: Some(2),
            }))
        );
        let initial_nums = open_document(&rt.state).cached_ordered_nums.clone();
        assert_eq!(initial_nums, vec![Some(1), Some(2)]);
        let initial_key = open_document(&rt.state).cached_row_keys[0].clone();

        click(&mut rt, &format!("rich-block-{first_id}"));
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        let nums_ptr_before = open_document(&rt.state).cached_ordered_nums.as_ptr();

        for ch in ["!", "?"] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
            rt.frame(1.0 / 60.0);
        }

        let doc = open_document(&rt.state);
        assert_eq!(doc.history.undo_len(), 1);
        assert_eq!(doc.cached_ordered_nums, initial_nums);
        assert_eq!(doc.cached_ordered_nums.as_ptr(), nums_ptr_before);
        assert_eq!(doc.cached_headings.len(), 1);
        assert_eq!(doc.cached_headings[0].level, 2);
        assert_eq!(doc.cached_headings[0].text, "Alpha!?");
        assert_eq!(doc.cached_row_keys[0], doc.cached_headings[0].key);
        assert_ne!(doc.cached_row_keys[0], initial_key);
    }

    #[test]
    fn pasting_into_numbered_list_skips_full_refresh_and_undoes_as_single_step() {
        let initial = "1. First\n2. Second\n";
        let path = temp_markdown("numbered-paste", initial);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let send_undo = |rt: &mut Runtime<State>| {
            dispatch_key(
                rt,
                KeyEvent {
                    key: Key::Text("z".into()),
                    mods: Mods {
                        cmd: true,
                        ..Mods::default()
                    },
                },
            );
        };

        let first_id = open_document(&rt.state).blocks.id_at(0).unwrap();
        let initial_nums = open_document(&rt.state).cached_ordered_nums.clone();
        assert_eq!(initial_nums, vec![Some(1), Some(2)]);

        click(&mut rt, &format!("rich-block-{first_id}"));
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });

        // Plain-text paste into an existing numbered list item.
        let nums_ptr_before = open_document(&rt.state).cached_ordered_nums.as_ptr();
        rt.paste(" pasted");
        rt.frame(1.0 / 60.0);

        let doc = open_document(&rt.state);
        assert_eq!(doc.cached_ordered_nums, initial_nums);
        assert_eq!(doc.cached_ordered_nums.as_ptr(), nums_ptr_before);
        assert_eq!(doc.markdown_text(), "1. First pasted\n2. Second\n");
        assert_eq!(doc.history.undo_len(), 1);

        send_undo(&mut rt);
        assert_eq!(open_document(&rt.state).markdown_text(), initial);
        assert_eq!(open_document(&rt.state).cached_ordered_nums, initial_nums);

        // Smart paste (HTML) exercises the SmartPasteOutcome::Applied branch in on_input_paste
        // and must not trigger a full metadata refresh or coalesce with prior typing.
        rt.key(KeyEvent {
            key: Key::Text(" ".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).history.undo_len(), 1);

        let nums_ptr_before_smart = open_document(&rt.state).cached_ordered_nums.as_ptr();
        rt.paste_content(rune::ClipboardContent::new("bold").with_html("<strong>bold</strong>"));
        rt.frame(1.0 / 60.0);

        let doc = open_document(&rt.state);
        assert_eq!(doc.cached_ordered_nums, initial_nums);
        assert_eq!(doc.cached_ordered_nums.as_ptr(), nums_ptr_before_smart);
        assert_eq!(doc.markdown_text(), "1. First **bold**\n2. Second\n");
        assert!(doc.history.undo_len() >= 2);
    }

    #[test]
    #[ignore = "run in release mode with -- --ignored --nocapture"]
    fn numbered_list_single_block_metadata_refresh_outperforms_full_refresh_on_large_doc() {
        let mut md = String::new();
        for i in 0..1000 {
            md.push_str(&format!("# Heading {i}\n\n1. Numbered item {i} body.\n\n"));
        }

        let measure = |use_full_refresh: bool| -> (std::time::Duration, std::time::Duration) {
            let mut doc = OpenDocument::file(md.clone(), PathBuf::from("large_numbered.md"));
            assert_eq!(doc.blocks.len(), 2000);
            let target_id = doc.blocks.id_at(1001).unwrap();
            let mut samples = Vec::with_capacity(200);
            for i in 0..200 {
                if let Some(EditorBlock::Rich { edit, .. }) =
                    doc.blocks.materialize_by_id_mut(target_id)
                {
                    // Keep line count stable by alternating a single character edit.
                    if i % 2 == 0 {
                        edit.text.push('x');
                    } else {
                        edit.text.pop();
                    }
                }
                doc.bump_block_rev(target_id);
                let start = std::time::Instant::now();
                if use_full_refresh {
                    doc.refresh_block_metadata();
                } else {
                    doc.refresh_single_block_metadata(target_id);
                }
                samples.push(start.elapsed());
                doc.mark_blocks_modified();
            }
            samples.sort_unstable();
            let median = samples[samples.len() / 2];
            let p95 = samples[(samples.len() * 95) / 100];
            (median, p95)
        };

        let (full_median, full_p95) = measure(true);
        let (single_median, single_p95) = measure(false);
        eprintln!(
            "2000-block numbered-list metadata refresh (200 edits): \
             full median={full_median:?} p95={full_p95:?} | \
             single median={single_median:?} p95={single_p95:?}"
        );
        assert!(
            single_median < full_median,
            "expected single-block refresh ({single_median:?}) to be faster than full refresh ({full_median:?})"
        );
    }

    #[test]
    fn benchmark_source_mode_large_document_history() {
        let line = "# Section Heading\n\nLorem ipsum dolor sit amet, consectetur adipiscing elit. Sed do eiusmod tempor.\n\n";
        let mut fixture = String::with_capacity(2 * 1024 * 1024 + 1024);
        while fixture.len() < 2 * 1024 * 1024 {
            fixture.push_str(line);
        }

        // 1. 500 sequential keystroke cycles (ensure_source_snapshot, 1-byte insert, commit_source_snapshot).
        let mut doc = OpenDocument::new(fixture.clone(), DocumentOrigin::Untitled);
        let end_pos = doc.edit.text.len();
        doc.edit.set_caret(end_pos);
        doc.ensure_source_snapshot();
        let t0 = std::time::Instant::now();
        for _ in 0..500 {
            doc.ensure_source_snapshot();
            doc.edit.insert("a");
            doc.commit_source_snapshot();
        }
        let keystroke_elapsed = t0.elapsed();

        // 2. 50 undo/redo cycles on 50 non-coalesced edits.
        let mut rt = runtime();
        rt.update(|s, _| {
            let mut d = OpenDocument::new(fixture.clone(), DocumentOrigin::Untitled);
            let pos = d.edit.text.len();
            d.edit.set_caret(pos);
            for i in 0..50 {
                d.ensure_source_snapshot();
                d.edit.insert(if i % 2 == 0 { "x" } else { "y" });
                d.commit_source_snapshot_with_coalesce(false);
            }
            *open_document_mut(s) = d;
        });
        let t1 = std::time::Instant::now();
        rt.update(|s, tx| {
            let d = open_document_mut(s);
            for _ in 0..50 {
                assert!(d.apply_undo(tx));
            }
            for _ in 0..50 {
                assert!(d.apply_redo(tx));
            }
        });
        let undo_redo_elapsed = t1.elapsed();

        // 3. Retained bytes across 200 non-coalesced SourceText entries.
        let mut mem_doc = OpenDocument::new(fixture, DocumentOrigin::Untitled);
        let pos = mem_doc.edit.text.len();
        mem_doc.edit.set_caret(pos);
        for _ in 0..crate::history::MAX_HISTORY_ENTRIES {
            mem_doc.ensure_source_snapshot();
            mem_doc.edit.insert("z");
            mem_doc.commit_source_snapshot_with_coalesce(false);
        }
        let retained_bytes = mem_doc.history.source_text_heap_bytes();
        eprintln!(
            "BENCHMARK 2MB: 500_keystrokes={:?}, 50_undo_redo={:?}, 200_entries_bytes={}",
            keystroke_elapsed, undo_redo_elapsed, retained_bytes
        );
        assert!(
            retained_bytes < 1024 * 1024,
            "expected < 1 MB retained across 200 edits on 2 MB doc, got {retained_bytes} bytes"
        );
    }

    #[test]
    fn source_mode_delta_history_preserves_text_caret_and_dirty_across_all_edit_paths() {
        let initial = "# Café 🌍\r\n\r\nfoo bar foo\r\n";
        let mut rt = runtime();
        rt.update(|s, _| {
            let doc = OpenDocument::new(initial.to_owned(), DocumentOrigin::Untitled);
            *open_document_mut(s) = doc;
        });

        // 1. Coalesced typing burst + UTF-8 + backspace, with caret tracking.
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            let pos = doc.edit.text.find("bar").unwrap();
            doc.edit.set_caret(pos);
            doc.ensure_source_snapshot();
            // Redundant ensure_source_snapshot at same rev updates caret without clobbering snapshot.
            doc.ensure_source_snapshot();
            doc.edit.insert("你");
            doc.commit_source_snapshot();
            doc.ensure_source_snapshot();
            doc.edit.insert("好");
            doc.commit_source_snapshot();
            doc.ensure_source_snapshot();
            let focus = doc.edit.focus;
            let prev = doc.edit.text.floor_char_boundary(focus - 1);
            doc.edit.set_selection(prev, focus);
            doc.edit.insert("");
            doc.commit_source_snapshot();
        });
        let after_typing = open_document(&rt.state).markdown_text();
        assert_eq!(after_typing, "# Café 🌍\r\n\r\nfoo 你bar foo\r\n");
        assert!(open_document(&rt.state).is_dirty());
        assert_eq!(open_document(&rt.state).history.undo_len(), 1);

        // 2. Source-mode replace_current_match.
        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            doc.open_find_replace(true, tx);
            doc.find_replace.query = rune::TextEdit::new("foo");
            doc.find_replace.replacement = rune::TextEdit::new("baz");
            doc.sync_find_matches();
            assert!(doc.replace_current_match(tx));
        });
        let after_replace_one = open_document(&rt.state).markdown_text();
        assert_eq!(after_replace_one, "# Café 🌍\r\n\r\nbaz 你bar foo\r\n");
        assert_eq!(open_document(&rt.state).history.undo_len(), 2);

        // 3. Source-mode replace_all_matches.
        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            doc.find_replace.query = rune::TextEdit::new("o");
            doc.find_replace.replacement = rune::TextEdit::new("0");
            doc.sync_find_matches();
            let replaced = doc.replace_all_matches(tx);
            assert_eq!(replaced, 2);
        });
        let after_replace_all = open_document(&rt.state).markdown_text();
        assert_eq!(after_replace_all, "# Café 🌍\r\n\r\nbaz 你bar f00\r\n");
        assert_eq!(open_document(&rt.state).history.undo_len(), 3);

        // 4. Source-mode image drop path (ensure_source_snapshot + insert + commit_source_snapshot).
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            let end = doc.edit.text.len();
            doc.edit.set_caret(end);
            doc.ensure_source_snapshot();
            doc.edit.insert("![img](pic.png)");
            doc.commit_source_snapshot();
        });
        let after_drop = open_document(&rt.state).markdown_text();
        assert_eq!(
            after_drop,
            "# Café 🌍\r\n\r\nbaz 你bar f00\r\n![img](pic.png)"
        );
        assert_eq!(open_document(&rt.state).history.undo_len(), 4);

        let undo = |rt: &mut Runtime<State>| {
            rt.update(|s, tx| assert!(open_document_mut(s).apply_undo(tx)));
        };
        let redo = |rt: &mut Runtime<State>| {
            rt.update(|s, tx| assert!(open_document_mut(s).apply_redo(tx)));
        };

        // Undo all 4 steps and verify exact text, caret, and dirty state.
        undo(&mut rt);
        assert_eq!(open_document(&rt.state).markdown_text(), after_replace_all);
        assert_eq!(open_document(&rt.state).edit.focus, after_replace_all.len());

        undo(&mut rt);
        assert_eq!(open_document(&rt.state).markdown_text(), after_replace_one);

        undo(&mut rt);
        assert_eq!(open_document(&rt.state).markdown_text(), after_typing);

        undo(&mut rt);
        assert_eq!(open_document(&rt.state).markdown_text(), initial);
        assert_eq!(
            open_document(&rt.state).edit.focus,
            initial.find("bar").unwrap()
        );
        assert!(!open_document(&rt.state).is_dirty());

        // Redo all 4 steps and verify byte-identical restoration.
        redo(&mut rt);
        assert_eq!(open_document(&rt.state).markdown_text(), after_typing);
        assert!(open_document(&rt.state).is_dirty());

        redo(&mut rt);
        assert_eq!(open_document(&rt.state).markdown_text(), after_replace_one);

        redo(&mut rt);
        assert_eq!(open_document(&rt.state).markdown_text(), after_replace_all);

        redo(&mut rt);
        assert_eq!(open_document(&rt.state).markdown_text(), after_drop);
        assert_eq!(open_document(&rt.state).edit.focus, after_drop.len());
    }

    #[test]
    fn source_mode_start_of_file_bounded_snapshot_and_undo_redo() {
        let line = "# Section Heading\n\nLorem ipsum dolor sit amet, consectetur adipiscing elit. Sed do eiusmod tempor.\n\n";
        let mut fixture = String::with_capacity(128 * 1024 + 1024);
        while fixture.len() < 128 * 1024 {
            fixture.push_str(line);
        }

        let mut rt = runtime();
        rt.update(|s, _| {
            let mut doc = OpenDocument::new(fixture.clone(), DocumentOrigin::Untitled);
            doc.edit.set_caret(0);
            doc.ensure_source_snapshot();
            let pre_commit_bytes = doc.pending_source_snapshot_heap_bytes();
            assert!(
                pre_commit_bytes > 0 && pre_commit_bytes < 16 * 1024,
                "expected bounded pre-edit window < 16 KB, got {pre_commit_bytes} bytes"
            );
            *open_document_mut(s) = doc;
        });

        rt.update(|s, _| {
            let doc = open_document_mut(s);
            for _ in 0..32 {
                doc.ensure_source_snapshot();
                doc.edit.insert("a");
                doc.commit_source_snapshot();
            }
            assert_eq!(
                doc.pending_source_snapshot_heap_bytes(),
                0,
                "pending_source_snapshot must retain 0 bytes after commit"
            );
        });

        let expected_after = format!("{}{}", "a".repeat(32), fixture);
        assert_eq!(open_document(&rt.state).markdown_text(), expected_after);

        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            assert!(doc.apply_undo(tx));
            assert_eq!(doc.pending_source_snapshot_heap_bytes(), 0);
            assert_eq!(doc.edit.text, fixture);
            assert!(doc.apply_redo(tx));
            assert_eq!(doc.pending_source_snapshot_heap_bytes(), 0);
            assert_eq!(doc.edit.text, expected_after);
        });
    }

    #[test]
    #[ignore = "run in release mode with -- --ignored --nocapture"]
    fn benchmark_source_mode_start_of_file_large_document_history() {
        let line = "# Section Heading\n\nLorem ipsum dolor sit amet, consectetur adipiscing elit. Sed do eiusmod tempor.\n\n";
        let mut fixture = String::with_capacity(2 * 1024 * 1024 + 1024);
        while fixture.len() < 2 * 1024 * 1024 {
            fixture.push_str(line);
        }

        let mut rt = runtime();
        rt.update(|s, _| {
            let mut doc = OpenDocument::new(fixture.clone(), DocumentOrigin::Untitled);
            doc.edit.set_caret(0);
            doc.ensure_source_snapshot();
            let pre_commit_bytes = doc.pending_source_snapshot_heap_bytes();
            assert!(
                pre_commit_bytes > 0 && pre_commit_bytes < 16 * 1024,
                "expected bounded pre-edit window < 16 KB, got {pre_commit_bytes} bytes"
            );
            *open_document_mut(s) = doc;
        });

        let t0 = std::time::Instant::now();
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            for _ in 0..500 {
                doc.ensure_source_snapshot();
                doc.edit.insert("a");
                doc.commit_source_snapshot();
            }
            assert_eq!(
                doc.pending_source_snapshot_heap_bytes(),
                0,
                "pending_source_snapshot must retain 0 bytes after commit"
            );
        });
        let start_of_file_elapsed = t0.elapsed();

        // Baseline: full-document duplicate buffer + full diff_source_text + replace_range at offset 0.
        let baseline_elapsed = {
            let mut base_doc = OpenDocument::new(fixture.clone(), DocumentOrigin::Untitled);
            base_doc.edit.set_caret(0);
            let t_base = std::time::Instant::now();
            let mut dup = base_doc.edit.text.clone();
            for _ in 0..500 {
                base_doc.edit.insert("a");
                base_doc.mark_source_modified();
                let (start, removed, inserted) =
                    crate::history::diff_source_text(&dup, &base_doc.edit.text);
                dup.replace_range(start..start + removed.len(), &inserted);
            }
            assert_eq!(dup.len(), base_doc.edit.text.len());
            t_base.elapsed()
        };

        let expected_after = format!("{}{}", "a".repeat(500), fixture);
        assert_eq!(open_document(&rt.state).markdown_text(), expected_after);

        let t1 = std::time::Instant::now();
        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            assert!(doc.apply_undo(tx));
            assert_eq!(doc.pending_source_snapshot_heap_bytes(), 0);
            assert_eq!(doc.edit.text, fixture);
            assert!(doc.apply_redo(tx));
            assert_eq!(doc.pending_source_snapshot_heap_bytes(), 0);
            assert_eq!(doc.edit.text, expected_after);
        });
        let undo_redo_elapsed = t1.elapsed();

        eprintln!(
            "BENCHMARK 2MB START-OF-FILE: bounded_500_keystrokes={start_of_file_elapsed:?}, baseline_500_keystrokes={baseline_elapsed:?}, undo_redo={undo_redo_elapsed:?}, retained_snapshot_bytes=0"
        );
        assert!(
            start_of_file_elapsed < baseline_elapsed,
            "expected bounded start-of-file keystrokes ({start_of_file_elapsed:?}) to be faster than full-buffer baseline ({baseline_elapsed:?})"
        );
    }

    #[test]
    fn source_mode_bounded_window_handles_start_middle_end_utf8_crlf_and_large_selection() {
        let mut initial = String::new();
        for i in 0..400 {
            initial.push_str(&format!(
                "Line {i:04}: Café 🌍 你好 alpha beta gamma delta epsilon.\r\n"
            ));
        }
        assert!(initial.len() > 20 * 1024);

        let mut rt = runtime();
        rt.update(|s, _| {
            *open_document_mut(s) = OpenDocument::new(initial.clone(), DocumentOrigin::Untitled);
        });

        // 1. Start-of-file typing + backspace (coalesced).
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.edit.set_caret(0);
            doc.ensure_source_snapshot();
            assert!(doc.pending_source_snapshot_heap_bytes() < 16 * 1024);
            doc.edit.insert("你");
            doc.commit_source_snapshot();
            assert_eq!(doc.pending_source_snapshot_heap_bytes(), 0);

            doc.ensure_source_snapshot();
            doc.edit.insert("好");
            doc.commit_source_snapshot();
            assert_eq!(doc.pending_source_snapshot_heap_bytes(), 0);

            // Backspace the second CJK char.
            doc.ensure_source_snapshot();
            let focus = doc.edit.focus;
            let prev = doc.edit.text.floor_char_boundary(focus - 1);
            doc.edit.set_selection(prev, focus);
            doc.edit.insert("");
            doc.commit_source_snapshot();
            assert_eq!(doc.pending_source_snapshot_heap_bytes(), 0);
        });
        let after_start = open_document(&rt.state).markdown_text();
        assert!(after_start.starts_with("你Line 0000:"));

        // 2. Middle-of-file forward delete + UTF-8 insert (non-coalesced).
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            let mid = doc.edit.text.find("Line 0200:").unwrap();
            doc.edit.set_caret(mid);
            doc.ensure_source_snapshot();
            assert!(doc.pending_source_snapshot_heap_bytes() < 16 * 1024);
            // Forward delete "Line "
            doc.edit.set_selection(mid, mid + 5);
            doc.edit.insert("Row 🌍 ");
            doc.commit_source_snapshot_with_coalesce(false);
            assert_eq!(doc.pending_source_snapshot_heap_bytes(), 0);
        });
        let after_mid = open_document(&rt.state).markdown_text();
        assert!(after_mid.contains("Row 🌍 0200:"));

        // 3. End-of-file append + direct delta image drop + find/replace.
        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            let end = doc.edit.text.len();
            doc.edit.set_caret(end);
            doc.insert_source_text("![drop](img.png)\r\n", false);
            assert_eq!(doc.pending_source_snapshot_heap_bytes(), 0);

            doc.open_find_replace(true, tx);
            doc.find_replace.query = rune::TextEdit::new("Line 0350:");
            doc.find_replace.replacement = rune::TextEdit::new("Replaced 0350:");
            doc.sync_find_matches();
            assert!(doc.replace_current_match(tx));
            assert_eq!(doc.pending_source_snapshot_heap_bytes(), 0);
        });
        let after_direct = open_document(&rt.state).markdown_text();
        assert!(after_direct.ends_with("![drop](img.png)\r\n"));
        assert!(after_direct.contains("Replaced 0350:"));

        // 4. Large selection deletion (~10 KB in the middle).
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            let sel_start = doc.edit.text.find("Line 0050:").unwrap();
            let sel_end = doc.edit.text.find("Line 0220:").unwrap();
            assert!(sel_end - sel_start > 8 * 1024);
            doc.edit.set_selection(sel_start, sel_end);
            doc.ensure_source_snapshot();
            doc.edit.insert("[TRIMMED]\r\n");
            doc.commit_source_snapshot_with_coalesce(false);
            assert_eq!(doc.pending_source_snapshot_heap_bytes(), 0);
        });
        let after_large_del = open_document(&rt.state).markdown_text();
        assert!(after_large_del.contains("[TRIMMED]\r\n"));
        assert!(!after_large_del.contains("Line 0100:"));

        // 5. Full-document replacement (Ctrl+A + paste).
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            let full_len = doc.edit.text.len();
            doc.edit.set_selection(0, full_len);
            doc.ensure_source_snapshot();
            doc.edit.insert("fresh doc");
            doc.commit_source_snapshot_with_coalesce(false);
            assert_eq!(doc.pending_source_snapshot_heap_bytes(), 0);
        });
        assert_eq!(open_document(&rt.state).markdown_text(), "fresh doc");

        // Undo all 6 steps back to initial.
        let expected_states = [
            after_large_del.as_str(),
            after_direct.as_str(),
            // before replace_current_match (after insert_source_text)
        ];
        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            assert!(doc.apply_undo(tx));
            assert_eq!(doc.edit.text, expected_states[0]);
            assert_eq!(doc.pending_source_snapshot_heap_bytes(), 0);

            assert!(doc.apply_undo(tx));
            assert_eq!(doc.edit.text, expected_states[1]);

            assert!(doc.apply_undo(tx)); // undo replace_current_match
            assert!(doc.apply_undo(tx)); // undo insert_source_text
            assert_eq!(doc.edit.text, after_mid);

            assert!(doc.apply_undo(tx)); // undo mid edit
            assert_eq!(doc.edit.text, after_start);

            assert!(doc.apply_undo(tx)); // undo start burst
            assert_eq!(doc.edit.text, initial);
            assert!(!doc.is_dirty());

            // Redo all 6 steps back to "fresh doc".
            for _ in 0..6 {
                assert!(doc.apply_redo(tx));
                assert_eq!(doc.pending_source_snapshot_heap_bytes(), 0);
            }
            assert_eq!(doc.edit.text, "fresh doc");
        });
    }

    #[test]
    fn source_mode_out_of_window_mutation_drops_stale_window_safely() {
        let mut initial = String::new();
        for i in 0..400 {
            initial.push_str(&format!("Unique line {i:04}: payload-{i:04}-abcdefghij.\n"));
        }
        assert!(initial.len() > 16 * 1024);

        let mut rt = runtime();
        rt.update(|s, _| {
            let mut doc = OpenDocument::new(initial.clone(), DocumentOrigin::Untitled);
            // Record one valid edit so we can confirm existing history stays intact.
            doc.edit.set_caret(0);
            doc.ensure_source_snapshot();
            doc.edit.insert("X");
            doc.commit_source_snapshot_with_coalesce(false);
            assert_eq!(doc.history.undo_len(), 1);

            // Capture window at start of document, then mutate far past window_end.
            doc.edit.set_caret(0);
            doc.ensure_source_snapshot();
            let far_pos = doc.edit.text.len() - 10;
            doc.edit.text.insert_str(far_pos, "OUT_OF_WINDOW");
            let expected_after_far = doc.edit.text.clone();
            doc.commit_source_snapshot_with_coalesce(false);

            assert_eq!(doc.pending_source_snapshot_heap_bytes(), 0);
            assert_eq!(doc.edit.text, expected_after_far);
            assert_eq!(
                doc.history.undo_len(),
                1,
                "out-of-window suffix mutation must not push a corrupted delta"
            );

            // Capture window at end of document, then mutate at byte 0 (before window_start).
            let end = doc.edit.text.len();
            doc.edit.set_caret(end);
            doc.ensure_source_snapshot();
            doc.edit.text.insert_str(0, "PREFIX_MUTATION");
            let expected_after_prefix = doc.edit.text.clone();
            doc.commit_source_snapshot_with_coalesce(false);

            assert_eq!(doc.pending_source_snapshot_heap_bytes(), 0);
            assert_eq!(doc.edit.text, expected_after_prefix);
            assert_eq!(
                doc.history.undo_len(),
                1,
                "out-of-window prefix mutation must not push a corrupted delta"
            );

            *open_document_mut(s) = doc;
        });
    }

    #[test]
    fn config_writer_coalesces_rapid_burst_and_persists_final_snapshot() {
        let dir = std::env::temp_dir().join(format!("mdx-cfg-coalesce-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg_path = dir.join("config.json");

        let mut state = State::default();
        state.load_config(cfg_path.clone(), None);
        assert!(!state.config_writer.has_worker());

        for i in 0..20 {
            state.outline_width = 200.0 + i as f32;
            state.persist_config();
        }
        state.flush_config_sync();

        let loaded = settings::load_config_from(&cfg_path)
            .into_loaded()
            .expect("final snapshot persisted");
        assert_eq!(loaded.outline_width, 219.0);
        assert!(
            state.config_write_count() >= 1 && state.config_write_count() < 20,
            "expected coalescing (<20 writes), got {}",
            state.config_write_count()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persist_config_deduplicates_unchanged_snapshots_and_shutdown_sequence() {
        let dir = std::env::temp_dir().join(format!("mdx-cfg-dedup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg_path = dir.join("config.json");

        // Calling persist_config twice with identical state writes to disk only once.
        let mut state = State::default();
        state.load_config(cfg_path.clone(), None);
        state.appearance.theme = Theme::Dark;
        state.persist_config();
        state.persist_config();
        state.flush_config_sync();
        assert_eq!(state.config_write_count(), 1);
        let saved = settings::load_config_from(&cfg_path)
            .into_loaded()
            .expect("saved dark theme");
        assert_eq!(saved.theme, Theme::Dark);

        // Loading an unchanged config and running close/quit handlers performs 0 disk writes.
        let mut loaded_state = State::default();
        loaded_state.load_config(cfg_path.clone(), None);
        let mut rt = Runtime::new(
            loaded_state,
            view,
            DEFAULT_WINDOW_SIZE,
            Env {
                system_dark: false,
                scale: 1.0,
            },
        );
        rt.frame(0.0);
        rt.update(|s, tx| {
            assert_eq!(handle_close_request(s, tx), rune::CloseResponse::Close);
            assert_eq!(handle_quit_request(s, tx), rune::QuitResponse::Quit);
            execute_close_action_force(s, UnsavedConfirmAction::CloseWindow, tx);
            execute_close_action_force(s, UnsavedConfirmAction::QuitApp, tx);
            windows::handle_window_close(s, tx);
            s.flush_config_sync();
        });
        assert_eq!(rt.state.config_write_count(), 0);
        assert!(!rt.state.config_writer.has_worker());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_initial_paths_batches_multi_file_config_write() {
        let dir = std::env::temp_dir().join(format!("mdx-cfg-batch-init-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let cfg_path = dir.join("config.json");

        let mut files = Vec::new();
        for i in 0..10 {
            let p = dir.join(format!("doc-{i}.md"));
            std::fs::write(&p, format!("# Doc {i}\n")).expect("write temp doc");
            files.push(p);
        }

        let mut state = State::default();
        state.load_config(cfg_path.clone(), None);
        open_initial_paths(&mut state, &files);
        state.flush_config_sync();

        assert_eq!(state.config_write_count(), 1);
        let expected_recent: Vec<PathBuf> = files.iter().rev().take(5).cloned().collect();
        assert_eq!(state.recent, expected_recent);
        let loaded = settings::load_config_from(&cfg_path)
            .into_loaded()
            .expect("batched config saved");
        assert_eq!(loaded.recent, expected_recent);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_external_paths_batches_multi_file_config_write() {
        let dir = std::env::temp_dir().join(format!("mdx-cfg-batch-ext-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let cfg_path = dir.join("config.json");

        let mut files = Vec::new();
        for i in 0..6 {
            let p = dir.join(format!("ext-{i}.md"));
            std::fs::write(&p, format!("# Ext {i}\n")).expect("write temp doc");
            files.push(p);
        }

        let mut state = State::default();
        state.load_config(cfg_path.clone(), None);
        let mut rt = Runtime::new(
            state,
            view,
            DEFAULT_WINDOW_SIZE,
            Env {
                system_dark: false,
                scale: 1.0,
            },
        );
        rt.frame(0.0);
        rt.update(|s, tx| {
            windows::open_external_paths(s, &files, tx);
            s.flush_config_sync();
        });

        assert_eq!(rt.state.config_write_count(), 1);
        let expected_recent: Vec<PathBuf> = files.iter().rev().take(5).cloned().collect();
        let loaded = settings::load_config_from(&cfg_path)
            .into_loaded()
            .expect("batched external config saved");
        assert_eq!(loaded.recent, expected_recent);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn flush_config_sync_persists_pending_changelog_for_relaunch() {
        let dir = std::env::temp_dir().join(format!("mdx-cfg-relaunch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg_path = dir.join("config.json");

        let mut state = State::default();
        state.load_config(cfg_path.clone(), None);
        let pending = updater::PendingChangelog {
            from_version: Some("0.1.8".to_owned()),
            version: "0.1.9".to_owned(),
            tag: "v0.1.9".to_owned(),
            notes: "Release notes".to_owned(),
            html_url: "https://github.com/kurerere/mdx/releases/tag/v0.1.9".to_owned(),
        };
        state.pending_changelog = Some(pending.clone());
        state.flush_config_sync();

        assert_eq!(state.config_write_count(), 1);
        let loaded = settings::load_config_from(&cfg_path)
            .into_loaded()
            .expect("relaunch config flushed");
        assert_eq!(loaded.pending_changelog, Some(pending));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_write_failure_shows_banner_preserves_last_persisted_and_retries() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_dir = dir.path().join("cfg");
        std::fs::create_dir_all(&cfg_dir).expect("create cfg dir");
        let cfg_path = cfg_dir.join("config.json");

        // Start with a valid persisted Light + Zh config.
        let initial_cfg = settings::PersistedConfig {
            language: Language::Zh,
            ..settings::PersistedConfig::default()
        };
        settings::save_config_to(&cfg_path, &initial_cfg).expect("save initial config");

        let mut state = State::default();
        state.load_config(cfg_path.clone(), None);
        let initial_persisted = state.last_persisted_config.clone();
        assert!(initial_persisted.is_some());
        assert!(state.config_alert.is_none());

        let mut rt = Runtime::new(
            state,
            view,
            DEFAULT_WINDOW_SIZE,
            Env {
                system_dark: false,
                scale: 1.0,
            },
        );
        rt.frame(0.0);

        // Simulate an unwritable config location.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&cfg_dir, std::fs::Permissions::from_mode(0o555))
                .expect("make cfg dir read-only");
        }
        #[cfg(not(unix))]
        {
            std::fs::remove_file(&cfg_path).expect("remove initial config");
            std::fs::create_dir_all(&cfg_path).expect("replace config.json with directory");
        }

        // Set a document error too so we verify config_alert does not overwrite State.errors.
        rt.update(|s, _| {
            s.push_error(crate::error::AppError::OpenDialog {
                detail: "Document load failed".to_owned(),
            });
            s.appearance.theme = Theme::Dark;
            s.persist_config();
            s.config_writer.flush();
        });
        rt.update(|s, tx| {
            assert!(poll_app(s, tx.clock(), tx));
        });
        rt.frame(1.0 / 60.0);

        // Verify failure surfaced without overwriting State.errors or last_persisted_config.
        assert_eq!(
            rt.state
                .errors
                .items()
                .last()
                .and_then(|item| item.error.detail()),
            Some("Document load failed")
        );
        assert_eq!(rt.state.last_persisted_config, initial_persisted);
        assert!(matches!(
            rt.state.config_alert,
            Some(ConfigAlert::SaveFailed { .. })
        ));
        assert!(rt.find("error-bar").is_some());
        let bar_zh = element_info(&rt, "config-alert-bar");
        assert_eq!(bar_zh.role, "alert");
        assert!(!bar_zh.focusable);
        assert!(
            bar_zh
                .label
                .as_deref()
                .is_some_and(|l| l.contains("无法保存设置")),
            "expected Zh save error message, got {:?}",
            bar_zh.label
        );
        assert!(rt.find("config-alert-retry").is_some());
        assert!(rt.find("config-alert-dismiss").is_some());

        // Switching to English localizes the banner.
        rt.update(|s, _| s.appearance.language = Language::En);
        rt.frame(1.0 / 60.0);
        let bar_en = element_info(&rt, "config-alert-bar");
        assert!(
            bar_en
                .label
                .as_deref()
                .is_some_and(|l| l.contains("Failed to save settings")),
            "expected En save error message, got {:?}",
            bar_en.label
        );

        // A subsequent persist_config with the same config retries instead of returning early.
        let writes_before = rt.state.config_write_count();
        rt.update(|s, _| {
            s.persist_config();
            s.config_writer.flush();
        });
        rt.update(|s, tx| {
            poll_app(s, tx.clock(), tx);
        });
        assert_eq!(rt.state.config_write_count(), writes_before + 1);
        assert_eq!(rt.state.last_persisted_config, initial_persisted);

        // Restore write permissions and click Retry in the banner.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&cfg_dir, std::fs::Permissions::from_mode(0o755))
                .expect("restore cfg dir permissions");
        }
        #[cfg(not(unix))]
        {
            std::fs::remove_dir_all(&cfg_path).expect("remove blocking directory");
        }

        click(&mut rt, "config-alert-retry");
        rt.update(|s, _| s.config_writer.flush());
        rt.update(|s, tx| {
            assert!(poll_app(s, tx.clock(), tx));
        });
        rt.frame(1.0 / 60.0);

        assert!(rt.state.config_alert.is_none());
        assert!(rt.find("config-alert-bar").is_none());
        assert_eq!(
            rt.state
                .errors
                .items()
                .last()
                .and_then(|item| item.error.detail()),
            Some("Document load failed")
        );
        let saved = settings::load_config_from(&cfg_path)
            .into_loaded()
            .expect("config persisted after retry");
        assert_eq!(saved.theme, Theme::Dark);
        assert_eq!(saved.language, Language::En);
        assert_eq!(
            rt.state
                .last_persisted_config
                .as_ref()
                .map(|c| (c.theme, c.language)),
            Some((Theme::Dark, Language::En))
        );
    }

    #[test]
    fn startup_corrupt_config_creates_backup_loads_defaults_and_shows_warning_banner() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.json");
        let corrupt_payload = "{ \"theme\": \"dark\", broken json";
        std::fs::write(&cfg_path, corrupt_payload).expect("write corrupt config");

        let mut state = State::default();
        state.load_config(cfg_path.clone(), None);

        assert_eq!(state.appearance.theme, Theme::Light);
        assert_eq!(state.appearance.language, Language::default());
        assert!(state.last_persisted_config.is_none());

        let backup_path = match &state.config_alert {
            Some(ConfigAlert::StartupLoadFailed {
                issue: ConfigLoadIssue::Corrupt,
                backup_path: Some(bp),
                ..
            }) => bp.clone(),
            other => panic!("expected StartupLoadFailed::Corrupt with backup, got {other:?}"),
        };
        assert!(backup_path.exists(), "backup file must exist on disk");
        assert_eq!(
            std::fs::read_to_string(&backup_path).expect("read backup"),
            corrupt_payload
        );

        // Even after a subsequent config write succeeds (e.g., startup changelog check),
        // the startup backup warning banner remains visible until dismissed.
        state.consume_startup_changelog("0.1.0");
        state.flush_config_sync();
        assert!(matches!(
            state.config_alert,
            Some(ConfigAlert::StartupLoadFailed {
                issue: ConfigLoadIssue::Corrupt,
                ..
            })
        ));

        state.appearance.language = Language::Zh;
        let mut rt = Runtime::new(
            state,
            view,
            DEFAULT_WINDOW_SIZE,
            Env {
                system_dark: false,
                scale: 1.0,
            },
        );
        rt.frame(0.0);

        let bar_zh = element_info(&rt, "config-alert-bar");
        assert_eq!(bar_zh.role, "alert");
        assert!(!bar_zh.focusable);
        let backup_display = backup_path.display().to_string();
        assert!(
            bar_zh
                .label
                .as_deref()
                .is_some_and(|l| l.contains("配置文件已损坏") && l.contains(&backup_display)),
            "expected Zh corrupt backup warning naming backup path, got {:?}",
            bar_zh.label
        );
        assert!(rt.find("config-alert-dismiss").is_some());

        rt.update(|s, _| s.appearance.language = Language::En);
        rt.frame(1.0 / 60.0);
        let bar_en = element_info(&rt, "config-alert-bar");
        assert!(
            bar_en.label.as_deref().is_some_and(
                |l| l.contains("Settings file was corrupted") && l.contains(&backup_display)
            ),
            "expected En corrupt backup warning naming backup path, got {:?}",
            bar_en.label
        );

        click(&mut rt, "config-alert-dismiss");
        rt.frame(1.0 / 60.0);
        assert!(rt.state.config_alert.is_none());
        assert!(rt.find("config-alert-bar").is_none());
    }

    #[test]
    fn startup_missing_config_loads_defaults_silently_without_backup_or_banner() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.json");

        let mut state = State::default();
        state.load_config(cfg_path, None);

        assert_eq!(state.appearance.theme, Theme::Light);
        assert!(state.config_alert.is_none());
        assert!(state.last_persisted_config.is_none());
        assert_eq!(
            std::fs::read_dir(dir.path()).expect("read dir").count(),
            0,
            "missing config must not create any backup file"
        );

        let mut rt = Runtime::new(
            state,
            view,
            DEFAULT_WINDOW_SIZE,
            Env {
                system_dark: false,
                scale: 1.0,
            },
        );
        rt.frame(0.0);
        assert!(rt.find("config-alert-bar").is_none());
    }

    #[test]
    fn startup_unreadable_config_loads_defaults_and_shows_unreadable_warning() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.json");
        std::fs::create_dir_all(&cfg_path).expect("create directory at config.json");

        let mut state = State::default();
        state.load_config(cfg_path, None);

        assert!(matches!(
            state.config_alert,
            Some(ConfigAlert::StartupLoadFailed {
                issue: ConfigLoadIssue::Unreadable,
                ..
            })
        ));

        state.appearance.language = Language::Zh;
        let mut rt = Runtime::new(
            state,
            view,
            DEFAULT_WINDOW_SIZE,
            Env {
                system_dark: false,
                scale: 1.0,
            },
        );
        rt.frame(0.0);
        let bar_zh = element_info(&rt, "config-alert-bar");
        assert!(
            bar_zh
                .label
                .as_deref()
                .is_some_and(|l| l.contains("无法读取配置文件")),
            "expected Zh unreadable warning, got {:?}",
            bar_zh.label
        );

        rt.update(|s, _| s.appearance.language = Language::En);
        rt.frame(1.0 / 60.0);
        let bar_en = element_info(&rt, "config-alert-bar");
        assert!(
            bar_en
                .label
                .as_deref()
                .is_some_and(|l| l.contains("Settings file could not be read")),
            "expected En unreadable warning, got {:?}",
            bar_en.label
        );
    }

    #[test]
    fn scroll_spy_handles_empty_headings() {
        let mut doc = OpenDocument::file(
            "Just a paragraph without any headings.\n".to_owned(),
            PathBuf::from("no-headings.md"),
        );
        assert!(doc.cached_headings.is_empty());
        assert!(!doc.update_active_heading_from_scroll());
        assert_eq!(doc.active_heading, None);

        doc.active_heading = Some("stale-heading".to_owned());
        assert!(doc.update_active_heading_from_scroll());
        assert_eq!(doc.active_heading, None);
        assert!(!doc.update_active_heading_from_scroll());
    }

    #[test]
    fn scroll_spy_binary_search_boundaries_and_idempotency() {
        let md = "# Zero\n\nPara 0.\n\n## One\n\nPara 1.\n\n## Two\n\nPara 2.\n\n### Three\n\nPara 3.\n\n# Four\n\nPara 4.\n";
        let mut doc = OpenDocument::file(md.to_owned(), PathBuf::from("scroll-spy-bounds.md"));
        assert_eq!(doc.cached_headings.len(), 5);

        let set_reading_y = |doc: &mut OpenDocument, reading_doc_y: f32| {
            doc.canvas_y =
                (TITLEBAR_HEIGHT + crate::ui::outline::OUTLINE_SCROLL_SPY_OFFSET) - reading_doc_y;
        };
        let est_ys: Vec<f32> = doc
            .cached_headings
            .iter()
            .map(|h| 48.0 + doc.cached_row_offsets[h.block_index])
            .collect();

        // Scroll above first heading -> selects heading 0.
        set_reading_y(&mut doc, est_ys[0] - 200.0);
        assert!(doc.update_active_heading_from_scroll());
        assert_eq!(
            doc.active_heading.as_deref(),
            Some(doc.cached_headings[0].key.as_str())
        );
        // Repeated call at the same scroll position is a no-op.
        assert!(!doc.update_active_heading_from_scroll());

        // Just before heading 1 -> still heading 0.
        set_reading_y(&mut doc, est_ys[1] - 0.5);
        assert!(!doc.update_active_heading_from_scroll());
        assert_eq!(
            doc.active_heading.as_deref(),
            Some(doc.cached_headings[0].key.as_str())
        );

        // Exact boundary of heading 1 -> switches to heading 1.
        set_reading_y(&mut doc, est_ys[1]);
        assert!(doc.update_active_heading_from_scroll());
        assert_eq!(
            doc.active_heading.as_deref(),
            Some(doc.cached_headings[1].key.as_str())
        );
        assert!(!doc.update_active_heading_from_scroll());

        // Midpoint between heading 2 and heading 3 -> heading 2.
        let mid_2_3 = (est_ys[2] + est_ys[3]) * 0.5;
        set_reading_y(&mut doc, mid_2_3);
        assert!(doc.update_active_heading_from_scroll());
        assert_eq!(
            doc.active_heading.as_deref(),
            Some(doc.cached_headings[2].key.as_str())
        );

        // Far below last heading -> selects last heading (4).
        set_reading_y(&mut doc, est_ys[4] + 5000.0);
        assert!(doc.update_active_heading_from_scroll());
        assert_eq!(
            doc.active_heading.as_deref(),
            Some(doc.cached_headings[4].key.as_str())
        );
        assert!(!doc.update_active_heading_from_scroll());

        // Scroll back above first heading -> returns to heading 0.
        set_reading_y(&mut doc, -100.0);
        assert!(doc.update_active_heading_from_scroll());
        assert_eq!(
            doc.active_heading.as_deref(),
            Some(doc.cached_headings[0].key.as_str())
        );
    }

    #[test]
    fn scroll_spy_binary_search_mixed_measured_and_estimated_offsets() {
        let mut md = String::new();
        for i in 0..10 {
            md.push_str(&format!(
                "# Section {i}\n\nParagraph content for section {i}.\n\n"
            ));
        }
        let mut doc = OpenDocument::file(md, PathBuf::from("scroll-spy-mixed.md"));
        assert_eq!(doc.cached_headings.len(), 10);

        // Populate measured `block_doc_y` for the middle window of headings (3..7),
        // leaving headings 0..3 and 7..10 to fall back to `48.0 + cached_row_offsets[block_index]`.
        for i in 3..7 {
            let h = &doc.cached_headings[i];
            let est = 48.0 + doc.cached_row_offsets[h.block_index];
            doc.block_doc_y.insert(h.block_id, est + 12.0);
        }

        let resolved_ys: Vec<f32> = doc
            .cached_headings
            .iter()
            .map(|h| {
                doc.block_doc_y
                    .get(&h.block_id)
                    .copied()
                    .unwrap_or_else(|| 48.0 + doc.cached_row_offsets[h.block_index])
            })
            .collect();
        // Verify our mixed test fixture is monotonically ordered.
        assert!(resolved_ys.windows(2).all(|w| w[0] < w[1]));

        let set_reading_y = |doc: &mut OpenDocument, reading_doc_y: f32| {
            doc.canvas_y =
                (TITLEBAR_HEIGHT + crate::ui::outline::OUTLINE_SCROLL_SPY_OFFSET) - reading_doc_y;
        };

        for (i, &y) in resolved_ys.iter().enumerate() {
            // Just before heading i: expects max(0, i - 1).
            let expected_before = i.saturating_sub(1);
            set_reading_y(&mut doc, y - 1.0);
            doc.update_active_heading_from_scroll();
            assert_eq!(
                doc.active_heading.as_deref(),
                Some(doc.cached_headings[expected_before].key.as_str()),
                "before heading {i} (y={y})"
            );

            // At heading i: expects i.
            set_reading_y(&mut doc, y);
            doc.update_active_heading_from_scroll();
            assert_eq!(
                doc.active_heading.as_deref(),
                Some(doc.cached_headings[i].key.as_str()),
                "at heading {i} (y={y})"
            );
            assert!(
                !doc.update_active_heading_from_scroll(),
                "repeat call at heading {i} should report unchanged"
            );

            // Just after heading i: still expects i.
            set_reading_y(&mut doc, y + 1.0);
            assert!(
                !doc.update_active_heading_from_scroll(),
                "1px past heading {i} should keep heading {i}"
            );
            assert_eq!(
                doc.active_heading.as_deref(),
                Some(doc.cached_headings[i].key.as_str()),
                "after heading {i} (y={y})"
            );
        }
    }

    fn srgb_to_linear(c: f32) -> f32 {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn composite_over(fg: Color, bg: Color) -> Color {
        let a = fg.a.clamp(0.0, 1.0);
        Color {
            r: fg.r * a + bg.r * (1.0 - a),
            g: fg.g * a + bg.g * (1.0 - a),
            b: fg.b * a + bg.b * (1.0 - a),
            a: 1.0,
        }
    }

    fn contrast_ratio(a: Color, b: Color) -> f32 {
        let lum = |c: Color| {
            0.2126 * srgb_to_linear(c.r)
                + 0.7152 * srgb_to_linear(c.g)
                + 0.0722 * srgb_to_linear(c.b)
        };
        let la = lum(a);
        let lb = lum(b);
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn control_border_tokens_meet_wcag_non_text_contrast_in_both_themes() {
        for dark in [false, true] {
            let k = kit(dark);
            let theme = if dark { "dark" } else { "light" };
            for (token_name, border) in [
                ("control_border", crate::ui::control_border(&k)),
                (
                    "control_border_strong",
                    crate::ui::control_border_strong(&k),
                ),
            ] {
                for (surface_name, surface) in [
                    ("bg_base", k.c.bg_base),
                    ("page", k.c.page),
                    ("layer_01", k.c.layer_01),
                ] {
                    let composited = composite_over(border, surface);
                    let ratio = contrast_ratio(composited, surface);
                    assert!(
                        ratio >= 3.0,
                        "{theme} {token_name} over {surface_name} must be >= 3:1, got {ratio:.2}:1"
                    );
                }
            }
        }
    }

    #[test]
    fn link_url_input_unfocused_border_meets_wcag_non_text_contrast_in_both_themes() {
        for dark in [false, true] {
            let mut rt = runtime();
            let k = kit(dark);
            let theme = if dark { "dark" } else { "light" };
            let para_id = open_document(&rt.state)
                .blocks
                .id_at(1)
                .expect("paragraph block");
            rt.update(|s, _| {
                s.appearance.theme = if dark { Theme::Dark } else { Theme::Light };
                let doc = s.active_document_mut().expect("active doc");
                doc.focus_rich_block(para_id, None);
                if let Some(EditorBlock::Rich { edit, .. }) =
                    doc.blocks.materialize_by_id_mut(para_id)
                {
                    edit.set_selection(0, 6);
                }
            });
            rt.frame(0.0);
            click(&mut rt, "format-link");

            rt.update(|_, tx| tx.focus("settings-button", true));
            for _ in 0..30 {
                rt.frame(1.0 / 60.0);
            }
            assert!(
                !open_document(&rt.state)
                    .link_popover
                    .as_ref()
                    .expect("link popover still open")
                    .url_edit
                    .focused,
                "{theme} link-url-input should be blurred"
            );

            let rendered_border = element_info(&rt, "link-url-input")
                .border_color
                .expect("link-url-input border_color");
            let expected_border = crate::ui::control_border(&k);
            assert!(
                colors_close(rendered_border, expected_border),
                "{theme} blurred link-url-input must use control_border, got {rendered_border:?} (expected {expected_border:?})"
            );

            let border_over_bg = composite_over(rendered_border, k.c.bg_base);
            let ratio_vs_bg = contrast_ratio(border_over_bg, k.c.bg_base);
            assert!(
                ratio_vs_bg >= 3.0,
                "{theme} link-url-input border over bg_base must be >= 3:1, got {ratio_vs_bg:.2}:1"
            );

            let input_bg = k.alpha(k.c.text_base, if dark { 0.08 } else { 0.04 });
            let composited_input_bg = composite_over(input_bg, k.c.bg_base);
            let ratio_vs_input_bg = contrast_ratio(border_over_bg, composited_input_bg);
            assert!(
                ratio_vs_input_bg >= 3.0,
                "{theme} link-url-input border vs composited input_bg must be >= 3:1, got {ratio_vs_input_bg:.2}:1"
            );
            let border_over_input_bg = composite_over(rendered_border, composited_input_bg);
            let ratio_over_input_bg = contrast_ratio(border_over_input_bg, composited_input_bg);
            assert!(
                ratio_over_input_bg >= 3.0,
                "{theme} link-url-input border composited over input_bg must be >= 3:1, got {ratio_over_input_bg:.2}:1"
            );
        }
    }

    #[test]
    fn interactive_controls_meet_24px_minimum_target_size_and_non_overlap() {
        let md = concat!(
            "### Tiny\n\n",
            "- [ ] Task item\n\n",
            "```rust\nfn main() {}\n```\n\n",
            "| Col A | Col B |\n",
            "| --- | --- |\n",
            "| One | Two |\n",
        );

        let mut rt = runtime();
        rt.update(|s, tx| {
            s.open_document_in_tab(OpenDocument::file(
                md.to_owned(),
                PathBuf::from("a11y-targets.md"),
            ));
            if let Some(doc) = s.active_document_mut() {
                doc.open_find_replace(false, tx);
            }
        });
        rt.frame(1.0 / 60.0);

        let task_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        let table_id = open_document(&rt.state).blocks.id_at(3).unwrap();
        let task_key = format!("task-check-{task_id}");
        let table_head_key = crate::table::cell_key(table_id, 0, 0);
        let table_body_key = crate::table::cell_key(table_id, 1, 0);

        let add0_key = block_add_key(&rt.state, 0);
        let drag0_key = block_drag_key(&rt.state, 0);
        let add2_key = block_add_key(&rt.state, 2);
        let drag2_key = block_drag_key(&rt.state, 2);
        for key in [
            task_key.as_str(),
            "find-case-toggle",
            "find-word-toggle",
            "find-regex-toggle",
            add0_key.as_str(),
            drag0_key.as_str(),
            add2_key.as_str(),
            drag2_key.as_str(),
            "outline-minimap",
            table_head_key.as_str(),
            table_body_key.as_str(),
        ] {
            let info = element_info(&rt, key);
            assert!(
                info.rect[2] >= crate::ui::MIN_TARGET_SIZE - 0.1
                    && info.rect[3] >= crate::ui::MIN_TARGET_SIZE - 0.1,
                "{key} must be at least 24x24px, got {:?}",
                info.rect
            );
        }

        // Open outline drawer and verify resize handle bounds and non-interception of adjacent clicks.
        click(&mut rt, "outline-toggle");
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        let handle = element_info(&rt, "outline-resize-handle");
        assert!(
            handle.rect[2] >= crate::ui::MIN_TARGET_SIZE - 0.1
                && handle.rect[3] >= crate::ui::MIN_TARGET_SIZE - 0.1,
            "outline-resize-handle must be at least 24x24px, got {:?}",
            handle.rect
        );

        let heading_key = open_document(&rt.state).cached_headings[0].key.clone();
        let outline_row_key = format!("outline-row-{heading_key}");
        click(&mut rt, &outline_row_key);
        assert_eq!(
            open_document(&rt.state).active_heading.as_deref(),
            Some(heading_key.as_str()),
            "clicking adjacent outline row must not be intercepted by widened resize handle"
        );

        let heading_block_id = open_document(&rt.state).blocks.id_at(0).unwrap();
        let heading_block_key = format!("rich-block-{heading_block_id}");
        click(&mut rt, &heading_block_key);
        assert_eq!(
            open_document(&rt.state).focused_block,
            Some(heading_block_id),
            "clicking adjacent document prose must not be intercepted by widened resize handle"
        );

        // Verify block gutter buttons do not overlap each other or prose across window sizes.
        for vp in [DEFAULT_WINDOW_SIZE, MIN_WINDOW_SIZE] {
            let mut rt = Runtime::new(
                State::default(),
                view,
                vp,
                Env {
                    system_dark: false,
                    scale: 1.0,
                },
            );
            rt.set_font_families(settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT);
            rt.update(|s, _| {
                s.open_document_in_tab(OpenDocument::file(
                    md.to_owned(),
                    PathBuf::from("a11y-gutter.md"),
                ));
            });
            rt.frame(0.0);
            let tab_id = rt.state.active_tab().id;
            for idx in 0..3 {
                let block_id = block_id_at(&rt.state, idx);
                let add = element_info(&rt, &block_add_key(&rt.state, idx));
                let drag = element_info(&rt, &block_drag_key(&rt.state, idx));
                let center = element_info(&rt, &format!("center-{tab_id}-{block_id}"));
                assert!(
                    add.rect[2] >= crate::ui::MIN_TARGET_SIZE - 0.1
                        && add.rect[3] >= crate::ui::MIN_TARGET_SIZE - 0.1,
                    "block-add-{idx} at {vp:?} must be >=24x24, got {:?}",
                    add.rect
                );
                assert!(
                    drag.rect[2] >= crate::ui::MIN_TARGET_SIZE - 0.1
                        && drag.rect[3] >= crate::ui::MIN_TARGET_SIZE - 0.1,
                    "block-drag-{idx} at {vp:?} must be >=24x24, got {:?}",
                    drag.rect
                );
                assert!(
                    add.rect[0] + add.rect[2] <= drag.rect[0] + 0.1,
                    "block-add-{idx} {:?} must not overlap block-drag-{idx} {:?} at {vp:?}",
                    add.rect,
                    drag.rect
                );
                assert!(
                    drag.rect[0] + drag.rect[2] <= center.rect[0] + 0.1,
                    "block-drag-{idx} {:?} must not overlap prose {:?} at {vp:?}",
                    drag.rect,
                    center.rect
                );
            }
        }
    }

    fn generate_markdown_of_size(target_bytes: usize) -> String {
        let mut out = String::with_capacity(target_bytes + 512);
        let mut section = 0usize;
        while out.len() < target_bytes {
            section += 1;
            out.push_str(&format!(
                "## Section {section}\n\nParagraph {section} with **bold**, *italic*, and `inline_code` text to exercise Markdown parsing and block indexing.\n\n- Item A in section {section}\n- Item B in section {section}\n\n```rust\nfn section_{section}() -> usize {{ {section} }}\n```\n\n"
            ));
        }
        out
    }

    #[test]
    #[ignore = "repeatable 5 MB document I/O benchmark; run with --ignored --nocapture"]
    fn bench_document_io_5mb() {
        let dir = std::env::temp_dir().join(format!("mdx-bench-doc-io-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create bench dir");

        let big_md = generate_markdown_of_size(5 * 1024 * 1024);
        let big_path = dir.join("big-5mb.md");
        std::fs::write(&big_path, &big_md).expect("write 5MB file");

        let batch_md = generate_markdown_of_size(512 * 1024);
        let mut batch_paths = Vec::with_capacity(10);
        for i in 0..10 {
            let p = dir.join(format!("batch-{i}.md"));
            std::fs::write(&p, &batch_md).expect("write batch file");
            batch_paths.push(p);
        }

        // 1. Single 5 MB open (async worker)
        let mut s = State {
            force_async_doc_io: true,
            ..Default::default()
        };
        let mut tx = Tx::default();
        let parses_before_open = crate::doc_store::block_store_parse_count_on_current_thread();
        let t0 = std::time::Instant::now();
        load_file(&mut s, &big_path);
        let open_ui_dispatch = t0.elapsed();
        assert_eq!(
            crate::doc_store::block_store_parse_count_on_current_thread(),
            parses_before_open
        );
        s.doc_io_worker.flush();
        let t0_commit = std::time::Instant::now();
        assert!(s.apply_completed_document_io(&mut tx));
        let open_ui_commit = t0_commit.elapsed();
        let open_total = t0.elapsed();
        assert_eq!(
            crate::doc_store::block_store_parse_count_on_current_thread(),
            parses_before_open
        );
        assert_eq!(s.tabs.len(), 1);
        assert!(s.active_document().is_some());

        // 2. Single 5 MB reload (async worker)
        let tab_id = s.active_tab().id;
        let parses_before_reload = crate::doc_store::block_store_parse_count_on_current_thread();
        let t1 = std::time::Instant::now();
        assert!(reload_tab_from_disk_force(&mut s, tab_id, &mut tx));
        let reload_ui_dispatch = t1.elapsed();
        s.doc_io_worker.flush();
        let t1_commit = std::time::Instant::now();
        assert!(s.apply_completed_document_io(&mut tx));
        let reload_ui_commit = t1_commit.elapsed();
        let reload_total = t1.elapsed();
        assert_eq!(
            crate::doc_store::block_store_parse_count_on_current_thread(),
            parses_before_reload
        );

        // 3. 10-file batch open via open_initial_paths (async worker)
        let mut s_batch = State {
            force_async_doc_io: true,
            ..Default::default()
        };
        let parses_before_batch = crate::doc_store::block_store_parse_count_on_current_thread();
        let t2 = std::time::Instant::now();
        open_initial_paths(&mut s_batch, &batch_paths);
        let batch_ui_dispatch = t2.elapsed();
        s_batch.doc_io_worker.flush();
        let t2_commit = std::time::Instant::now();
        assert!(s_batch.apply_completed_document_io(&mut tx));
        let batch_ui_commit = t2_commit.elapsed();
        let batch_total = t2.elapsed();
        assert_eq!(
            crate::doc_store::block_store_parse_count_on_current_thread(),
            parses_before_batch
        );
        assert_eq!(s_batch.tabs.len(), 10);

        eprintln!(
            "BENCH POST-FIX (5MB open): ui_dispatch={:.3}ms ui_commit={:.3}ms total={:.2}ms",
            open_ui_dispatch.as_secs_f64() * 1000.0,
            open_ui_commit.as_secs_f64() * 1000.0,
            open_total.as_secs_f64() * 1000.0,
        );
        eprintln!(
            "BENCH POST-FIX (5MB reload): ui_dispatch={:.3}ms ui_commit={:.3}ms total={:.2}ms",
            reload_ui_dispatch.as_secs_f64() * 1000.0,
            reload_ui_commit.as_secs_f64() * 1000.0,
            reload_total.as_secs_f64() * 1000.0,
        );
        eprintln!(
            "BENCH POST-FIX (10x512KB open_initial_paths): ui_dispatch={:.3}ms ui_commit={:.3}ms total={:.2}ms",
            batch_ui_dispatch.as_secs_f64() * 1000.0,
            batch_ui_commit.as_secs_f64() * 1000.0,
            batch_total.as_secs_f64() * 1000.0,
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn document_io_worker_offloads_file_open_and_batches_config_without_ui_parsing() {
        let dir = std::env::temp_dir().join(format!("mdx-doc-io-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let cfg_path = dir.join("config.json");

        let mut files = Vec::new();
        for i in 0..4 {
            let p = dir.join(format!("file-{i}.md"));
            std::fs::write(&p, format!("# Heading {i}\n\nBody paragraph {i}.\n"))
                .expect("write temp doc");
            files.push(p);
        }

        let mut state = State {
            force_async_doc_io: true,
            ..Default::default()
        };
        state.load_config(cfg_path.clone(), None);

        let ui_thread = std::thread::current().id();
        let parses_before = crate::doc_store::block_store_parse_count_on_current_thread();

        // Multi-file open enqueues jobs immediately without parsing on UI thread.
        open_initial_paths(&mut state, &files);
        assert_eq!(
            crate::doc_store::block_store_parse_count_on_current_thread(),
            parses_before,
            "open_initial_paths must not parse Markdown synchronously on UI thread"
        );
        assert!(state.doc_io_worker.has_worker());

        // Wait for background worker and commit results on UI thread.
        state.doc_io_worker.flush();
        assert_eq!(state.doc_io_worker.jobs_completed(), 4);
        assert_ne!(
            state.doc_io_worker.last_worker_thread_id(),
            Some(ui_thread),
            "file parsing must run on background worker thread"
        );

        let mut tx = Tx::default();
        assert!(state.apply_completed_document_io(&mut tx));
        assert_eq!(
            crate::doc_store::block_store_parse_count_on_current_thread(),
            parses_before,
            "committing completed open jobs must not parse Markdown on UI thread"
        );
        assert_eq!(state.tabs.len(), 4);
        for (i, tab) in state.tabs.iter().enumerate() {
            let doc = tab.as_document().expect("tab has document");
            assert_eq!(doc.path(), Some(files[i].as_path()));
        }
        state.flush_config_sync();
        assert_eq!(state.config_write_count(), 1);
        let expected_recent: Vec<PathBuf> = files.iter().rev().cloned().collect();
        assert_eq!(state.recent, expected_recent);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reopen_already_open_dirty_file_activates_immediately_without_worker_io() {
        let dir = std::env::temp_dir().join(format!("mdx-doc-io-dirty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path_a = dir.join("a.md");
        let path_b = dir.join("b.md");
        std::fs::write(&path_a, "# A\n\noriginal\n").expect("write a");
        std::fs::write(&path_b, "# B\n\nother\n").expect("write b");

        let mut state = State::default();
        load_file(&mut state, &path_a);
        load_file(&mut state, &path_b);
        assert_eq!(state.tabs.len(), 2);
        assert_eq!(state.active, 1);

        // Dirty tab 0 (path_a).
        {
            let doc = state.tabs[0].as_document_mut().expect("doc a");
            doc.cached_dirty = true;
            doc.edit_rev = doc.edit_rev.wrapping_add(1);
        }

        // Delete path_a on disk to prove zero disk I/O happens when re-opening a dirty tab!
        std::fs::remove_file(&path_a).expect("remove a");

        state.force_async_doc_io = true;
        let parses_before = crate::doc_store::block_store_parse_count_on_current_thread();
        let jobs_before = state.doc_io_worker.jobs_completed();

        load_file(&mut state, &path_a);

        assert_eq!(state.active, 0, "dirty tab should activate immediately");
        assert!(state.errors.is_empty(), "no disk read error should occur");
        assert!(!state.doc_io_worker.has_worker(), "no worker job spawned");
        assert_eq!(state.doc_io_worker.jobs_completed(), jobs_before);
        assert_eq!(
            crate::doc_store::block_store_parse_count_on_current_thread(),
            parses_before
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn document_io_worker_reloads_off_ui_thread_and_preserves_find_matches() {
        let dir = std::env::temp_dir().join(format!("mdx-doc-io-reload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("reload.md");
        std::fs::write(&path, "# Title\n\nneedle one\n").expect("write v1");

        let mut state = State::default();
        load_file(&mut state, &path);
        let tab_id = state.active_tab().id;
        {
            let doc = state.active_document_mut().expect("active doc");
            doc.find_replace.open = true;
            doc.find_replace.query = rune::TextEdit::new("needle");
            doc.sync_find_matches();
            assert_eq!(doc.find_replace.matches.len(), 1);
        }

        // Update file on disk with two matches.
        std::fs::write(&path, "# Title\n\nneedle one\n\nneedle two\n").expect("write v2");

        state.force_async_doc_io = true;
        let mut tx = Tx::default();
        let parses_before = crate::doc_store::block_store_parse_count_on_current_thread();

        assert!(reload_tab_from_disk_force(&mut state, tab_id, &mut tx));
        assert_eq!(
            crate::doc_store::block_store_parse_count_on_current_thread(),
            parses_before,
            "reload must not parse Markdown on UI thread"
        );

        state.doc_io_worker.flush();
        assert!(state.apply_completed_document_io(&mut tx));
        assert_eq!(
            crate::doc_store::block_store_parse_count_on_current_thread(),
            parses_before
        );
        let doc = state.active_document().expect("active doc");
        assert_eq!(doc.find_replace.matches.len(), 2);
        assert!(!doc.is_dirty());
        assert!(state.errors.is_empty());

        // Read error on reload surfaces localized error without losing content.
        std::fs::remove_file(&path).expect("delete file");
        assert!(reload_tab_from_disk_force(&mut state, tab_id, &mut tx));
        state.doc_io_worker.flush();
        assert!(state.apply_completed_document_io(&mut tx));
        assert!(!state.errors.is_empty());
        assert_eq!(
            state
                .active_document()
                .expect("doc preserved")
                .find_replace
                .matches
                .len(),
            2
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_reload_completions_are_discarded_safely() {
        let dir = std::env::temp_dir().join(format!("mdx-doc-io-stale-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("stale.md");
        std::fs::write(&path, "# Initial\n\nfirst\n").expect("write initial");

        let mut state = State::default();
        load_file(&mut state, &path);
        let tab_id = state.active_tab().id;
        state.force_async_doc_io = true;
        let mut tx = Tx::default();

        // 1. User edits document (edit_rev changes) while reload is in flight.
        std::fs::write(&path, "# Disk Version\n\noverwritten\n").expect("write disk");
        assert!(reload_tab_from_disk_force(&mut state, tab_id, &mut tx));
        state.doc_io_worker.flush();
        {
            let doc = state.active_document_mut().expect("doc");
            doc.edit_rev = doc.edit_rev.wrapping_add(1);
            doc.cached_dirty = true;
        }
        assert!(
            !state.apply_completed_document_io(&mut tx),
            "stale reload after edit_rev increment must be discarded"
        );
        assert!(state.active_document().expect("doc").is_dirty());

        // 2. User toggles DocumentMode while reload is in flight.
        assert!(reload_tab_from_disk_force(&mut state, tab_id, &mut tx));
        state.doc_io_worker.flush();
        {
            let doc = state.active_document_mut().expect("doc");
            doc.mode = DocumentMode::Source;
        }
        assert!(
            !state.apply_completed_document_io(&mut tx),
            "stale reload after mode change must be discarded"
        );

        // 3. Newer reload supersedes an older generation.
        assert!(reload_tab_from_disk_force(&mut state, tab_id, &mut tx));
        state.doc_io_worker.flush();
        std::fs::write(&path, "# Newest Disk Version\n").expect("write newest");
        assert!(reload_tab_from_disk_force(&mut state, tab_id, &mut tx));
        state.doc_io_worker.flush();
        assert!(state.apply_completed_document_io(&mut tx));
        assert!(
            state
                .active_document()
                .expect("doc")
                .edit
                .text
                .contains("Newest Disk Version")
        );

        // 4. Tab closed while reload is in flight.
        assert!(reload_tab_from_disk_force(&mut state, tab_id, &mut tx));
        state.doc_io_worker.flush();
        state.close_tab_by_id(&tab_id.to_string());
        assert!(
            !state.apply_completed_document_io(&mut tx),
            "reload for closed tab must be discarded"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn worker_propagates_text_scale_on_open_and_reload_without_ui_rescan() {
        let dir =
            std::env::temp_dir().join(format!("mdx-doc-io-text-scale-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let big_md = generate_markdown_of_size(2 * 1024 * 1024);
        let updated_md = format!("{big_md}\n\n## Appended Reload Section\n\nReloaded body.\n");

        for (case_idx, (app_scale, system_scale)) in
            [(1.5_f32, 1.0_f32), (1.0_f32, 2.0_f32), (1.5_f32, 2.0_f32)]
                .into_iter()
                .enumerate()
        {
            let expected_scale = crate::settings::effective_text_scale(system_scale, app_scale);
            let path = dir.join(format!("scaled-{case_idx}.md"));
            std::fs::write(&path, &big_md).expect("write initial big md");

            let mut rt = Runtime::new(
                State {
                    force_async_doc_io: true,
                    ..Default::default()
                },
                view,
                DEFAULT_WINDOW_SIZE,
                Env {
                    system_dark: false,
                    scale: 1.0,
                },
            );
            rt.set_system_text_scale(system_scale);
            rt.update(|s, _| {
                s.appearance.text_scale = app_scale;
            });
            // Run one view pass so State caches system_text_scale from Cx.
            rt.frame(1.0 / 60.0);
            assert!(
                (rt.state.effective_text_scale() - expected_scale).abs() < 1e-4,
                "case {case_idx}: cached effective_text_scale mismatch"
            );

            let parses_before = crate::doc_store::block_store_parse_count_on_current_thread();
            let heights_before =
                crate::doc_store::block_store_all_row_heights_count_on_current_thread();

            // 1. Async open at active effective text scale.
            rt.update(|s, _| {
                load_file(s, &path);
            });
            rt.state.doc_io_worker.flush();
            rt.update(|s, tx| {
                assert!(s.apply_completed_document_io(tx));
            });
            // First preview layout passes must not rescan row heights on the UI thread.
            rt.frame(1.0 / 60.0);
            rt.frame(1.0 / 60.0);

            assert_eq!(
                crate::doc_store::block_store_parse_count_on_current_thread(),
                parses_before,
                "case {case_idx}: open must not parse on UI thread"
            );
            assert_eq!(
                crate::doc_store::block_store_all_row_heights_count_on_current_thread(),
                heights_before,
                "case {case_idx}: open + first preview layout must not rescan row heights on UI thread"
            );
            let tab_id = rt.state.active_tab().id;
            {
                let doc = rt.state.active_document().expect("opened doc");
                assert!((doc.cached_text_scale - expected_scale).abs() < 1e-4);
            }

            // 2. Async reload from disk at the same active effective text scale.
            std::fs::write(&path, &updated_md).expect("write updated big md");
            rt.update(|s, tx| {
                assert!(reload_tab_from_disk_force(s, tab_id, tx));
            });
            rt.state.doc_io_worker.flush();
            rt.update(|s, tx| {
                assert!(s.apply_completed_document_io(tx));
            });
            rt.frame(1.0 / 60.0);

            assert_eq!(
                crate::doc_store::block_store_parse_count_on_current_thread(),
                parses_before,
                "case {case_idx}: reload must not parse on UI thread"
            );
            assert_eq!(
                crate::doc_store::block_store_all_row_heights_count_on_current_thread(),
                heights_before,
                "case {case_idx}: reload + preview layout must not rescan row heights on UI thread"
            );

            // Verify worker-computed row heights and offsets match expected_scale.
            let doc = rt.state.active_document().expect("reloaded doc");
            assert!((doc.cached_text_scale - expected_scale).abs() < 1e-4);
            let expected_heights = doc.blocks.all_row_heights(expected_scale);
            assert_eq!(doc.cached_row_heights, expected_heights);
            assert_eq!(doc.cached_row_offsets.len(), expected_heights.len() + 1);
            let mut acc = 0.0f32;
            for (i, &h) in expected_heights.iter().enumerate() {
                assert!((doc.cached_row_offsets[i] - acc).abs() < 1e-2);
                acc += h;
            }
            assert!((doc.cached_row_offsets[expected_heights.len()] - acc).abs() < 1e-2);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reload_recomputes_row_heights_when_zoom_changes_mid_flight_and_sanitizes_scales() {
        let dir =
            std::env::temp_dir().join(format!("mdx-doc-io-midflight-scale-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("midflight.md");
        let md = generate_markdown_of_size(256 * 1024);
        std::fs::write(&path, &md).expect("write initial md");

        let mut state = State {
            force_async_doc_io: true,
            ..Default::default()
        };
        state.appearance.text_scale = 1.5;
        let mut tx = Tx::default();

        load_file(&mut state, &path);
        state.doc_io_worker.flush();
        assert!(state.apply_completed_document_io(&mut tx));
        let tab_id = state.active_tab().id;
        assert!((state.active_document().expect("doc").cached_text_scale - 1.5).abs() < 1e-4);

        // Start async reload at 1.5, let worker finish, then change zoom to 1.75 before apply.
        std::fs::write(&path, format!("{md}\n\n## Updated\n\nNew content.\n"))
            .expect("write updated md");
        assert!(reload_tab_from_disk_force(&mut state, tab_id, &mut tx));
        state.doc_io_worker.flush();

        state.appearance.text_scale = 1.75;
        assert!(
            state
                .active_document_mut()
                .expect("doc")
                .sync_text_scale(1.75)
        );

        let heights_before =
            crate::doc_store::block_store_all_row_heights_count_on_current_thread();
        assert!(state.apply_completed_document_io(&mut tx));
        assert_eq!(
            crate::doc_store::block_store_all_row_heights_count_on_current_thread(),
            heights_before + 1,
            "mid-flight zoom change must trigger fallback row height recomputation on apply"
        );
        let doc = state.active_document().expect("doc");
        assert!((doc.cached_text_scale - 1.75).abs() < 1e-4);
        let expected_heights = doc.blocks.all_row_heights(1.75);
        assert_eq!(doc.cached_row_heights, expected_heights);

        // Non-finite and non-positive scales fall back to 1.0.
        for bad_scale in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -1.5] {
            let doc = OpenDocument::new_with_text_scale(
                "# Heading\n\nBody\n".to_owned(),
                DocumentOrigin::File(path.clone()),
                bad_scale,
            );
            assert!((doc.cached_text_scale - 1.0).abs() < 1e-6);

            let prepared = PreparedReload::from_contents(
                "# Heading\n\nBody\n".to_owned(),
                DocumentMode::Preview,
                1,
                bad_scale,
            );
            match prepared.body {
                PreparedReloadBody::Preview { text_scale, .. } => {
                    assert!((text_scale - 1.0).abs() < 1e-6);
                }
                PreparedReloadBody::Source { .. } => panic!("expected preview reload"),
            }
        }

        // Source-mode reload skips block height computation.
        let heights_before_source =
            crate::doc_store::block_store_all_row_heights_count_on_current_thread();
        let source_prepared = PreparedReload::from_contents(
            "# Heading\n\nBody\n".to_owned(),
            DocumentMode::Source,
            1,
            2.0,
        );
        assert!(matches!(
            source_prepared.body,
            PreparedReloadBody::Source { .. }
        ));
        assert_eq!(
            crate::doc_store::block_store_all_row_heights_count_on_current_thread(),
            heights_before_source
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore]
    fn bench_scaled_reload_ui_commit_before_vs_after() {
        let dir =
            std::env::temp_dir().join(format!("mdx-bench-scaled-reload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("big-5mb.md");
        let big_md = generate_markdown_of_size(5 * 1024 * 1024);
        std::fs::write(&path, &big_md).expect("write 5MB fixture");

        for (label, scale) in [("1.5x_app", 1.5_f32), ("2.0x_system", 2.0_f32)] {
            // Simulate BEFORE: worker prepared reload at hardcoded 1.0 while doc is at `scale`.
            let mut doc_before =
                OpenDocument::file_with_text_scale(big_md.clone(), path.clone(), scale);
            let prepared_before = PreparedReload::from_contents(
                big_md.clone(),
                DocumentMode::Preview,
                doc_before.next_block_id,
                1.0,
            );
            let heights_before_count =
                crate::doc_store::block_store_all_row_heights_count_on_current_thread();
            let t_before = std::time::Instant::now();
            let _retired = doc_before.apply_prepared_reload(prepared_before);
            let before_ui_commit = t_before.elapsed();
            assert_eq!(
                crate::doc_store::block_store_all_row_heights_count_on_current_thread(),
                heights_before_count + 1
            );

            // Measure AFTER: worker prepares reload at active `scale`.
            let mut doc_after =
                OpenDocument::file_with_text_scale(big_md.clone(), path.clone(), scale);
            let prepared_after = PreparedReload::from_contents(
                big_md.clone(),
                DocumentMode::Preview,
                doc_after.next_block_id,
                scale,
            );
            let heights_after_count =
                crate::doc_store::block_store_all_row_heights_count_on_current_thread();
            let t_after = std::time::Instant::now();
            let _retired = doc_after.apply_prepared_reload(prepared_after);
            let after_ui_commit = t_after.elapsed();
            assert_eq!(
                crate::doc_store::block_store_all_row_heights_count_on_current_thread(),
                heights_after_count
            );

            eprintln!(
                "BENCH SCALED RELOAD ({label}, 5MB): before_ui_commit={:.3}ms after_ui_commit={:.3}ms",
                before_ui_commit.as_secs_f64() * 1000.0,
                after_ui_commit.as_secs_f64() * 1000.0,
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_external_paths_async_batches_config_and_discards_closed_window() {
        let dir = std::env::temp_dir().join(format!("mdx-doc-io-ext-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let cfg_path = dir.join("config.json");

        let mut files = Vec::new();
        for i in 0..3 {
            let p = dir.join(format!("ext-{i}.md"));
            std::fs::write(&p, format!("# External {i}\n")).expect("write ext");
            files.push(p);
        }

        let mut state = State {
            force_async_doc_io: true,
            ..Default::default()
        };
        state.load_config(cfg_path.clone(), None);
        let mut tx = Tx::default();

        let parses_before = crate::doc_store::block_store_parse_count_on_current_thread();
        windows::open_external_paths(&mut state, &files, &mut tx);
        assert_eq!(
            crate::doc_store::block_store_parse_count_on_current_thread(),
            parses_before,
            "open_external_paths must not parse Markdown on UI thread"
        );

        state.doc_io_worker.flush();
        assert!(state.apply_completed_document_io(&mut tx));
        assert_eq!(state.tabs.len(), 3);
        state.flush_config_sync();
        assert_eq!(state.config_write_count(), 1);

        // Enqueue an open into a window that closes before the worker finishes.
        let extra = dir.join("extra.md");
        std::fs::write(&extra, "# Extra\n").expect("write extra");
        load_file(&mut state, &extra);
        state.doc_io_worker.flush();
        if let Some(meta) = state.window_meta.get_mut(windows::PRIMARY_WINDOW_KEY) {
            meta.open = false;
        }
        assert!(
            !state.apply_completed_document_io(&mut tx),
            "open result for closed window must be discarded"
        );
        assert_eq!(state.tabs.len(), 3);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_external_paths_scaling_avoids_quadratic_ui_canonicalize() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.json");

        let mut initial_files = Vec::new();
        for i in 0..16 {
            let p = dir.path().join(format!("existing-{i}.md"));
            std::fs::write(&p, format!("# Existing {i}\n")).expect("write existing");
            initial_files.push(p);
        }
        let mut new_files = Vec::new();
        for i in 0..8 {
            let p = dir.path().join(format!("new-{i}.md"));
            std::fs::write(&p, format!("# New {i}\n")).expect("write new");
            new_files.push(p);
        }

        let mut state = State {
            force_async_doc_io: true,
            ..Default::default()
        };
        state.load_config(cfg_path, None);
        let mut tx = Tx::default();

        // Opening the first batch when no tabs have cached canonical paths yet
        // should perform zero UI-thread canonicalize calls.
        let before_initial = windows::canonicalize_count_on_current_thread();
        windows::open_external_paths(&mut state, &initial_files, &mut tx);
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_initial,
            "initial open_external_paths with no open file tabs should not canonicalize on UI thread"
        );
        state.doc_io_worker.flush();
        let before_apply_initial = windows::canonicalize_count_on_current_thread();
        assert!(state.apply_completed_document_io(&mut tx));
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_apply_initial,
            "apply_completed_document_io must not canonicalize on UI thread"
        );
        assert_eq!(state.tabs.len(), initial_files.len());
        for tab in &state.tabs {
            assert!(
                tab.as_document()
                    .and_then(OpenDocument::canonical_path)
                    .is_some(),
                "worker-opened documents should cache canonical_path"
            );
        }

        // Opening N new files across T open tabs with cached canonical paths
        // should perform zero UI-thread canonicalize calls (canonicalization
        // happens on DocumentIoWorker).
        let before_new = windows::canonicalize_count_on_current_thread();
        windows::open_external_paths(&mut state, &new_files, &mut tx);
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_new,
            "open_external_paths with clean tabs must perform zero UI-thread canonicalize calls"
        );
        state.doc_io_worker.flush();
        let before_apply_new = windows::canonicalize_count_on_current_thread();
        assert!(state.apply_completed_document_io(&mut tx));
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_apply_new,
            "open_document_in_tab via apply_completed_document_io must perform zero UI-thread canonicalize calls"
        );
        assert_eq!(state.tabs.len(), initial_files.len() + new_files.len());

        // Re-opening already open files by exact raw path should perform zero UI-thread canonicalize calls.
        let before_raw = windows::canonicalize_count_on_current_thread();
        windows::open_external_paths(&mut state, &initial_files, &mut tx);
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_raw,
            "raw-path deduplication must not canonicalize on UI thread"
        );
        assert_eq!(state.tabs.len(), initial_files.len() + new_files.len());

        // Clean-tab load_file_with_persist_policy must perform zero UI-thread canonicalize calls.
        let extra = dir.path().join("extra.md");
        std::fs::write(&extra, "# Extra\n").expect("write extra");
        let before_clean_load = windows::canonicalize_count_on_current_thread();
        assert!(load_file_with_persist_policy(
            &mut state,
            &extra,
            OpenPersistPolicy::None
        ));
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_clean_load,
            "load_file_with_persist_policy with only clean tabs must not canonicalize on UI thread"
        );
        state.doc_io_worker.flush();
        assert!(state.apply_completed_document_io(&mut tx));
        assert_eq!(state.tabs.len(), initial_files.len() + new_files.len() + 1);

        // With a dirty tab open, opening a batch of new files via open_external_paths
        // and load_file_with_persist_policy must still perform zero UI-thread canonicalize calls.
        {
            let doc = state.tabs[0].as_document_mut().unwrap();
            doc.mode = DocumentMode::Source;
            doc.edit.text = "# Dirty edit\n".to_owned();
            doc.edit_rev += 1;
            doc.cached_dirty = true;
        }
        let mut dirty_batch_files = Vec::new();
        for i in 0..8 {
            let p = dir.path().join(format!("dirty-batch-{i}.md"));
            std::fs::write(&p, format!("# Dirty Batch {i}\n")).expect("write dirty batch");
            dirty_batch_files.push(p);
        }
        let before_dirty_batch = windows::canonicalize_count_on_current_thread();
        windows::open_external_paths(&mut state, &dirty_batch_files, &mut tx);
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_dirty_batch,
            "open_external_paths with a dirty tab open must perform zero UI-thread canonicalize calls"
        );
        state.doc_io_worker.flush();
        let before_apply_dirty_batch = windows::canonicalize_count_on_current_thread();
        assert!(state.apply_completed_document_io(&mut tx));
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_apply_dirty_batch,
            "apply_completed_document_io with a dirty tab open must perform zero UI-thread canonicalize calls"
        );
        assert_eq!(
            state.tabs.len(),
            initial_files.len() + new_files.len() + 1 + dirty_batch_files.len()
        );
    }

    #[test]
    fn canonical_path_deduplicates_aliases_and_symlinks_across_clean_and_dirty_tabs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sub = dir.path().join("sub");
        std::fs::create_dir_all(&sub).expect("create sub dir");

        let real_doc = dir.path().join("note.md");
        std::fs::write(&real_doc, "# Original\n").expect("write real doc");
        let alias_doc = sub.join("..").join("note.md");

        #[cfg(unix)]
        let link_doc = {
            let link = dir.path().join("note-link.md");
            std::os::unix::fs::symlink(&real_doc, &link).expect("create symlink");
            link
        };

        let mut state = State {
            force_async_doc_io: true,
            ..Default::default()
        };
        let mut tx = Tx::default();

        // Open real_doc asynchronously so worker populates canonical_path.
        assert!(load_file_with_persist_policy(
            &mut state,
            &real_doc,
            OpenPersistPolicy::None
        ));
        state.doc_io_worker.flush();
        assert!(state.apply_completed_document_io(&mut tx));
        assert_eq!(state.tabs.len(), 1);
        assert_eq!(
            state.tabs[0]
                .as_document()
                .and_then(OpenDocument::canonical_path),
            std::fs::canonicalize(&real_doc).ok().as_deref()
        );

        // open_external_paths with alias (and symlink on unix) deduplicates via worker
        // with zero UI-thread canonicalize calls.
        let before_alias = windows::canonicalize_count_on_current_thread();
        windows::open_external_paths(&mut state, std::slice::from_ref(&alias_doc), &mut tx);
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_alias,
            "open_external_paths alias enqueue must not canonicalize on UI thread"
        );
        state.doc_io_worker.flush();
        assert!(state.apply_completed_document_io(&mut tx));
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_alias,
            "open_external_paths alias completion must not canonicalize on UI thread"
        );
        assert_eq!(state.tabs.len(), 1);
        #[cfg(unix)]
        {
            let before_link = windows::canonicalize_count_on_current_thread();
            windows::open_external_paths(&mut state, std::slice::from_ref(&link_doc), &mut tx);
            assert_eq!(
                windows::canonicalize_count_on_current_thread(),
                before_link,
                "open_external_paths symlink enqueue must not canonicalize on UI thread"
            );
            state.doc_io_worker.flush();
            assert!(state.apply_completed_document_io(&mut tx));
            assert_eq!(
                windows::canonicalize_count_on_current_thread(),
                before_link,
                "open_external_paths symlink completion must not canonicalize on UI thread"
            );
            assert_eq!(state.tabs.len(), 1);
        }

        // Clean tab: load_file_with_persist_policy with alias reloads via worker with zero UI canonicalize.
        std::fs::write(&real_doc, "# Disk Update\n").expect("update real doc");
        let before_clean = windows::canonicalize_count_on_current_thread();
        #[cfg(unix)]
        let clean_target = &link_doc;
        #[cfg(not(unix))]
        let clean_target = &alias_doc;
        assert!(load_file_with_persist_policy(
            &mut state,
            clean_target,
            OpenPersistPolicy::None
        ));
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_clean,
            "clean-tab load_file_with_persist_policy must perform zero UI canonicalize calls"
        );
        state.doc_io_worker.flush();
        let before_apply = windows::canonicalize_count_on_current_thread();
        assert!(state.apply_completed_document_io(&mut tx));
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_apply,
            "open_document_in_tab deduplication must perform zero UI canonicalize calls"
        );
        assert_eq!(state.tabs.len(), 1);
        assert!(
            state.tabs[0]
                .as_document()
                .unwrap()
                .markdown_text()
                .contains("Disk Update")
        );

        // Dirty tab: load_file_with_persist_policy with alias/symlink activates existing dirty tab
        // immediately without enqueueing worker I/O and preserves unsaved edits.
        {
            let doc = state.tabs[0].as_document_mut().unwrap();
            doc.mode = DocumentMode::Source;
            doc.edit.text = "# Unsaved Edits\n".to_owned();
            doc.edit_rev += 1;
            doc.cached_dirty = true;
        }
        let other = dir.path().join("other.md");
        std::fs::write(&other, "# Other\n").expect("write other");
        assert!(load_file_with_persist_policy(
            &mut state,
            &other,
            OpenPersistPolicy::None
        ));
        state.doc_io_worker.flush();
        assert!(state.apply_completed_document_io(&mut tx));
        assert_eq!(state.tabs.len(), 2);
        assert_eq!(state.active, 1);

        // Dirty tab: exact raw path activates immediately without worker I/O or UI canonicalize.
        let jobs_before_raw = state.doc_io_worker.jobs_completed();
        let before_dirty_raw = windows::canonicalize_count_on_current_thread();
        assert!(load_file_with_persist_policy(
            &mut state,
            clean_target,
            OpenPersistPolicy::None
        ));
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_dirty_raw,
            "exact raw-path dirty-tab match must not canonicalize on UI thread"
        );
        assert_eq!(state.active, 0, "should activate the dirty tab");
        assert!(!state.doc_io_worker.has_pending_or_in_flight());
        assert_eq!(state.doc_io_worker.jobs_completed(), jobs_before_raw);

        // Dirty tab: alias/symlink resolves on worker with zero UI canonicalize and
        // activates the dirty tab on completion without overwriting unsaved edits.
        state.active = 1;
        let before_dirty_alias = windows::canonicalize_count_on_current_thread();
        assert!(load_file_with_persist_policy(
            &mut state,
            &real_doc,
            OpenPersistPolicy::None
        ));
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_dirty_alias,
            "dirty-tab alias enqueue must not canonicalize on UI thread"
        );
        state.doc_io_worker.flush();
        assert!(state.apply_completed_document_io(&mut tx));
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_dirty_alias,
            "dirty-tab alias completion must not canonicalize on UI thread"
        );
        assert_eq!(state.active, 0, "should activate the dirty tab");
        assert_eq!(state.tabs.len(), 2);
        assert_eq!(
            state.tabs[0].as_document().unwrap().markdown_text(),
            "# Unsaved Edits\n"
        );
    }

    #[test]
    fn cross_window_symlink_and_alias_deduplicates_on_worker_completion() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sub = dir.path().join("sub");
        std::fs::create_dir_all(&sub).expect("create sub dir");

        let main_doc = dir.path().join("main.md");
        let win2_other = dir.path().join("win2-other.md");
        let real_doc = dir.path().join("shared.md");
        std::fs::write(&main_doc, "# Main\n").expect("write main");
        std::fs::write(&win2_other, "# Win2 Other\n").expect("write win2 other");
        std::fs::write(&real_doc, "# Shared\n").expect("write shared");

        let alias_doc = sub.join("..").join("shared.md");
        #[cfg(unix)]
        let link_doc = {
            let link = dir.path().join("shared-link.md");
            std::os::unix::fs::symlink(&real_doc, &link).expect("create symlink");
            link
        };

        let mut state = State {
            force_async_doc_io: true,
            ..Default::default()
        };
        let mut tx = Tx::default();

        // Open main_doc in primary window.
        assert!(load_file_with_persist_policy(
            &mut state,
            &main_doc,
            OpenPersistPolicy::None
        ));
        state.doc_io_worker.flush();
        assert!(state.apply_completed_document_io(&mut tx));
        assert_eq!(state.tabs.len(), 1);

        // Attach a second open window ("win-2") with win2_other (active=0) and real_doc (idx=1).
        let win2_tabs = vec![
            Tab::document(
                state.alloc_tab_id(),
                OpenDocument::file_with_canonical_path(
                    "# Win2 Other\n".to_owned(),
                    win2_other.clone(),
                    windows::canonicalize_path(&win2_other),
                    1.0,
                ),
            ),
            Tab::document(
                state.alloc_tab_id(),
                OpenDocument::file_with_canonical_path(
                    "# Shared\n".to_owned(),
                    real_doc.clone(),
                    windows::canonicalize_path(&real_doc),
                    1.0,
                ),
            ),
        ];
        attach_open_other_window(&mut state, "win-2", win2_tabs);
        state.note_window_focus(windows::PRIMARY_WINDOW_KEY);
        assert_eq!(
            state.most_recent_open_window().as_deref(),
            Some(windows::PRIMARY_WINDOW_KEY)
        );

        // Open alias (and symlink on unix) via open_external_paths: must perform zero UI
        // canonicalize calls, focus win-2 at tab 1, and not duplicate into main.
        let before_alias = windows::canonicalize_count_on_current_thread();
        windows::open_external_paths(&mut state, std::slice::from_ref(&alias_doc), &mut tx);
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_alias,
            "cross-window alias open_external_paths must not canonicalize on UI thread"
        );
        state.doc_io_worker.flush();
        assert!(state.apply_completed_document_io(&mut tx));
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_alias,
            "cross-window alias completion must not canonicalize on UI thread"
        );
        assert_eq!(
            state.tabs.len(),
            1,
            "must not open duplicate in primary window"
        );
        assert_eq!(
            state.most_recent_open_window().as_deref(),
            Some("win-2"),
            "must focus win-2 on cross-window alias match"
        );
        assert_eq!(state.other_windows["win-2"].active, 1);
        assert!(state.pending_open_batches.is_empty());

        // Mark real_doc in win-2 dirty, reset active tab and focus back to main, then
        // open via symlink (or alias on non-unix) and verify dirty edits stay intact.
        {
            let doc = state.other_windows.get_mut("win-2").unwrap().tabs[1]
                .as_document_mut()
                .unwrap();
            doc.mode = DocumentMode::Source;
            doc.edit.text = "# Dirty In Win 2\n".to_owned();
            doc.edit_rev += 1;
            doc.cached_dirty = true;
        }
        state.other_windows.get_mut("win-2").unwrap().active = 0;
        state.note_window_focus(windows::PRIMARY_WINDOW_KEY);

        #[cfg(unix)]
        let cross_target = &link_doc;
        #[cfg(not(unix))]
        let cross_target = &alias_doc;

        let before_dirty_cross = windows::canonicalize_count_on_current_thread();
        windows::open_external_paths(&mut state, std::slice::from_ref(cross_target), &mut tx);
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_dirty_cross
        );
        state.doc_io_worker.flush();
        assert!(state.apply_completed_document_io(&mut tx));
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_dirty_cross
        );
        assert_eq!(state.tabs.len(), 1);
        assert_eq!(state.most_recent_open_window().as_deref(), Some("win-2"));
        assert_eq!(state.other_windows["win-2"].active, 1);
        assert_eq!(
            state.other_windows["win-2"].tabs[1]
                .as_document()
                .unwrap()
                .markdown_text(),
            "# Dirty In Win 2\n"
        );
        assert!(state.pending_open_batches.is_empty());

        // Missing file in open_external_paths reports read error and finalizes batch cleanly.
        let missing = dir.path().join("does-not-exist.md");
        state.note_window_focus(windows::PRIMARY_WINDOW_KEY);
        let before_missing = windows::canonicalize_count_on_current_thread();
        windows::open_external_paths(&mut state, std::slice::from_ref(&missing), &mut tx);
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_missing
        );
        state.doc_io_worker.flush();
        assert!(state.apply_completed_document_io(&mut tx));
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_missing
        );
        assert!(!state.errors.is_empty());
        assert!(state.pending_open_batches.is_empty());
    }

    #[test]
    fn save_as_updates_cached_canonical_path_and_deduplicates_subsequent_opens() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sub = dir.path().join("sub");
        std::fs::create_dir_all(&sub).expect("create sub dir");

        let saved_path = dir.path().join("saved.md");
        let alias_path = sub.join("..").join("saved.md");

        let mut state = State {
            force_async_doc_io: true,
            ..Default::default()
        };
        let mut tx = Tx::default();

        // Start with an untitled document and save it to saved_path.
        open_blank_document(&mut state);
        {
            let doc = state.tabs[0].as_document_mut().unwrap();
            doc.edit.text = "# Saved Doc\n".to_owned();
            doc.edit_rev += 1;
            doc.cached_dirty = true;
        }
        let tab_id = state.tabs[0].id;
        assert!(write_document_to_path_for_tab(
            &mut state,
            tab_id,
            saved_path.clone()
        ));
        state.doc_save_worker.flush();
        let before_apply = windows::canonicalize_count_on_current_thread();
        assert!(state.apply_completed_document_saves(&mut tx));
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_apply,
            "apply_completed_document_saves must not canonicalize on UI thread"
        );
        assert_eq!(
            state.tabs[0]
                .as_document()
                .and_then(OpenDocument::canonical_path),
            std::fs::canonicalize(&saved_path).ok().as_deref()
        );

        // Opening via alias deduplicates to the saved tab via worker with zero UI canonicalize.
        let before_alias = windows::canonicalize_count_on_current_thread();
        windows::open_external_paths(&mut state, std::slice::from_ref(&alias_path), &mut tx);
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_alias
        );
        state.doc_io_worker.flush();
        assert!(state.apply_completed_document_io(&mut tx));
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_alias
        );
        assert_eq!(state.tabs.len(), 1);

        // Saving a second tab onto the alias path removes the duplicate tab with zero UI canonicalize.
        open_blank_document(&mut state);
        assert_eq!(state.tabs.len(), 2);
        let second_tab_id = state.tabs[1].id;
        {
            let doc = state.tabs[1].as_document_mut().unwrap();
            doc.edit.text = "# Overwritten\n".to_owned();
            doc.edit_rev += 1;
            doc.cached_dirty = true;
        }
        assert!(write_document_to_path_for_tab(
            &mut state,
            second_tab_id,
            alias_path
        ));
        state.doc_save_worker.flush();
        let before_dedup_save = windows::canonicalize_count_on_current_thread();
        assert!(state.apply_completed_document_saves(&mut tx));
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_dedup_save,
            "Save As duplicate-tab removal must not canonicalize on UI thread"
        );
        assert_eq!(state.tabs.len(), 1);
        assert_eq!(state.tabs[0].id, second_tab_id);
        assert_eq!(
            state.tabs[0]
                .as_document()
                .and_then(OpenDocument::canonical_path),
            std::fs::canonicalize(&saved_path).ok().as_deref()
        );
    }

    #[test]
    fn reload_completion_uses_cached_canonical_path_with_zero_ui_canonicalize() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("reload.md");
        std::fs::write(&file, "# V1\n").expect("write v1");

        let mut state = State {
            force_async_doc_io: true,
            ..Default::default()
        };
        let mut tx = Tx::default();

        assert!(load_file_with_persist_policy(
            &mut state,
            &file,
            OpenPersistPolicy::None
        ));
        state.doc_io_worker.flush();
        assert!(state.apply_completed_document_io(&mut tx));
        let tab_id = state.tabs[0].id;

        std::fs::write(&file, "# V2\n").expect("write v2");
        assert!(reload_tab_from_disk_force(&mut state, tab_id, &mut tx));
        state.doc_io_worker.flush();

        let before_reload_apply = windows::canonicalize_count_on_current_thread();
        assert!(state.apply_completed_document_io(&mut tx));
        assert_eq!(
            windows::canonicalize_count_on_current_thread(),
            before_reload_apply,
            "reload completion must not canonicalize on UI thread"
        );
        assert!(
            state.tabs[0]
                .as_document()
                .unwrap()
                .markdown_text()
                .contains("V2")
        );
        assert_eq!(
            state.tabs[0]
                .as_document()
                .and_then(OpenDocument::canonical_path),
            std::fs::canonicalize(&file).ok().as_deref()
        );
    }

    #[test]
    fn benchmark_preview_single_block_undo_redo_large_document() {
        let mut md = String::with_capacity(250_000);
        for i in 0..500 {
            md.push_str(&format!("# Section {i}\n\n"));
            md.push_str(&format!(
                "Paragraph {i} discussing needle rendering and preview undo performance.\n\n"
            ));
            md.push_str(&format!(
                "```rust\nfn block_{i}() {{ let _needle = {i}; }}\n```\n\n"
            ));
            md.push_str(&format!(
                "Summary line {i} for incremental find and metadata checks.\n\n"
            ));
        }

        let mut doc = OpenDocument::file(md, PathBuf::from("bench-undo-redo-2000.md"));
        assert_eq!(doc.blocks.len(), 2000);
        doc.find_replace.open = true;
        doc.find_replace.query = rune::TextEdit::new("needle");
        doc.refresh_find_matches();

        // Pick a paragraph near the start of the 2,000-block document so any O(N)
        // trailing reindex or full-document scan shows up clearly.
        let target_idx = 5;
        let target_id = doc.blocks.id_at(target_idx).unwrap();
        let initial_text = match doc.blocks.snapshot_block(target_idx).unwrap() {
            EditorBlock::Rich { edit, .. } => edit.text.clone(),
            other => panic!("expected rich block at index {target_idx}, got {other:?}"),
        };

        for step in 1..=50usize {
            doc.ensure_edit_snapshot(target_id, None);
            if let Some(EditorBlock::Rich { edit, .. }) =
                doc.blocks.materialize_by_id_mut(target_id)
            {
                edit.text = if step % 2 == 0 {
                    format!("Edited step {step} with needle once.")
                } else {
                    format!("Edited step {step} with needle and another needle.")
                };
            }
            doc.bump_block_rev(target_id);
            doc.refresh_single_block_metadata(target_id);
            doc.mark_block_modified(target_id);
            doc.commit_edit_snapshot(target_id, None, false);
        }

        let final_text = match doc.blocks.snapshot_block(target_idx).unwrap() {
            EditorBlock::Rich { edit, .. } => edit.text.clone(),
            other => panic!("expected rich block at index {target_idx}, got {other:?}"),
        };

        let mut tx = Tx::default();
        let mut run_ms = Vec::with_capacity(5);
        for _ in 0..5 {
            let start = std::time::Instant::now();
            for _ in 0..50 {
                assert!(doc.apply_undo(&mut tx));
            }
            let undone_text = match doc.blocks.snapshot_block(target_idx).unwrap() {
                EditorBlock::Rich { edit, .. } => edit.text.clone(),
                other => panic!("expected rich block, got {other:?}"),
            };
            assert_eq!(undone_text, initial_text);

            for _ in 0..50 {
                assert!(doc.apply_redo(&mut tx));
            }
            let redone_text = match doc.blocks.snapshot_block(target_idx).unwrap() {
                EditorBlock::Rich { edit, .. } => edit.text.clone(),
                other => panic!("expected rich block, got {other:?}"),
            };
            assert_eq!(redone_text, final_text);
            run_ms.push(start.elapsed().as_secs_f64() * 1000.0);
        }

        let after_fast = doc.find_replace.matches.clone();
        doc.refresh_find_matches();
        assert_eq!(after_fast, doc.find_replace.matches);

        let mut sorted = run_ms.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let median_ms = sorted[sorted.len() / 2];
        eprintln!(
            "[bench] Preview 50 undo + 50 redo (2000 blocks, Find open): median={median_ms:.3} ms, runs={run_ms:?}"
        );
    }

    #[test]
    fn preview_single_block_undo_redo_fast_path_preserves_caches_and_visits_one_block() {
        let md = concat!(
            "# Intro\n\n",
            "First paragraph with needle.\n\n",
            "```rust\nlet alpha = \"needle\";\n```\n\n",
            "| Col A | Col B |\n",
            "| --- | --- |\n",
            "| cell needle | other |\n\n",
            "Untouched trailing paragraph with needle.\n"
        );
        let mut doc = OpenDocument::file(md.to_owned(), PathBuf::from("fast-undo.md"));
        doc.find_replace.open = true;
        doc.find_replace.query = rune::TextEdit::new("needle");
        doc.refresh_find_matches();

        let heading_id = doc.blocks.id_at(0).unwrap();
        let para_id = doc.blocks.id_at(1).unwrap();
        let code_id = doc.blocks.id_at(2).unwrap();
        let table_id = doc.blocks.id_at(3).unwrap();
        let trailing_id = doc.blocks.id_at(4).unwrap();

        let seed_layout_caches = |doc: &mut OpenDocument| {
            doc.block_rects.insert(heading_id, [0.0, 0.0, 400.0, 32.0]);
            doc.block_rects.insert(para_id, [0.0, 40.0, 400.0, 24.0]);
            doc.block_rects.insert(code_id, [0.0, 80.0, 400.0, 60.0]);
            doc.block_rects.insert(table_id, [0.0, 150.0, 400.0, 80.0]);
            doc.block_rects
                .insert(trailing_id, [0.0, 240.0, 400.0, 24.0]);

            doc.rich_field_doc_rects
                .insert(para_id, [0.0, 40.0, 400.0, 24.0]);
            doc.rich_field_doc_rects
                .insert(trailing_id, [0.0, 240.0, 400.0, 24.0]);

            doc.record_table_cell_doc_rect(table_id, 0, 0, [0.0, 150.0, 200.0, 30.0]);
            doc.record_table_cell_doc_rect(trailing_id, 0, 0, [0.0, 240.0, 200.0, 30.0]);

            doc.block_doc_y.insert(heading_id, 0.0);
            doc.block_doc_y.insert(para_id, 40.0);
            doc.block_doc_y.insert(code_id, 80.0);
            doc.block_doc_y.insert(table_id, 150.0);
            doc.block_doc_y.insert(trailing_id, 240.0);
        };

        // 1. Single-block SpliceBlocks edit on paragraph (same estimated height).
        doc.ensure_edit_snapshot(para_id, None);
        if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(para_id) {
            edit.text = "First paragraph with needle and needle.".to_owned();
        }
        doc.bump_block_rev(para_id);
        doc.refresh_single_block_metadata(para_id);
        doc.mark_block_modified(para_id);
        doc.commit_edit_snapshot(para_id, None, false);

        seed_layout_caches(&mut doc);
        let rev_before_undo = doc.block_revs.get(&para_id).copied().unwrap_or(0);
        doc.blocks.reset_searchable_block_visit_count();
        let mut tx = Tx::default();
        assert!(doc.apply_undo(&mut tx));
        assert!(
            doc.blocks.searchable_block_visit_count() <= 1,
            "single-block undo should visit at most 1 searchable block"
        );
        assert!(doc.block_revs.get(&para_id).copied().unwrap_or(0) > rev_before_undo);
        assert!(!doc.block_rects.contains_key(&para_id));
        assert!(!doc.rich_field_doc_rects.contains_key(&para_id));
        assert!(!doc.block_doc_y.contains_key(&para_id));
        assert!(doc.block_rects.contains_key(&trailing_id));
        assert!(doc.rich_field_doc_rects.contains_key(&trailing_id));
        assert!(doc.table_cell_window_rect(table_id, 0, 0).is_some());
        assert!(doc.block_doc_y.contains_key(&trailing_id));
        let matches_after_undo = doc.find_replace.matches.clone();
        doc.refresh_find_matches();
        assert_eq!(matches_after_undo, doc.find_replace.matches);

        seed_layout_caches(&mut doc);
        let rev_before_redo = doc.block_revs.get(&para_id).copied().unwrap_or(0);
        doc.blocks.reset_searchable_block_visit_count();
        assert!(doc.apply_redo(&mut tx));
        assert!(doc.blocks.searchable_block_visit_count() <= 1);
        assert!(doc.block_revs.get(&para_id).copied().unwrap_or(0) > rev_before_redo);
        assert!(!doc.block_rects.contains_key(&para_id));
        assert!(!doc.rich_field_doc_rects.contains_key(&para_id));
        assert!(!doc.block_doc_y.contains_key(&para_id));
        assert!(doc.block_rects.contains_key(&trailing_id));
        assert!(doc.block_doc_y.contains_key(&trailing_id));
        let matches_after_redo = doc.find_replace.matches.clone();
        doc.refresh_find_matches();
        assert_eq!(matches_after_redo, doc.find_replace.matches);

        // 2. Single-block PatchBlocks edit on table cell with focus = None (verifies block_rev
        //    bumps even without focus and table_cell_doc_rects evicts only the edited table).
        let before_table = doc.blocks.snapshot_block(3).unwrap();
        if let Some(EditorBlock::Table { table, .. }) = doc.blocks.materialize_by_id_mut(table_id)
            && let Some(cell) = table.cell_mut(1, 0)
        {
            cell.text = "updated cell".to_owned();
        }
        let after_table = doc.blocks.snapshot_block(3).unwrap();
        let before_rev = doc.edit_rev;
        doc.mark_block_modified(table_id);
        doc.history.push(crate::history::HistoryEntry {
            before_rev,
            after_rev: doc.edit_rev,
            op: crate::history::HistoryOp::PatchBlocks {
                patches: vec![(3, before_table, after_table)],
            },
            before_focus: None,
            after_focus: None,
            coalesce_key: None,
            timestamp_ms: 0,
        });

        seed_layout_caches(&mut doc);
        let table_rev_before = doc.block_revs.get(&table_id).copied().unwrap_or(0);
        doc.blocks.reset_searchable_block_visit_count();
        assert!(doc.apply_undo(&mut tx));
        assert!(doc.blocks.searchable_block_visit_count() <= 1);
        assert!(
            doc.block_revs.get(&table_id).copied().unwrap_or(0) > table_rev_before,
            "edited block rev must increment even when before_focus is None"
        );
        assert!(!doc.block_rects.contains_key(&table_id));
        assert!(!doc.block_doc_y.contains_key(&table_id));
        assert!(!doc.table_cell_doc_rects.contains_key(&table_id));
        assert!(doc.table_cell_window_rect(table_id, 0, 0).is_none());
        assert!(doc.table_cell_doc_rects.contains_key(&trailing_id));
        assert!(doc.table_cell_window_rect(trailing_id, 0, 0).is_some());
        assert!(doc.block_rects.contains_key(&trailing_id));
        let matches_after_table_undo = doc.find_replace.matches.clone();
        doc.refresh_find_matches();
        assert_eq!(matches_after_table_undo, doc.find_replace.matches);

        // 3. Height-changing single-block edit clears layout caches so trailing Y coords stay valid.
        doc.ensure_edit_snapshot(code_id, None);
        if let Some(EditorBlock::Code { edit, .. }) = doc.blocks.materialize_by_id_mut(code_id) {
            edit.text =
                "let a = 1;\nlet b = 2;\nlet c = 3;\nlet d = \"needle\";\nlet e = 5;\n".to_owned();
        }
        doc.bump_block_rev(code_id);
        doc.refresh_single_block_metadata(code_id);
        doc.mark_block_modified(code_id);
        doc.commit_edit_snapshot(code_id, None, false);

        seed_layout_caches(&mut doc);
        doc.blocks.reset_searchable_block_visit_count();
        assert!(doc.apply_undo(&mut tx));
        assert!(doc.blocks.searchable_block_visit_count() <= 1);
        assert!(
            doc.block_rects.is_empty() && doc.block_doc_y.is_empty(),
            "height-changing undo should clear layout caches so trailing blocks re-measure"
        );
    }

    #[test]
    fn error_bar_exposes_alert_role_without_stealing_focus() {
        let mut rt = runtime();
        let err = crate::error::AppError::open_dialog(&"dialog unavailable");
        let expected = crate::i18n::app_error_message(Language::Zh, &err);
        rt.update(|s, _| {
            s.push_error(err);
        });
        rt.frame(0.0);

        let bar = element_info(&rt, "error-bar");
        assert_eq!(bar.role, "alert");
        assert_eq!(bar.label.as_deref(), Some(expected.as_str()));
        assert!(!bar.focusable);
        assert!(rt.find("error-bar-close").is_some());
    }

    #[test]
    fn find_count_exposes_status_role_and_clear_zero_match_label() {
        let path = temp_markdown("find-status-role", "# Alpha\n\nAlpha beta.\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        let cmd_mods = Mods {
            cmd: cfg!(target_os = "macos"),
            ctrl: !cfg!(target_os = "macos"),
            ..Mods::default()
        };
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('f'),
                mods: cmd_mods,
            },
        ));
        assert!(rt.find("find-count").is_some());
        let empty_count = element_info(&rt, "find-count");
        assert_eq!(empty_count.role, "status");
        assert!(!empty_count.focusable);

        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.find_replace.query.text = "Alpha".to_owned();
            doc.refresh_find_matches();
        });
        rt.frame(0.0);
        let matched = element_info(&rt, "find-count");
        assert_eq!(matched.role, "status");
        assert_eq!(matched.label.as_deref(), Some("第 1 项，共 2 项匹配"));

        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.find_replace.query.text = "zzz-no-match".to_owned();
            doc.refresh_find_matches();
        });
        rt.frame(0.0);
        let zero_zh = element_info(&rt, "find-count");
        assert_eq!(zero_zh.role, "status");
        assert_eq!(zero_zh.label.as_deref(), Some("无匹配项"));
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.path.contains("find-count") && e.text.as_deref() == Some("0/0")),
            "find-count should still display 0/0 visually"
        );

        rt.update(|s, _| s.appearance.language = Language::En);
        rt.frame(0.0);
        let zero_en = element_info(&rt, "find-count");
        assert_eq!(zero_en.role, "status");
        assert_eq!(zero_en.label.as_deref(), Some("No matches"));
    }

    #[test]
    fn empty_slash_menu_exposes_status_role() {
        let path = temp_markdown("slash-empty-status", "# Top\n\nBody.\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        click_block_add(&mut rt, 0);
        rt.key(KeyEvent {
            key: Key::Text("/".into()),
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Text("zzzzzz".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);

        let empty_row = element_info(&rt, "slash-empty-status");
        assert_eq!(empty_row.role, "status");
        assert!(!empty_row.focusable);
        assert_eq!(
            empty_row.label.as_deref(),
            Some(strings(Language::Zh).no_matching_commands)
        );
    }

    #[test]
    fn preview_undo_redo_structural_change_and_multi_block_splice_fall_back() {
        let md = concat!(
            "# Top Heading\n\n",
            "Convertible paragraph needle.\n\n",
            "1. First item\n",
            "2. Second item\n\n",
            "```rust\nlet x = 1;\n```\n"
        );
        let mut doc = OpenDocument::file(md.to_owned(), PathBuf::from("structural-undo.md"));
        doc.find_replace.open = true;
        doc.find_replace.query = rune::TextEdit::new("needle");
        doc.refresh_find_matches();

        let target_idx = 1;
        let target_id = doc.blocks.id_at(target_idx).unwrap();
        let mut tx = Tx::default();

        // 1. Paragraph -> Heading conversion (same block ID, different RichBlockKind).
        let snap = doc.snapshot_block_for_history(target_id);
        if let Some(EditorBlock::Rich { kind, .. }) = doc.blocks.materialize_by_id_mut(target_id) {
            *kind = RichBlockKind::Heading(2);
        }
        doc.refresh_block_metadata();
        doc.mark_blocks_modified();
        doc.record_block_history(snap, false);
        assert_eq!(doc.cached_headings.len(), 2);

        assert!(doc.apply_undo(&mut tx));
        assert_eq!(doc.cached_headings.len(), 1);
        let after_undo_matches = doc.find_replace.matches.clone();
        doc.refresh_find_matches();
        assert_eq!(after_undo_matches, doc.find_replace.matches);

        assert!(doc.apply_redo(&mut tx));
        assert_eq!(doc.cached_headings.len(), 2);

        // Undo back to Paragraph before next conversion.
        assert!(doc.apply_undo(&mut tx));
        assert_eq!(doc.cached_headings.len(), 1);

        // 2. Paragraph -> Code block conversion (same block ID, different EditorBlock variant).
        let snap = doc.snapshot_block_for_history(target_id);
        doc.blocks.replace_block(
            target_idx,
            EditorBlock::Code {
                id: target_id,
                language: Some("rust".to_owned()),
                fence: crate::blocks::FenceKind::Fenced {
                    marker: '`',
                    len: 3,
                    info: "rust".to_owned(),
                    indent: String::new(),
                },
                edit: rune::TextEdit::new("let converted = \"needle\";"),
            },
        );
        doc.refresh_block_metadata();
        doc.mark_blocks_modified();
        doc.record_block_history(snap, false);
        assert_eq!(doc.cached_code_indices[target_idx], Some(0));
        assert_eq!(doc.cached_code_indices[4], Some(1));

        assert!(doc.apply_undo(&mut tx));
        assert_eq!(doc.cached_code_indices[target_idx], None);
        assert_eq!(doc.cached_code_indices[4], Some(0));

        assert!(doc.apply_redo(&mut tx));
        assert_eq!(doc.cached_code_indices[target_idx], Some(0));
        assert_eq!(doc.cached_code_indices[4], Some(1));

        // Undo back to Paragraph.
        assert!(doc.apply_undo(&mut tx));

        // 3. Paragraph -> Numbered list conversion (updates cached_ordered_nums for following items).
        let snap = doc.snapshot_block_for_history(target_id);
        if let Some(EditorBlock::Rich { kind, .. }) = doc.blocks.materialize_by_id_mut(target_id) {
            *kind = RichBlockKind::Numbered {
                level: 0,
                heading: None,
            };
        }
        doc.refresh_block_metadata();
        doc.mark_blocks_modified();
        doc.record_block_history(snap, false);
        assert_eq!(doc.cached_ordered_nums[1], Some(1));
        assert_eq!(doc.cached_ordered_nums[2], Some(2));
        assert_eq!(doc.cached_ordered_nums[3], Some(3));

        assert!(doc.apply_undo(&mut tx));
        assert_eq!(doc.cached_ordered_nums[1], None);
        assert_eq!(doc.cached_ordered_nums[2], Some(1));
        assert_eq!(doc.cached_ordered_nums[3], Some(2));

        // 4. Multi-block splice (replace 2 blocks with 1 new block).
        let tok = doc.begin_splice_history(1, 3);
        let new_id = doc.alloc_block_id();
        doc.blocks.splice_blocks(
            1,
            2,
            vec![EditorBlock::Rich {
                id: new_id,
                kind: RichBlockKind::Heading(3),
                edit: crate::rich_md::new_rich_edit("Merged needle heading", Vec::new()),
            }],
        );
        doc.refresh_block_metadata();
        doc.mark_blocks_modified();
        doc.finish_splice_history(tok, 2);
        assert_eq!(doc.blocks.len(), 4);
        assert_eq!(doc.cached_headings.len(), 2);

        assert!(doc.apply_undo(&mut tx));
        assert_eq!(doc.blocks.len(), 5);
        assert_eq!(doc.cached_headings.len(), 1);
        assert_eq!(doc.cached_ordered_nums[2], Some(1));
        assert_eq!(doc.cached_ordered_nums[3], Some(2));
        let matches_after_splice_undo = doc.find_replace.matches.clone();
        doc.refresh_find_matches();
        assert_eq!(matches_after_splice_undo, doc.find_replace.matches);

        assert!(doc.apply_redo(&mut tx));
        assert_eq!(doc.blocks.len(), 4);
        assert_eq!(doc.cached_headings.len(), 2);
        let matches_after_splice_redo = doc.find_replace.matches.clone();
        doc.refresh_find_matches();
        assert_eq!(matches_after_splice_redo, doc.find_replace.matches);
    }

    #[test]
    fn settings_feedback_and_shortcut_conflict_expose_status_and_alert_roles() {
        // OpenedSystemSettings -> role("status")
        let opened_stub = StubDefaultEditor::new(
            default_editor::DefaultEditorStatus::NotDefault,
            Ok(default_editor::SetDefaultOutcome::OpenedSystemSettings),
        );
        let mut rt = runtime();
        let backend_stub = Arc::clone(&opened_stub);
        rt.update(move |s, _| {
            s.default_editor_backend = Arc::new(StubDefaultEditorBackend(backend_stub));
        });
        rt.frame(0.0);

        click(&mut rt, "settings-button");
        click(&mut rt, "settings-nav-general");
        settle_default_editor(&mut rt);
        click(&mut rt, "set-default-md-editor");
        settle_default_editor(&mut rt);

        let opened_feedback = element_info(&rt, "default-md-editor-feedback");
        assert_eq!(opened_feedback.role, "status");
        assert!(!opened_feedback.focusable);

        // Failed -> role("alert")
        let failed_stub = StubDefaultEditor::new(
            default_editor::DefaultEditorStatus::NotDefault,
            Err(default_editor::DefaultEditorError::RegistryWrite {
                detail: "access denied".to_owned(),
            }),
        );
        let mut rt_err = runtime();
        let err_backend = Arc::clone(&failed_stub);
        rt_err.update(move |s, _| {
            s.default_editor_backend = Arc::new(StubDefaultEditorBackend(err_backend));
        });
        rt_err.frame(0.0);

        click(&mut rt_err, "settings-button");
        click(&mut rt_err, "settings-nav-general");
        settle_default_editor(&mut rt_err);
        click(&mut rt_err, "set-default-md-editor");
        settle_default_editor(&mut rt_err);

        let failed_feedback = element_info(&rt_err, "default-md-editor-feedback");
        assert_eq!(failed_feedback.role, "alert");
        assert!(!failed_feedback.focusable);

        // Shortcut conflict -> role("alert")
        let cmd_mods = Mods {
            cmd: cfg!(target_os = "macos"),
            ctrl: !cfg!(target_os = "macos"),
            ..Mods::default()
        };
        click(&mut rt_err, "settings-nav-shortcuts");
        click(&mut rt_err, "shortcut-bind-reload");
        dispatch_key(
            &mut rt_err,
            KeyEvent {
                key: Key::Command('f'),
                mods: cmd_mods,
            },
        );
        let conflict = element_info(&rt_err, "shortcut-conflict");
        assert_eq!(conflict.role, "alert");
        assert!(!conflict.focusable);
    }

    #[test]
    fn updater_progress_warning_and_error_expose_semantic_roles() {
        let mut rt = runtime();
        let release = scene_release_info();

        // Downloading dialog: progressbar + status summary.
        rt.update(|s, tx| {
            tx.animated();
            s.updater.set_downloading_for_test(release.clone(), 0.44);
        });
        rt.frame(1.0 / 60.0);
        click(&mut rt, "update-indicator");

        let progress_bar = element_info(&rt, "update-dialog-progress-bar");
        assert_eq!(progress_bar.role, "progressbar");
        let progress_status = element_info(&rt, "update-dialog-progress-status");
        assert_eq!(progress_status.role, "status");
        assert!(!progress_status.focusable);
        click(&mut rt, "update-download-hide");

        // ConfirmRestart dialog with unsaved document: alert banner.
        rt.update(|s, tx| {
            tx.animated();
            s.updater.set_ready_for_test(release.clone());
            if let Some(doc) = s.active_document_mut() {
                if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(1) {
                    edit.insert(" dirty");
                }
                doc.mark_blocks_modified();
            }
        });
        rt.frame(1.0 / 60.0);
        click(&mut rt, "update-indicator");

        let unsaved = element_info(&rt, "update-unsaved-warning");
        assert_eq!(unsaved.role, "alert");
        assert!(!unsaved.focusable);
        click(&mut rt, "update-restart-later");

        // Error dialog: alert banner.
        let update_err = updater::UpdateError::Network {
            detail: "network timeout".to_owned(),
        };
        rt.update(|s, _| {
            s.updater.phase = updater::UpdatePhase::Failed {
                release: release.clone(),
                error: update_err.clone(),
            };
            s.updater.dialog = Some(updater::UpdateDialogKind::Error);
        });
        rt.frame(0.0);

        let err_box = element_info(&rt, "update-error-message");
        assert_eq!(err_box.role, "alert");
        assert_eq!(
            err_box.label.as_deref(),
            Some(crate::i18n::update_error_message(
                rt.state.appearance.language,
                &update_err
            ))
            .as_deref()
        );
        assert!(!err_box.focusable);
    }

    #[test]
    fn text_scaling_typography_and_height_estimators_scale_proportionally() {
        let k1 = crate::ui::kit_with_scale(false, 1.0);
        let k2 = crate::ui::kit_with_scale(false, 2.0);
        assert_eq!(k1.text_scale(), 1.0);
        assert_eq!(k2.text_scale(), 2.0);

        let p1 = crate::hit_test::rich_text_style(RichBlockKind::Paragraph, &k1);
        let p2 = crate::hit_test::rich_text_style(RichBlockKind::Paragraph, &k2);
        assert!((p2.size - p1.size * 2.0).abs() < 0.01);
        assert!((p2.line_height - p1.line_height * 2.0).abs() < 0.01);

        let h1_1 = crate::hit_test::rich_text_style(RichBlockKind::Heading(1), &k1);
        let h1_2 = crate::hit_test::rich_text_style(RichBlockKind::Heading(1), &k2);
        assert!((h1_2.size - h1_1.size * 2.0).abs() < 0.01);
        assert!((h1_2.line_height - h1_1.line_height * 2.0).abs() < 0.01);

        let cell1 = crate::table::cell_text_style(false, &k1);
        let cell2 = crate::table::cell_text_style(false, &k2);
        assert!((cell2.size - cell1.size * 2.0).abs() < 0.01);
        assert!((cell2.line_height - cell1.line_height * 2.0).abs() < 0.01);

        let ta1 = k1.metrics.text_area.expect("text_area metrics at 1x");
        let ta2 = k2.metrics.text_area.expect("text_area metrics at 2x");
        assert!((ta2.style.size - ta1.style.size * 2.0).abs() < 0.01);

        let est1 = crate::doc_store::estimate_rich_content_height(
            RichBlockKind::Paragraph,
            "Short paragraph.",
            760.0,
            1.0,
        );
        let est2 = crate::doc_store::estimate_rich_content_height(
            RichBlockKind::Paragraph,
            "Short paragraph.",
            760.0,
            2.0,
        );
        assert!((est2 - est1 * 2.0).abs() < 0.01);
    }

    #[test]
    fn text_scaling_titlebar_and_scroll_spy_offsets_scale() {
        assert_eq!(crate::app::scaled_titlebar_height(1.0), TITLEBAR_HEIGHT);
        assert_eq!(crate::app::scaled_titlebar_height(0.75), TITLEBAR_HEIGHT);
        assert_eq!(
            crate::app::scaled_titlebar_height(2.0),
            (TITLEBAR_HEIGHT * 2.0).round()
        );

        let mut source = String::new();
        for i in 0..10 {
            source.push_str(&format!(
                "# Heading {i}\n\nParagraph text for section {i}.\n\n"
            ));
        }
        let mut doc = OpenDocument::file(source, PathBuf::from("scroll-spy-scale.md"));
        let h1_sum: f32 = doc.cached_row_heights.iter().sum();
        assert!(doc.sync_text_scale(2.0));
        let h2_sum: f32 = doc.cached_row_heights.iter().sum();
        assert!(
            h2_sum > h1_sum * 1.5,
            "scaled row heights should grow significantly: 1x={h1_sum}, 2x={h2_sum}"
        );
        assert_eq!(doc.cached_text_scale, 2.0);
        // Repeating with same scale is a no-op.
        assert!(!doc.sync_text_scale(2.0));

        // Scroll-spy uses scaled_titlebar_height(2.0).
        let target = &doc.cached_headings[4];
        let target_key = target.key.clone();
        let target_doc_y = 48.0 + doc.cached_row_offsets[target.block_index];
        doc.canvas_y = (crate::app::scaled_titlebar_height(2.0)
            + crate::ui::outline::OUTLINE_SCROLL_SPY_OFFSET)
            - (target_doc_y + 1.0);
        doc.update_active_heading_from_scroll();
        assert_eq!(doc.active_heading_key(), Some(target_key.as_str()));
    }

    #[test]
    fn text_scaling_shortcuts_settings_ui_and_persistence() {
        let dir =
            std::env::temp_dir().join(format!("mdx-text-scale-persist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg_path = dir.join("config.json");

        let mut rt = runtime();
        rt.update(|s, _| {
            s.config_path = Some(cfg_path.clone());
        });
        rt.frame(0.0);

        // ZoomIn via shortcut (mod+=) up to 2.0.
        for _ in 0..12 {
            rt.update(|s, tx| {
                let handled = handle_key(
                    s,
                    &KeyEvent {
                        key: Key::Text("=".into()),
                        mods: Mods {
                            cmd: true,
                            ..Mods::default()
                        },
                    },
                    tx,
                );
                assert!(handled);
            });
        }
        assert_eq!(rt.state.appearance.text_scale, settings::TEXT_SCALE_MAX);

        // ZoomOut via shortcut (mod+-) down to 0.75.
        for _ in 0..12 {
            rt.update(|s, tx| {
                let handled = handle_key(
                    s,
                    &KeyEvent {
                        key: Key::Text("-".into()),
                        mods: Mods {
                            cmd: true,
                            ..Mods::default()
                        },
                    },
                    tx,
                );
                assert!(handled);
            });
        }
        assert_eq!(rt.state.appearance.text_scale, settings::TEXT_SCALE_MIN);

        // ZoomReset via shortcut (mod+0) back to 1.0.
        rt.update(|s, tx| {
            let handled = handle_key(
                s,
                &KeyEvent {
                    key: Key::Text("0".into()),
                    mods: Mods {
                        cmd: true,
                        ..Mods::default()
                    },
                },
                tx,
            );
            assert!(handled);
        });
        assert_eq!(rt.state.appearance.text_scale, settings::TEXT_SCALE_DEFAULT);

        // Open Settings dialog and adjust text scale via UI buttons.
        click(&mut rt, "settings-button");
        rt.frame(1.0 / 60.0);
        assert!(rt.find("setting-text-scale").is_some());
        click(&mut rt, "text-scale-increase");
        click(&mut rt, "text-scale-increase");
        rt.frame(1.0 / 60.0);
        let expected_scale = rt.state.appearance.text_scale;
        assert!(expected_scale > 1.0);

        rt.update(|s, _| s.flush_config_sync());
        let loaded = settings::load_config_from(&cfg_path)
            .into_loaded()
            .expect("config saved");
        assert!((loaded.text_scale - expected_scale).abs() < 1e-4);

        // Relaunch restores persisted scale.
        let mut relaunched = State::default();
        relaunched.load_config(cfg_path.clone(), None);
        assert!((relaunched.appearance.text_scale - expected_scale).abs() < 1e-4);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn text_scaling_200_percent_chrome_fits_without_clipping_or_overlap() {
        for vp in [DEFAULT_WINDOW_SIZE, MIN_WINDOW_SIZE] {
            let mut rt = Runtime::new(
                State::default(),
                view,
                vp,
                Env {
                    system_dark: false,
                    scale: 2.0,
                },
            );
            rt.set_system_text_scale(2.0);
            rt.update(|s, tx| {
                s.tabs = vec![Tab::document(
                    1,
                    OpenDocument::new(TEST_SAMPLE.to_owned(), DocumentOrigin::Untitled),
                )];
                s.active = 0;
                let io_err =
                    std::io::Error::new(std::io::ErrorKind::PermissionDenied, "permission denied");
                s.push_error(crate::error::AppError::save_file(
                    PathBuf::from("/tmp/sample-document.md"),
                    &io_err,
                    1,
                ));
                if let Some(doc) = s.active_document_mut() {
                    doc.open_find_replace(true, tx);
                }
            });
            rt.frame(1.0 / 60.0);
            rt.frame(1.0 / 60.0);

            let tab_bar = element_info(&rt, "tab-bar");
            assert_in_viewport(&tab_bar, vp);
            assert!(
                tab_bar.rect[3] >= crate::app::scaled_titlebar_height(2.0) - 0.5,
                "tab-bar should expand for 200% scale: rect={:?}",
                tab_bar.rect
            );

            let error_bar = element_info(&rt, "error-bar");
            assert_in_viewport(&error_bar, vp);
            assert!(
                error_bar.rect[3] >= 60.0,
                "error-bar should expand at 200% scale: rect={:?}",
                error_bar.rect
            );

            let find_bar = element_info(&rt, "find-replace-bar");
            assert_in_viewport(&find_bar, vp);
            let find_input = element_info(&rt, "find-input");
            assert_in_viewport(&find_input, vp);
            let replace_input = element_info(&rt, "replace-input");
            assert_in_viewport(&replace_input, vp);
            assert!(
                find_bar.rect[3] >= 100.0,
                "find-replace-bar with replace open should expand vertically at 200% scale: rect={:?}",
                find_bar.rect
            );

            // Open Settings dialog at 200% scale and verify it fits both 1280x800 and 640x480.
            click(&mut rt, "settings-button");
            rt.frame(1.0 / 60.0);
            let settings_panel = element_info(&rt, "settings-panel");
            assert_in_viewport(&settings_panel, vp);
            let scale_row = element_info(&rt, "setting-text-scale");
            assert!(scale_row.rect[2] > 0.0 && scale_row.rect[3] > 0.0);
        }
    }

    #[test]
    fn text_scaling_helpers_and_changelog_markdown_style_scale_proportionally() {
        let k1 = crate::ui::kit_with_scale(false, 1.0);
        let k2 = crate::ui::kit_with_scale(false, 2.0);
        let k_small = crate::ui::kit_with_scale(false, 0.75);

        assert_eq!(crate::ui::scaled_height(&k1, 28.0), 28.0);
        assert_eq!(crate::ui::scaled_height(&k2, 28.0), 56.0);
        assert!(
            crate::ui::scaled_height(&k_small, 24.0) >= crate::ui::MIN_TARGET_SIZE,
            "scaled_height must never shrink below MIN_TARGET_SIZE"
        );

        let st1 = crate::ui::scaled_text_style(&k1, 11.5, 500.0, 14.0);
        let st2 = crate::ui::scaled_text_style(&k2, 11.5, 500.0, 14.0);
        assert!((st2.size - st1.size * 2.0).abs() < 0.01);
        assert!((st2.line_height - st1.line_height * 2.0).abs() < 0.01);

        let f1 = crate::updater::changelog_markdown_fonts(&k1);
        let f2 = crate::updater::changelog_markdown_fonts(&k2);
        assert!((f2.body.size - f1.body.size * 2.0).abs() < 0.01);
        assert!((f2.body.line_height - f1.body.line_height * 2.0).abs() < 0.01);
        for level in 0..4 {
            assert!(
                (f2.headings[level].size - f1.headings[level].size * 2.0).abs() < 0.01,
                "heading {} size should double at 2.0x",
                level + 1
            );
            assert!(
                (f2.headings[level].line_height - f1.headings[level].line_height * 2.0).abs()
                    < 0.01,
                "heading {} line_height should double at 2.0x",
                level + 1
            );
        }
        assert!((f2.code_block.size - f1.code_block.size * 2.0).abs() < 0.01);
        assert!((f2.code_block.line_height - f1.code_block.line_height * 2.0).abs() < 0.01);

        // Smoke-check that changelog_markdown_style builds cleanly at 2.0x.
        let _ = crate::updater::changelog_markdown_style(&k2, 400.0);
    }

    #[test]
    fn text_scaling_200_percent_secondary_surfaces_fit_without_clipping() {
        let k2 = crate::ui::kit_with_scale(false, 2.0);
        let ui_compact_lh = k2.ty.ui_compact.line_height;
        let ui_medium_lh = k2.ty.ui_medium.line_height;
        let badge_lh = crate::ui::scaled_text_style(&k2, 11.0, 600.0, 14.0).line_height;
        let btn_12_lh = crate::ui::scaled_text_style(&k2, 12.0, 600.0, 14.0).line_height;
        let table_btn_lh = crate::ui::scaled_text_style(&k2, 11.5, 500.0, 14.0).line_height;

        let sample_doc = "# First Heading\n\n## Second Heading\n\nSample paragraph with selectable words.\n\n```rust\nfn main() {}\n```\n\n| Col A | Col B |\n| --- | --- |\n| one | two |\n";

        for vp in [DEFAULT_WINDOW_SIZE, MIN_WINDOW_SIZE] {
            let mut rt = Runtime::new(
                State::default(),
                view,
                vp,
                Env {
                    system_dark: false,
                    scale: 2.0,
                },
            );
            rt.set_system_text_scale(2.0);

            // 1. Empty state recent-file rows (`recent-*`).
            rt.update(|s, _| {
                s.tabs = vec![Tab::empty(1)];
                s.active = 0;
                s.recent = vec![
                    PathBuf::from("/tmp/docs/alpha.md"),
                    PathBuf::from("/tmp/docs/beta.md"),
                ];
            });
            rt.frame(1.0 / 60.0);
            let r0 = element_info(&rt, "recent-0");
            let r1 = element_info(&rt, "recent-1");
            assert_eq!(r0.role, "button");
            assert!(r0.focusable);
            assert!(
                r0.rect[3] > ui_compact_lh,
                "recent-0 height ({}) must exceed 200% line height ({ui_compact_lh}) at {vp:?}",
                r0.rect[3]
            );
            assert!(
                r0.rect[1] + r0.rect[3] <= r1.rect[1] + 0.5,
                "recent-0 and recent-1 must not overlap vertically at {vp:?}"
            );
            if vp.1 < 600.0 {
                rt.update(|_, tx| tx.scroll_into_view_in("empty-state", "recent-0"));
                rt.frame(1.0 / 60.0);
                rt.frame(1.0 / 60.0);
                let r0_scrolled = element_info(&rt, "recent-0");
                assert_in_viewport(&r0_scrolled, vp);
            } else {
                assert_in_viewport(&r0, vp);
                assert_in_viewport(&r1, vp);
            }

            // Load a document containing headings, paragraph, code block, and table.
            rt.update(|s, _| {
                s.tabs = vec![Tab::document(
                    2,
                    OpenDocument::file(sample_doc.to_owned(), PathBuf::from("secondary-scale.md")),
                )];
                s.active = 0;
            });
            rt.frame(1.0 / 60.0);
            rt.frame(1.0 / 60.0);

            let (para_idx, para_id, code_id, table_id) = {
                let doc = open_document(&rt.state);
                let mut para = None;
                let mut code = None;
                let mut table = None;
                for i in 0..doc.blocks.len() {
                    let Some(id) = doc.blocks.id_at(i) else {
                        continue;
                    };
                    doc.blocks.with_block(i, doc.focused_block, |b| match b {
                        EditorBlock::Rich {
                            kind: RichBlockKind::Paragraph,
                            ..
                        } if para.is_none() => {
                            para = Some((i, id));
                        }
                        EditorBlock::Code { .. } if code.is_none() => {
                            code = Some(id);
                        }
                        EditorBlock::Table { .. } if table.is_none() => {
                            table = Some(id);
                        }
                        _ => {}
                    });
                }
                let (pi, pid) = para.expect("paragraph block");
                (
                    pi,
                    pid,
                    code.expect("code block"),
                    table.expect("table block"),
                )
            };

            // 2. Slash menu (`slash-item-*`).
            rt.update(|s, _| {
                let doc = s.active_document_mut().unwrap();
                doc.focus_rich_block(para_id, None);
                if let Some(EditorBlock::Rich { edit, .. }) =
                    doc.blocks.materialize_by_id_mut(para_id)
                {
                    edit.text = "/".to_owned();
                    edit.set_caret(1);
                    edit.focused = true;
                }
                doc.slash_dismissed_block = None;
            });
            rt.frame(1.0 / 60.0);
            let slash_menu = element_info(&rt, "slash-menu");
            assert_in_viewport(&slash_menu, vp);
            let s1 = element_info(&rt, "slash-item-h1");
            let s2 = element_info(&rt, "slash-item-h2");
            assert_eq!(s1.role, "button");
            assert!(s1.focusable);
            assert!(
                s1.rect[3] > ui_compact_lh,
                "slash-item-h1 height ({}) must exceed 200% line height ({ui_compact_lh})",
                s1.rect[3]
            );
            assert!(
                s1.rect[1] + s1.rect[3] <= s2.rect[1] + 0.5,
                "slash items must not overlap vertically"
            );

            // Restore paragraph text and close slash menu.
            rt.update(|s, _| {
                let doc = s.active_document_mut().unwrap();
                if let Some(EditorBlock::Rich { edit, .. }) =
                    doc.blocks.materialize_by_id_mut(para_id)
                {
                    edit.text = "Sample paragraph with selectable words.".to_owned();
                    edit.set_caret(0);
                }
                doc.clear_editor_focus();
            });
            rt.frame(1.0 / 60.0);

            // 3. Block menu (`block-convert-*`, `block-menu-*`).
            rt.update(|s, _| {
                let doc = s.active_document_mut().unwrap();
                doc.block_menu = Some(para_idx);
            });
            rt.frame(1.0 / 60.0);
            let block_menu = element_info(&rt, "block-menu");
            assert_in_viewport(&block_menu, vp);
            let chip_para = element_info(&rt, "block-convert-para");
            let chip_bullet = element_info(&rt, "block-convert-bullet");
            let menu_copy = element_info(&rt, "block-menu-copy");
            let menu_dup = element_info(&rt, "block-menu-duplicate");
            assert_eq!(chip_para.role, "button");
            assert!(chip_para.focusable);
            assert_eq!(menu_copy.role, "button");
            assert!(menu_copy.focusable);
            assert!(
                chip_para.rect[3] > badge_lh,
                "block-convert-para height ({}) must exceed 200% badge line height ({badge_lh})",
                chip_para.rect[3]
            );
            assert!(
                chip_para.rect[1] + chip_para.rect[3] <= chip_bullet.rect[1] + 0.5,
                "block-convert chip rows must not overlap vertically"
            );
            assert!(
                menu_copy.rect[3] > ui_compact_lh,
                "block-menu-copy height ({}) must exceed 200% line height ({ui_compact_lh})",
                menu_copy.rect[3]
            );
            assert!(
                menu_copy.rect[1] + menu_copy.rect[3] <= menu_dup.rect[1] + 0.5,
                "block-menu action rows must not overlap vertically"
            );

            // 4. Format toolbar (`format-block-type`, `format-block-*`, `link-url-input`, `link-apply`, `link-remove`).
            rt.update(|s, _| {
                let doc = s.active_document_mut().unwrap();
                doc.block_menu = None;
                doc.focus_rich_block(para_id, None);
                if let Some(EditorBlock::Rich { edit, .. }) =
                    doc.blocks.materialize_by_id_mut(para_id)
                {
                    edit.set_selection(0, 6);
                    edit.focused = true;
                }
                doc.format_block_picker = true;
            });
            rt.frame(1.0 / 60.0);
            let fmt_type = element_info(&rt, "format-block-type");
            let fmt_menu = element_info(&rt, "format-block-menu");
            let fmt_para = element_info(&rt, "format-block-para");
            let fmt_h1 = element_info(&rt, "format-block-h1");
            assert_eq!(fmt_type.role, "button");
            assert!(fmt_type.focusable);
            assert!(
                fmt_type.rect[3] > btn_12_lh,
                "format-block-type height ({}) must exceed 200% line height ({btn_12_lh})",
                fmt_type.rect[3]
            );
            assert_in_viewport(&fmt_type, vp);
            assert_in_viewport(&fmt_menu, vp);
            assert!(
                fmt_para.rect[3] > ui_compact_lh,
                "format-block-para height ({}) must exceed 200% line height ({ui_compact_lh})",
                fmt_para.rect[3]
            );
            assert!(
                fmt_para.rect[1] + fmt_para.rect[3] <= fmt_h1.rect[1] + 0.5,
                "format-block-* rows must not overlap vertically"
            );

            // Open link popover from format toolbar.
            rt.update(|s, tx| {
                let doc = s.active_document_mut().unwrap();
                doc.format_block_picker = false;
                doc.open_link_popover(para_id, None, tx);
            });
            rt.frame(1.0 / 60.0);
            let link_input = element_info(&rt, "link-url-input");
            let link_apply = element_info(&rt, "link-apply");
            let link_remove = element_info(&rt, "link-remove");
            assert_eq!(link_apply.role, "button");
            assert_eq!(link_remove.role, "button");
            assert!(
                link_input.rect[3] > ui_compact_lh,
                "link-url-input height ({}) must exceed 200% line height ({ui_compact_lh})",
                link_input.rect[3]
            );
            assert!(
                link_apply.rect[3] > btn_12_lh,
                "link-apply height ({}) must exceed 200% line height ({btn_12_lh})",
                link_apply.rect[3]
            );
            assert!(
                link_remove.rect[3] > ui_compact_lh,
                "link-remove height ({}) must exceed 200% line height ({ui_compact_lh})",
                link_remove.rect[3]
            );
            assert_in_viewport(&link_input, vp);
            assert_in_viewport(&link_apply, vp);
            assert_in_viewport(&link_remove, vp);

            // 5. Code language picker (`code-lang-search` and language rows).
            rt.update(|s, _| {
                let doc = s.active_document_mut().unwrap();
                doc.link_popover = None;
                doc.clear_editor_focus();
                doc.open_code_lang_picker(code_id);
            });
            rt.frame(1.0 / 60.0);
            let code_picker = element_info(&rt, "code-lang-picker");
            let code_search = element_info(&rt, "code-lang-search");
            let opt_plain = element_info(&rt, "code-lang-opt-plain");
            let opt_rust = element_info(&rt, "code-lang-opt-rust");
            assert_in_viewport(&code_picker, vp);
            assert!(
                code_search.rect[3] > ui_compact_lh,
                "code-lang-search height ({}) must exceed 200% line height ({ui_compact_lh})",
                code_search.rect[3]
            );
            assert_eq!(opt_plain.role, "button");
            assert!(opt_plain.focusable);
            assert!(
                opt_plain.rect[3] > ui_compact_lh,
                "code-lang option height ({}) must exceed 200% line height ({ui_compact_lh})",
                opt_plain.rect[3]
            );
            assert!(
                opt_plain.rect[1] + opt_plain.rect[3] <= opt_rust.rect[1] + 0.5,
                "code-lang options must not overlap vertically"
            );

            // 6. Table toolbar buttons (`table-add-row`, `table-add-col`).
            rt.update(|s, _| {
                let doc = s.active_document_mut().unwrap();
                doc.code_lang_picker = None;
                doc.focused_block = Some(table_id);
                if let Some(EditorBlock::Table { table, .. }) =
                    doc.blocks.materialize_by_id_mut(table_id)
                {
                    table.focus_cell(table_id, 0, 0);
                }
            });
            rt.frame(1.0 / 60.0);
            let add_row = element_info(&rt, "table-add-row");
            let add_col = element_info(&rt, "table-add-col");
            assert_eq!(add_row.role, "button");
            assert!(add_row.focusable);
            assert!(
                add_row.rect[3] > table_btn_lh,
                "table-add-row height ({}) must exceed 200% line height ({table_btn_lh})",
                add_row.rect[3]
            );
            assert!(
                add_col.rect[3] > table_btn_lh,
                "table-add-col height ({}) must exceed 200% line height ({table_btn_lh})",
                add_col.rect[3]
            );
            assert_in_viewport(&add_row, vp);
            assert_in_viewport(&add_col, vp);

            // 7. Outline minimap rows (`minimap-row-*`) when viewport shows minimap (pane_w >= 960).
            if vp.0 >= 960.0 {
                let heading_keys: Vec<String> = open_document(&rt.state)
                    .cached_headings
                    .iter()
                    .map(|h| h.key.clone())
                    .collect();
                assert!(heading_keys.len() >= 2);
                rt.update(|s, _| {
                    if let Some(doc) = s.active_document_mut() {
                        doc.clear_editor_focus();
                    }
                    s.outline_minimap_open = true;
                });
                rt.frame(1.0 / 60.0);
                let m0 = element_info(&rt, &format!("minimap-row-{}", heading_keys[0]));
                let m1 = element_info(&rt, &format!("minimap-row-{}", heading_keys[1]));
                assert_eq!(m0.role, "button");
                assert!(m0.focusable);
                assert!(
                    m0.rect[3] > ui_medium_lh,
                    "minimap-row height ({}) must exceed 200% line height ({ui_medium_lh})",
                    m0.rect[3]
                );
                assert!(
                    m0.rect[1] + m0.rect[3] <= m1.rect[1] + 0.5,
                    "minimap rows must not overlap vertically"
                );
                assert_in_viewport(&m0, vp);
                assert_in_viewport(&m1, vp);
            }
        }
    }

    #[test]
    fn text_scaling_200_percent_hit_test_places_cursor_accurately() {
        let mut rt = runtime();
        rt.set_system_text_scale(2.0);
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(
                    "# Scaled Heading\n\nAlpha beta gamma delta epsilon.\n".to_owned(),
                    PathBuf::from("scaled-hit-test.md"),
                ),
            )];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);

        let para_id = rt
            .state
            .active_document()
            .and_then(|d| d.blocks.id_at(1))
            .expect("paragraph block id");
        let para_key = format!("rich-block-{para_id}");
        let rect = element_info(&rt, &para_key).rect;
        // Click near the middle of the scaled paragraph.
        let click_x = rect[0] + rect[2] * 0.35;
        let click_y = rect[1] + rect[3] * 0.5;
        rt.pointer_down(click_x, click_y);
        rt.pointer_up(click_x, click_y);
        rt.frame(1.0 / 60.0);

        let doc = rt.state.active_document().expect("active doc");
        assert_eq!(doc.focused_block, Some(para_id));
        let cursor = doc
            .blocks
            .with_block_by_id(para_id, doc.focused_block, |b| match b {
                EditorBlock::Rich { edit, .. } => edit.focus,
                _ => 0,
            })
            .unwrap_or(0);
        assert!(
            cursor > 0 && cursor < "Alpha beta gamma delta epsilon.".len(),
            "cursor at 200% scale should land inside the paragraph text, got {cursor}"
        );
    }

    fn find_a11y_node<'a>(node: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
        if node.get("key").and_then(|v| v.as_str()) == Some(key) {
            return Some(node);
        }
        if let Some(children) = node.get("children").and_then(|v| v.as_array()) {
            for child in children {
                if let Some(found) = find_a11y_node(child, key) {
                    return Some(found);
                }
            }
        }
        None
    }

    fn a11y_states(node: &serde_json::Value) -> Vec<&str> {
        node.get("states")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn rich_block_kind_a11y_label_distinguishes_h1_to_h6_and_nested_headings() {
        for lang in [Language::En, Language::Zh] {
            let t = crate::i18n::strings(lang);
            assert_eq!(RichBlockKind::Heading(1).a11y_label(lang), t.slash_heading1);
            assert_eq!(RichBlockKind::Heading(2).a11y_label(lang), t.slash_heading2);
            assert_eq!(RichBlockKind::Heading(3).a11y_label(lang), t.slash_heading3);
            assert_eq!(RichBlockKind::Heading(4).a11y_label(lang), t.heading4);
            assert_eq!(RichBlockKind::Heading(5).a11y_label(lang), t.heading5);
            assert_eq!(RichBlockKind::Heading(6).a11y_label(lang), t.heading6);

            let quote_h2 = RichBlockKind::Quote { heading: Some(2) }.a11y_label(lang);
            assert!(quote_h2.contains(t.slash_quote));
            assert!(quote_h2.contains(t.slash_heading2));

            let bullet_h4 = RichBlockKind::Bullet {
                level: 0,
                heading: Some(4),
            }
            .a11y_label(lang);
            assert!(bullet_h4.contains(t.slash_bullet_list));
            assert!(bullet_h4.contains(t.heading4));

            let numbered_h6 = RichBlockKind::Numbered {
                level: 0,
                heading: Some(6),
            }
            .a11y_label(lang);
            assert!(numbered_h6.contains(t.slash_ordered_list));
            assert!(numbered_h6.contains(t.heading6));
        }
    }

    #[test]
    fn mermaid_diagrams_expose_img_role_and_alt_text_in_preview_and_live_edit() {
        assert_eq!(
            crate::mermaid::mermaid_diagram_alt(
                Language::En,
                "flowchart LR\n    A[Start] --> B[End]"
            ),
            "Mermaid flowchart"
        );
        assert_eq!(
            crate::mermaid::mermaid_diagram_alt(
                Language::En,
                "pie title Pets\n    \"Dogs\" : 386\n    \"Cats\" : 85"
            ),
            "Mermaid pie chart: Pets"
        );
        assert_eq!(
            crate::mermaid::mermaid_diagram_alt(
                Language::Zh,
                "sequenceDiagram\n    title Auth Flow\n    Alice->>Bob: Hi"
            ),
            "Mermaid 时序图：Auth Flow"
        );

        let mut rt = runtime();
        rt.update(|s, _| {
            s.appearance.language = Language::En;
            s.open_document_in_tab(OpenDocument::file(
                "```mermaid\nflowchart LR\n    A[Start] --> B[End]\n```\n".into(),
                PathBuf::from("diagram.md"),
            ));
        });
        rt.frame(1.0 / 60.0);

        let block_id = open_document(&rt.state).blocks.id_at(0).unwrap();
        let diagram_key = format!("mermaid-diagram-{block_id}");

        // Preview mode.
        let tree = rt.accessibility_json();
        let preview_node = find_a11y_node(&tree, &diagram_key).expect("preview mermaid node");
        assert_eq!(preview_node["role"], "image");
        assert_eq!(preview_node["name"], "Mermaid flowchart");

        // Live-edit mode.
        click(&mut rt, "edit-code-0");
        let live_tree = rt.accessibility_json();
        let live_node = find_a11y_node(&live_tree, &diagram_key).expect("live-edit mermaid node");
        assert_eq!(live_node["role"], "image");
        assert_eq!(live_node["name"], "Mermaid flowchart");
    }

    #[test]
    fn accessible_control_states_and_names_are_exposed_in_a11y_tree() {
        settings::register_bundled_fonts();
        let env = Env {
            system_dark: false,
            scale: 2.0,
        };
        let mut state = State::default();
        state.appearance.language = Language::En;
        let disk_full_err = std::io::Error::new(std::io::ErrorKind::StorageFull, "Disk full");
        state.push_error(crate::error::AppError::save_file(
            PathBuf::from("/workspace/docs/guide.md"),
            &disk_full_err,
            1,
        ));
        state.recent = vec![PathBuf::from("/workspace/docs/guide.md")];
        let mut rt = Runtime::new(state, view, DEFAULT_WINDOW_SIZE, env);
        rt.set_font_families(settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT);
        rt.frame(1.0 / 60.0);

        // 1. error-bar-close uses dismiss_error (not "Cancel") and recent-0 includes parent dir.
        let empty_tree = rt.accessibility_json();
        let err_close = find_a11y_node(&empty_tree, "error-bar-close").expect("error-bar-close");
        assert_eq!(err_close["name"], crate::i18n::EN.dismiss_error);
        let recent_0 = find_a11y_node(&empty_tree, "recent-0").expect("recent-0");
        let recent_name = recent_0["name"].as_str().unwrap_or("");
        assert!(recent_name.starts_with("guide.md"));
        assert!(recent_name.contains("docs"));

        // 2. Settings dialog: settings-button expanded, theme cards, system toggle, language, nav, shortcuts.
        let settings_btn = find_a11y_node(&empty_tree, "settings-button").expect("settings-button");
        assert!(a11y_states(settings_btn).contains(&"collapsed"));

        click(&mut rt, "settings-button");
        assert_eq!(
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("settings-button"))
                .and_then(|e| e.expanded),
            Some(true)
        );
        let settings_tree = rt.accessibility_json();
        let nav_app =
            find_a11y_node(&settings_tree, "settings-nav-appearance").expect("nav appearance");
        assert!(a11y_states(nav_app).contains(&"selected"));
        let nav_gen = find_a11y_node(&settings_tree, "settings-nav-general").expect("nav general");
        assert!(a11y_states(nav_gen).contains(&"unselected"));
        let lang_en = find_a11y_node(&settings_tree, "lang-en").expect("lang-en");
        assert!(a11y_states(lang_en).contains(&"selected"));
        let lang_zh = find_a11y_node(&settings_tree, "lang-zh").expect("lang-zh");
        assert!(a11y_states(lang_zh).contains(&"unselected"));

        click(&mut rt, "theme-card-dark");
        let dark_tree = rt.accessibility_json();
        assert!(
            a11y_states(find_a11y_node(&dark_tree, "theme-card-dark").unwrap())
                .contains(&"selected")
        );
        assert!(
            a11y_states(find_a11y_node(&dark_tree, "theme-card-light").unwrap())
                .contains(&"unselected")
        );
        assert!(
            a11y_states(find_a11y_node(&dark_tree, "theme-system").unwrap()).contains(&"unchecked")
        );

        click(&mut rt, "theme-system");
        let sys_tree = rt.accessibility_json();
        assert!(
            a11y_states(find_a11y_node(&sys_tree, "theme-system").unwrap()).contains(&"checked")
        );

        // Shortcuts: unset vs bound vs recording.
        click(&mut rt, "settings-nav-shortcuts");
        let shortcuts_tree = rt.accessibility_json();
        let bind_find = find_a11y_node(&shortcuts_tree, "shortcut-bind-find").expect("bind find");
        let bind_find_name = bind_find["name"].as_str().unwrap_or("");
        assert!(bind_find_name.starts_with("Find:"));
        assert!(a11y_states(bind_find).contains(&"unchecked"));

        click(&mut rt, "shortcut-bind-find");
        let rec_tree = rt.accessibility_json();
        let bind_find_rec = find_a11y_node(&rec_tree, "shortcut-bind-find").expect("bind find rec");
        assert!(a11y_states(bind_find_rec).contains(&"checked"));
        click(&mut rt, "settings-close");

        // 3. Document controls: task checkbox, outline toggle, code-lang trigger & picker, format, find/replace, block drag.
        rt.update(|s, _| {
            s.errors.clear();
            s.open_document_in_tab(OpenDocument::file(
                "# Title\n\n- [ ] Buy milk\n\nAlpha beta gamma.\n\n```rust\nfn main() {}\n```\n"
                    .into(),
                PathBuf::from("doc.md"),
            ));
        });
        rt.frame(1.0 / 60.0);

        let task_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        let para_id = open_document(&rt.state).blocks.id_at(2).unwrap();
        let code_id = open_document(&rt.state).blocks.id_at(3).unwrap();
        let task_key = format!("task-check-{task_id}");
        let code_lang_key = format!("code-lang-{code_id}");

        let doc_tree = rt.accessibility_json();
        let task_node = find_a11y_node(&doc_tree, &task_key).expect("task checkbox");
        assert_eq!(task_node["role"], "check-box");
        assert!(a11y_states(task_node).contains(&"unchecked"));
        assert!(
            task_node["name"]
                .as_str()
                .unwrap_or("")
                .contains("Buy milk")
        );

        click(&mut rt, &task_key);
        let doc_tree2 = rt.accessibility_json();
        let task_node2 = find_a11y_node(&doc_tree2, &task_key).expect("task checkbox checked");
        assert!(a11y_states(task_node2).contains(&"checked"));

        // Outline toggle: collapsed -> expanded, and raw "☰" is hidden from a11y tree.
        let outline_btn = find_a11y_node(&doc_tree2, "outline-toggle").expect("outline-toggle");
        assert!(a11y_states(outline_btn).contains(&"collapsed"));
        assert!(outline_btn.get("children").is_none());
        click(&mut rt, "outline-toggle");
        let outline_tree = rt.accessibility_json();
        assert!(
            a11y_states(find_a11y_node(&outline_tree, "outline-toggle").unwrap())
                .contains(&"expanded")
        );

        // Code language trigger: Label in Name (starts with "Rust") + collapsed -> expanded, picker option selected.
        let code_btn = find_a11y_node(&outline_tree, &code_lang_key).expect("code-lang trigger");
        let code_btn_name = code_btn["name"].as_str().unwrap_or("");
        assert!(code_btn_name.starts_with("Rust"));
        assert!(code_btn_name.contains("collapsed"));
        assert!(a11y_states(code_btn).contains(&"collapsed"));

        click(&mut rt, &code_lang_key);
        let code_btn_open_el = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(code_lang_key.as_str()))
            .expect("code-lang trigger open");
        assert_eq!(code_btn_open_el.expanded, Some(true));
        let open_label = code_btn_open_el.label.as_deref().unwrap_or("");
        assert!(open_label.starts_with("Rust"));
        assert!(open_label.contains("expanded"));
        let picker_tree = rt.accessibility_json();
        let first_opt =
            find_a11y_node(&picker_tree, "code-lang-opt-plain").expect("first code-lang option");
        assert!(a11y_states(first_opt).contains(&"selected"));
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);

        // Format toolbar: bold toggle pressed state + block type expandable state.
        rt.update(|s, _| {
            let doc = s.active_document_mut().unwrap();
            if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(2) {
                let pos = edit.text.find("beta").unwrap();
                edit.set_selection(pos, pos + 4);
                edit.focused = true;
            }
            doc.focused_block = Some(para_id);
        });
        rt.frame(1.0 / 60.0);
        let fmt_tree = rt.accessibility_json();
        assert!(
            a11y_states(find_a11y_node(&fmt_tree, "format-bold").unwrap()).contains(&"unchecked")
        );
        assert!(
            a11y_states(find_a11y_node(&fmt_tree, "format-block-type").unwrap())
                .contains(&"collapsed")
        );
        click(&mut rt, "format-bold");
        let fmt_tree2 = rt.accessibility_json();
        assert!(
            a11y_states(find_a11y_node(&fmt_tree2, "format-bold").unwrap()).contains(&"checked")
        );

        // Find/replace: action-find expanded, case toggle pressed, disabled prev/next.
        rt.update(|s, _| {
            let doc = s.active_document_mut().unwrap();
            if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(2) {
                edit.set_selection(0, 0);
            }
        });
        rt.frame(1.0 / 60.0);
        click(&mut rt, "action-find");
        let find_tree = rt.accessibility_json();
        assert!(
            a11y_states(find_a11y_node(&find_tree, "action-find").unwrap()).contains(&"expanded")
        );
        assert!(
            a11y_states(find_a11y_node(&find_tree, "find-toggle-replace").unwrap())
                .contains(&"collapsed")
        );
        assert!(
            a11y_states(find_a11y_node(&find_tree, "find-case-toggle").unwrap())
                .contains(&"unchecked")
        );
        assert!(
            a11y_states(find_a11y_node(&find_tree, "find-prev").unwrap()).contains(&"disabled")
        );
        click(&mut rt, "find-case-toggle");
        click(&mut rt, "find-toggle-replace");
        let find_tree2 = rt.accessibility_json();
        assert!(
            a11y_states(find_a11y_node(&find_tree2, "find-case-toggle").unwrap())
                .contains(&"checked")
        );
        assert!(
            a11y_states(find_a11y_node(&find_tree2, "find-toggle-replace").unwrap())
                .contains(&"expanded")
        );
        assert!(
            a11y_states(find_a11y_node(&find_tree2, "action-replace").unwrap())
                .contains(&"expanded")
        );
        assert!(
            a11y_states(find_a11y_node(&find_tree2, "find-replace-one").unwrap())
                .contains(&"disabled")
        );

        // Block drag handle expanded state.
        let drag0_key = block_drag_key(&rt.state, 0);
        assert!(
            a11y_states(find_a11y_node(&find_tree2, &drag0_key).unwrap()).contains(&"collapsed")
        );

        // Update progressbar semantics.
        let release = scene_release_info();
        rt.update(|s, tx| {
            tx.animated();
            s.updater.set_downloading_for_test(release, 0.44);
        });
        rt.frame(1.0 / 60.0);
        click(&mut rt, "update-indicator");
        let upd_tree = rt.accessibility_json();
        let pbar =
            find_a11y_node(&upd_tree, "update-dialog-progress-bar").expect("update progressbar");
        assert_eq!(pbar["role"], "progress-indicator");
        assert!(pbar["name"].as_str().unwrap_or("").contains("44%"));
        assert_eq!(pbar["range"][0], 44.0);
        assert_eq!(pbar["range"][1], 0.0);
        assert_eq!(pbar["range"][2], 100.0);
    }

    #[test]
    fn fingerprint_snapshot_write_io_matches_compute_and_block_store_output() {
        use crate::doc_store::{FingerprintSnapshot, write_io_str_with_ending};

        // 1. Source mode (LF and CRLF)
        let source_text = "# Heading\n\nParagraph line 1\nParagraph line 2\n";
        for ending in [LineEnding::Lf, LineEnding::CrLf] {
            let snap = FingerprintSnapshot::Source {
                text: std::sync::Arc::from(source_text),
                line_ending: ending,
            };
            let (out, fp) = snap.write_io(Vec::new()).expect("write_io source");
            let expected =
                write_io_str_with_ending(Vec::new(), source_text, ending).expect("expected");
            assert_eq!(out, expected);
            assert_eq!(fp, snap.compute());
        }

        // 2. UntouchedRaw preview document
        let raw_md = "# Raw Title\r\n\r\nBody paragraph.\r\n";
        let mut untouched = OpenDocument::file(raw_md.to_owned(), PathBuf::from("raw.md"));
        let snap = untouched.fingerprint_snapshot();
        assert!(matches!(snap, FingerprintSnapshot::UntouchedRaw { .. }));
        let (out, fp) = snap.write_io(Vec::new()).expect("write_io untouched");
        assert_eq!(out, raw_md.as_bytes());
        assert_eq!(fp, snap.compute());

        // 3. Touched Blocks preview document (LF and CRLF)
        let rich_md = "# Title\n\nFirst para.\n\n- Bullet 1\n- Bullet 2\n\n1. One\n2. Two\n\n[ref]: https://example.com\n";
        for ending in [LineEnding::Lf, LineEnding::CrLf] {
            let mut doc = OpenDocument::file(rich_md.to_owned(), PathBuf::from("blocks.md"));
            doc.line_ending = ending;
            if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(1) {
                edit.text.push_str(" Edited.");
            }
            doc.mark_blocks_modified();
            let snap = doc.fingerprint_snapshot();
            assert!(matches!(snap, FingerprintSnapshot::Blocks { .. }));
            let (out, fp) = snap.write_io(Vec::new()).expect("write_io blocks");
            let expected = doc
                .blocks
                .write_markdown_io_with_ending(Vec::new(), ending)
                .expect("expected blocks");
            assert_eq!(out, expected);
            assert_eq!(fp, snap.compute());
        }
    }

    #[test]
    fn source_lf_length_change_skips_async_dirty_reconcile_while_same_length_and_crlf_reconcile() {
        let base_lf = "# Large Heading\n\nParagraph text for dirty reconcile.\n".repeat(300);
        assert!(base_lf.len() > crate::document::INLINE_FINGERPRINT_MAX_BYTES);

        // 1. Large LF Source doc: length-changing edit marks dirty immediately without async reconcile.
        let mut doc = OpenDocument::file(base_lf.clone(), PathBuf::from("large-lf.md"));
        doc.switch_to_source();
        assert_eq!(doc.line_ending, LineEnding::Lf);
        assert!(!doc.is_dirty());
        assert!(!doc.needs_dirty_reconcile());

        doc.edit.text.push('!');
        doc.mark_source_modified();
        assert!(doc.is_dirty());
        assert!(!doc.needs_dirty_reconcile());
        assert!(doc.dirty_reconcile_at.is_none());

        // 2. Large LF Source doc: same-length edit still requires async reconciliation.
        doc.edit.text.pop();
        doc.edit.text.replace_range(0..1, "X");
        assert_eq!(doc.edit.text.len(), base_lf.len());
        doc.mark_source_modified();
        assert!(doc.is_dirty());
        assert!(doc.needs_dirty_reconcile());
        let (rev, generation, snap) = doc.prepare_async_dirty_reconcile();
        let fp = snap.compute();
        doc.apply_dirty_fingerprint(rev, generation, fp);
        assert!(doc.is_dirty());
        assert!(!doc.needs_dirty_reconcile());

        // 3. Reverting same-length edit back to saved bytes clears dirty after async reconciliation.
        doc.edit.text.replace_range(0..1, "#");
        assert_eq!(doc.edit.text, base_lf);
        doc.mark_source_modified();
        assert!(doc.needs_dirty_reconcile());
        let (rev, generation, snap) = doc.prepare_async_dirty_reconcile();
        let fp = snap.compute();
        doc.apply_dirty_fingerprint(rev, generation, fp);
        assert!(!doc.is_dirty());
        assert!(!doc.needs_dirty_reconcile());

        // 4. Large CRLF Source doc: length-changing edit bypasses LF fast path and reconciles async.
        let base_crlf = base_lf.replace('\n', "\r\n");
        let mut crlf_doc = OpenDocument::file(base_crlf, PathBuf::from("large-crlf.md"));
        crlf_doc.switch_to_source();
        assert_eq!(crlf_doc.line_ending, LineEnding::CrLf);
        crlf_doc.edit.text.push('!');
        crlf_doc.mark_source_modified();
        assert!(crlf_doc.is_dirty());
        assert!(crlf_doc.needs_dirty_reconcile());
        let (rev, generation, snap) = crlf_doc.prepare_async_dirty_reconcile();
        let fp = snap.compute();
        crlf_doc.apply_dirty_fingerprint(rev, generation, fp);
        assert!(crlf_doc.is_dirty());
        assert!(!crlf_doc.needs_dirty_reconcile());
    }

    #[test]
    fn source_fingerprint_snapshot_reuses_arc_at_same_rev_and_invalidates_on_undo_mode_and_reload()
    {
        use crate::doc_store::FingerprintSnapshot;
        use std::sync::Arc;

        let base = "# Cached Snapshot\n\nBody text line.\n".repeat(300);
        let mut doc = OpenDocument::new(base.clone(), DocumentOrigin::Untitled);
        assert_eq!(doc.mode, DocumentMode::Source);

        // 1. Repeated snapshots at the same edit_rev share the exact same Arc<str> allocation.
        let (_, _, snap1) = doc.prepare_async_dirty_reconcile();
        let snap2 = doc.fingerprint_snapshot();
        let (arc1, arc2) = match (snap1, snap2) {
            (
                FingerprintSnapshot::Source { text: a, .. },
                FingerprintSnapshot::Source { text: b, .. },
            ) => (a, b),
            _ => panic!("expected Source snapshots"),
        };
        assert!(Arc::ptr_eq(&arc1, &arc2));
        assert_eq!(&*arc1, base.as_str());

        // 2. Undo followed by a new edit that reuses the same edit_rev never returns a stale snapshot.
        let end = doc.edit.text.len();
        doc.edit.set_caret(end);
        doc.ensure_source_snapshot();
        doc.edit.insert("FIRST");
        doc.commit_source_snapshot_with_coalesce(false);
        let rev_first = doc.edit_rev;
        let first_snap = match doc.fingerprint_snapshot() {
            FingerprintSnapshot::Source { text, .. } => text,
            _ => panic!("expected Source snapshot"),
        };
        assert!(first_snap.ends_with("FIRST"));

        let mut tx = Tx::default();
        assert!(doc.apply_undo(&mut tx));
        assert!(doc.cached_source_snapshot.is_none());

        let end = doc.edit.text.len();
        doc.edit.set_caret(end);
        doc.ensure_source_snapshot();
        doc.edit.insert("SECOND");
        doc.commit_source_snapshot_with_coalesce(false);
        assert_eq!(doc.edit_rev, rev_first);
        let second_snap = match doc.fingerprint_snapshot() {
            FingerprintSnapshot::Source { text, .. } => text,
            _ => panic!("expected Source snapshot"),
        };
        assert!(!Arc::ptr_eq(&first_snap, &second_snap));
        assert!(second_snap.ends_with("SECOND"));

        // 3. Mode switch clears cached_source_snapshot.
        doc.switch_to_preview();
        assert!(doc.cached_source_snapshot.is_none());
        doc.switch_to_source();
        assert!(doc.cached_source_snapshot.is_none());

        // 4. Reload clears cached_source_snapshot.
        let _ = doc.fingerprint_snapshot();
        assert!(doc.cached_source_snapshot.is_some());
        let prepared = crate::document::PreparedReload::from_contents(
            "# Reloaded\n".to_owned(),
            DocumentMode::Source,
            doc.next_block_id,
            1.0,
        );
        let _ = doc.apply_prepared_reload(prepared);
        assert!(doc.cached_source_snapshot.is_none());
    }

    #[test]
    #[ignore = "repeatable 1 MiB Source snapshot and LF dirty-reconcile benchmark; run with --ignored --nocapture"]
    fn bench_source_1mb_typing_pause_and_save_before_vs_after() {
        use crate::doc_store::FingerprintSnapshot;
        use std::hint::black_box;
        use std::sync::Arc;
        use std::time::Instant;

        let line = "# Section Heading\n\nSome markdown paragraph content for 1 MiB benchmark.\n";
        let mut base = String::with_capacity(1024 * 1024 + 128);
        while base.len() < 1024 * 1024 {
            base.push_str(line);
        }

        // 1. 100 typing-pause edits on a 1 MiB LF Source document.
        // Baseline (before): every >8 KiB edit queued async dirty reconcile and cloned edit.text
        // into an owned String on the UI thread after the 350ms debounce.
        let mut before_doc = OpenDocument::file(base.clone(), PathBuf::from("bench-before.md"));
        before_doc.switch_to_source();
        let t0 = Instant::now();
        for _ in 0..100 {
            before_doc.edit.text.push('a');
            before_doc.mark_source_modified();
            let cloned = before_doc.edit.text.clone();
            black_box(cloned);
        }
        let before_typing_pause = t0.elapsed();

        // After: LF length-changing edits skip async dirty reconcile in O(1) without cloning.
        let mut after_doc = OpenDocument::file(base.clone(), PathBuf::from("bench-after.md"));
        after_doc.switch_to_source();
        let mut st = State {
            tabs: vec![Tab::document(1, after_doc)],
            active: 0,
            ..Default::default()
        };
        let mut tx = Tx::default();
        let t1 = Instant::now();
        for i in 0..100 {
            let now = (i as f64) * 1.0;
            {
                let d = open_document_mut(&mut st);
                d.edit.text.push('a');
                d.mark_source_modified();
                assert!(d.is_dirty());
                assert!(!d.needs_dirty_reconcile());
            }
            st.poll_dirty_reconciles(now, &mut tx);
            st.poll_dirty_reconciles(now + DIRTY_RECONCILE_DEBOUNCE_SECS + 0.05, &mut tx);
        }
        let after_typing_pause = t1.elapsed();
        assert!(!st.dirty_worker.has_worker());

        // 2. Dirty-check + save sequence at the same edit_rev (100 iterations on 1 MiB Source doc).
        let mut seq_doc = OpenDocument::file(base, PathBuf::from("bench-save.md"));
        seq_doc.switch_to_source();
        // Make a same-length edit so dirty check actually runs.
        seq_doc.edit.text.replace_range(0..1, "X");
        seq_doc.mark_source_modified();

        // Baseline (before): two full String clones on the UI thread (dirty check + save).
        let t2 = Instant::now();
        for _ in 0..100 {
            let snap_dirty = seq_doc.edit.text.clone();
            let snap_save = seq_doc.edit.text.clone();
            black_box((snap_dirty, snap_save));
        }
        let before_dirty_plus_save = t2.elapsed();

        // After: dirty check allocates Arc<str> once; save reuses cached Arc<str> in O(1).
        let mut first_total = std::time::Duration::ZERO;
        let mut second_total = std::time::Duration::ZERO;
        for _ in 0..100 {
            seq_doc.cached_source_snapshot = None;
            let s0 = Instant::now();
            let (_, _, snap1) = seq_doc.prepare_async_dirty_reconcile();
            let d1 = s0.elapsed();
            let s1 = Instant::now();
            let snap2 = seq_doc.fingerprint_snapshot();
            let d2 = s1.elapsed();
            first_total += d1;
            second_total += d2;
            match (snap1, snap2) {
                (
                    FingerprintSnapshot::Source { text: a, .. },
                    FingerprintSnapshot::Source { text: b, .. },
                ) => {
                    assert!(Arc::ptr_eq(&a, &b));
                    black_box((a, b));
                }
                _ => panic!("expected Source snapshots"),
            }
        }
        let after_dirty_plus_save = first_total + second_total;

        eprintln!(
            "1 MiB Source benchmark (100 iters):\n  \
             typing-pause edits: before={:?}, after={:?}\n  \
             dirty-check+save:   before={:?}, after={:?} (1st_alloc={:?}, 2nd_arc_clone={:?})",
            before_typing_pause,
            after_typing_pause,
            before_dirty_plus_save,
            after_dirty_plus_save,
            first_total,
            second_total,
        );
    }

    #[test]
    fn preview_row_memo_skips_unchanged_rows_on_insert_and_delete() {
        use crate::ui::preview::{
            preview_built_block_ids, preview_row_build_count, reset_preview_row_build_counter,
        };

        let mut md = String::new();
        for i in 0..200usize {
            md.push_str(&format!("Paragraph {i}: unchanged body content.\n\n"));
        }
        let mut rt = runtime();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(md.clone(), PathBuf::from("memo-regression-200.md")),
            )];
            s.active = 0;
        });

        // Prime initial frame so all visible and overscanned rows are cached in memo.
        reset_preview_row_build_counter();
        rt.frame(0.0);
        let initial_window_rows = preview_row_build_count();
        assert!(
            initial_window_rows >= 12,
            "expected >=12 materialized rows in initial virtual window, got {initial_window_rows}"
        );

        let above_ids: Vec<u64> = (0..4).map(|i| block_id_at(&rt.state, i)).collect();
        let below_ids: Vec<u64> = (7..11).map(|i| block_id_at(&rt.state, i)).collect();

        // Insert a paragraph at index 5: unchanged rows above and below must hit memo cache.
        reset_preview_row_build_counter();
        rt.update(|s, tx| {
            open_document_mut(s).insert_paragraph_at(5, tx);
        });
        rt.frame(1.0 / 60.0);
        let insert_builds = preview_row_build_count();
        let insert_built_ids = preview_built_block_ids();
        assert!(
            insert_builds <= 4,
            "inserting a block should rebuild only changed/re-spaced rows (O(1)), got {insert_builds} (initial window={initial_window_rows}, built_ids={insert_built_ids:?})"
        );
        for id in &above_ids {
            assert!(
                !insert_built_ids.contains(id),
                "unchanged row above insertion (block_id={id}) must not rebuild (total must not be in RowVersion)"
            );
        }
        for id in &below_ids {
            assert!(
                !insert_built_ids.contains(id),
                "unchanged row below insertion (block_id={id}) must not rebuild (idx/total must not be in RowVersion)"
            );
        }

        // Delete the inserted paragraph at index 5: unchanged rows above and below must hit memo cache.
        reset_preview_row_build_counter();
        rt.update(|s, _| {
            open_document_mut(s).delete_editor_block(5);
        });
        rt.frame(1.0 / 60.0);
        let delete_builds = preview_row_build_count();
        let delete_built_ids = preview_built_block_ids();
        assert!(
            delete_builds <= 4,
            "deleting a block should rebuild only changed/re-spaced rows (O(1)), got {delete_builds} (initial window={initial_window_rows}, built_ids={delete_built_ids:?})"
        );
        for id in &above_ids {
            assert!(
                !delete_built_ids.contains(id),
                "unchanged row above deletion (block_id={id}) must not rebuild (total must not be in RowVersion)"
            );
        }
        for id in &below_ids {
            assert!(
                !delete_built_ids.contains(id),
                "unchanged row below deletion (block_id={id}) must not rebuild (idx/total must not be in RowVersion)"
            );
        }
    }

    #[test]
    fn document_save_worker_offloads_save_without_ui_thread_sync_all() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("offload.md");
        let save_as_path = dir.path().join("offload-as.md");
        std::fs::write(&path, "# Start\n\nOriginal.\n").expect("seed");

        let mut s = State::default();
        load_file(&mut s, &path);
        {
            let doc = s.active_document_mut().expect("active doc");
            doc.switch_to_source();
            doc.edit.text.push_str("Edited via Ctrl+S.\n");
            doc.edit_rev += 1;
            doc.cached_dirty = true;
        }

        let ui_thread = std::thread::current().id();
        let sync_before = document_save_sync_all_count_on_current_thread();
        assert!(!s.doc_save_worker.has_worker());

        // save_active_document enqueues onto background worker with zero UI-thread sync_all.
        let mut tx = Tx::default();
        save_active_document(&mut s, &mut tx);
        assert_eq!(
            document_save_sync_all_count_on_current_thread(),
            sync_before,
            "save_active_document must not run sync_all on UI thread"
        );
        assert!(
            s.doc_save_worker.has_worker(),
            "DocumentSaveWorker should spawn lazily on first save"
        );

        s.doc_save_worker.flush();
        assert_eq!(
            document_save_sync_all_count_on_current_thread(),
            sync_before,
            "sync_all must execute on worker thread, not UI thread"
        );
        assert_ne!(
            s.doc_save_worker.last_worker_thread_id(),
            Some(ui_thread),
            "save must complete off the UI thread"
        );
        assert!(s.apply_completed_document_saves(&mut tx));
        assert!(!s.active_document().expect("doc").is_dirty());
        assert_eq!(
            std::fs::read_to_string(&path).expect("read saved"),
            "# Start\n\nOriginal.\nEdited via Ctrl+S.\n"
        );

        // save_dialog_result_for_tab also enqueues without UI-thread sync_all.
        let tab_id = s.active_tab().id;
        save_dialog_result_for_tab(&mut s, tab_id, Ok(Some(save_as_path.clone())), &mut tx);
        assert_eq!(
            document_save_sync_all_count_on_current_thread(),
            sync_before,
            "save_dialog_result_for_tab must not run sync_all on UI thread"
        );
        s.doc_save_worker.flush();
        assert!(s.apply_completed_document_saves(&mut tx));
        assert_eq!(
            std::fs::read_to_string(&save_as_path).expect("read save-as"),
            "# Start\n\nOriginal.\nEdited via Ctrl+S.\n"
        );
    }

    #[test]
    fn preview_row_memo_benchmark_200_blocks_20_inserts_and_deletes() {
        use crate::ui::preview::{preview_row_build_count, reset_preview_row_build_counter};
        use std::time::Instant;

        let mut md = String::new();
        for i in 0..200usize {
            md.push_str(&format!(
                "Paragraph {i}: The quick brown fox jumps over the lazy dog with **bold** and `code_{i}`.\n\n"
            ));
        }
        let mut rt = runtime();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(md.clone(), PathBuf::from("bench-200.md")),
            )];
            s.active = 0;
        });

        // Prime initial frame and memo cache.
        reset_preview_row_build_counter();
        rt.frame(0.0);
        let initial_builds = preview_row_build_count();
        assert!(
            initial_builds >= 10,
            "expected virtual window to materialize >=10 rows initially, got {initial_builds}"
        );

        // 20 block insertions + 20 block deletions in the visible viewport.
        reset_preview_row_build_counter();
        let t_start = Instant::now();
        for _ in 0..20usize {
            rt.update(|s, tx| {
                let doc = s.active_document_mut().expect("active doc");
                doc.insert_paragraph_at(5, tx);
            });
            rt.frame(1.0 / 60.0);
            rt.update(|s, _| {
                let doc = s.active_document_mut().expect("active doc");
                doc.delete_editor_block(5);
            });
            rt.frame(1.0 / 60.0);
        }
        let elapsed = t_start.elapsed();
        let total_builds = preview_row_build_count();
        let naive_window_builds = initial_builds * 40;
        assert!(
            total_builds <= 40 * 3,
            "expected O(1) row builds per structural edit (<=120 across 40 edits), got {total_builds} (naive O(V) baseline ~= {naive_window_builds})"
        );
        assert!(
            naive_window_builds / total_builds.max(1) >= 8,
            "expected >=8x reduction vs O(V) window rebuilds: total_builds={total_builds}, naive={naive_window_builds}"
        );
        eprintln!(
            "200-block preview benchmark (20 inserts + 20 deletes = 40 structural edits): initial_window_rows={initial_builds}, total_build_row_calls={total_builds} ({:.2}/edit, naive_baseline~={naive_window_builds}), elapsed={elapsed:?}",
            total_builds as f64 / 40.0
        );
    }

    #[test]
    fn block_menu_anchors_to_target_handle_after_insert_delete_and_reorder() {
        let mut rt = runtime();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(
                    "# First\n\nSecond paragraph.\n\nThird paragraph.\n\nFourth paragraph.\n"
                        .to_owned(),
                    PathBuf::from("menu-anchor.md"),
                ),
            )];
            s.active = 0;
        });
        rt.frame(0.0);

        let assert_menu_anchored_below = |rt: &mut Runtime<State>,
                                          target_idx: usize,
                                          step: &str| {
            let drag_key = block_drag_key(&rt.state, target_idx);
            click(rt, &drag_key);
            let drag_rect = element_info(rt, &drag_key).rect;
            let menu_rect = element_info(rt, "block-menu").rect;
            let dy = menu_rect[1] - (drag_rect[1] + drag_rect[3]);
            assert!(
                (dy - 4.0).abs() <= 2.0,
                "{step}: block-menu top ({}) should anchor ~4px below {drag_key} bottom ({}), dy={dy}",
                menu_rect[1],
                drag_rect[1] + drag_rect[3]
            );
            assert!(
                (menu_rect[0] - drag_rect[0]).abs() <= 4.0,
                "{step}: block-menu left ({}) should align with {drag_key} left ({})",
                menu_rect[0],
                drag_rect[0]
            );
            rt.update(|s, _| {
                open_document_mut(s).block_menu = None;
            });
            rt.frame(1.0 / 60.0);
        };

        // Insert a block before target, shifting its index from 2 to 3 while keeping its block_id.
        rt.update(|s, tx| {
            open_document_mut(s).insert_paragraph_at(1, tx);
        });
        rt.frame(1.0 / 60.0);
        assert_menu_anchored_below(&mut rt, 3, "after insert");

        // Delete a block before target, shifting its index back to 2.
        rt.update(|s, _| {
            open_document_mut(s).delete_editor_block(0);
        });
        rt.frame(1.0 / 60.0);
        assert_menu_anchored_below(&mut rt, 2, "after delete");

        // Reorder block 2 down to index 3 and verify menu anchors to its moved handle.
        rt.update(|s, _| {
            open_document_mut(s).move_block_slot(2, 4);
        });
        rt.frame(1.0 / 60.0);
        assert_menu_anchored_below(&mut rt, 3, "after reorder");
    }
    fn focused_key(rt: &Runtime<State>) -> Option<String> {
        rt.elements()
            .into_iter()
            .find(|e| e.focused)
            .and_then(|e| e.key)
    }

    fn focused_path(rt: &Runtime<State>) -> Option<String> {
        rt.elements()
            .into_iter()
            .find(|e| e.focused)
            .map(|e| e.path)
    }

    #[test]
    fn block_drag_keyboard_open_focuses_first_item_and_escape_restores_focus() {
        let mut rt = runtime();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(
                    "# Heading\n\nParagraph text.\n\n```rust\nfn main() {}\n```\n".to_owned(),
                    PathBuf::from("focus-block-menu.md"),
                ),
            )];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);

        let drag1_key = block_drag_key(&rt.state, 1);
        let drag2_key = block_drag_key(&rt.state, 2);

        // 1. Rich block: Enter on block-drag handle opens block_menu and focuses block-convert-para.
        rt.update(|_, tx| tx.focus(drag1_key.clone(), true));
        rt.frame(1.0 / 60.0);
        assert_eq!(focused_key(&rt).as_deref(), Some(drag1_key.as_str()));

        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).block_menu, Some(1));
        assert_eq!(focused_key(&rt).as_deref(), Some("block-convert-para"));

        // Escape closes block_menu and restores focus to block-drag handle.
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).block_menu, None);
        assert_eq!(focused_key(&rt).as_deref(), Some(drag1_key.as_str()));

        // 2. Non-rich (code) block at index 2: Space opens block_menu and focuses block-menu-up.
        rt.update(|_, tx| tx.focus(drag2_key.clone(), true));
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: Key::Text(" ".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).block_menu, Some(2));
        assert_eq!(focused_key(&rt).as_deref(), Some("block-menu-up"));

        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).block_menu, None);
        assert_eq!(focused_key(&rt).as_deref(), Some(drag2_key.as_str()));
    }

    #[test]
    fn format_block_type_focuses_active_choice_and_escape_restores_trigger() {
        let mut rt = runtime();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(
                    "# Heading One\n\nBody paragraph.\n".to_owned(),
                    PathBuf::from("focus-format-picker.md"),
                ),
            )];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);

        let h1_id = open_document(&rt.state).blocks.id_at(0).expect("h1 block");
        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            doc.focus_rich_block(h1_id, Some(0));
            if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(h1_id) {
                edit.set_selection(0, 7);
            }
            tx.focus(format!("rich-block-{h1_id}"), false);
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("format-block-type").is_some());

        click(&mut rt, "format-block-type");
        rt.frame(1.0 / 60.0);
        assert!(open_document(&rt.state).format_block_picker);
        assert!(rt.find("format-block-menu").is_some());
        assert_eq!(
            focused_key(&rt).as_deref(),
            Some("format-block-h1"),
            "opening format-block-menu must focus the active block type choice instead of the editor"
        );

        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        assert!(!open_document(&rt.state).format_block_picker);
        assert_eq!(focused_key(&rt).as_deref(), Some("format-block-type"));
    }

    #[test]
    fn code_lang_picker_restores_focus_to_trigger_or_active_editor() {
        let mut rt = runtime();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(
                    "# Title\n\n```rust\nlet x = 1;\n```\n".to_owned(),
                    PathBuf::from("focus-code-lang.md"),
                ),
            )];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);

        let code_id = open_document(&rt.state)
            .blocks
            .id_at(1)
            .expect("code block");
        let trigger_key = format!("code-lang-{code_id}");

        // 1. Non-active code block: Escape restores focus to code-lang-{block_id}.
        click(&mut rt, &trigger_key);
        rt.frame(1.0 / 60.0);
        assert!(open_document(&rt.state).code_lang_picker.is_some());
        assert_eq!(focused_key(&rt).as_deref(), Some("code-lang-search"));

        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(open_document(&rt.state).code_lang_picker.is_none());
        assert_eq!(focused_key(&rt).as_deref(), Some(trigger_key.as_str()));

        // 2. Non-active code block: selecting an option also restores focus to code-lang-{block_id}.
        click(&mut rt, &trigger_key);
        rt.frame(1.0 / 60.0);
        click(&mut rt, "code-lang-opt-python");
        rt.frame(1.0 / 60.0);
        assert!(open_document(&rt.state).code_lang_picker.is_none());
        assert_eq!(focused_key(&rt).as_deref(), Some(trigger_key.as_str()));

        // 3. Active code block: Escape restores focus to code-editor-{block_id}/input.
        rt.update(|s, _| {
            open_document_mut(s).active_code_block = Some(code_id);
        });
        rt.frame(1.0 / 60.0);
        click(&mut rt, &trigger_key);
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(open_document(&rt.state).code_lang_picker.is_none());
        let focused = focused_path(&rt).unwrap_or_default();
        assert!(
            focused.contains(&format!("code-editor-{code_id}/")) && focused.ends_with("/input"),
            "expected code-editor-{code_id}/input to be focused, got {focused:?}"
        );
    }

    #[test]
    fn document_save_worker_coalesces_same_path_and_preserves_distinct_path_order() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path_a = dir.path().join("a.md");
        let path_b = dir.path().join("b.md");
        std::fs::write(&path_a, "v0\n").expect("seed a");

        let mut s = State::default();
        load_file(&mut s, &path_a);
        let tab_id = s.active_tab().id;

        // Rapid consecutive saves to the same (tab_id, path_a) followed by Save As to path_b.
        for rev in 1..=8 {
            let doc = s.active_document_mut().expect("doc");
            doc.switch_to_source();
            doc.edit.text = format!("version-{rev}\n");
            doc.edit_rev = rev;
            doc.cached_dirty = true;
            assert!(write_document_to_path_for_tab(
                &mut s,
                tab_id,
                path_a.clone()
            ));
        }
        {
            let doc = s.active_document_mut().expect("doc");
            doc.edit.text = "version-b\n".to_owned();
            doc.edit_rev = 9;
            doc.cached_dirty = true;
        }
        assert!(write_document_to_path_for_tab(
            &mut s,
            tab_id,
            path_b.clone()
        ));

        s.doc_save_worker.flush();
        let mut tx = Tx::default();
        assert!(s.apply_completed_document_saves(&mut tx));

        assert_eq!(
            std::fs::read_to_string(&path_a).expect("read a"),
            "version-8\n"
        );
        assert_eq!(
            std::fs::read_to_string(&path_b).expect("read b"),
            "version-b\n"
        );
        let doc = s.active_document().expect("doc");
        assert_eq!(doc.path(), Some(path_b.as_path()));
        assert!(!doc.is_dirty());
        assert!(
            s.doc_save_worker.jobs_completed() <= 9,
            "completed jobs should never exceed enqueued count"
        );
    }

    #[test]
    fn concurrent_edit_during_in_flight_save_keeps_tab_dirty() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("concurrent.md");
        std::fs::write(&path, "initial\n").expect("seed");

        let mut s = State::default();
        load_file(&mut s, &path);
        let tab_id = s.active_tab().id;

        {
            let doc = s.active_document_mut().expect("doc");
            doc.switch_to_source();
            doc.edit.text = "revision-1\n".to_owned();
            doc.edit_rev = 1;
            doc.cached_dirty = true;
        }
        assert!(write_document_to_path_for_tab(&mut s, tab_id, path.clone()));

        // Edit the document before applying the completed save for revision-1.
        {
            let doc = s.active_document_mut().expect("doc");
            doc.edit.text = "revision-2-unsaved\n".to_owned();
            doc.edit_rev = 2;
            doc.cached_dirty = true;
        }

        s.doc_save_worker.flush();
        let mut tx = Tx::default();
        assert!(s.apply_completed_document_saves(&mut tx));

        assert_eq!(
            std::fs::read_to_string(&path).expect("read"),
            "revision-1\n"
        );
        let doc = s.active_document().expect("doc");
        assert_eq!(
            doc.saved_fingerprint,
            crate::doc_store::ContentFingerprint::of_str("revision-1\n")
        );
        assert!(
            doc.is_dirty(),
            "tab must remain dirty because edit_rev advanced while save was in flight"
        );
        assert_eq!(doc.saved_rev, None);
    }

    #[test]
    fn continue_pending_save_and_close_handles_multi_tab_untitled_and_error_abort() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p1 = dir.path().join("t1.md");
        let p2 = dir.path().join("t2.md");
        let p_untitled = dir.path().join("untitled-saved.md");
        std::fs::write(&p1, "one\n").expect("seed 1");
        std::fs::write(&p2, "two\n").expect("seed 2");

        // 1. Multi-tab file-backed + untitled close flow
        let mut s = State::default();
        load_file(&mut s, &p1);
        load_file(&mut s, &p2);
        open_blank_document(&mut s);
        for (idx, tab) in s.tabs.iter_mut().enumerate() {
            if let Some(doc) = tab.as_document_mut() {
                doc.switch_to_source();
                doc.edit.text = format!("edited-{idx}\n");
                doc.edit_rev += 1;
                doc.cached_dirty = true;
            }
        }
        let untitled_id = s.tabs[2].id;
        let sync_before = document_save_sync_all_count_on_current_thread();

        let mut tx = Tx::default();
        continue_pending_save_and_close(&mut s, UnsavedConfirmAction::CloseWindow, &mut tx);
        assert_eq!(
            document_save_sync_all_count_on_current_thread(),
            sync_before,
            "continue_pending_save_and_close must not run sync_all on UI thread"
        );
        let pending = s
            .pending_after_save
            .as_ref()
            .expect("pending_after_save active");
        assert_eq!(pending.waiting_saves.len(), 2);
        assert!(!pending.awaiting_save_as);

        // After file-backed saves finish, state machine prompts Save As for the untitled tab.
        s.doc_save_worker.flush();
        assert!(s.apply_completed_document_saves(&mut tx));
        assert_eq!(std::fs::read_to_string(&p1).expect("p1"), "edited-0\n");
        assert_eq!(std::fs::read_to_string(&p2).expect("p2"), "edited-1\n");
        let pending = s
            .pending_after_save
            .as_ref()
            .expect("awaiting save-as for untitled");
        assert!(pending.waiting_saves.is_empty());
        assert!(pending.awaiting_save_as);
        assert_eq!(s.active_tab().id, untitled_id);

        // Resolving Save As enqueues untitled save; completing it finishes CloseWindow.
        save_dialog_result_for_tab(&mut s, untitled_id, Ok(Some(p_untitled.clone())), &mut tx);
        s.doc_save_worker.flush();
        assert!(s.apply_completed_document_saves(&mut tx));
        assert_eq!(
            std::fs::read_to_string(&p_untitled).expect("untitled"),
            "edited-2\n"
        );
        assert!(s.pending_after_save.is_none());

        // 2. I/O error on one tab aborts pending close and sets error banner.
        let mut s_err = State::default();
        let bad_path = p1.join("cannot-write-inside-file.md");
        s_err.open_document_in_tab(OpenDocument::file("ok\n".to_owned(), p2.clone()));
        s_err.open_document_in_tab(OpenDocument::file("bad\n".to_owned(), bad_path));
        for tab in &mut s_err.tabs {
            if let Some(doc) = tab.as_document_mut() {
                doc.switch_to_source();
                doc.edit.text.push_str("dirty\n");
                doc.edit_rev += 1;
                doc.cached_dirty = true;
            }
        }
        let close_tab_id = s_err.tabs[0].id;
        let mut tx_err = Tx::default();
        continue_pending_save_and_close(
            &mut s_err,
            UnsavedConfirmAction::CloseOtherTabs(close_tab_id),
            &mut tx_err,
        );
        s_err.doc_save_worker.flush();
        assert!(s_err.apply_completed_document_saves(&mut tx_err));
        assert!(
            !s_err.errors.is_empty(),
            "I/O error must surface error banner"
        );
        assert!(
            s_err.pending_after_save.is_none(),
            "pending close must be cancelled on I/O error"
        );
        assert_eq!(s_err.tabs.len(), 2, "tabs must remain open when save fails");
    }

    #[test]
    fn document_save_worker_drop_and_flush_handle_drain_accepted_saves() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p_flush = dir.path().join("flush.md");
        let p_drop = dir.path().join("drop.md");
        std::fs::write(&p_flush, "old\n").expect("seed flush");
        std::fs::write(&p_drop, "old\n").expect("seed drop");

        // Flush handle waits for in-flight save.
        let mut s = State::default();
        load_file(&mut s, &p_flush);
        {
            let doc = s.active_document_mut().expect("doc");
            doc.switch_to_source();
            doc.edit.text = "flushed-content\n".to_owned();
            doc.edit_rev += 1;
            doc.cached_dirty = true;
        }
        let handle = s.doc_save_flush_handle();
        let tab_id = s.active_tab().id;
        assert!(write_document_to_path_for_tab(
            &mut s,
            tab_id,
            p_flush.clone()
        ));
        handle.flush();
        assert_eq!(
            std::fs::read_to_string(&p_flush).expect("read flush"),
            "flushed-content\n"
        );

        // Dropping State drains accepted saves without explicit flush.
        {
            let mut s_drop = State::default();
            load_file(&mut s_drop, &p_drop);
            {
                let doc = s_drop.active_document_mut().expect("doc");
                doc.switch_to_source();
                doc.edit.text = "drained-on-drop\n".to_owned();
                doc.edit_rev += 1;
                doc.cached_dirty = true;
            }
            let tid = s_drop.active_tab().id;
            assert!(write_document_to_path_for_tab(
                &mut s_drop,
                tid,
                p_drop.clone()
            ));
        }
        assert_eq!(
            std::fs::read_to_string(&p_drop).expect("read drop"),
            "drained-on-drop\n"
        );
    }

    #[test]
    fn bench_document_save_latency_median() {
        let dir = tempfile::tempdir().expect("tempdir");
        let two_mib_md = generate_markdown_of_size(2 * 1024 * 1024);
        let one_mib_md = generate_markdown_of_size(1024 * 1024);

        let single_path = dir.path().join("single-2mib.md");
        std::fs::write(&single_path, &two_mib_md).expect("seed 2mib");

        let sync_before = document_save_sync_all_count_on_current_thread();

        let mut single_ui_ms = Vec::with_capacity(10);
        let mut single_total_ms = Vec::with_capacity(10);
        for run in 0..10 {
            let mut s = State::default();
            load_file(&mut s, &single_path);
            let doc = s.active_document_mut().expect("active doc");
            if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(1) {
                edit.text.push_str(&format!(" edit-{run}"));
            }
            doc.mark_blocks_modified();
            let mut tx = Tx::default();
            let t0 = std::time::Instant::now();
            save_active_document(&mut s, &mut tx);
            single_ui_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            s.doc_save_worker.flush();
            assert!(s.apply_completed_document_saves(&mut tx));
            single_total_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            assert!(!s.active_document().expect("doc").is_dirty());
        }
        single_ui_ms.sort_by(|a, b| a.total_cmp(b));
        single_total_ms.sort_by(|a, b| a.total_cmp(b));
        let single_ui_median = single_ui_ms[single_ui_ms.len() / 2];
        let single_total_median = single_total_ms[single_total_ms.len() / 2];

        let mut multi_paths = Vec::with_capacity(5);
        for i in 0..5 {
            let p = dir.path().join(format!("multi-1mib-{i}.md"));
            std::fs::write(&p, &one_mib_md).expect("seed 1mib");
            multi_paths.push(p);
        }

        let mut multi_ui_ms = Vec::with_capacity(10);
        let mut multi_total_ms = Vec::with_capacity(10);
        for run in 0..10 {
            let mut s = State::default();
            for p in &multi_paths {
                load_file(&mut s, p);
            }
            for tab in &mut s.tabs {
                if let Some(doc) = tab.as_document_mut() {
                    if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(1) {
                        edit.text.push_str(&format!(" edit-{run}"));
                    }
                    doc.mark_blocks_modified();
                }
            }
            let mut tx = Tx::default();
            let t0 = std::time::Instant::now();
            continue_pending_save_and_close(&mut s, UnsavedConfirmAction::CloseWindow, &mut tx);
            multi_ui_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            s.doc_save_worker.flush();
            assert!(s.apply_completed_document_saves(&mut tx));
            multi_total_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            assert!(s.pending_after_save.is_none());
        }
        multi_ui_ms.sort_by(|a, b| a.total_cmp(b));
        multi_total_ms.sort_by(|a, b| a.total_cmp(b));
        let multi_ui_median = multi_ui_ms[multi_ui_ms.len() / 2];
        let multi_total_median = multi_total_ms[multi_total_ms.len() / 2];

        assert_eq!(
            document_save_sync_all_count_on_current_thread(),
            sync_before,
            "benchmark runs must not execute sync_all on UI thread"
        );
        eprintln!(
            "BENCH POST-FIX (median of 10): 2MiB save_active_document ui={single_ui_median:.3}ms total={single_total_median:.3}ms | 5x1MiB continue_pending_save_and_close ui={multi_ui_median:.3}ms total={multi_total_median:.3}ms"
        );
    }

    #[test]
    fn block_menu_copy_restores_focus_to_active_block_or_trigger() {
        let mut rt = runtime();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(
                    "# Title\n\nCopyable paragraph.\n".to_owned(),
                    PathBuf::from("focus-block-copy.md"),
                ),
            )];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);

        let para_id = open_document(&rt.state)
            .blocks
            .id_at(1)
            .expect("paragraph block");
        let drag1_key = block_drag_key(&rt.state, 1);

        // 1. Non-active block: activating block-menu-copy restores focus to block-drag handle.
        rt.update(|_, tx| tx.focus(drag1_key.clone(), true));
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).block_menu, Some(1));

        click(&mut rt, "block-menu-copy");
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).block_menu, None);
        assert_eq!(focused_key(&rt).as_deref(), Some(drag1_key.as_str()));

        // 2. Active rich block: activating block-menu-copy restores focus to rich-block-{id}.
        rt.update(|s, tx| {
            open_document_mut(s).focus_rich_block(para_id, Some(0));
            tx.focus(format!("rich-block-{para_id}"), false);
        });
        rt.frame(1.0 / 60.0);
        rt.update(|s, tx| {
            open_document_mut(s).open_block_menu(1);
            s.push_overlay_focus(crate::app::OverlayKind::BlockMenu, drag1_key.clone(), true);
            tx.focus("block-convert-para", true);
        });
        rt.frame(1.0 / 60.0);
        click(&mut rt, "block-menu-copy");
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).block_menu, None);
        assert_eq!(
            focused_key(&rt).as_deref(),
            Some(format!("rich-block-{para_id}").as_str())
        );
    }

    #[test]
    fn tab_context_menu_escape_restores_focus_and_deleted_trigger_falls_back() {
        let mut rt = runtime();
        let tab_key = active_tab_key(&rt.state);
        let tab_id = rt.state.active_tab().id;

        rt.update(|s, tx| {
            s.push_overlay_focus(
                crate::app::OverlayKind::TabContextMenu,
                format!("t-{tab_id}"),
                true,
            );
            s.tab_context_menu = Some(TabContextMenuState {
                tab_id,
                x: 40.0,
                y: 28.0,
            });
            tx.focus("tab-ctx-close", true);
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.tab_context_menu.is_some());

        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.tab_context_menu.is_none());
        assert_eq!(focused_key(&rt).as_deref(), Some(tab_key.as_str()));

        // Deleted/invalid trigger key falls back to active editor block or active tab.
        rt.update(|s, _| {
            s.push_overlay_focus(crate::app::OverlayKind::BlockMenu, "block-drag-999", true);
            open_document_mut(s).block_menu = Some(0);
        });
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).block_menu, None);
        assert_eq!(focused_key(&rt).as_deref(), Some(tab_key.as_str()));
    }

    #[test]
    fn outline_minimap_keyboard_navigation_and_escape_dismissal() {
        let mut rt = runtime();
        rt.update(|s, _| {
            s.appearance.language = Language::En;
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(
                    "# Alpha\n\nIntro.\n\n## Beta\n\nBody.\n\n## Gamma\n\nTail.\n".to_owned(),
                    PathBuf::from("minimap-keyboard.md"),
                ),
            )];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);

        let minimap = element_info(&rt, "outline-minimap");
        assert!(minimap.focusable, "outline-minimap must be focusable");
        assert_eq!(minimap.role, "button");
        assert_eq!(minimap.label.as_deref(), Some("Document outline"));

        let first_heading_key = open_document(&rt.state).cached_headings[0].key.clone();
        let second_heading_key = open_document(&rt.state).cached_headings[1].key.clone();
        let first_row_key = format!("minimap-row-{first_heading_key}");
        let second_row_key = format!("minimap-row-{second_heading_key}");

        // Focus outline-minimap and open with Enter.
        rt.update(|_, tx| tx.focus("outline-minimap", true));
        rt.frame(1.0 / 60.0);
        assert_eq!(focused_key(&rt).as_deref(), Some("outline-minimap"));

        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.outline_minimap_open);
        let card = element_info(&rt, "outline-minimap-card");
        assert!((card.rect[2] - OUTLINE_MINIMAP_CARD_WIDTH).abs() < 1.0);
        assert_eq!(focused_key(&rt).as_deref(), Some(first_row_key.as_str()));

        // Tab moves to the next heading row and keeps the card open.
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.outline_minimap_open);
        assert_eq!(focused_key(&rt).as_deref(), Some(second_row_key.as_str()));

        // Escape dismisses the card and restores focus to outline-minimap.
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        assert!(!rt.state.outline_minimap_open);
        assert_eq!(focused_key(&rt).as_deref(), Some("outline-minimap"));

        // Space also opens the minimap card.
        rt.key(KeyEvent {
            key: Key::Text(" ".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.outline_minimap_open);
        assert_eq!(focused_key(&rt).as_deref(), Some(first_row_key.as_str()));
    }

    #[test]
    fn outline_minimap_hover_scr39_dismissal_without_moving_focus_or_reopening() {
        let mut rt = runtime();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(
                    "# Alpha\n\nParagraph.\n\n## Beta\n\nMore text.\n".to_owned(),
                    PathBuf::from("minimap-hover-scr39.md"),
                ),
            )];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);

        let para_id = open_document(&rt.state).blocks.id_at(1).expect("para");
        let para_key = format!("rich-block-{para_id}");
        rt.update(|s, tx| {
            open_document_mut(s).focus_rich_block(para_id, Some(0));
            tx.focus(para_key.clone(), false);
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(focused_key(&rt).as_deref(), Some(para_key.as_str()));

        // Hover over outline-minimap and advance past the 40ms hover delay.
        let (mx, my) = rt.find("outline-minimap").expect("outline-minimap center");
        rt.pointer_move(mx, my);
        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.outline_minimap_open);
        assert!(rt.state.outline_minimap_hovered);
        assert_eq!(
            focused_key(&rt).as_deref(),
            Some(para_key.as_str()),
            "pointer hover must not steal keyboard focus"
        );

        // Press Escape without moving pointer: card closes, focus stays on paragraph.
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        assert!(!rt.state.outline_minimap_open);
        assert!(rt.state.outline_minimap_dismissed_while_hovered);
        assert_eq!(
            focused_key(&rt).as_deref(),
            Some(para_key.as_str()),
            "Escape on hover-triggered minimap must not move keyboard focus"
        );

        // Moving pointer slightly inside the minimap must not immediately re-open it.
        rt.pointer_move(mx + 1.0, my + 1.0);
        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
        }
        assert!(!rt.state.outline_minimap_open);

        // Moving pointer away and back re-enables hover opening.
        rt.pointer_move(900.0, 400.0);
        for _ in 0..12 {
            rt.frame(1.0 / 60.0);
        }
        assert!(!rt.state.outline_minimap_hovered);
        assert!(!rt.state.outline_minimap_dismissed_while_hovered);

        let (mx2, my2) = rt.find("outline-minimap").expect("outline-minimap center");
        rt.pointer_move(mx2, my2);
        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.outline_minimap_open);
    }

    #[test]
    fn modal_exclusivity_clears_updater_modals_and_settings() {
        let mut rt = runtime();
        let make_dirty_doc = |name: &str| {
            let mut doc = OpenDocument::file(
                format!("# {name}\n\nOriginal.\n"),
                PathBuf::from(format!("{name}.md")),
            );
            let id = doc.blocks.id_at(1).unwrap();
            if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(id) {
                edit.text = "Dirty edit".to_owned();
            }
            doc.mark_blocks_modified();
            doc
        };
        let sample_release = || updater::ReleaseInfo {
            version: "9.9.9".to_owned(),
            tag: "v9.9.9".to_owned(),
            notes: "Release notes".to_owned(),
            html_url: "https://example.com/releases/v9.9.9".to_owned(),
            asset_name: "mdx.zip".to_owned(),
            download_url: "https://example.com/mdx.zip".to_owned(),
            checksum_url: None,
            asset_size: Some(1024),
        };
        let sample_changelog = || updater::PendingChangelog {
            from_version: Some("0.1.8".to_owned()),
            version: "0.1.9".to_owned(),
            tag: "v0.1.9".to_owned(),
            notes: "Changelog notes".to_owned(),
            html_url: "https://example.com/releases/v0.1.9".to_owned(),
        };

        // Test all four dirty-tab close handlers against both updater.dialog and updater.changelog.
        for use_changelog in [false, true] {
            for mode in 0..4 {
                rt.update(|s, _| {
                    s.tabs = vec![
                        Tab::document(1, make_dirty_doc("left")),
                        Tab::document(2, make_dirty_doc("middle")),
                        Tab::document(3, make_dirty_doc("right")),
                    ];
                    s.active = 1;
                    s.unsaved_confirm = None;
                    s.settings = None;
                    if use_changelog {
                        s.updater.dialog = None;
                        s.updater.changelog = Some(sample_changelog());
                    } else {
                        s.updater.phase = updater::UpdatePhase::Available(sample_release());
                        s.updater.dialog = Some(updater::UpdateDialogKind::ConfirmUpdate);
                        s.updater.changelog = None;
                    }
                    match mode {
                        0 => s.request_close_tab_by_id("2"),
                        1 => s.request_close_other_tabs("2"),
                        2 => s.request_close_tabs_to_left("2"),
                        _ => s.request_close_tabs_to_right("2"),
                    }
                });
                rt.frame(1.0 / 60.0);
                assert!(rt.state.unsaved_confirm.is_some());
                assert_eq!(rt.state.updater.dialog, None);
                assert_eq!(rt.state.updater.changelog, None);
                assert!(rt.find("unsaved-confirm-cancel").is_some());
                assert!(rt.find("changelog-dismiss").is_none());
            }
        }

        // Opening settings clears active updater dialog/changelog.
        rt.update(|s, _| {
            s.unsaved_confirm = None;
            s.updater.phase = updater::UpdatePhase::Available(sample_release());
            s.updater.dialog = Some(updater::UpdateDialogKind::ConfirmUpdate);
            s.updater.changelog = Some(sample_changelog());
            s.open_settings();
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.settings.is_some());
        assert_eq!(rt.state.updater.dialog, None);
        assert_eq!(rt.state.updater.changelog, None);

        // Opening updater dialog while settings is open clears settings.
        rt.update(|s, tx| {
            s.open_updater_indicator_dialog(tx);
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.settings.is_none());
        assert_eq!(
            rt.state.updater.dialog,
            Some(updater::UpdateDialogKind::ConfirmUpdate)
        );
    }

    fn synthetic_clipboard_png(target_bytes: usize) -> rune::clipboard::ClipboardImage {
        let mut png = Vec::with_capacity(target_bytes.max(32));
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR");
        png.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0]);
        png.extend_from_slice(&[0x1f, 0x15, 0xc4, 0x89]);
        if png.len() < target_bytes {
            png.resize(target_bytes, 0xAB);
        }
        rune::clipboard::ClipboardImage::from_png(png).expect("valid synthetic png")
    }

    #[test]
    fn clipboard_png_paste_in_preview_offloads_write_and_inserts_link_on_completion() {
        let dir = tempfile::tempdir().expect("tempdir");
        let doc_path = dir.path().join("note.md");
        let mut rt = runtime();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file("See\n".to_owned(), doc_path.clone()),
            )];
            s.active = 0;
            s.image_save_worker
                .set_artificial_delay(Some(std::time::Duration::from_millis(60)));
        });
        rt.frame(1.0 / 60.0);

        let block_id = open_document(&rt.state).blocks.id_at(0).unwrap();
        click(&mut rt, &format!("rich-block-{block_id}"));
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);

        let img = synthetic_clipboard_png(1024);
        let expected_bytes = img.png().to_vec();
        let start = std::time::Instant::now();
        rt.paste_content(rune::ClipboardContent::new("").with_image(img));
        rt.frame(1.0 / 60.0);
        let paste_dispatch = start.elapsed();

        assert!(
            paste_dispatch < std::time::Duration::from_millis(50),
            "UI paste handler blocked for {paste_dispatch:?} (expected return before 60ms disk delay)"
        );
        assert!(rt.state.image_save_worker.has_worker());
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "See\n",
            "link must not be inserted before PNG write completes on disk"
        );
        assert!(
            !dir.path().join("assets").exists(),
            "assets directory should not yet be written before worker completes"
        );

        rt.state.image_save_worker.flush();
        assert_eq!(rt.state.image_save_worker.jobs_completed(), 1);
        assert_ne!(
            rt.state.image_save_worker.last_worker_thread_id(),
            Some(std::thread::current().id()),
            "save_pasted_png must run on the background worker thread"
        );

        rt.update(|s, tx| {
            assert!(poll_app(s, tx.clock(), tx));
        });
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state.errors.is_empty(),
            "unexpected error: {:?}",
            rt.state.errors.items()
        );
        let md = open_document(&rt.state).markdown_text();
        assert!(
            md.starts_with("See![paste-")
                && md.contains("](assets/paste-")
                && md.trim_end().ends_with(".png)"),
            "expected relative markdown image link inserted at caret, got: {md}"
        );
        let rel_start = md.find("(assets/").unwrap() + 1;
        let rel_end = md[rel_start..].find(')').unwrap() + rel_start;
        let saved_file = dir.path().join(&md[rel_start..rel_end]);
        assert_eq!(
            std::fs::read(&saved_file).expect("read saved png"),
            expected_bytes
        );

        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("z".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
        );
        assert_eq!(open_document(&rt.state).markdown_text(), "See\n");
    }

    #[test]
    fn clipboard_png_paste_in_table_cell_offloads_write_and_updates_cell_with_undo() {
        let dir = tempfile::tempdir().expect("tempdir");
        let doc_path = dir.path().join("table.md");
        let initial_md = "| A | B |\n|---|---|\n| one | two |\n";
        let mut rt = runtime();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(initial_md.to_owned(), doc_path.clone()),
            )];
            s.active = 0;
            s.image_save_worker
                .set_artificial_delay(Some(std::time::Duration::from_millis(60)));
        });
        rt.frame(1.0 / 60.0);

        let table_id = open_document(&rt.state)
            .blocks
            .first_table_id()
            .expect("table block");
        click(&mut rt, &table::cell_key(table_id, 1, 1));
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);

        let img = synthetic_clipboard_png(2048);
        let expected_bytes = img.png().to_vec();
        let start = std::time::Instant::now();
        rt.paste_content(rune::ClipboardContent::new("").with_image(img));
        rt.frame(1.0 / 60.0);
        let paste_dispatch = start.elapsed();

        assert!(
            paste_dispatch < std::time::Duration::from_millis(50),
            "table paste handler blocked for {paste_dispatch:?}"
        );
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            initial_md,
            "table cell must remain unchanged before PNG write completes"
        );

        rt.state.image_save_worker.flush();
        assert_ne!(
            rt.state.image_save_worker.last_worker_thread_id(),
            Some(std::thread::current().id())
        );

        rt.update(|s, tx| {
            assert!(poll_app(s, tx.clock(), tx));
        });
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state.errors.is_empty(),
            "unexpected error: {:?}",
            rt.state.errors.items()
        );
        let md = open_document(&rt.state).markdown_text();
        assert!(
            md.contains("two![paste-") && md.contains("](assets/paste-"),
            "expected image link inside table cell, got: {md}"
        );
        let rel_start = md.find("(assets/").unwrap() + 1;
        let rel_end = md[rel_start..].find(')').unwrap() + rel_start;
        let saved_file = dir.path().join(&md[rel_start..rel_end]);
        assert_eq!(
            std::fs::read(&saved_file).expect("read saved table png"),
            expected_bytes
        );

        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("z".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
        );
        assert_eq!(open_document(&rt.state).markdown_text(), initial_md);
    }

    #[test]
    fn clipboard_png_paste_error_parity_untitled_and_unwritable_dir() {
        // 1. Untitled document: fails synchronously without spawning background worker.
        let mut rt = runtime();
        rt.update(|s, _| {
            let mut doc = OpenDocument::new("Draft".to_owned(), DocumentOrigin::Untitled);
            doc.switch_to_preview();
            s.tabs = vec![Tab::document(1, doc)];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);
        let block_id = open_document(&rt.state).blocks.id_at(0).unwrap();
        click(&mut rt, &format!("rich-block-{block_id}"));
        rt.frame(1.0 / 60.0);

        rt.paste_content(rune::ClipboardContent::new("").with_image(synthetic_clipboard_png(64)));
        rt.frame(1.0 / 60.0);
        assert!(
            !rt.state.image_save_worker.has_worker(),
            "untitled document paste must not spawn background image-save worker"
        );
        assert_eq!(
            rt.state.errors.items().first().map(|item| {
                crate::i18n::app_error_message(rt.state.appearance.language, &item.error)
            }),
            Some(
                crate::i18n::strings(rt.state.appearance.language)
                    .paste_image_save_first
                    .to_owned()
            )
        );
        assert_eq!(open_document(&rt.state).markdown_text(), "Draft");

        // 2. Unwritable assets path: worker returns I/O error asynchronously, text unchanged.
        let dir = tempfile::tempdir().expect("tempdir");
        // Occupy `assets` with a regular file so `create_dir_all(assets)` fails portably.
        std::fs::write(dir.path().join("assets"), b"not-a-dir").expect("seed blocker file");
        let doc_path = dir.path().join("readonly.md");
        let mut rt2 = runtime();
        rt2.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file("Unchanged".to_owned(), doc_path.clone()),
            )];
            s.active = 0;
        });
        rt2.frame(1.0 / 60.0);
        let block_id2 = open_document(&rt2.state).blocks.id_at(0).unwrap();
        click(&mut rt2, &format!("rich-block-{block_id2}"));
        rt2.frame(1.0 / 60.0);

        rt2.paste_content(rune::ClipboardContent::new("").with_image(synthetic_clipboard_png(64)));
        rt2.frame(1.0 / 60.0);
        rt2.state.image_save_worker.flush();
        rt2.update(|s, tx| {
            assert!(poll_app(s, tx.clock(), tx));
        });
        rt2.frame(1.0 / 60.0);

        assert!(
            !rt2.state.errors.is_empty(),
            "expected localized error when assets directory cannot be created"
        );
        assert_eq!(
            open_document(&rt2.state).markdown_text(),
            "Unchanged",
            "failed image save must not insert a broken markdown link"
        );
    }

    #[test]
    fn clipboard_png_paste_discards_cleanly_when_tab_block_or_table_cell_removed() {
        // 1. Tab closed while paste job is in flight.
        {
            let dir = tempfile::tempdir().expect("tempdir");
            let doc_path = dir.path().join("closing.md");
            let mut rt = runtime();
            rt.update(|s, _| {
                s.tabs = vec![
                    Tab::document(1, OpenDocument::file("First".to_owned(), doc_path.clone())),
                    Tab::empty(2),
                ];
                s.active = 0;
                s.image_save_worker
                    .set_artificial_delay(Some(std::time::Duration::from_millis(40)));
            });
            rt.frame(1.0 / 60.0);
            let block_id = open_document(&rt.state).blocks.id_at(0).unwrap();
            click(&mut rt, &format!("rich-block-{block_id}"));
            rt.frame(1.0 / 60.0);

            rt.paste_content(
                rune::ClipboardContent::new("").with_image(synthetic_clipboard_png(64)),
            );
            rt.frame(1.0 / 60.0);

            // Close tab 1 before the worker completes.
            rt.update(|s, _| {
                s.tabs.remove(0);
                s.active = 0;
            });
            rt.state.image_save_worker.flush();
            rt.update(|s, tx| {
                poll_app(s, tx.clock(), tx);
            });
            rt.frame(1.0 / 60.0);
            assert_eq!(
                rt.state
                    .errors
                    .items()
                    .last()
                    .map(|item| crate::i18n::app_error_message(
                        rt.state.appearance.language,
                        &item.error
                    )),
                Some(
                    crate::i18n::strings(rt.state.appearance.language)
                        .paste_image_target_gone
                        .to_owned()
                )
            );
            assert!(
                std::fs::read_dir(dir.path().join("assets"))
                    .expect("assets dir")
                    .next()
                    .is_none(),
                "orphaned PNG must be removed when tab closes before save completes"
            );
            assert_eq!(rt.state.tabs.len(), 1);
            assert_eq!(rt.state.tabs[0].id, 2);
        }

        // 2. Rich block deleted while paste job is in flight.
        {
            let dir = tempfile::tempdir().expect("tempdir");
            let doc_path = dir.path().join("deleted_block.md");
            let mut rt = runtime();
            rt.update(|s, _| {
                s.tabs = vec![Tab::document(
                    1,
                    OpenDocument::file("First\n\nSecond\n".to_owned(), doc_path.clone()),
                )];
                s.active = 0;
                s.image_save_worker
                    .set_artificial_delay(Some(std::time::Duration::from_millis(40)));
            });
            rt.frame(1.0 / 60.0);
            let block_id = open_document(&rt.state).blocks.id_at(1).unwrap();
            click(&mut rt, &format!("rich-block-{block_id}"));
            rt.frame(1.0 / 60.0);

            rt.paste_content(
                rune::ClipboardContent::new("").with_image(synthetic_clipboard_png(64)),
            );
            rt.frame(1.0 / 60.0);

            // Remove the target block before the worker completes.
            rt.update(|s, _| {
                let doc = s.active_document_mut().unwrap();
                doc.blocks.remove_block(1);
                doc.refresh_block_metadata();
                doc.mark_blocks_modified();
            });
            rt.state.image_save_worker.flush();
            rt.update(|s, tx| {
                poll_app(s, tx.clock(), tx);
            });
            rt.frame(1.0 / 60.0);
            assert_eq!(
                rt.state
                    .errors
                    .items()
                    .last()
                    .map(|item| crate::i18n::app_error_message(
                        rt.state.appearance.language,
                        &item.error
                    )),
                Some(
                    crate::i18n::strings(rt.state.appearance.language)
                        .paste_image_target_gone
                        .to_owned()
                )
            );
            assert!(
                std::fs::read_dir(dir.path().join("assets"))
                    .expect("assets dir")
                    .next()
                    .is_none(),
                "orphaned PNG must be removed when target block is deleted before save completes"
            );
            assert_eq!(open_document(&rt.state).markdown_text(), "First\n");
        }

        // 3. Table row removed while paste job is in flight.
        {
            let dir = tempfile::tempdir().expect("tempdir");
            let doc_path = dir.path().join("deleted_row.md");
            let mut rt = runtime();
            rt.update(|s, _| {
                s.tabs = vec![Tab::document(
                    1,
                    OpenDocument::file(
                        "| A | B |\n| --- | --- |\n| r1a | r1b |\n| r2a | r2b |\n".to_owned(),
                        doc_path.clone(),
                    ),
                )];
                s.active = 0;
                s.image_save_worker
                    .set_artificial_delay(Some(std::time::Duration::from_millis(40)));
            });
            rt.frame(1.0 / 60.0);
            let table_id = open_document(&rt.state)
                .blocks
                .first_table_id()
                .expect("table block");
            click(&mut rt, &table::cell_key(table_id, 2, 1));
            rt.frame(1.0 / 60.0);

            rt.paste_content(
                rune::ClipboardContent::new("").with_image(synthetic_clipboard_png(64)),
            );
            rt.frame(1.0 / 60.0);

            // Remove row 2 before the worker completes.
            rt.update(|s, _| {
                let doc = s.active_document_mut().unwrap();
                if let Some(table) = table::find_table_mut(&mut doc.blocks, table_id) {
                    table.rows.pop();
                }
                doc.mark_block_modified(table_id);
            });
            rt.state.image_save_worker.flush();
            rt.update(|s, tx| {
                poll_app(s, tx.clock(), tx);
            });
            rt.frame(1.0 / 60.0);
            assert_eq!(
                rt.state
                    .errors
                    .items()
                    .last()
                    .map(|item| crate::i18n::app_error_message(
                        rt.state.appearance.language,
                        &item.error
                    )),
                Some(
                    crate::i18n::strings(rt.state.appearance.language)
                        .paste_image_target_gone
                        .to_owned()
                )
            );
            assert!(
                std::fs::read_dir(dir.path().join("assets"))
                    .expect("assets dir")
                    .next()
                    .is_none(),
                "orphaned PNG must be removed when target table row is removed before save completes"
            );
            assert_eq!(
                open_document(&rt.state).markdown_text(),
                "| A | B |\n|---|---|\n| r1a | r1b |\n"
            );
        }
    }

    #[test]
    fn clipboard_png_paste_large_payloads_stay_non_blocking_on_ui_thread() {
        for (label, size) in [("2MB", 2 * 1024 * 1024), ("10MB", 10 * 1024 * 1024)] {
            let dir = tempfile::tempdir().expect("tempdir");
            let doc_path = dir.path().join("bench.md");
            let mut rt = runtime();
            rt.update(|s, _| {
                s.tabs = vec![Tab::document(
                    1,
                    OpenDocument::file("Hello ".to_owned(), doc_path.clone()),
                )];
                s.active = 0;
                s.image_save_worker
                    .set_artificial_delay(Some(std::time::Duration::from_millis(60)));
            });
            rt.frame(1.0 / 60.0);
            let block_id = open_document(&rt.state).blocks.id_at(0).unwrap();
            click(&mut rt, &format!("rich-block-{block_id}"));
            rt.frame(1.0 / 60.0);

            let img = synthetic_clipboard_png(size);
            let clip = rune::ClipboardContent::new("").with_image(img);
            let start = std::time::Instant::now();
            rt.paste_content(clip);
            rt.frame(1.0 / 60.0);
            let elapsed = start.elapsed();
            eprintln!("BENCH_POSTFIX preview {label}: {elapsed:?}");

            assert!(
                elapsed < std::time::Duration::from_millis(50),
                "expected UI-thread paste of {label} PNG to return before 60ms disk write, took {elapsed:?}"
            );
            assert!(
                !open_document(&rt.state)
                    .markdown_text()
                    .contains("assets/paste-"),
                "link must not appear before background disk write finishes"
            );

            rt.state.image_save_worker.flush();
            rt.update(|s, tx| {
                assert!(poll_app(s, tx.clock(), tx));
            });
            rt.frame(1.0 / 60.0);
            let md = open_document(&rt.state).markdown_text();
            assert!(
                md.contains("assets/paste-"),
                "expected {label} image link after worker completion, got: {md}"
            );
            let rel_start = md.find("(assets/").unwrap() + 1;
            let rel_end = md[rel_start..].find(')').unwrap() + rel_start;
            let saved_len = std::fs::metadata(dir.path().join(&md[rel_start..rel_end]))
                .expect("saved png metadata")
                .len() as usize;
            assert_eq!(saved_len, size);
        }
    }

    #[test]
    fn active_code_block_row_memo_reuses_cached_tree_on_unrelated_ui_updates() {
        use crate::ui::preview::{preview_built_block_ids, reset_preview_row_build_counter};

        let md = "# Heading\n\nIntro paragraph.\n\n```rust\nfn main() {\n    println!(\"hello\");\n}\n```\n\nTrailing paragraph.\n";
        let mut rt = runtime();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(md.to_owned(), PathBuf::from("active-code-memo.md")),
            )];
            s.active = 0;
        });
        rt.frame(0.0);

        let code_id = (0..open_document(&rt.state).blocks.len())
            .find_map(|i| {
                let id = block_id_at(&rt.state, i);
                (open_document(&rt.state)
                    .blocks
                    .with_block(i, None, |b| matches!(b, EditorBlock::Code { .. }))
                    == Some(true))
                .then_some(id)
            })
            .expect("code block");

        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            doc.active_code_block = Some(code_id);
            doc.focused_block = Some(code_id);
            if let Some(edit) = find_code_block_mut(&mut doc.blocks, code_id) {
                edit.focused = true;
            }
            tx.focus(format!("code-editor-{code_id}/input"), false);
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find(&format!("code-editor-{code_id}")).is_some());

        // Trigger unrelated UI updates that rebuild view() without affecting the active code row.
        reset_preview_row_build_counter();
        for _ in 0..5 {
            rt.update(|s, _| {
                s.outline_minimap_hovered = !s.outline_minimap_hovered;
            });
            rt.frame(1.0 / 60.0);
        }
        let built_ids = preview_built_block_ids();
        assert!(
            !built_ids.contains(&code_id),
            "active code block row (id={code_id}) must reuse memo cache on unrelated UI updates, got built_ids={built_ids:?}"
        );
    }

    #[test]
    fn active_code_block_row_memo_invalidates_on_edit_cursor_selection_lang_copy_and_theme() {
        use crate::ui::preview::{preview_built_block_ids, reset_preview_row_build_counter};

        let md = "```rust\nfn main() {\n    let x = 1;\n}\n```\n";
        let mut rt = runtime();
        let cb = rune::clipboard::memory();
        rt.use_clipboard(&cb);
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(md.to_owned(), PathBuf::from("active-code-invalidation.md")),
            )];
            s.active = 0;
        });
        rt.frame(0.0);

        let code_id = block_id_at(&rt.state, 0);
        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            doc.active_code_block = Some(code_id);
            doc.focused_block = Some(code_id);
            if let Some(edit) = find_code_block_mut(&mut doc.blocks, code_id) {
                edit.focused = true;
                edit.set_caret(0);
            }
            tx.focus(format!("code-editor-{code_id}/input"), false);
        });
        rt.frame(1.0 / 60.0);

        // 1. Text edit invalidates memo and updates editor text.
        reset_preview_row_build_counter();
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            if let Some(edit) = find_code_block_mut(&mut doc.blocks, code_id) {
                edit.text.push_str("\n// edited");
                edit.set_caret(edit.text.len());
            }
            doc.bump_block_rev(code_id);
        });
        rt.frame(1.0 / 60.0);
        assert!(
            preview_built_block_ids().contains(&code_id),
            "text edit must invalidate active code block row memo"
        );

        // 2. Cursor move invalidates memo.
        reset_preview_row_build_counter();
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            if let Some(edit) = find_code_block_mut(&mut doc.blocks, code_id) {
                edit.set_caret(3);
            }
        });
        rt.frame(1.0 / 60.0);
        assert!(
            preview_built_block_ids().contains(&code_id),
            "cursor move must invalidate active code block row memo"
        );

        // 3. Selection change invalidates memo.
        reset_preview_row_build_counter();
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            if let Some(edit) = find_code_block_mut(&mut doc.blocks, code_id) {
                edit.anchor = 0;
                edit.focus = 7;
            }
        });
        rt.frame(1.0 / 60.0);
        assert!(
            preview_built_block_ids().contains(&code_id),
            "selection change must invalidate active code block row memo"
        );

        // 4. Language switch invalidates memo.
        reset_preview_row_build_counter();
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            assert!(doc.set_code_block_language(code_id, "python"));
        });
        rt.frame(1.0 / 60.0);
        assert!(
            preview_built_block_ids().contains(&code_id),
            "language switch must invalidate active code block row memo"
        );

        // 5. Copy state change invalidates memo and copies latest text lazily.
        reset_preview_row_build_counter();
        click(&mut rt, "copy-code-0");
        assert!(
            preview_built_block_ids().contains(&code_id),
            "copy state change must invalidate active code block row memo"
        );
        assert_eq!(open_document(&rt.state).copied_block, Some(code_id));
        let copied = cb.text().expect("copied code text");
        assert!(
            copied.ends_with("// edited"),
            "copy button must read latest code block text lazily, got: {copied:?}"
        );

        // 6. Theme switch invalidates memo.
        reset_preview_row_build_counter();
        rt.update(|s, _| {
            s.appearance.theme = Theme::Dark;
        });
        rt.frame(1.0 / 60.0);
        assert!(
            preview_built_block_ids().contains(&code_id),
            "theme switch must invalidate active code block row memo"
        );

        // 7. Queued copy press after block deletion exits cleanly without panicking.
        let (copy_x, copy_y) = rt.find("copy-code-0").expect("copy-code-0 button");
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.copied_block = None;
            doc.delete_editor_block(0);
        });
        rt.pointer_down(copy_x, copy_y);
        rt.pointer_up(copy_x, copy_y);
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).copied_block, None);
    }

    #[test]
    fn active_code_block_row_memo_benchmark_10k_lines_100_unrelated_updates() {
        use crate::ui::preview::{preview_built_block_ids, reset_preview_row_build_counter};
        use std::time::Instant;

        let mut rust_body = String::with_capacity(10_000 * 32);
        for i in 0..10_000usize {
            rust_body.push_str(&format!("let value_{i} = {i} * 2 + 1;\n"));
        }
        let rust_md = format!("```rust\n{rust_body}```\n");

        let mut mermaid_body = String::with_capacity(10_000 * 24);
        mermaid_body.push_str("graph TD\n    A[Start] --> B[End]\n");
        for i in 0..9_998usize {
            mermaid_body.push_str(&format!("%% comment line {i}\n"));
        }
        let mermaid_md = format!("```mermaid\n{mermaid_body}```\n");

        let mut total_code_rebuilds = 0usize;
        for (label, md) in [("rust_10k", rust_md), ("mermaid_10k", mermaid_md)] {
            let mut rt = runtime();
            rt.update(|s, _| {
                s.tabs = vec![Tab::document(
                    1,
                    OpenDocument::file(md.clone(), PathBuf::from(format!("bench-{label}.md"))),
                )];
                s.active = 0;
            });
            rt.frame(0.0);

            let code_id = block_id_at(&rt.state, 0);
            rt.update(|s, tx| {
                let doc = open_document_mut(s);
                doc.active_code_block = Some(code_id);
                doc.focused_block = Some(code_id);
                if let Some(edit) = find_code_block_mut(&mut doc.blocks, code_id) {
                    edit.focused = true;
                }
                tx.focus(format!("code-editor-{code_id}/input"), false);
            });
            rt.frame(1.0 / 60.0);

            reset_preview_row_build_counter();
            let start = Instant::now();
            for _ in 0..100 {
                rt.update(|s, _| {
                    s.outline_minimap_hovered = !s.outline_minimap_hovered;
                });
                rt.frame(1.0 / 60.0);
            }
            let elapsed = start.elapsed();
            let code_rebuilds = preview_built_block_ids()
                .into_iter()
                .filter(|&id| id == code_id)
                .count();
            eprintln!(
                "BENCH {label} (100 unrelated updates): total={elapsed:?}, per_frame={:?}, code_rebuilds={code_rebuilds}",
                elapsed / 100
            );
            total_code_rebuilds += code_rebuilds;
        }
        assert_eq!(
            total_code_rebuilds, 0,
            "active code block row must not rebuild on unrelated UI updates"
        );
    }

    #[test]
    fn table_shift_tab_at_origin_exits_to_previous_block_and_tab_at_end_appends_row() {
        let mut rt = runtime();
        let (prev_id, table_id) = {
            let doc = open_document(&rt.state);
            let tid = doc.blocks.first_table_id().expect("sample has table");
            let t_idx = doc.blocks.position_by_id(tid).unwrap();
            let prev = doc.blocks.id_at(t_idx - 1).unwrap();
            (prev, tid)
        };

        // Tab at final cell appends a new blank row and focuses its first cell.
        click(&mut rt, &table::cell_key(table_id, 5, 3));
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            focused_key(&rt).as_deref(),
            Some(table::cell_key(table_id, 6, 0).as_str())
        );

        // Shift+Tab at cell (0, 0) exits the table and focuses the previous document block.
        click(&mut rt, &table::cell_key(table_id, 0, 0));
        assert!(rt.find("table-toolbar").is_some());
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("table-toolbar").is_none());
        assert_eq!(open_document(&rt.state).focused_block, Some(prev_id));
        assert_eq!(
            focused_key(&rt).as_deref(),
            Some(format!("rich-block-{prev_id}").as_str())
        );

        // When the table is the very first block, Shift+Tab at (0, 0) falls back to the table wrapper.
        let mut rt_solo = runtime();
        rt_solo.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(
                    "| A | B |\n|:--|:--|\n| 1 | 2 |\n".to_owned(),
                    PathBuf::from("solo.md"),
                ),
            )];
            s.active = 0;
        });
        rt_solo.frame(1.0 / 60.0);
        let solo_id = open_document(&rt_solo.state)
            .blocks
            .first_table_id()
            .unwrap();
        click(&mut rt_solo, &table::cell_key(solo_id, 0, 0));
        rt_solo.key(KeyEvent {
            key: Key::Tab,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        });
        rt_solo.frame(1.0 / 60.0);
        assert!(rt_solo.find("table-toolbar").is_none());
        assert_eq!(
            focused_key(&rt_solo).as_deref(),
            Some(format!("rich-table-{solo_id}").as_str())
        );
    }

    #[test]
    fn table_escape_moves_focus_to_next_block_or_table_wrapper() {
        let mut rt = runtime();
        let (table_id, next_id) = {
            let doc = open_document(&rt.state);
            let tid = doc.blocks.first_table_id().expect("sample has table");
            let t_idx = doc.blocks.position_by_id(tid).unwrap();
            let next = doc.blocks.id_at(t_idx + 1).unwrap();
            (tid, next)
        };

        click(&mut rt, &table::cell_key(table_id, 1, 1));
        assert!(rt.find("table-toolbar").is_some());
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("table-toolbar").is_none());
        assert_eq!(open_document(&rt.state).focused_block, Some(next_id));
        assert_eq!(
            focused_key(&rt).as_deref(),
            Some(format!("rich-block-{next_id}").as_str())
        );

        // When no next block exists, Escape focuses the table wrapper instead of dropping focus.
        let mut rt_last = runtime();
        rt_last.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(
                    "Intro\n\n| A | B |\n|:--|:--|\n| 1 | 2 |\n".to_owned(),
                    PathBuf::from("last.md"),
                ),
            )];
            s.active = 0;
        });
        rt_last.frame(1.0 / 60.0);
        let last_table_id = open_document(&rt_last.state)
            .blocks
            .first_table_id()
            .unwrap();
        click(&mut rt_last, &table::cell_key(last_table_id, 1, 0));
        rt_last.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt_last.frame(1.0 / 60.0);
        assert!(rt_last.find("table-toolbar").is_none());
        assert_eq!(open_document(&rt_last.state).focused_block, None);
        assert_eq!(
            focused_key(&rt_last).as_deref(),
            Some(format!("rich-table-{last_table_id}").as_str())
        );

        // Pressing Enter on the focused table wrapper re-enters cell (0, 0).
        rt_last.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt_last.frame(1.0 / 60.0);
        assert_eq!(
            focused_key(&rt_last).as_deref(),
            Some(table::cell_key(last_table_id, 0, 0).as_str())
        );
        assert!(rt_last.find("table-toolbar").is_some());
    }

    #[test]
    fn table_toolbar_keyboard_access_exit_hint_and_semantic_roles() {
        let mut rt = runtime();
        let table_id = open_document(&rt.state)
            .blocks
            .first_table_id()
            .expect("sample has table");

        // Unfocused table exposes table, row, columnheader, and cell roles with header-aware labels.
        let els = rt.elements();
        let table_el = els
            .iter()
            .find(|e| e.key.as_deref() == Some(&format!("rich-table-{table_id}")))
            .expect("table container");
        assert_eq!(table_el.role, "table");
        assert!(
            table_el
                .description
                .as_deref()
                .is_some_and(|d| d.contains("Esc") && d.contains("Alt+F10"))
        );
        assert!(els.iter().any(|e| e.role == "row"));

        let hdr_key = table::cell_key(table_id, 0, 0);
        let hdr_el = els
            .iter()
            .find(|e| e.key.as_deref() == Some(hdr_key.as_str()))
            .expect("header cell");
        assert_eq!(hdr_el.role, "columnheader");
        assert_eq!(hdr_el.label.as_deref(), Some("列标题，第1列：环境变量"));

        let data_key = table::cell_key(table_id, 1, 0);
        let data_el = els
            .iter()
            .find(|e| e.key.as_deref() == Some(data_key.as_str()))
            .expect("data cell");
        assert_eq!(data_el.role, "cell");
        assert_eq!(data_el.label.as_deref(), Some("第2行，环境变量（第1列）"));

        // Focus a data cell: toolbar appears with role("toolbar") and localized visible exit hint.
        click(&mut rt, &data_key);
        let els_focused = rt.elements();
        let toolbar_el = els_focused
            .iter()
            .find(|e| e.key.as_deref() == Some("table-toolbar"))
            .expect("table toolbar");
        assert_eq!(toolbar_el.role, "toolbar");
        let hint_el = els_focused
            .iter()
            .find(|e| e.key.as_deref() == Some("table-exit-hint"))
            .expect("visible exit hint");
        assert_eq!(hint_el.text.as_deref(), Some("Esc 退出"));

        // Active cell wrapper carries semantic cell role while input is focused.
        let active_wrap = els_focused
            .iter()
            .find(|e| e.key.as_deref() == Some(&format!("table-{table_id}-wrap-1-0")))
            .expect("active cell wrapper");
        assert_eq!(active_wrap.role, "cell");

        // Switch language to English and verify localized exit hint, labels, and table description.
        rt.update(|s, _| s.appearance.language = Language::En);
        rt.frame(1.0 / 60.0);
        let els_en = rt.elements();
        let table_en = els_en
            .iter()
            .find(|e| e.key.as_deref() == Some(&format!("rich-table-{table_id}")))
            .expect("en table container");
        assert!(
            table_en
                .description
                .as_deref()
                .is_some_and(|d| d.contains("Escape") && d.contains("Alt+F10"))
        );
        let hint_en = els_en
            .iter()
            .find(|e| e.key.as_deref() == Some("table-exit-hint"))
            .expect("en exit hint");
        assert_eq!(hint_en.text.as_deref(), Some("Esc to exit"));
        let active_en = els_en
            .iter()
            .find(|e| e.key.as_deref() == Some(data_key.as_str()))
            .expect("en active cell");
        assert_eq!(
            active_en.label.as_deref(),
            Some("Row 2, 环境变量, column 1")
        );

        // Alt+F10 moves focus to the table toolbar and keeps the toolbar open across button navigation.
        rt.key(KeyEvent {
            key: Key::Function(10),
            mods: Mods {
                alt: true,
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(focused_key(&rt).as_deref(), Some("table-add-row"));
        assert!(rt.find("table-toolbar").is_some());

        rt.key(KeyEvent {
            key: Key::Right,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(focused_key(&rt).as_deref(), Some("table-add-col"));
        assert!(rt.find("table-toolbar").is_some());

        // Escape from a toolbar button returns focus to the active table cell.
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(focused_key(&rt).as_deref(), Some(data_key.as_str()));
        assert!(rt.find("table-toolbar").is_some());

        // Moving focus outside both the table and toolbar dismisses the toolbar.
        rt.update(|_, tx| tx.focus("settings-button", true));
        rt.frame(1.0 / 60.0);
        assert!(rt.find("table-toolbar").is_none());
        assert_eq!(open_document(&rt.state).focused_block, None);
        assert_eq!(open_document(&rt.state).focused_table_toolbar, None);
    }

    #[test]
    fn table_arrow_navigation_moves_between_cells_at_caret_edges() {
        let md = "Intro.\n\n| Name | Role |\n|:--|:--|\n| Alice | Admin |\n\nOutro.\n";
        let path = temp_markdown("table-arrow-nav", md);
        let mut rt = runtime();
        rt.update(|s, _| {
            s.appearance.language = Language::En;
            load_file(s, &path);
        });
        std::fs::remove_file(&path).unwrap();
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let tid = open_document(&rt.state).blocks.id_at(1).unwrap();
        rt.update(|s, tx| {
            let doc = s.active_document_mut().unwrap();
            doc.focused_block = Some(tid);
            if let Some(table) = table::find_table_mut(&mut doc.blocks, tid) {
                let key = table.focus_cell_at(tid, 0, 0, usize::MAX);
                doc.bump_block_rev(tid);
                tx.focus(key, false);
            }
        });
        rt.frame(1.0 / 60.0);

        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Right,
                mods: Mods::NONE,
            },
        );
        rt.frame(1.0 / 60.0);
        assert!(element_info(&rt, &table::cell_key(tid, 0, 1)).focused);

        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Left,
                mods: Mods::NONE,
            },
        );
        rt.frame(1.0 / 60.0);
        assert!(element_info(&rt, &table::cell_key(tid, 0, 0)).focused);

        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Down,
                mods: Mods::NONE,
            },
        );
        rt.frame(1.0 / 60.0);
        assert!(element_info(&rt, &table::cell_key(tid, 1, 0)).focused);

        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Home,
                mods: Mods::NONE,
            },
        );
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Up,
                mods: Mods::NONE,
            },
        );
        rt.frame(1.0 / 60.0);
        assert!(element_info(&rt, &table::cell_key(tid, 0, 0)).focused);
    }

    #[test]
    fn outline_resize_handle_supports_keyboard_stepping_home_end_reset_and_persists() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.json");
        let mut rt = runtime();
        rt.update(|s, _| {
            s.load_config(cfg_path.clone(), None);
            s.appearance.language = Language::En;
        });
        click(&mut rt, "outline-toggle");
        for _ in 0..15 {
            rt.frame(1.0 / 60.0);
        }

        let handle = element_info(&rt, "outline-resize-handle");
        assert!(handle.focusable, "outline-resize-handle must be focusable");
        assert_eq!(handle.role, "separator");
        assert_eq!(handle.label.as_deref(), Some("Resize outline"));

        rt.update(|_, tx| tx.focus("outline-resize-handle", true));
        rt.frame(1.0 / 60.0);
        assert_eq!(focused_key(&rt).as_deref(), Some("outline-resize-handle"));

        // Right arrow steps +16px.
        rt.key(KeyEvent {
            key: Key::Right,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.outline_width, OUTLINE_PANEL_WIDTH + 16.0);

        // Shift+Right steps +48px.
        rt.key(KeyEvent {
            key: Key::Right,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.outline_width, OUTLINE_PANEL_WIDTH + 64.0);

        // Left arrow steps -16px.
        rt.key(KeyEvent {
            key: Key::Left,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.outline_width, OUTLINE_PANEL_WIDTH + 48.0);

        // Shift+Left steps -48px back to default.
        rt.key(KeyEvent {
            key: Key::Left,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.outline_width, OUTLINE_PANEL_WIDTH);

        // Home jumps to OUTLINE_MIN_WIDTH.
        rt.key(KeyEvent {
            key: Key::Home,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.outline_width, OUTLINE_MIN_WIDTH);

        // End jumps to clamped maximum width.
        let body_w = rt
            .presented("document-body")
            .map(|(r, _)| r[2])
            .unwrap_or(DEFAULT_WINDOW_WIDTH);
        let expected_max = outline_max_width(body_w);
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.outline_width, expected_max);

        // Enter resets to OUTLINE_PANEL_WIDTH.
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.outline_width, OUTLINE_PANEL_WIDTH);

        // Space also resets to OUTLINE_PANEL_WIDTH.
        rt.key(KeyEvent {
            key: Key::Right,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.outline_width, OUTLINE_PANEL_WIDTH + 16.0);

        rt.state.flush_config_sync();
        let saved = settings::load_config_from(&cfg_path)
            .into_loaded()
            .expect("saved outline width");
        assert_eq!(saved.outline_width, OUTLINE_PANEL_WIDTH + 16.0);

        rt.key(KeyEvent {
            key: Key::Text(" ".to_owned()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.outline_width, OUTLINE_PANEL_WIDTH);
    }

    #[test]
    fn outline_header_width_buttons_clamp_and_disable_at_bounds() {
        let mut rt = runtime();
        rt.update(|s, _| {
            s.appearance.language = Language::En;
        });
        click(&mut rt, "outline-toggle");
        for _ in 0..15 {
            rt.frame(1.0 / 60.0);
        }

        let narrower = element_info(&rt, "outline-narrower");
        let wider = element_info(&rt, "outline-wider");
        let reset = element_info(&rt, "outline-reset-width");
        assert_eq!(narrower.label.as_deref(), Some("Narrower outline"));
        assert_eq!(wider.label.as_deref(), Some("Wider outline"));
        assert_eq!(reset.label.as_deref(), Some("Reset outline width"));
        assert!(narrower.rect[2] >= MIN_TARGET_SIZE && narrower.rect[3] >= MIN_TARGET_SIZE);
        assert!(wider.rect[2] >= MIN_TARGET_SIZE && wider.rect[3] >= MIN_TARGET_SIZE);
        assert!(reset.rect[2] >= MIN_TARGET_SIZE && reset.rect[3] >= MIN_TARGET_SIZE);
        assert!(!narrower.disabled);
        assert!(!wider.disabled);

        // Click Wider and Narrower.
        click(&mut rt, "outline-wider");
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.outline_width, OUTLINE_PANEL_WIDTH + 16.0);

        click(&mut rt, "outline-narrower");
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.outline_width, OUTLINE_PANEL_WIDTH);

        // Clamp to minimum -> Narrower becomes disabled.
        rt.update(|s, _| s.outline_width = OUTLINE_MIN_WIDTH + 8.0);
        rt.frame(1.0 / 60.0);
        click(&mut rt, "outline-narrower");
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.outline_width, OUTLINE_MIN_WIDTH);
        assert!(element_info(&rt, "outline-narrower").disabled);
        assert!(!element_info(&rt, "outline-wider").disabled);

        // Reset restores default width.
        click(&mut rt, "outline-reset-width");
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.outline_width, OUTLINE_PANEL_WIDTH);

        // Clamp to maximum -> Wider becomes disabled.
        let body_w = rt
            .presented("document-body")
            .map(|(r, _)| r[2])
            .unwrap_or(DEFAULT_WINDOW_WIDTH);
        let max_w = outline_max_width(body_w);
        rt.update(|s, _| s.outline_width = max_w - 8.0);
        rt.frame(1.0 / 60.0);
        click(&mut rt, "outline-wider");
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.outline_width, max_w);
        assert!(element_info(&rt, "outline-wider").disabled);
        assert!(!element_info(&rt, "outline-narrower").disabled);

        // Verify Chinese labels.
        rt.update(|s, _| s.appearance.language = Language::Zh);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            element_info(&rt, "outline-narrower").label.as_deref(),
            Some("收窄大纲")
        );
        assert_eq!(
            element_info(&rt, "outline-wider").label.as_deref(),
            Some("加宽大纲")
        );
        assert_eq!(
            element_info(&rt, "outline-reset-width").label.as_deref(),
            Some("重置大纲宽度")
        );
    }

    #[test]
    fn tab_actions_button_and_menu_reorder_tabs_and_respect_boundaries() {
        let mut rt = runtime();
        rt.update(|s, _| {
            s.appearance.language = Language::En;
        });
        rt.frame(1.0 / 60.0);

        let btn = element_info(&rt, "tab-actions-button");
        assert_eq!(btn.label.as_deref(), Some("Tab Actions"));
        assert!(btn.rect[2] >= MIN_TARGET_SIZE && btn.rect[3] >= MIN_TARGET_SIZE);

        // Single tab: Move Left, Move Right, and Move to New Window are disabled.
        click(&mut rt, "tab-actions-button");
        rt.frame(1.0 / 60.0);
        assert!(rt.state.tab_context_menu.is_some());
        assert!(element_info(&rt, "tab-ctx-move-left").disabled);
        assert!(element_info(&rt, "tab-ctx-move-right").disabled);
        assert!(element_info(&rt, "tab-ctx-move-new-window").disabled);

        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.tab_context_menu.is_none());

        // Create 3 tabs [1, 2, 3] and activate middle tab (2).
        rt.update(|s, _| {
            s.tabs = vec![
                Tab::document(
                    1,
                    OpenDocument::new("# One\n".to_owned(), DocumentOrigin::Untitled),
                ),
                Tab::document(
                    2,
                    OpenDocument::new("# Two\n".to_owned(), DocumentOrigin::Untitled),
                ),
                Tab::document(
                    3,
                    OpenDocument::new("# Three\n".to_owned(), DocumentOrigin::Untitled),
                ),
            ];
            s.next_tab_id = 4;
            s.active = 1;
        });
        rt.frame(1.0 / 60.0);

        // Middle tab: all move actions enabled.
        click(&mut rt, "tab-actions-button");
        rt.frame(1.0 / 60.0);
        assert!(!element_info(&rt, "tab-ctx-move-left").disabled);
        assert!(!element_info(&rt, "tab-ctx-move-right").disabled);
        assert!(!element_info(&rt, "tab-ctx-move-new-window").disabled);

        // Move Tab Left -> [2, 1, 3], active is 0 (tab 2).
        click(&mut rt, "tab-ctx-move-left");
        rt.frame(1.0 / 60.0);
        let ids: Vec<u64> = rt.state.tabs.iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![2, 1, 3]);
        assert_eq!(rt.state.active, 0);
        assert!(rt.state.tab_context_menu.is_none());

        // Leftmost tab: Move Left disabled, Move Right enabled.
        click(&mut rt, "tab-actions-button");
        rt.frame(1.0 / 60.0);
        assert!(element_info(&rt, "tab-ctx-move-left").disabled);
        assert!(!element_info(&rt, "tab-ctx-move-right").disabled);

        // Move Tab Right -> [1, 2, 3], active is 1 (tab 2).
        click(&mut rt, "tab-ctx-move-right");
        rt.frame(1.0 / 60.0);
        let ids: Vec<u64> = rt.state.tabs.iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![1, 2, 3]);
        assert_eq!(rt.state.active, 1);

        // Rightmost tab: Move Right disabled, Move Left enabled.
        rt.update(|s, _| s.active = 2);
        rt.frame(1.0 / 60.0);
        click(&mut rt, "tab-actions-button");
        rt.frame(1.0 / 60.0);
        assert!(!element_info(&rt, "tab-ctx-move-left").disabled);
        assert!(element_info(&rt, "tab-ctx-move-right").disabled);
    }

    #[test]
    fn tab_context_menu_detaches_tab_to_new_window() {
        let mut rt = multi_window_runtime();
        let path_a = temp_markdown("mw-menu-detach-a", "# Alpha\n");
        let path_b = temp_markdown("mw-menu-detach-b", "# Beta\n");

        rt.update(|s, _| {
            s.appearance.language = Language::En;
            load_file(s, &path_a);
            load_file(s, &path_b);
            let doc_b = open_document_mut(s);
            doc_b.switch_to_source();
            doc_b.edit.insert("\nEdited via menu detach");
            doc_b.update_dirty_flag();
        });
        rt.frame(0.0);
        assert_eq!(rt.state.tabs.len(), 2);

        click(&mut rt, "tab-actions-button");
        rt.frame(0.0);
        assert!(rt.state.tab_context_menu.is_some());
        assert!(!element_info(&rt, "tab-ctx-move-new-window").disabled);

        click(&mut rt, "tab-ctx-move-new-window");
        rt.frame(0.0);

        assert_eq!(rt.shared_window_keys(), vec!["win-2"]);
        assert_eq!(rt.state.tabs.len(), 1);
        assert_eq!(
            rt.state.tabs[0].as_document().and_then(OpenDocument::path),
            Some(path_a.as_path())
        );

        let (sec_tabs, sec_dirty, sec_text) = rt
            .with_window("win-2", |w| {
                w.frame(0.0);
                let mut res = None;
                w.update(|s, _| {
                    let doc = open_document(s);
                    res = Some((s.tabs.len(), doc.is_dirty(), doc.markdown_text()));
                });
                res.unwrap()
            })
            .expect("win-2 open");
        assert_eq!(sec_tabs, 1);
        assert!(sec_dirty);
        assert!(sec_text.contains("Edited via menu detach"));

        let _ = std::fs::remove_file(&path_a);
        let _ = std::fs::remove_file(&path_b);
    }

    #[test]
    fn shift_f10_opens_tab_context_menu_from_focused_tab_and_globally_with_keyboard_nav() {
        let mut rt = runtime();
        rt.update(|s, _| {
            s.appearance.language = Language::En;
            s.tabs = vec![
                Tab::document(
                    1,
                    OpenDocument::new("# First\n".to_owned(), DocumentOrigin::Untitled),
                ),
                Tab::document(
                    2,
                    OpenDocument::new("# Second\n".to_owned(), DocumentOrigin::Untitled),
                ),
            ];
            s.next_tab_id = 3;
            s.active = 1;
        });
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let tab1_rect = element_info(&rt, "t-1").rect;
        let tab2_rect = element_info(&rt, "t-2").rect;

        // Focus non-active tab 1 and press Shift+F10 -> handle_key yields to TabItem::decorate,
        // which opens menu for tab 1 anchored to t-1.
        rt.update(|_, tx| tx.focus("t-1", true));
        rt.frame(1.0 / 60.0);
        assert!(!dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Function(10),
                mods: Mods {
                    shift: true,
                    ..Mods::default()
                },
            },
        ));
        let menu = rt
            .state
            .tab_context_menu
            .as_ref()
            .expect("Shift+F10 on focused tab must open tab context menu");
        assert_eq!(menu.tab_id, 1);
        assert!((menu.x - tab1_rect[0]).abs() < 1.0);
        assert!((menu.y - (tab1_rect[1] + tab1_rect[3])).abs() < 1.0);

        // Dismiss with Escape restores focus to t-1.
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        assert!(rt.state.tab_context_menu.is_none());
        assert_eq!(focused_key(&rt).as_deref(), Some("t-1"));

        // Blur focus (not on a tab) and press Shift+F10 -> handle_key opens menu for active tab 2.
        rt.update(|_, tx| tx.blur());
        rt.frame(1.0 / 60.0);
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Function(10),
                mods: Mods {
                    shift: true,
                    ..Mods::default()
                },
            },
        ));
        let menu = rt
            .state
            .tab_context_menu
            .as_ref()
            .expect("global Shift+F10 must open tab context menu for active tab");
        assert_eq!(menu.tab_id, 2);
        assert!((menu.x - tab2_rect[0]).abs() < 1.0);
        assert!((menu.y - (tab2_rect[1] + tab2_rect[3])).abs() < 1.0);

        // Navigate with arrow keys and press Enter to execute Move Tab Left on tab 2.
        rt.key(KeyEvent {
            key: Key::Down,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: Key::Up,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        let ids: Vec<u64> = rt.state.tabs.iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![2, 1]);
        assert!(rt.state.tab_context_menu.is_none());
    }

    #[test]
    fn replace_text_edit_ranges_linear_matches_sequential_insert_marks() {
        use rune::{Mark, MarkRange, TextEdit};

        let apply_sequential_reference =
            |edit: &mut TextEdit, ranges: &[std::ops::Range<usize>], replacement: &str| -> bool {
                let mut changed = false;
                for range in ranges.iter().rev() {
                    if range.end <= edit.text.len()
                        && edit.text.is_char_boundary(range.start)
                        && edit.text.is_char_boundary(range.end)
                    {
                        edit.set_selection(range.start, range.end);
                        edit.insert(replacement);
                        changed = true;
                    }
                }
                changed
            };

        type MarkParityCase = (&'static str, Vec<std::ops::Range<usize>>, Vec<MarkRange>);
        let cases: Vec<MarkParityCase> = vec![
            // Marks before, ending at start, spanning, exact, inside, partial-left, partial-right,
            // starting at end, and after matches.
            (
                "aa [foo] bb foo cc [foo] dd foo ee",
                vec![4..7, 12..15, 20..23, 28..31],
                vec![
                    MarkRange::new(0..2, Mark::Bold),     // strictly before
                    MarkRange::new(2..4, Mark::Italic),   // ends at r0.start
                    MarkRange::new(3..6, Mark::Code),     // starts before r0, ends inside r0
                    MarkRange::new(4..7, Mark::Strike),   // exact match r0
                    MarkRange::new(10..17, Mark::Bold),   // spans r1
                    MarkRange::new(13..14, Mark::Code),   // strictly inside r1
                    MarkRange::new(21..25, Mark::Italic), // starts inside r2, ends after r2
                    MarkRange::new(23..26, Mark::Link("https://example.com".into())), // starts at r2.end
                    MarkRange::new(29..31, Mark::Strike), // starts inside r3, ends at r3.end
                    MarkRange::new(32..34, Mark::Bold),   // strictly after
                ],
            ),
            // Adjacent matches with marks spanning and crossing the boundary.
            (
                "foofoo!foofoo",
                vec![0..3, 3..6, 7..10, 10..13],
                vec![
                    MarkRange::new(0..3, Mark::Bold),
                    MarkRange::new(1..5, Mark::Italic),
                    MarkRange::new(3..6, Mark::Code),
                    MarkRange::new(0..13, Mark::Strike),
                    MarkRange::new(8..12, Mark::Link("https://rune.rs".into())),
                ],
            ),
            // Multi-byte UTF-8 text with emoji and CJK characters around matches.
            (
                "café 🌍 foo 你好 foo 世界 foo!",
                {
                    let text = "café 🌍 foo 你好 foo 世界 foo!";
                    text.match_indices("foo")
                        .map(|(i, m)| i..i + m.len())
                        .collect()
                },
                {
                    let text = "café 🌍 foo 你好 foo 世界 foo!";
                    let hits: Vec<usize> = text.match_indices("foo").map(|(i, _)| i).collect();
                    vec![
                        MarkRange::new(0..hits[0], Mark::Bold),
                        MarkRange::new(hits[0]..hits[0] + 3, Mark::Italic),
                        MarkRange::new(hits[1] - 3..hits[1] + 5, Mark::Code),
                        MarkRange::new(hits[2]..text.len(), Mark::Strike),
                    ]
                },
            ),
        ];

        let replacements = ["", "x", "bar", "🚀longer-replacement"];
        for (case_idx, (text, ranges, marks)) in cases.iter().enumerate() {
            for replacement in replacements {
                let mut expected = new_rich_edit(*text, marks.clone());
                let mut actual = new_rich_edit(*text, marks.clone());

                let exp_changed = apply_sequential_reference(&mut expected, ranges, replacement);
                let act_changed = replace_text_edit_ranges_linear(&mut actual, ranges, replacement);

                assert_eq!(
                    act_changed, exp_changed,
                    "changed mismatch on case {case_idx}, rep={replacement:?}"
                );
                assert_eq!(
                    actual.text, expected.text,
                    "text mismatch on case {case_idx}, rep={replacement:?}"
                );
                assert_eq!(
                    actual.marks(),
                    expected.marks(),
                    "marks mismatch on case {case_idx}, rep={replacement:?}"
                );
                assert_eq!(
                    (actual.anchor, actual.focus),
                    (expected.anchor, expected.focus),
                    "caret mismatch on case {case_idx}, rep={replacement:?}"
                );
            }
        }

        // Invalid / out-of-bounds / overlapping / mid-UTF-8 ranges are ignored cleanly.
        let mut utf8_edit = new_rich_edit("café foo", vec![MarkRange::new(0..5, Mark::Bold)]);
        assert!(!replace_text_edit_ranges_linear(
            &mut utf8_edit,
            &[0..4, 10..12], // 4 is mid-'é' (bytes 3..5), 10..12 is out of bounds
            "bar"
        ));
        assert_eq!(utf8_edit.text, "café foo");
        assert_eq!(utf8_edit.marks(), &[MarkRange::new(0..5, Mark::Bold)]);
    }

    #[test]
    fn preview_replace_all_matches_rich_code_html_table_utf8_and_undo_redo() {
        let md = concat!(
            "Prefix **foo** *café foo* `foo` [foo link](https://example.com) ~~foo~~ 🌍 foo.\n\n",
            "```rust\nlet foo = \"foo\";\n// café foo\n```\n\n",
            "<div>foo &amp; café foo</div>\n\n",
            "| foo header | col |\n",
            "|:--|:--|\n",
            "| **foo** and foo | 🌍 foo |\n",
        );

        let mut rt = runtime();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(md.to_owned(), PathBuf::from("preview-replace.md")),
            )];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Preview);

        // 1. Replace all with a longer multi-byte UTF-8 replacement.
        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            doc.open_find_replace(true, tx);
            doc.find_replace.query = rune::TextEdit::new("foo");
            doc.find_replace.replacement = rune::TextEdit::new("bar🚀");
            doc.refresh_find_matches();
            assert_eq!(doc.find_replace.matches.len(), 15);
            assert_eq!(doc.replace_all_matches(tx), 15);
        });

        let expected_after_replace = concat!(
            "Prefix **bar🚀** *café bar🚀* `bar🚀` [bar🚀 link](https://example.com) ~~bar🚀~~ 🌍 bar🚀.\n\n",
            "```rust\nlet bar🚀 = \"bar🚀\";\n// café bar🚀\n```\n\n",
            "<div>bar🚀 &amp; café bar🚀</div>\n\n",
            "| bar🚀 header | col |\n",
            "|:--|:--|\n",
            "| **bar🚀** and bar🚀 | 🌍 bar🚀 |\n",
        );
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            expected_after_replace
        );
        assert!(open_document(&rt.state).is_dirty());

        // 2. Undo restores original markdown and clears dirty flag.
        let cmd_mods = Mods {
            cmd: true,
            ..Mods::default()
        };
        let cmd_shift = Mods {
            cmd: true,
            shift: true,
            ..Mods::default()
        };
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('z'),
                mods: cmd_mods,
            },
        );
        assert_eq!(open_document(&rt.state).markdown_text(), md);
        assert!(!open_document(&rt.state).is_dirty());

        // 3. Redo re-applies the replace-all patch cleanly.
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Command('z'),
                mods: cmd_shift,
            },
        );
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            expected_after_replace
        );
        assert!(open_document(&rt.state).is_dirty());

        // 4. Empty replacement collapses marks on deleted ranges without panicking.
        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            doc.open_find_replace(true, tx);
            doc.find_replace.query = rune::TextEdit::new("bar🚀");
            doc.find_replace.replacement = rune::TextEdit::new("");
            doc.refresh_find_matches();
            assert_eq!(doc.find_replace.matches.len(), 15);
            assert_eq!(doc.replace_all_matches(tx), 15);
        });
        let after_empty = open_document(&rt.state).markdown_text();
        assert!(!after_empty.contains("bar🚀"));
        // Marks that only wrapped "bar🚀" were collapsed/dropped; marks with remaining text survive.
        assert!(after_empty.contains("*café *"));
        assert!(after_empty.contains("[ link](https://example.com)"));
    }

    #[test]
    fn preview_replace_all_large_200kb_block_5000_matches() {
        // 5,000 repetitions of a 40-byte chunk = 200 KB single preview paragraph with inline marks.
        let unit = "alpha **needle** beta gamma delta epsil ";
        assert_eq!(unit.len(), 40);
        let md = unit.repeat(5_000);
        assert_eq!(md.len(), 200_000);

        let mut rt = runtime();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(md.clone(), PathBuf::from("large-preview.md")),
            )];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);

        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            doc.open_find_replace(true, tx);
            doc.find_replace.query = rune::TextEdit::new("needle");
            doc.find_replace.replacement = rune::TextEdit::new("replacement");
            doc.refresh_find_matches();
            assert_eq!(doc.find_replace.matches.len(), 5_000);
            assert_eq!(doc.replace_all_matches(tx), 5_000);
        });

        let doc = open_document(&rt.state);
        let (text_len, mark_count, has_needle) = doc
            .blocks
            .with_block(0, None, |b| {
                let edit = b.rich_edit().expect("rich block");
                (
                    edit.text.len(),
                    edit.marks().len(),
                    edit.text.contains("needle"),
                )
            })
            .expect("block 0");
        assert!(!has_needle);
        assert_eq!(mark_count, 5_000);
        // CommonMark trims the single trailing space at paragraph end.
        assert_eq!(
            text_len,
            5_000 * ("alpha replacement beta gamma delta epsil ".len()) - 1
        );
    }

    #[test]
    #[ignore = "run in release mode with -- --ignored --nocapture to benchmark 200 KB / 5,000-match preview replace-all"]
    fn preview_replace_all_200kb_5000_matches_bench() {
        use rune::{Mark, MarkRange};

        let unit = "alpha needle beta gamma delta epsilon!  ";
        assert_eq!(unit.len(), 40);
        let mut text = String::with_capacity(40 * 5_000);
        let mut ranges = Vec::with_capacity(5_000);
        let mut marks = Vec::with_capacity(5_000);
        for i in 0..5_000 {
            let base = i * unit.len();
            text.push_str(unit);
            ranges.push(base + 6..base + 12);
            marks.push(MarkRange::new(base + 6..base + 12, Mark::Bold));
        }
        assert_eq!(text.len(), 200_000);

        let replacement = "replacement";

        // Baseline: previous reverse per-match `TextEdit::insert` loop.
        let mut before_edit = new_rich_edit(text.clone(), marks.clone());
        let before_start = std::time::Instant::now();
        for range in ranges.iter().rev() {
            if range.end <= before_edit.text.len()
                && before_edit.text.is_char_boundary(range.start)
                && before_edit.text.is_char_boundary(range.end)
            {
                before_edit.set_selection(range.start, range.end);
                before_edit.insert(replacement);
            }
        }
        let before_elapsed = before_start.elapsed();

        // After: single-pass linear buffer rebuild + binary-search mark remap.
        let mut after_edit = new_rich_edit(text, marks);
        let after_start = std::time::Instant::now();
        assert!(replace_text_edit_ranges_linear(
            &mut after_edit,
            &ranges,
            replacement
        ));
        let after_elapsed = after_start.elapsed();

        assert_eq!(after_edit.text, before_edit.text);
        assert_eq!(after_edit.marks(), before_edit.marks());
        assert_eq!(
            (after_edit.anchor, after_edit.focus),
            (before_edit.anchor, before_edit.focus)
        );

        let speedup = before_elapsed.as_secs_f64() / after_elapsed.as_secs_f64().max(1e-9);
        println!(
            "BENCH 200KB / 5,000 matches (5,000 marks): before={before_elapsed:?}, after={after_elapsed:?}, speedup={speedup:.1}x"
        );
        assert!(
            after_elapsed < before_elapsed,
            "expected linear rebuild ({after_elapsed:?}) to beat reverse insert loop ({before_elapsed:?})"
        );
    }

    #[test]
    fn preview_multi_block_drag_rebuilds_scale_with_selection_changes() {
        let md = "First paragraph for drag test.\n\nSecond paragraph with plenty of characters.\n\nThird paragraph at the bottom.\n";
        let path = temp_markdown("drag-rebuilds-multi-block", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let (id0, id1, id2) = {
            let doc = open_document(&rt.state);
            (
                doc.blocks.id_at(0).unwrap(),
                doc.blocks.id_at(1).unwrap(),
                doc.blocks.id_at(2).unwrap(),
            )
        };
        let r0 = element_rect(&mut rt, &format!("rich-block-{id0}"));
        let r1 = element_rect(&mut rt, &format!("rich-block-{id1}"));
        let r2 = element_rect(&mut rt, &format!("rich-block-{id2}"));

        // Start drag on paragraph 0 and let initial focus frame settle.
        rt.pointer_down(r0[0] + 20.0, r0[1] + r0[3] * 0.5);
        rt.frame(1.0 / 60.0);

        // Cross into paragraph 1 -> clears focus + updates selection.
        reset_view_rebuild_count();
        let p1_x = r1[0] + 40.0;
        let p1_y = r1[1] + r1[3] * 0.5;
        rt.pointer_move(p1_x, p1_y);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        let b1_rebuilds = view_rebuild_count();
        assert!(
            (1..=3).contains(&b1_rebuilds),
            "crossing into block 1 should trigger bounded view rebuilds (selection + blur), got {b1_rebuilds}"
        );
        let sel_after_b1 = open_document(&rt.state)
            .selection
            .expect("multi-block selection active");

        // 24 sub-character pointer moves at the same target point -> 0 full view() rebuilds.
        reset_view_rebuild_count();
        for i in 0..24 {
            let jitter = if i % 2 == 0 { 0.01 } else { -0.01 };
            rt.pointer_move(p1_x + jitter, p1_y + jitter);
            rt.frame(0.001);
        }
        assert_eq!(
            open_document(&rt.state).selection,
            Some(sel_after_b1),
            "sub-character jitter should keep the same target DocPoint"
        );
        assert_eq!(
            view_rebuild_count(),
            0,
            "unchanged multi-block pointer moves must schedule zero view rebuilds"
        );

        // Cross into paragraph 2 -> 1 selection change (already unfocused), 1 full view() rebuild.
        reset_view_rebuild_count();
        let p2_x = r2[0] + 40.0;
        let p2_y = r2[1] + r2[3] * 0.5;
        rt.pointer_move(p2_x, p2_y);
        rt.frame(0.001);
        assert_eq!(
            view_rebuild_count(),
            1,
            "crossing into block 2 should trigger exactly one view rebuild"
        );

        // 24 more unchanged moves -> 0 full view() rebuilds.
        reset_view_rebuild_count();
        for i in 0..24 {
            let jitter = if i % 2 == 0 { 0.01 } else { -0.01 };
            rt.pointer_move(p2_x + jitter, p2_y + jitter);
            rt.frame(0.001);
        }
        assert_eq!(
            view_rebuild_count(),
            0,
            "unchanged moves in block 2 must schedule zero view rebuilds"
        );

        // pointer_up release -> 0 full view() rebuilds.
        reset_view_rebuild_count();
        rt.pointer_up(p2_x, p2_y);
        rt.frame(0.001);
        assert_eq!(
            view_rebuild_count(),
            0,
            "release after multi-block drag must schedule zero view rebuilds"
        );
    }

    #[test]
    fn preview_multi_cell_table_drag_rebuilds_scale_with_cell_changes() {
        let md = "| H1 | H2 |\n|:--|:--|\n| a1 | b1 |\n| a2 | b2 |\n";
        let path = temp_markdown("drag-rebuilds-table-cells", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let tid = open_document(&rt.state).blocks.id_at(0).unwrap();
        let w00 = element_rect(&mut rt, &format!("table-{tid}-wrap-0-0"));
        let w11 = element_rect(&mut rt, &format!("table-{tid}-wrap-1-1"));
        let w21 = element_rect(&mut rt, &format!("table-{tid}-wrap-2-1"));

        rt.pointer_down(w00[0] + w00[2] * 0.5, w00[1] + w00[3] * 0.5);
        rt.frame(0.001);

        // Cross into cell (1, 1) -> clears focus + updates selection.
        reset_view_rebuild_count();
        let c11_x = w11[0] + w11[2] * 0.5;
        let c11_y = w11[1] + w11[3] * 0.5;
        rt.pointer_move(c11_x, c11_y);
        rt.frame(0.001);
        rt.frame(0.001);
        let c11_rebuilds = view_rebuild_count();
        assert!(
            (1..=3).contains(&c11_rebuilds),
            "crossing into cell (1, 1) should trigger bounded view rebuilds (selection + blur), got {c11_rebuilds}"
        );
        assert_eq!(
            open_document(&rt.state).selection,
            Some(selection::PreviewSelection::TableCells(
                selection::TableCellSelection {
                    block_id: tid,
                    anchor: (0, 0),
                    focus: (1, 1),
                }
            ))
        );

        // 24 pointer moves inside cell (1, 1) -> 0 rebuilds.
        reset_view_rebuild_count();
        for i in 0..24 {
            let dx = ((i % 5) as f32 - 2.0) * 1.5;
            let dy = ((i % 3) as f32 - 1.0) * 1.0;
            rt.pointer_move(c11_x + dx, c11_y + dy);
            rt.frame(0.001);
        }
        assert_eq!(
            view_rebuild_count(),
            0,
            "moving within the same selected table cell must schedule zero view rebuilds"
        );

        // Cross into cell (2, 1) -> 1 rebuild (already unfocused).
        reset_view_rebuild_count();
        let c21_x = w21[0] + w21[2] * 0.5;
        let c21_y = w21[1] + w21[3] * 0.5;
        rt.pointer_move(c21_x, c21_y);
        rt.frame(0.001);
        assert_eq!(
            view_rebuild_count(),
            1,
            "crossing into cell (2, 1) should trigger one view rebuild"
        );

        // 24 pointer moves inside cell (2, 1) -> 0 rebuilds.
        reset_view_rebuild_count();
        for i in 0..24 {
            let dx = ((i % 5) as f32 - 2.0) * 1.5;
            rt.pointer_move(c21_x + dx, c21_y);
            rt.frame(0.001);
        }
        assert_eq!(
            view_rebuild_count(),
            0,
            "moving within cell (2, 1) must schedule zero view rebuilds"
        );

        // pointer_up -> 0 rebuilds.
        reset_view_rebuild_count();
        rt.pointer_up(c21_x, c21_y);
        rt.frame(0.001);
        assert_eq!(
            view_rebuild_count(),
            0,
            "release after multi-cell drag must schedule zero view rebuilds"
        );
    }

    fn legacy_hit_test_table_cell(
        flat: &std::collections::HashMap<(u64, usize, usize), [f32; 4]>,
        canvas_y: f32,
        block_id: u64,
        wx: f32,
        wy: f32,
    ) -> Option<(usize, usize, [f32; 4])> {
        let mut candidates: Vec<(usize, usize, [f32; 4])> = flat
            .iter()
            .filter(|((id, _, _), _)| *id == block_id)
            .map(|((_, r, c), rect)| (*r, *c, [rect[0], rect[1] + canvas_y, rect[2], rect[3]]))
            .collect();
        if candidates.is_empty() {
            return None;
        }
        candidates.sort_unstable_by_key(|(r, c, _)| (*r, *c));
        for &(r, c, rect) in &candidates {
            if wx >= rect[0] && wx <= rect[0] + rect[2] && wy >= rect[1] && wy <= rect[1] + rect[3]
            {
                return Some((r, c, rect));
            }
        }
        let mut best: Option<(f32, usize, usize, [f32; 4])> = None;
        for (r, c, rect) in candidates {
            let dx = (rect[0] - wx).max(wx - (rect[0] + rect[2])).max(0.0);
            let dy = (rect[1] - wy).max(wy - (rect[1] + rect[3])).max(0.0);
            let dist = dy * 1000.0 + dx;
            if best.is_none_or(|(bd, ..)| dist < bd) {
                best = Some((dist, r, c, rect));
            }
        }
        best.map(|(_, r, c, rect)| (r, c, rect))
    }

    #[test]
    fn table_cell_hit_test_matches_legacy_for_exact_dividers_and_out_of_bounds() {
        let mut doc = OpenDocument::new(
            "| A | B | C |\n| --- | --- | --- |\n| 1 | 2 | 3 |\n| 4 | 5 | 6 |\n".into(),
            DocumentOrigin::File(PathBuf::from("test.md")),
        );
        doc.canvas_y = 40.0;
        let block_id = 42u64;
        let row_bounds: [[f32; 2]; 4] =
            [[100.0, 30.0], [131.0, 28.0], [160.0, 44.0], [205.0, 28.0]];
        let col_bounds: [[f32; 2]; 3] = [[50.0, 100.0], [151.0, 120.0], [272.0, 80.0]];

        let mut flat = std::collections::HashMap::new();
        for (r, &[y_doc, h]) in row_bounds.iter().enumerate() {
            for (c, &[x, w]) in col_bounds.iter().enumerate() {
                let rect = [x, y_doc, w, h];
                doc.record_table_cell_doc_rect(block_id, r, c, rect);
                flat.insert((block_id, r, c), rect);
            }
        }
        assert!(
            doc.table_cell_doc_rects[&block_id]
                .rows
                .is_binary_searchable()
        );
        assert!(
            doc.table_cell_doc_rects[&block_id]
                .cols
                .is_binary_searchable()
        );

        // Check O(1) window rect reconstruction.
        for (r, &[y_doc, h]) in row_bounds.iter().enumerate() {
            for (c, &[x, w]) in col_bounds.iter().enumerate() {
                assert_eq!(
                    doc.table_cell_window_rect(block_id, r, c),
                    Some([x, y_doc + doc.canvas_y, w, h])
                );
            }
        }
        assert_eq!(doc.table_cell_window_rect(block_id, 4, 0), None);
        assert_eq!(doc.table_cell_window_rect(block_id, 0, 3), None);
        assert_eq!(doc.table_cell_window_rect(999, 0, 0), None);

        // Probe exact interiors, all boundaries, divider gaps (including exact midpoints),
        // and out-of-bounds coordinates on all four sides and corners.
        let xs = [
            -20.0, 0.0, 49.5, 50.0, 100.0, 150.0, 150.25, 150.5, 150.75, 151.0, 200.0, 271.0,
            271.5, 271.75, 272.0, 352.0, 400.0,
        ];
        let ys = [
            0.0, 139.0, 140.0, 155.0, 170.0, 170.25, 170.5, 170.75, 171.0, 199.0, 199.5, 200.0,
            244.0, 244.5, 244.75, 245.0, 273.0, 350.0,
        ];
        for &wx in &xs {
            for &wy in &ys {
                let got = doc.hit_test_table_cell(block_id, wx, wy);
                let expected = legacy_hit_test_table_cell(&flat, doc.canvas_y, block_id, wx, wy);
                assert_eq!(got, expected, "mismatch at ({wx}, {wy})");
            }
        }

        // Verify equal-distance midpoint tie-breaking explicitly picks lowest (r, c).
        let (r, c, _) = doc.hit_test_table_cell(block_id, 150.5, 170.5).unwrap();
        assert_eq!((r, c), (0, 0));
    }

    #[test]
    fn table_cell_hit_test_handles_horizontal_scroll_and_recovers_binary_search() {
        let mut doc = OpenDocument::new(
            "| A | B | C |\n| --- | --- | --- |\n| 1 | 2 | 3 |\n".into(),
            DocumentOrigin::File(PathBuf::from("scroll.md")),
        );
        doc.canvas_y = 32.0;
        let block_id = 7u64;

        // Initial un-scrolled layout pass.
        for r in 0..2 {
            let y_doc = r as f32 * 31.0;
            for c in 0..3 {
                let x = 20.0 + c as f32 * 101.0;
                doc.record_table_cell_doc_rect(block_id, r, c, [x, y_doc, 100.0, 30.0]);
            }
        }
        assert!(
            doc.table_cell_doc_rects[&block_id]
                .cols
                .is_binary_searchable()
        );

        // Simulate scrolling right by 150px (so col 0 shifts to negative window X).
        // Also simulate scrolling back left so cols temporarily violate order mid-pass
        // before recovering to monotonic order once all columns finish updating.
        let mut flat = std::collections::HashMap::new();
        for &scroll_x in &[-150.0f32, 60.0f32] {
            flat.clear();
            for r in 0..2 {
                let y_doc = r as f32 * 31.0;
                for c in 0..3 {
                    let x = 20.0 + c as f32 * 101.0 + scroll_x;
                    let rect = [x, y_doc, 100.0, 30.0];
                    doc.record_table_cell_doc_rect(block_id, r, c, rect);
                    flat.insert((block_id, r, c), rect);
                }
            }
            assert!(
                doc.table_cell_doc_rects[&block_id]
                    .cols
                    .is_binary_searchable(),
                "cols should recover binary-searchable state after full pass at scroll_x={scroll_x}"
            );
            for &wx in &[-200.0, -130.0, -29.5, 0.0, 50.0, 180.0, 400.0] {
                for &wy in &[10.0, 40.0, 62.5, 80.0, 120.0] {
                    assert_eq!(
                        doc.hit_test_table_cell(block_id, wx, wy),
                        legacy_hit_test_table_cell(&flat, doc.canvas_y, block_id, wx, wy),
                        "mismatch at scroll_x={scroll_x}, ({wx}, {wy})"
                    );
                }
            }
        }
    }

    #[test]
    fn table_cell_hit_test_handles_sparse_and_unsorted_synthetic_bounds() {
        let mut doc = OpenDocument::new(
            "| A | B |\n| --- | --- |\n| 1 | 2 |\n".into(),
            DocumentOrigin::File(PathBuf::from("sparse.md")),
        );
        doc.canvas_y = 10.0;

        // Sparse single-cell insertion at (2, 3).
        let sparse_id = 10u64;
        doc.record_table_cell_doc_rect(sparse_id, 2, 3, [300.0, 200.0, 80.0, 24.0]);
        assert!(
            !doc.table_cell_doc_rects[&sparse_id]
                .rows
                .is_binary_searchable()
        );
        assert!(
            !doc.table_cell_doc_rects[&sparse_id]
                .cols
                .is_binary_searchable()
        );
        assert_eq!(doc.table_cell_window_rect(sparse_id, 0, 0), None);
        assert_eq!(
            doc.table_cell_window_rect(sparse_id, 2, 3),
            Some([300.0, 210.0, 80.0, 24.0])
        );
        assert_eq!(
            doc.hit_test_table_cell(sparse_id, 0.0, 0.0),
            Some((2, 3, [300.0, 210.0, 80.0, 24.0]))
        );

        // Unsorted / reversed synthetic coordinates fall back to linear scan.
        let unsorted_id = 11u64;
        doc.record_table_cell_doc_rect(unsorted_id, 0, 0, [200.0, 100.0, 50.0, 20.0]);
        doc.record_table_cell_doc_rect(unsorted_id, 1, 1, [50.0, 40.0, 50.0, 20.0]);
        assert!(
            !doc.table_cell_doc_rects[&unsorted_id]
                .rows
                .is_binary_searchable()
        );
        assert!(
            !doc.table_cell_doc_rects[&unsorted_id]
                .cols
                .is_binary_searchable()
        );
        assert_eq!(
            doc.hit_test_table_cell(unsorted_id, 75.0, 60.0),
            Some((1, 1, [50.0, 50.0, 50.0, 20.0]))
        );
        assert_eq!(
            doc.hit_test_table_cell(unsorted_id, 225.0, 120.0),
            Some((0, 0, [200.0, 110.0, 50.0, 20.0]))
        );
    }

    #[test]
    fn table_layout_rects_shrink_and_evict_are_isolated_per_table() {
        let mut doc = OpenDocument::new(
            "| A | B | C |\n| --- | --- | --- |\n| 1 | 2 | 3 |\n| 4 | 5 | 6 |\n".into(),
            DocumentOrigin::File(PathBuf::from("shrink.md")),
        );
        doc.canvas_y = 20.0;
        let t1 = 100u64;
        let t2 = 200u64;

        for r in 0..4 {
            for c in 0..3 {
                doc.record_table_cell_doc_rect(
                    t1,
                    r,
                    c,
                    [c as f32 * 101.0, r as f32 * 31.0, 100.0, 30.0],
                );
                doc.record_table_cell_doc_rect(
                    t2,
                    r,
                    c,
                    [c as f32 * 101.0, 500.0 + r as f32 * 31.0, 100.0, 30.0],
                );
            }
        }

        // Shrink t1 to 2x2: trailing rows/cols are removed from t1 only.
        doc.sync_table_layout_dims(t1, 2, 2);
        assert_eq!(doc.table_cell_doc_rects[&t1].rows.len(), 2);
        assert_eq!(doc.table_cell_doc_rects[&t1].cols.len(), 2);
        assert!(doc.table_cell_doc_rects[&t1].rows.is_binary_searchable());
        assert!(doc.table_cell_doc_rects[&t1].cols.is_binary_searchable());
        assert_eq!(doc.table_cell_window_rect(t1, 2, 0), None);
        assert_eq!(doc.table_cell_window_rect(t1, 0, 2), None);
        // Hit-test far below/right of t1 now clamps to (1, 1), not stale (3, 2).
        let (r, c, _) = doc.hit_test_table_cell(t1, 999.0, 999.0).unwrap();
        assert_eq!((r, c), (1, 1));
        // t2 is untouched.
        assert_eq!(doc.table_cell_doc_rects[&t2].rows.len(), 4);
        assert_eq!(doc.table_cell_doc_rects[&t2].cols.len(), 3);
        assert!(doc.table_cell_window_rect(t2, 3, 2).is_some());

        // Evict t1 in O(1): only t1 is removed, t2 stays intact.
        doc.evict_block_layout_cache(t1);
        assert!(!doc.table_cell_doc_rects.contains_key(&t1));
        assert!(doc.hit_test_table_cell(t1, 10.0, 30.0).is_none());
        assert!(doc.table_cell_doc_rects.contains_key(&t2));
        assert!(doc.hit_test_table_cell(t2, 10.0, 530.0).is_some());
    }

    #[test]
    #[ignore]
    fn bench_table_cell_hit_test_workloads() {
        let workloads: &[(&str, usize, usize, usize)] = &[
            ("1 table of 5x5", 1, 5, 5),
            ("1 table of 50x5", 1, 50, 5),
            ("1 table of 100x10", 1, 100, 10),
            ("5 tables of 100x10", 5, 100, 10),
            ("10 tables of 100x10", 10, 100, 10),
        ];

        for &(label, n_tables, rows, cols) in workloads {
            let mut doc = OpenDocument::new(
                "| A | B |\n| --- | --- |\n| 1 | 2 |\n".into(),
                DocumentOrigin::File(PathBuf::from("bench.md")),
            );
            doc.canvas_y = 40.0;
            let mut flat = std::collections::HashMap::with_capacity(n_tables * rows * cols);

            for t in 0..n_tables {
                let block_id = (t + 1) as u64;
                let base_y = t as f32 * (rows as f32 * 31.0 + 100.0);
                for r in 0..rows {
                    let y_doc = base_y + r as f32 * 31.0;
                    for c in 0..cols {
                        let x = 20.0 + c as f32 * 101.0;
                        let rect = [x, y_doc, 100.0, 30.0];
                        doc.record_table_cell_doc_rect(block_id, r, c, rect);
                        flat.insert((block_id, r, c), rect);
                    }
                }
            }

            let target_id = n_tables as u64;
            let target_base_y = (n_tables - 1) as f32 * (rows as f32 * 31.0 + 100.0);
            let probes = [
                // Exact hit near middle
                (
                    20.0 + (cols / 2) as f32 * 101.0 + 50.0,
                    doc.canvas_y + target_base_y + (rows / 2) as f32 * 31.0 + 15.0,
                ),
                // Hairline divider gap
                (
                    20.0 + (cols / 2) as f32 * 101.0 - 0.5,
                    doc.canvas_y + target_base_y + (rows / 2) as f32 * 31.0 - 0.5,
                ),
                // Outside table
                (
                    9999.0,
                    doc.canvas_y + target_base_y + rows as f32 * 31.0 + 50.0,
                ),
            ];

            for &(wx, wy) in &probes {
                assert_eq!(
                    doc.hit_test_table_cell(target_id, wx, wy),
                    legacy_hit_test_table_cell(&flat, doc.canvas_y, target_id, wx, wy)
                );
            }

            let legacy_iters = if n_tables * rows * cols >= 5_000 {
                500
            } else {
                2_000
            };
            let new_iters = 50_000;

            let t0 = std::time::Instant::now();
            let mut acc_legacy = 0usize;
            for i in 0..legacy_iters {
                let (wx, wy) = probes[i % probes.len()];
                if let Some((r, c, _)) =
                    legacy_hit_test_table_cell(&flat, doc.canvas_y, target_id, wx, wy)
                {
                    acc_legacy = acc_legacy.wrapping_add(r + c);
                }
            }
            let legacy_us = t0.elapsed().as_secs_f64() * 1e6 / legacy_iters as f64;

            let t1 = std::time::Instant::now();
            let mut acc_new = 0usize;
            for i in 0..new_iters {
                let (wx, wy) = probes[i % probes.len()];
                if let Some((r, c, _)) =
                    std::hint::black_box(doc.hit_test_table_cell(target_id, wx, wy))
                {
                    acc_new = acc_new.wrapping_add(r + c);
                }
            }
            let new_us = t1.elapsed().as_secs_f64() * 1e6 / new_iters as f64;
            std::hint::black_box((acc_legacy, acc_new));

            println!(
                "BENCH {label:20}: legacy={legacy_us:7.3} us, new={new_us:6.4} us, speedup={:.1}x",
                legacy_us / new_us.max(1e-9)
            );
        }
    }

    fn build_large_table_markdown(data_rows: usize, cols: usize) -> String {
        let mut md = String::with_capacity(data_rows * cols * 24);
        md.push('|');
        for c in 0..cols {
            md.push_str(&format!(" Header {c} |"));
        }
        md.push('\n');
        md.push('|');
        for _ in 0..cols {
            md.push_str(":--|");
        }
        md.push('\n');
        for r in 0..data_rows {
            md.push('|');
            for c in 0..cols {
                md.push_str(&format!(" row {r} col {c} text |"));
            }
            md.push('\n');
        }
        md
    }

    #[test]
    fn preview_table_single_cell_undo_redo_zero_table_clones_and_incremental_metrics() {
        let md = build_large_table_markdown(60, 10);
        let mut doc = OpenDocument::file(md, PathBuf::from("table-compact-undo.md"));
        let table_id = doc.blocks.first_table_id().expect("table block");
        let k = crate::kit(false);
        let rich = rune::RichStyle::default();
        let avail = 750.0;

        // Prime table metrics cache.
        {
            let rev = doc.block_revs.get(&table_id).copied().unwrap_or(0);
            let _ = doc.blocks.with_block_by_id(table_id, None, |b| {
                let EditorBlock::Table { table, .. } = b else {
                    panic!("expected table");
                };
                crate::table::measure_table_columns(table, rev, rich, avail, false, &k)
            });
        }

        // Single-cell edit sequence (simulating on_edit + on_input_change).
        crate::table::reset_table_clone_counters();
        doc.ensure_edit_snapshot(table_id, Some((15, 3)));
        let original_text = doc
            .blocks
            .with_block_by_id(table_id, None, |b| match b {
                EditorBlock::Table { table, .. } => table.cell(15, 3).unwrap().text.clone(),
                _ => unreachable!(),
            })
            .unwrap();

        if let Some(EditorBlock::Table { table, .. }) = doc.blocks.materialize_by_id_mut(table_id)
            && let Some(cell) = table.cell_mut(15, 3)
        {
            cell.text = "a_very_wide_cell_token_that_widens_column_three_significantly".to_owned();
            let len = cell.text.len();
            cell.set_caret(len);
            table.mark_cell_dirty(15, 3);
        }
        doc.bump_block_rev(table_id);
        doc.refresh_single_block_metadata(table_id);
        doc.mark_block_modified(table_id);
        doc.commit_edit_snapshot(table_id, Some((15, 3)), true);

        assert_eq!(
            crate::table::table_state_clones(),
            0,
            "single-cell typing must not clone TableEditState"
        );
        assert_eq!(
            crate::table::table_cached_metrics_clones(),
            0,
            "single-cell typing must not clone CachedTableMetrics"
        );

        let edited_widths = {
            let rev = doc.block_revs.get(&table_id).copied().unwrap_or(0);
            doc.blocks
                .with_block_by_id(table_id, None, |b| {
                    let EditorBlock::Table { table, .. } = b else {
                        panic!("expected table");
                    };
                    crate::table::measure_table_columns(table, rev, rich, avail, false, &k)
                })
                .unwrap()
        };

        // Undo restores cell text, marks only (15, 3) dirty, restores focus, and clones 0 tables.
        let mut tx = Tx::default();
        assert!(doc.apply_undo(&mut tx));
        assert_eq!(crate::table::table_state_clones(), 0);
        assert_eq!(crate::table::table_cached_metrics_clones(), 0);
        assert_eq!(doc.focused_block, Some(table_id));
        let undone_state = doc
            .blocks
            .with_block_by_id(table_id, doc.focused_block, |b| match b {
                EditorBlock::Table { table, .. } => {
                    (table.active_cell, table.cell(15, 3).unwrap().text.clone())
                }
                _ => unreachable!(),
            })
            .unwrap();
        assert_eq!(undone_state, ((15, 3), original_text));

        // Incremental measure_table_columns after undo updates cleanly without cloning metrics.
        let undone_widths = {
            let rev = doc.block_revs.get(&table_id).copied().unwrap_or(0);
            doc.blocks
                .with_block_by_id(table_id, doc.focused_block, |b| {
                    let EditorBlock::Table { table, .. } = b else {
                        panic!("expected table");
                    };
                    crate::table::measure_table_columns(table, rev, rich, avail, false, &k)
                })
                .unwrap()
        };
        assert_eq!(crate::table::table_cached_metrics_clones(), 0);
        assert!(undone_widths[3] <= edited_widths[3] + 0.5);

        // Redo restores edited text with zero table clones.
        assert!(doc.apply_redo(&mut tx));
        assert_eq!(crate::table::table_state_clones(), 0);
        assert_eq!(crate::table::table_cached_metrics_clones(), 0);
        let redone_text = doc
            .blocks
            .with_block_by_id(table_id, doc.focused_block, |b| match b {
                EditorBlock::Table { table, .. } => table.cell(15, 3).unwrap().text.clone(),
                _ => unreachable!(),
            })
            .unwrap();
        assert_eq!(
            redone_text,
            "a_very_wide_cell_token_that_widens_column_three_significantly"
        );
    }

    #[test]
    fn preview_atomic_block_drags_gate_unchanged_moves_and_release() {
        let md = "```rust\nlet x = 1;\n```\n\n---\n\n<div>html block</div>\n\nTrailing paragraph for atomic drag.\n";
        let path = temp_markdown("drag-rebuilds-atomic-blocks", md);
        let mut rt = runtime();
        rt.update(|s, _| {
            load_file(s, &path);
            if let Some(doc) = s.active_document_mut()
                && let Some(id_html) = doc.blocks.id_at(2)
                && let Some(EditorBlock::Html { raw, .. }) =
                    doc.blocks.materialize_by_id_mut(id_html)
            {
                *raw = "HTML block content".to_string();
                doc.bump_block_rev(id_html);
            }
        });
        std::fs::remove_file(&path).unwrap();
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let (id_code, id_rule, id_html, id_para) = {
            let doc = open_document(&rt.state);
            (
                doc.blocks.id_at(0).unwrap(),
                doc.blocks.id_at(1).unwrap(),
                doc.blocks.id_at(2).unwrap(),
                doc.blocks.id_at(3).unwrap(),
            )
        };
        let para_rect = element_rect(&mut rt, &format!("rich-block-{id_para}"));
        let target_x = para_rect[0] + 40.0;
        let target_y = para_rect[1] + para_rect[3] * 0.5;

        let atomic_cases = [
            ("code card", format!("code-block-{id_code}")),
            ("horizontal rule", format!("rich-rule-{id_rule}")),
            ("html block", format!("rich-html-{id_html}")),
        ];

        for (label, key) in atomic_cases {
            let rect = element_rect(&mut rt, &key);
            assert!(
                rect[2] > 0.0 && rect[3] > 0.0,
                "{label}: expected non-empty rect, got {rect:?}"
            );
            let start_x = rect[0] + rect[2] * 0.5;
            let start_y = rect[1] + rect[3] * 0.5;

            rt.pointer_down(start_x, start_y);
            rt.frame(0.001);

            // Sub-threshold moves inside the atomic block (Phase::Move on atomic_drag_start) -> 0 rebuilds.
            reset_view_rebuild_count();
            for i in 1..=10 {
                rt.pointer_move(start_x + (i as f32) * 0.1, start_y);
                rt.frame(0.001);
            }
            assert_eq!(
                view_rebuild_count(),
                0,
                "{label}: non-down moves within atomic block must schedule zero view rebuilds"
            );

            // Drag into trailing paragraph -> 1 rebuild.
            reset_view_rebuild_count();
            rt.pointer_move(target_x, target_y);
            rt.frame(0.001);
            assert_eq!(
                view_rebuild_count(),
                1,
                "{label}: crossing into trailing paragraph should trigger one view rebuild"
            );
            assert!(
                matches!(
                    open_document(&rt.state).selection,
                    Some(selection::PreviewSelection::Blocks(_))
                ),
                "{label}: expected multi-block selection after dragging to paragraph"
            );

            // Repeated unchanged moves at the same target point -> 0 rebuilds.
            reset_view_rebuild_count();
            for i in 0..15 {
                let jitter = if i % 2 == 0 { 0.01 } else { -0.01 };
                rt.pointer_move(target_x + jitter, target_y + jitter);
                rt.frame(0.001);
            }
            assert_eq!(
                view_rebuild_count(),
                0,
                "{label}: unchanged moves at target point must schedule zero view rebuilds"
            );

            // pointer_up -> 0 rebuilds.
            reset_view_rebuild_count();
            rt.pointer_up(target_x, target_y);
            rt.frame(0.001);
            assert_eq!(
                view_rebuild_count(),
                0,
                "{label}: release must schedule zero view rebuilds"
            );

            // Reset selection before next atomic block.
            send_key(
                &mut rt,
                KeyEvent {
                    key: Key::Escape,
                    mods: Mods::default(),
                },
            );
            rt.frame(0.001);
        }
    }

    #[test]
    fn preview_rich_block_marks_and_kind_transition_undo_redo() {
        let md = "Hello **bold** world\n\nTrailing paragraph.\n";
        let mut doc = OpenDocument::file(md.to_owned(), PathBuf::from("rich-compact-undo.md"));
        let para_id = doc.blocks.id_at(0).unwrap();
        let trailing_id = doc.blocks.id_at(1).unwrap();

        let (orig_text, orig_marks) = doc
            .blocks
            .with_block_by_id(para_id, None, |b| match b {
                EditorBlock::Rich { edit, .. } => (edit.text.clone(), edit.marks().to_vec()),
                _ => unreachable!(),
            })
            .unwrap();
        assert!(!orig_marks.is_empty());

        // 1. Edit text before bold mark (marks shift).
        doc.ensure_edit_snapshot(para_id, None);
        if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(para_id) {
            edit.set_caret(0);
            edit.insert("Oh! ");
        }
        doc.bump_block_rev(para_id);
        doc.refresh_single_block_metadata(para_id);
        doc.mark_block_modified(para_id);
        doc.commit_edit_snapshot(para_id, None, false);

        let (shifted_text, shifted_marks) = doc
            .blocks
            .with_block_by_id(para_id, None, |b| match b {
                EditorBlock::Rich { edit, .. } => (edit.text.clone(), edit.marks().to_vec()),
                _ => unreachable!(),
            })
            .unwrap();
        assert_eq!(shifted_text, "Oh! Hello bold world");
        assert_ne!(shifted_marks, orig_marks);

        // Seed layout caches to verify single-block fast-path eviction.
        doc.block_rects.insert(para_id, [0.0, 0.0, 400.0, 24.0]);
        doc.block_rects
            .insert(trailing_id, [0.0, 40.0, 400.0, 24.0]);
        let mut tx = Tx::default();
        assert!(doc.apply_undo(&mut tx));
        assert!(!doc.block_rects.contains_key(&para_id));
        assert!(doc.block_rects.contains_key(&trailing_id));
        let (undone_text, undone_marks) = doc
            .blocks
            .with_block_by_id(para_id, doc.focused_block, |b| match b {
                EditorBlock::Rich { edit, .. } => (edit.text.clone(), edit.marks().to_vec()),
                _ => unreachable!(),
            })
            .unwrap();
        assert_eq!(undone_text, orig_text);
        assert_eq!(undone_marks, orig_marks);

        assert!(doc.apply_redo(&mut tx));
        let (redone_text, redone_marks) = doc
            .blocks
            .with_block_by_id(para_id, doc.focused_block, |b| match b {
                EditorBlock::Rich { edit, .. } => (edit.text.clone(), edit.marks().to_vec()),
                _ => unreachable!(),
            })
            .unwrap();
        assert_eq!(redone_text, shifted_text);
        assert_eq!(redone_marks, shifted_marks);

        // 2. Trigger RichBlockKind transition (Paragraph -> Heading(1)) via block input rule.
        doc.ensure_edit_snapshot(trailing_id, None);
        if let Some(EditorBlock::Rich { kind, edit, .. }) =
            doc.blocks.materialize_by_id_mut(trailing_id)
        {
            edit.text = "# ".to_owned();
            edit.set_caret(2);
            edit.sync_invariants();
            assert!(crate::rich_md::apply_block_input_rule(kind, edit));
            assert_eq!(*kind, crate::rich_md::RichBlockKind::Heading(1));
        }
        doc.bump_block_rev(trailing_id);
        doc.refresh_block_metadata();
        doc.mark_block_modified(trailing_id);
        doc.commit_edit_snapshot(trailing_id, None, false);

        assert!(doc.apply_undo(&mut tx));
        let (kind_after_undo, text_after_undo) = doc
            .blocks
            .with_block_by_id(trailing_id, doc.focused_block, |b| match b {
                EditorBlock::Rich { kind, edit, .. } => (*kind, edit.text.clone()),
                _ => unreachable!(),
            })
            .unwrap();
        assert_eq!(kind_after_undo, crate::rich_md::RichBlockKind::Paragraph);
        assert_eq!(text_after_undo, "Trailing paragraph.");

        assert!(doc.apply_redo(&mut tx));
        let (kind_after_redo, text_after_redo) = doc
            .blocks
            .with_block_by_id(trailing_id, doc.focused_block, |b| match b {
                EditorBlock::Rich { kind, edit, .. } => (*kind, edit.text.clone()),
                _ => unreachable!(),
            })
            .unwrap();
        assert_eq!(kind_after_redo, crate::rich_md::RichBlockKind::Heading(1));
        assert_eq!(text_after_redo, "");
    }

    #[test]
    fn preview_code_block_utf8_and_invalid_boundary_guard() {
        let md = "```rust\nfn café() { /* 🌍 */ }\n```\n";
        let mut doc = OpenDocument::file(md.to_owned(), PathBuf::from("code-utf8-undo.md"));
        let code_id = doc.blocks.first_code_id().expect("code block");

        doc.ensure_edit_snapshot(code_id, None);
        if let Some(EditorBlock::Code { edit, .. }) = doc.blocks.materialize_by_id_mut(code_id) {
            let pos = edit.text.find("🌍").unwrap();
            edit.set_caret(pos);
            edit.insert("你好");
        }
        doc.bump_block_rev(code_id);
        doc.refresh_single_block_metadata(code_id);
        doc.mark_block_modified(code_id);
        doc.commit_edit_snapshot(code_id, None, false);

        let mut tx = Tx::default();
        assert!(doc.apply_undo(&mut tx));
        let undone = doc
            .blocks
            .with_block_by_id(code_id, doc.focused_block, |b| match b {
                EditorBlock::Code { edit, .. } => edit.text.clone(),
                _ => unreachable!(),
            })
            .unwrap();
        assert_eq!(undone, "fn café() { /* 🌍 */ }");

        assert!(doc.apply_redo(&mut tx));
        let redone = doc
            .blocks
            .with_block_by_id(code_id, doc.focused_block, |b| match b {
                EditorBlock::Code { edit, .. } => edit.text.clone(),
                _ => unreachable!(),
            })
            .unwrap();
        assert_eq!(redone, "fn café() { /* 你好🌍 */ }");

        // Invalid UTF-8 char boundary must fail cleanly without panicking.
        let mid_utf8 = redone.find('é').unwrap() + 1;
        doc.history.push(crate::history::HistoryEntry {
            before_rev: doc.edit_rev,
            after_rev: doc.edit_rev + 1,
            op: crate::history::HistoryOp::CodeText {
                index: 0,
                block_id: code_id,
                start: mid_utf8,
                removed: String::new(),
                inserted: "x".to_owned(),
            },
            before_focus: None,
            after_focus: None,
            coalesce_key: None,
            timestamp_ms: 0,
        });
        assert!(!doc.apply_undo(&mut tx));
    }

    #[test]
    fn preview_compact_undo_benchmark_500x10_table_and_long_code_block() {
        use std::time::Instant;

        // 1. 500x10 table: 200 separated single-cell edits + 200 undos + 200 redos.
        let table_md = build_large_table_markdown(500, 10);
        let mut table_doc = OpenDocument::file(table_md, PathBuf::from("bench-500x10.md"));
        let table_id = table_doc.blocks.first_table_id().unwrap();

        // Prime table metrics so any accidental full-table clone is caught.
        {
            let k = crate::kit(false);
            let _ = table_doc.blocks.with_block_by_id(table_id, None, |b| {
                let EditorBlock::Table { table, .. } = b else {
                    panic!("expected table");
                };
                crate::table::measure_table_columns(
                    table,
                    0,
                    rune::RichStyle::default(),
                    750.0,
                    false,
                    &k,
                )
            });
        }

        crate::table::reset_table_clone_counters();
        let t_table_type = Instant::now();
        for step in 0..crate::history::MAX_HISTORY_ENTRIES {
            table_doc.ensure_edit_snapshot(table_id, Some((250, 4)));
            if let Some(EditorBlock::Table { table, .. }) =
                table_doc.blocks.materialize_by_id_mut(table_id)
                && let Some(cell) = table.cell_mut(250, 4)
            {
                cell.text = format!("cell step {step}");
                let len = cell.text.len();
                cell.set_caret(len);
                table.mark_cell_dirty(250, 4);
            }
            table_doc.bump_block_rev(table_id);
            table_doc.refresh_single_block_metadata(table_id);
            table_doc.mark_block_modified(table_id);
            table_doc.commit_edit_snapshot(table_id, Some((250, 4)), false);
        }
        let table_type_ms = t_table_type.elapsed().as_secs_f64() * 1000.0;
        let table_history_bytes = table_doc.history.history_heap_bytes();
        assert_eq!(
            table_doc.history.undo_len(),
            crate::history::MAX_HISTORY_ENTRIES
        );
        assert_eq!(
            crate::table::table_state_clones(),
            0,
            "200 table cell edits must perform 0 full-table clones"
        );
        assert_eq!(
            crate::table::table_cached_metrics_clones(),
            0,
            "200 table cell edits must perform 0 CachedTableMetrics clones"
        );
        assert!(
            table_history_bytes < 32 * 1024,
            "expected < 32 KB retained for 200 single-cell edits on 500x10 table, got {table_history_bytes} bytes"
        );

        let mut tx = Tx::default();
        let t_table_undo = Instant::now();
        for _ in 0..crate::history::MAX_HISTORY_ENTRIES {
            assert!(table_doc.apply_undo(&mut tx));
        }
        for _ in 0..crate::history::MAX_HISTORY_ENTRIES {
            assert!(table_doc.apply_redo(&mut tx));
        }
        let table_undo_redo_ms = t_table_undo.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(crate::table::table_state_clones(), 0);
        assert_eq!(crate::table::table_cached_metrics_clones(), 0);

        // 2. Long code block (~128 KB): 200 separated single-char edits + 200 undos + 200 redos.
        let mut code_md = String::from("```rust\n");
        for i in 0..4_000 {
            code_md.push_str(&format!("let value_{i:04}: usize = {i} * 2 + 1;\n"));
        }
        code_md.push_str("```\n");
        let mut code_doc = OpenDocument::file(code_md, PathBuf::from("bench-long-code.md"));
        let code_id = code_doc.blocks.first_code_id().unwrap();

        let t_code_type = Instant::now();
        for _ in 0..crate::history::MAX_HISTORY_ENTRIES {
            code_doc.ensure_edit_snapshot(code_id, None);
            if let Some(EditorBlock::Code { edit, .. }) =
                code_doc.blocks.materialize_by_id_mut(code_id)
            {
                edit.text.push('x');
                let len = edit.text.len();
                edit.set_caret(len);
            }
            code_doc.bump_block_rev(code_id);
            code_doc.refresh_single_block_metadata(code_id);
            code_doc.mark_block_modified(code_id);
            code_doc.commit_edit_snapshot(code_id, None, false);
        }
        let code_type_ms = t_code_type.elapsed().as_secs_f64() * 1000.0;
        let code_history_bytes = code_doc.history.history_heap_bytes();
        assert_eq!(
            code_doc.history.undo_len(),
            crate::history::MAX_HISTORY_ENTRIES
        );
        assert!(
            code_history_bytes < 4 * 1024,
            "expected < 4 KB retained for 200 edits on ~128 KB code block, got {code_history_bytes} bytes"
        );

        let t_code_undo = Instant::now();
        for _ in 0..crate::history::MAX_HISTORY_ENTRIES {
            assert!(code_doc.apply_undo(&mut tx));
        }
        for _ in 0..crate::history::MAX_HISTORY_ENTRIES {
            assert!(code_doc.apply_redo(&mut tx));
        }
        let code_undo_redo_ms = t_code_undo.elapsed().as_secs_f64() * 1000.0;

        // 3. Direct before-vs-after comparison of 200 snapshot+history pushes (legacy full-block SpliceBlocks vs compact deltas).
        let legacy_table_md = build_large_table_markdown(500, 10);
        let mut legacy_table_doc =
            OpenDocument::file(legacy_table_md, PathBuf::from("bench-legacy-table.md"));
        let legacy_table_id = legacy_table_doc.blocks.first_table_id().unwrap();
        let legacy_table_idx = legacy_table_doc
            .blocks
            .position_by_id(legacy_table_id)
            .unwrap();
        let t_legacy_table = Instant::now();
        let mut legacy_table_pending = legacy_table_doc.blocks.snapshot_block(legacy_table_idx);
        for step in 0..crate::history::MAX_HISTORY_ENTRIES {
            if let Some(EditorBlock::Table { table, .. }) = legacy_table_doc
                .blocks
                .materialize_by_id_mut(legacy_table_id)
                && let Some(cell) = table.cell_mut(250, 4)
            {
                cell.text = format!("cell step {step}");
                let len = cell.text.len();
                cell.set_caret(len);
                table.mark_cell_dirty(250, 4);
            }
            let after_block = legacy_table_doc
                .blocks
                .snapshot_block(legacy_table_idx)
                .unwrap();
            if let Some(before_block) = legacy_table_pending.take() {
                legacy_table_doc.history.push(crate::history::HistoryEntry {
                    before_rev: step as u64,
                    after_rev: step as u64 + 1,
                    op: crate::history::HistoryOp::SpliceBlocks {
                        index: legacy_table_idx,
                        before: vec![crate::doc_store::BlockSlotSnapshot::Edited(before_block)],
                        after: vec![crate::doc_store::BlockSlotSnapshot::Edited(
                            after_block.clone(),
                        )],
                    },
                    before_focus: None,
                    after_focus: None,
                    coalesce_key: None,
                    timestamp_ms: step as u64 * 2000,
                });
            }
            legacy_table_pending = Some(after_block);
        }
        let legacy_table_ms = t_legacy_table.elapsed().as_secs_f64() * 1000.0;
        let legacy_table_history_bytes = legacy_table_doc.history.history_heap_bytes();

        let compact_table_md = build_large_table_markdown(500, 10);
        let mut compact_table_doc =
            OpenDocument::file(compact_table_md, PathBuf::from("bench-compact-table.md"));
        let compact_table_id = compact_table_doc.blocks.first_table_id().unwrap();
        let t_compact_table = Instant::now();
        for step in 0..crate::history::MAX_HISTORY_ENTRIES {
            compact_table_doc.ensure_edit_snapshot(compact_table_id, Some((250, 4)));
            if let Some(EditorBlock::Table { table, .. }) = compact_table_doc
                .blocks
                .materialize_by_id_mut(compact_table_id)
                && let Some(cell) = table.cell_mut(250, 4)
            {
                cell.text = format!("cell step {step}");
                let len = cell.text.len();
                cell.set_caret(len);
                table.mark_cell_dirty(250, 4);
            }
            compact_table_doc.edit_rev += 1;
            compact_table_doc.commit_edit_snapshot(compact_table_id, Some((250, 4)), false);
        }
        let compact_table_ms = t_compact_table.elapsed().as_secs_f64() * 1000.0;

        let mut legacy_code_md = String::from("```rust\n");
        for i in 0..4_000 {
            legacy_code_md.push_str(&format!("let value_{i:04}: usize = {i} * 2 + 1;\n"));
        }
        legacy_code_md.push_str("```\n");
        let mut legacy_code_doc = OpenDocument::file(
            legacy_code_md.clone(),
            PathBuf::from("bench-legacy-code.md"),
        );
        let legacy_code_id = legacy_code_doc.blocks.first_code_id().unwrap();
        let legacy_code_idx = legacy_code_doc
            .blocks
            .position_by_id(legacy_code_id)
            .unwrap();
        let t_legacy_code = Instant::now();
        let mut legacy_code_pending = legacy_code_doc.blocks.snapshot_block(legacy_code_idx);
        for step in 0..crate::history::MAX_HISTORY_ENTRIES {
            if let Some(EditorBlock::Code { edit, .. }) =
                legacy_code_doc.blocks.materialize_by_id_mut(legacy_code_id)
            {
                edit.text.push('x');
                let len = edit.text.len();
                edit.set_caret(len);
            }
            let after_block = legacy_code_doc
                .blocks
                .snapshot_block(legacy_code_idx)
                .unwrap();
            if let Some(before_block) = legacy_code_pending.take() {
                legacy_code_doc.history.push(crate::history::HistoryEntry {
                    before_rev: step as u64,
                    after_rev: step as u64 + 1,
                    op: crate::history::HistoryOp::SpliceBlocks {
                        index: legacy_code_idx,
                        before: vec![crate::doc_store::BlockSlotSnapshot::Edited(before_block)],
                        after: vec![crate::doc_store::BlockSlotSnapshot::Edited(
                            after_block.clone(),
                        )],
                    },
                    before_focus: None,
                    after_focus: None,
                    coalesce_key: None,
                    timestamp_ms: step as u64 * 2000,
                });
            }
            legacy_code_pending = Some(after_block);
        }
        let legacy_code_ms = t_legacy_code.elapsed().as_secs_f64() * 1000.0;
        let legacy_code_history_bytes = legacy_code_doc.history.history_heap_bytes();

        let mut compact_code_doc =
            OpenDocument::file(legacy_code_md, PathBuf::from("bench-compact-code.md"));
        let compact_code_id = compact_code_doc.blocks.first_code_id().unwrap();
        let t_compact_code = Instant::now();
        for _ in 0..crate::history::MAX_HISTORY_ENTRIES {
            compact_code_doc.ensure_edit_snapshot(compact_code_id, None);
            if let Some(EditorBlock::Code { edit, .. }) = compact_code_doc
                .blocks
                .materialize_by_id_mut(compact_code_id)
            {
                edit.text.push('x');
                let len = edit.text.len();
                edit.set_caret(len);
            }
            compact_code_doc.edit_rev += 1;
            compact_code_doc.commit_edit_snapshot(compact_code_id, None, false);
        }
        let compact_code_ms = t_compact_code.elapsed().as_secs_f64() * 1000.0;

        assert!(
            table_history_bytes * 100 < legacy_table_history_bytes,
            "compact table history ({table_history_bytes}B) must be >100x smaller than full-table snapshots ({legacy_table_history_bytes}B)"
        );
        assert!(
            code_history_bytes * 100 < legacy_code_history_bytes,
            "compact code history ({code_history_bytes}B) must be >100x smaller than full-block snapshots ({legacy_code_history_bytes}B)"
        );
        assert!(
            compact_table_ms < legacy_table_ms,
            "compact table snapshot commit ({compact_table_ms:.2}ms) must be faster than full-table snapshot commit ({legacy_table_ms:.2}ms)"
        );
        assert!(
            compact_code_ms < legacy_code_ms,
            "compact code snapshot commit ({compact_code_ms:.2}ms) must be faster than full-block snapshot commit ({legacy_code_ms:.2}ms)"
        );

        eprintln!(
            "[bench] Compact Preview Undo (200 entries):\n  500x10 table: before={legacy_table_ms:.2}ms ({legacy_table_history_bytes}B) -> after={compact_table_ms:.2}ms ({table_history_bytes}B); full_edit={table_type_ms:.2}ms undo+redo={table_undo_redo_ms:.2}ms\n  128KB code:   before={legacy_code_ms:.2}ms ({legacy_code_history_bytes}B) -> after={compact_code_ms:.2}ms ({code_history_bytes}B); full_edit={code_type_ms:.2}ms undo+redo={code_undo_redo_ms:.2}ms"
        );
    }

    #[test]
    fn compute_target_slot_handles_empty_measured_fallbacks_and_exact_midpoints() {
        use crate::ui::preview::compute_target_slot;
        use std::collections::HashMap;

        // Empty document always returns slot 0.
        let empty = BlockStore::empty();
        let empty_rects = HashMap::new();
        let empty_doc_y = HashMap::new();
        assert_eq!(
            compute_target_slot(&empty, &empty_rects, &empty_doc_y, &[], &[], 0.0, -50.0),
            0
        );
        assert_eq!(
            compute_target_slot(&empty, &empty_rects, &empty_doc_y, &[], &[], 100.0, 250.0),
            0
        );

        let doc = OpenDocument::file(
            "# Heading\n\nAlpha\n\nBeta\n\nGamma\n".to_owned(),
            PathBuf::from("slot-test.md"),
        );
        assert_eq!(doc.blocks.len(), 4);
        let ids: Vec<u64> = (0..4).map(|i| doc.blocks.id_at(i).unwrap()).collect();

        // 1. Measured block_doc_y + block_rects heights with canvas_y offset.
        let canvas_y = 20.0f32;
        let mut block_doc_y = HashMap::new();
        let mut block_rects = HashMap::new();
        // Block top Ys in screen coords: 70, 120, 200, 260; heights: 40, 60, 40, 80.
        // Midpoints: 90.0, 150.0, 220.0, 300.0.
        let layout = [
            (50.0f32, 40.0f32),
            (100.0, 60.0),
            (180.0, 40.0),
            (240.0, 80.0),
        ];
        for (idx, &(dy, h)) in layout.iter().enumerate() {
            block_doc_y.insert(ids[idx], dy);
            block_rects.insert(ids[idx], [0.0, canvas_y + dy, 600.0, h]);
        }
        assert_eq!(
            compute_target_slot(
                &doc.blocks,
                &block_rects,
                &block_doc_y,
                &[],
                &[],
                canvas_y,
                0.0
            ),
            0
        );
        // Exact midpoints stay at slot i; strictly greater advances to i + 1.
        for (idx, midpoint) in [90.0f32, 150.0, 220.0, 300.0].into_iter().enumerate() {
            assert_eq!(
                compute_target_slot(
                    &doc.blocks,
                    &block_rects,
                    &block_doc_y,
                    &[],
                    &[],
                    canvas_y,
                    midpoint
                ),
                idx
            );
            assert_eq!(
                compute_target_slot(
                    &doc.blocks,
                    &block_rects,
                    &block_doc_y,
                    &[],
                    &[],
                    canvas_y,
                    midpoint + 0.01
                ),
                idx + 1
            );
        }
        assert_eq!(
            compute_target_slot(
                &doc.blocks,
                &block_rects,
                &block_doc_y,
                &[],
                &[],
                canvas_y,
                500.0
            ),
            4
        );

        // 2. block_rects fallback when block_doc_y is absent.
        let mut rects_only = HashMap::new();
        // Screen Ys: 100, 150, 210, 290; heights: 40, 40, 60, 40.
        // Midpoints: 120.0, 170.0, 240.0, 310.0.
        for (idx, &(ry, rh)) in [
            (100.0f32, 40.0f32),
            (150.0, 40.0),
            (210.0, 60.0),
            (290.0, 40.0),
        ]
        .iter()
        .enumerate()
        {
            rects_only.insert(ids[idx], [0.0, ry, 600.0, rh]);
        }
        assert_eq!(
            compute_target_slot(
                &doc.blocks,
                &rects_only,
                &empty_doc_y,
                &[],
                &[],
                canvas_y,
                120.0
            ),
            0
        );
        assert_eq!(
            compute_target_slot(
                &doc.blocks,
                &rects_only,
                &empty_doc_y,
                &[],
                &[],
                canvas_y,
                120.1
            ),
            1
        );
        assert_eq!(
            compute_target_slot(
                &doc.blocks,
                &rects_only,
                &empty_doc_y,
                &[],
                &[],
                canvas_y,
                240.1
            ),
            3
        );
        assert_eq!(
            compute_target_slot(
                &doc.blocks,
                &rects_only,
                &empty_doc_y,
                &[],
                &[],
                canvas_y,
                310.1
            ),
            4
        );

        // 3. Unmeasured cached_row_offsets + cached_row_heights fallback.
        let heights = [30.0f32, 50.0, 70.0, 90.0];
        let offsets = [0.0f32, 30.0, 80.0, 150.0, 240.0];
        // Screen Y = canvas_y(20) + 48 + offset = 68, 98, 148, 218.
        // Midpoints: 83.0, 123.0, 183.0, 263.0.
        for (idx, midpoint) in [83.0f32, 123.0, 183.0, 263.0].into_iter().enumerate() {
            assert_eq!(
                compute_target_slot(
                    &doc.blocks,
                    &empty_rects,
                    &empty_doc_y,
                    &heights,
                    &offsets,
                    canvas_y,
                    midpoint
                ),
                idx
            );
            assert_eq!(
                compute_target_slot(
                    &doc.blocks,
                    &empty_rects,
                    &empty_doc_y,
                    &heights,
                    &offsets,
                    canvas_y,
                    midpoint + 0.01
                ),
                idx + 1
            );
        }

        // 4. Short/empty cached_row_offsets and cached_row_heights fall back safely to 48.0 * i and 48.0.
        // Screen Y = 20 + 48 + 48*i = 68, 116, 164, 212; midpoints = 92, 140, 188, 236.
        assert_eq!(
            compute_target_slot(
                &doc.blocks,
                &empty_rects,
                &empty_doc_y,
                &[],
                &[],
                canvas_y,
                92.0
            ),
            0
        );
        assert_eq!(
            compute_target_slot(
                &doc.blocks,
                &empty_rects,
                &empty_doc_y,
                &[],
                &[],
                canvas_y,
                140.1
            ),
            2
        );
        assert_eq!(
            compute_target_slot(
                &doc.blocks,
                &empty_rects,
                &empty_doc_y,
                &[],
                &[],
                canvas_y,
                236.1
            ),
            4
        );
    }

    #[test]
    fn preview_block_drag_gates_unchanged_moves_and_rebuilds_on_state_changes() {
        use std::cell::Cell;

        thread_local! {
            static VIEW_CALLS: Cell<usize> = const { Cell::new(0) };
        }
        fn counting_view(s: &State, cx: &mut rune::Cx<State>) -> rune::El {
            VIEW_CALLS.with(|c| c.set(c.get() + 1));
            view(s, cx)
        }
        let reset_views = || VIEW_CALLS.with(|c| c.set(0));
        let get_views = || VIEW_CALLS.with(Cell::get);

        settings::register_bundled_fonts();
        let env = Env {
            system_dark: false,
            scale: 2.0,
        };
        let path = temp_markdown("drag-gate", "# First\n\nSecond.\n\nThird.\n");
        let mut state = State::default();
        load_file(&mut state, &path);
        std::fs::remove_file(&path).unwrap();
        let mut rt = Runtime::new(state, counting_view, DEFAULT_WINDOW_SIZE, env);
        rt.set_font_families(settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT);
        rt.frame(0.0);

        let drag0_key = block_drag_key(&rt.state, 0);
        let block2_key = preview_block_key(&rt.state, 2);
        let (x, y) = rt.find(&drag0_key).expect("block-drag-0 mounted");
        let b2_y = rt.find(&block2_key).expect("preview-block-2").1;

        rt.pointer_down(x, y);
        rt.frame(1.0 / 60.0);

        // Sub-threshold pointer moves (|dy| <= 4.0) must not trigger view() rebuilds.
        reset_views();
        for dy in [1.0f32, 2.0, 3.0, 3.5] {
            rt.pointer_move(x, y + dy);
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(
            get_views(),
            0,
            "sub-threshold drag moves must not trigger view() rebuilds"
        );
        assert!(
            !open_document(&rt.state)
                .block_drag
                .as_ref()
                .expect("drag active")
                .moved
        );

        // Crossing the 4 px threshold must rebuild and mark moved.
        reset_views();
        rt.pointer_move(x, y + 6.0);
        rt.frame(1.0 / 60.0);
        assert!(
            get_views() > 0,
            "crossing drag threshold must trigger view() rebuild"
        );
        let drag_after_threshold = open_document(&rt.state)
            .block_drag
            .as_ref()
            .expect("drag active");
        assert!(drag_after_threshold.moved);
        assert!(rt.find("block-drop-indicator").is_some());
        let initial_slot = drag_after_threshold.target_slot;

        // Micro-moves staying within the same target slot must not trigger view() rebuilds.
        reset_views();
        for dy in [6.2f32, 6.4, 6.6, 6.8] {
            rt.pointer_move(x, y + dy);
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(
            open_document(&rt.state)
                .block_drag
                .as_ref()
                .expect("drag active")
                .target_slot,
            initial_slot
        );
        assert_eq!(
            get_views(),
            0,
            "same-slot drag moves must not trigger view() rebuilds"
        );

        // Even when moved and target_slot stay unchanged, dismissing an open block_menu must rebuild.
        rt.state.active_document_mut().unwrap().block_menu = Some(0);
        reset_views();
        rt.pointer_move(x, y + 7.0);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            open_document(&rt.state)
                .block_drag
                .as_ref()
                .expect("drag active")
                .target_slot,
            initial_slot
        );
        assert!(open_document(&rt.state).block_menu.is_none());
        assert!(
            get_views() > 0,
            "dismissing block_menu during drag move must trigger view() rebuild"
        );

        // Moving across block 2's midpoint changes target_slot and must rebuild.
        reset_views();
        rt.pointer_move(x, b2_y + 16.0);
        rt.frame(1.0 / 60.0);
        assert!(
            get_views() > 0,
            "changing target_slot must trigger view() rebuild"
        );
        let moved_slot = open_document(&rt.state)
            .block_drag
            .as_ref()
            .expect("drag active")
            .target_slot;
        assert_ne!(moved_slot, initial_slot);
        assert!(rt.find("block-drop-indicator").is_some());

        // Releasing completes the reorder.
        rt.pointer_up(x, b2_y + 16.0);
        rt.frame(1.0 / 60.0);
        assert!(open_document(&rt.state).block_drag.is_none());
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "Second.\n\nThird.\n\n# First\n"
        );
    }

    #[test]
    #[ignore = "run in release mode with -- --ignored --nocapture to benchmark compute_target_slot O(log N) scaling"]
    fn compute_target_slot_large_doc_log_n_bench() {
        use crate::ui::preview::compute_target_slot;
        use std::collections::HashMap;
        use std::hint::black_box;

        fn linear_compute_target_slot(
            blocks: &BlockStore,
            block_rects: &HashMap<u64, [f32; 4]>,
            block_doc_y: &HashMap<u64, f32>,
            cached_row_heights: &[f32],
            canvas_y: f32,
            y: f32,
        ) -> usize {
            let mut slot = 0usize;
            let mut fallback_doc_y = 48.0f32;
            for i in 0..blocks.len() {
                let est_h = cached_row_heights.get(i).copied().unwrap_or(48.0);
                if let Some(id) = blocks.id_at(i) {
                    let block_y = block_doc_y
                        .get(&id)
                        .copied()
                        .map(|dy| canvas_y + dy)
                        .or_else(|| block_rects.get(&id).map(|r| r[1]))
                        .unwrap_or(canvas_y + fallback_doc_y);
                    let block_h = block_rects.get(&id).map(|r| r[3]).unwrap_or(est_h);
                    if y > block_y + block_h * 0.5 {
                        slot = i + 1;
                    } else {
                        break;
                    }
                }
                fallback_doc_y += est_h;
            }
            slot
        }

        for n_blocks in [5_000usize, 20_000usize] {
            let mut md = String::with_capacity(n_blocks * 16);
            for i in 0..n_blocks {
                md.push_str(&format!("Paragraph {i}\n\n"));
            }
            let doc = OpenDocument::file(md, PathBuf::from("large-slot-bench.md"));
            assert_eq!(doc.blocks.len(), n_blocks);
            let total_h = *doc.cached_row_offsets.last().unwrap();
            let canvas_y = 0.0f32;
            let queries: Vec<f32> = (0..500)
                .map(|q| 48.0 + total_h * (0.75 + 0.25 * (q as f32 / 500.0)))
                .collect();

            // Verify exact agreement before timing.
            for &y in &queries {
                let expected = linear_compute_target_slot(
                    &doc.blocks,
                    &doc.block_rects,
                    &doc.block_doc_y,
                    &doc.cached_row_heights,
                    canvas_y,
                    y,
                );
                let actual = compute_target_slot(
                    &doc.blocks,
                    &doc.block_rects,
                    &doc.block_doc_y,
                    &doc.cached_row_heights,
                    &doc.cached_row_offsets,
                    canvas_y,
                    y,
                );
                assert_eq!(actual, expected);
            }

            let before_start = std::time::Instant::now();
            let mut before_sum = 0usize;
            for &y in &queries {
                before_sum += black_box(linear_compute_target_slot(
                    &doc.blocks,
                    &doc.block_rects,
                    &doc.block_doc_y,
                    &doc.cached_row_heights,
                    canvas_y,
                    black_box(y),
                ));
            }
            let before_elapsed = before_start.elapsed();

            let after_start = std::time::Instant::now();
            let mut after_sum = 0usize;
            for &y in &queries {
                after_sum += black_box(compute_target_slot(
                    &doc.blocks,
                    &doc.block_rects,
                    &doc.block_doc_y,
                    &doc.cached_row_heights,
                    &doc.cached_row_offsets,
                    canvas_y,
                    black_box(y),
                ));
            }
            let after_elapsed = after_start.elapsed();
            assert_eq!(after_sum, before_sum);

            let speedup = before_elapsed.as_secs_f64() / after_elapsed.as_secs_f64().max(1e-9);
            println!(
                "BENCH compute_target_slot ({n_blocks} blocks, {} queries): before={before_elapsed:?}, after={after_elapsed:?}, speedup={speedup:.1}x",
                queries.len()
            );
            assert!(
                after_elapsed < before_elapsed,
                "expected binary search ({after_elapsed:?}) to beat linear scan ({before_elapsed:?})"
            );
        }
    }

    #[test]
    fn table_navigation_guards_history_snapshots_to_row_appending_moves() {
        let mut rt = runtime();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(
                    "Intro paragraph\n\n| H1 | H2 | H3 |\n|:--|:--|:--|\n| r1c1 | r1c2 | r1c3 |\n| r2c1 | r2c2 | r2c3 |\n"
                        .to_owned(),
                    PathBuf::from("table-nav.md"),
                ),
            )];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);

        let table_id = open_document(&rt.state)
            .blocks
            .first_table_id()
            .expect("document has table");
        let table_total_rows = |rt: &Runtime<State>| -> usize {
            open_document(&rt.state)
                .blocks
                .with_block_by_id(
                    table_id,
                    open_document(&rt.state).focused_block,
                    |b| match b {
                        EditorBlock::Table { table, .. } => table.total_rows(),
                        _ => unreachable!(),
                    },
                )
                .unwrap()
        };
        assert_eq!(table_total_rows(&rt), 3);

        // Non-appending Tab across all cells from (0, 0) to (2, 2) must clone 0 TableEditState.
        click(&mut rt, &table::cell_key(table_id, 0, 0));
        crate::table::reset_table_clone_counters();
        let expected_tab_cells = [
            (0, 1),
            (0, 2),
            (1, 0),
            (1, 1),
            (1, 2),
            (2, 0),
            (2, 1),
            (2, 2),
        ];
        for (r, c) in expected_tab_cells {
            rt.key(KeyEvent {
                key: Key::Tab,
                mods: Mods::default(),
            });
            rt.frame(1.0 / 60.0);
            assert_eq!(
                focused_key(&rt).as_deref(),
                Some(table::cell_key(table_id, r, c).as_str())
            );
            assert_eq!(
                crate::table::table_state_clones(),
                0,
                "non-appending Tab to ({r}, {c}) must not clone TableEditState"
            );
        }
        assert_eq!(table_total_rows(&rt), 3);

        // Shift+Tab moving backwards (including row wrap) must clone 0 TableEditState.
        for (r, c) in [(2, 1), (2, 0), (1, 2)] {
            rt.key(KeyEvent {
                key: Key::Tab,
                mods: Mods {
                    shift: true,
                    ..Mods::default()
                },
            });
            rt.frame(1.0 / 60.0);
            assert_eq!(
                focused_key(&rt).as_deref(),
                Some(table::cell_key(table_id, r, c).as_str())
            );
            assert_eq!(
                crate::table::table_state_clones(),
                0,
                "Shift+Tab to ({r}, {c}) must not clone TableEditState"
            );
        }

        // Non-appending Enter moving down rows must clone 0 TableEditState.
        click(&mut rt, &table::cell_key(table_id, 0, 1));
        crate::table::reset_table_clone_counters();
        for r in [1, 2] {
            rt.key(KeyEvent {
                key: Key::Enter,
                mods: Mods::default(),
            });
            rt.frame(1.0 / 60.0);
            assert_eq!(
                focused_key(&rt).as_deref(),
                Some(table::cell_key(table_id, r, 1).as_str())
            );
            assert_eq!(
                crate::table::table_state_clones(),
                0,
                "non-appending Enter to ({r}, 1) must not clone TableEditState"
            );
        }
        assert_eq!(table_total_rows(&rt), 3);

        // Shift+Tab at (0, 0) exits table focus without cloning TableEditState.
        click(&mut rt, &table::cell_key(table_id, 0, 0));
        crate::table::reset_table_clone_counters();
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("table-toolbar").is_none());
        assert_eq!(
            crate::table::table_state_clones(),
            0,
            "Shift+Tab exit at (0, 0) must not clone TableEditState"
        );

        // Tab at final cell (total_rows - 1, col_count - 1) appends a row, records history, and undoes cleanly.
        click(&mut rt, &table::cell_key(table_id, 2, 2));
        crate::table::reset_table_clone_counters();
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(table_total_rows(&rt), 4);
        assert_eq!(
            focused_key(&rt).as_deref(),
            Some(table::cell_key(table_id, 3, 0).as_str())
        );
        assert!(crate::table::table_state_clones() > 0);
        rt.update(|s, tx| assert!(open_document_mut(s).apply_undo(tx)));
        rt.frame(1.0 / 60.0);
        assert_eq!(table_total_rows(&rt), 3);

        // Enter on last row (total_rows - 1) appends a row, records history, and undoes cleanly.
        click(&mut rt, &table::cell_key(table_id, 2, 1));
        crate::table::reset_table_clone_counters();
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(table_total_rows(&rt), 4);
        assert_eq!(
            focused_key(&rt).as_deref(),
            Some(table::cell_key(table_id, 3, 1).as_str())
        );
        assert!(crate::table::table_state_clones() > 0);
        rt.update(|s, tx| assert!(open_document_mut(s).apply_undo(tx)));
        rt.frame(1.0 / 60.0);
        assert_eq!(table_total_rows(&rt), 3);
    }

    #[test]
    fn table_inline_format_shortcuts_record_table_cell_history_with_zero_table_clones() {
        let mut rt = runtime();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(
                    "| H1 | H2 | H3 |\n|:--|:--|:--|\n| a1 | target | c1 |\n| a2 | b2 | c2 |\n"
                        .to_owned(),
                    PathBuf::from("table-fmt-shortcut.md"),
                ),
            )];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);

        let table_id = open_document(&rt.state)
            .blocks
            .first_table_id()
            .expect("document has table");
        let cell_has_mark = |rt: &Runtime<State>, mark: rune::Mark| -> bool {
            open_document(&rt.state)
                .blocks
                .with_block_by_id(
                    table_id,
                    open_document(&rt.state).focused_block,
                    |b| match b {
                        EditorBlock::Table { table, .. } => {
                            table.cell(1, 1).is_some_and(|cell| cell.has_mark(&mark))
                        }
                        _ => unreachable!(),
                    },
                )
                .unwrap_or(false)
        };

        // Focus cell (1, 1) and select its full text ("target").
        click(&mut rt, &table::cell_key(table_id, 1, 1));
        rt.key(KeyEvent {
            key: Key::Command('a'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);

        let shortcuts = [
            (
                KeyEvent {
                    key: Key::Command('b'),
                    mods: Mods {
                        cmd: true,
                        ..Mods::default()
                    },
                },
                rune::Mark::Bold,
                "Cmd+B (bold)",
            ),
            (
                KeyEvent {
                    key: Key::Command('i'),
                    mods: Mods {
                        cmd: true,
                        ..Mods::default()
                    },
                },
                rune::Mark::Italic,
                "Cmd+I (italic)",
            ),
            (
                KeyEvent {
                    key: Key::Command('e'),
                    mods: Mods {
                        cmd: true,
                        ..Mods::default()
                    },
                },
                rune::Mark::Code,
                "Cmd+E (code)",
            ),
            (
                KeyEvent {
                    key: Key::Command('x'),
                    mods: Mods {
                        cmd: true,
                        shift: true,
                        ..Mods::default()
                    },
                },
                rune::Mark::Strike,
                "Cmd+Shift+X (strikethrough)",
            ),
        ];

        crate::table::reset_table_clone_counters();
        for (idx, (ev, mark, label)) in shortcuts.iter().enumerate() {
            rt.key(ev.clone());
            rt.frame(1.0 / 60.0);
            assert_eq!(
                crate::table::table_state_clones(),
                0,
                "{label} must not clone TableEditState"
            );
            assert!(
                cell_has_mark(&rt, mark.clone()),
                "{label} must apply mark to cell (1, 1)"
            );
            assert_eq!(
                open_document(&rt.state).history.undo_len(),
                idx + 1,
                "{label} must push a non-coalescing history entry"
            );
            assert!(
                matches!(
                    open_document(&rt.state).history.top_undo_op(),
                    Some(crate::history::HistoryOp::TableCell {
                        block_id,
                        cell: (1, 1),
                        ..
                    }) if *block_id == table_id
                ),
                "{label} must record HistoryOp::TableCell for (1, 1)"
            );
        }

        // Undo each formatting step in reverse order without cloning TableEditState.
        for (_, mark, label) in shortcuts.iter().rev() {
            rt.update(|s, tx| assert!(open_document_mut(s).apply_undo(tx)));
            rt.frame(1.0 / 60.0);
            assert!(
                !cell_has_mark(&rt, mark.clone()),
                "undo of {label} must remove mark"
            );
            assert_eq!(
                crate::table::table_state_clones(),
                0,
                "undo of {label} must not clone TableEditState"
            );
        }

        // Redo each formatting step cleanly without cloning TableEditState.
        for (_, mark, label) in &shortcuts {
            rt.update(|s, tx| assert!(open_document_mut(s).apply_redo(tx)));
            rt.frame(1.0 / 60.0);
            assert!(
                cell_has_mark(&rt, mark.clone()),
                "redo of {label} must restore mark"
            );
            assert_eq!(
                crate::table::table_state_clones(),
                0,
                "redo of {label} must not clone TableEditState"
            );
        }
    }

    #[test]
    fn header_only_table_navigation_snapshots_only_when_appending_first_body_row() {
        let mut rt = runtime();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(
                    "| A | B |\n|:--|:--|\n".to_owned(),
                    PathBuf::from("header-only.md"),
                ),
            )];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);

        let table_id = open_document(&rt.state)
            .blocks
            .first_table_id()
            .expect("document has table");
        let table_total_rows = |rt: &Runtime<State>| -> usize {
            open_document(&rt.state)
                .blocks
                .with_block_by_id(
                    table_id,
                    open_document(&rt.state).focused_block,
                    |b| match b {
                        EditorBlock::Table { table, .. } => table.total_rows(),
                        _ => unreachable!(),
                    },
                )
                .unwrap()
        };
        assert_eq!(table_total_rows(&rt), 1);

        // Tab from (0, 0) to (0, 1) does not append and clones 0 tables.
        click(&mut rt, &table::cell_key(table_id, 0, 0));
        crate::table::reset_table_clone_counters();
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            focused_key(&rt).as_deref(),
            Some(table::cell_key(table_id, 0, 1).as_str())
        );
        assert_eq!(table_total_rows(&rt), 1);
        assert_eq!(crate::table::table_state_clones(), 0);

        // Tab on final header cell (0, 1) appends the first body row and restores on undo.
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(table_total_rows(&rt), 2);
        assert_eq!(
            focused_key(&rt).as_deref(),
            Some(table::cell_key(table_id, 1, 0).as_str())
        );
        assert!(crate::table::table_state_clones() > 0);
        rt.update(|s, tx| assert!(open_document_mut(s).apply_undo(tx)));
        rt.frame(1.0 / 60.0);
        assert_eq!(table_total_rows(&rt), 1);

        // Enter on any header cell (0, 0) appends the first body row and restores on undo.
        click(&mut rt, &table::cell_key(table_id, 0, 0));
        crate::table::reset_table_clone_counters();
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(table_total_rows(&rt), 2);
        assert_eq!(
            focused_key(&rt).as_deref(),
            Some(table::cell_key(table_id, 1, 0).as_str())
        );
        assert!(crate::table::table_state_clones() > 0);
        rt.update(|s, tx| assert!(open_document_mut(s).apply_undo(tx)));
        rt.frame(1.0 / 60.0);
        assert_eq!(table_total_rows(&rt), 1);
    }

    fn assert_doc_metadata_matches_full_rebuild(doc: &OpenDocument, context: &str) {
        let expected = crate::document::compute_block_metadata(&doc.blocks, doc.cached_text_scale);
        assert_eq!(
            doc.cached_headings, expected.headings,
            "cached_headings mismatch after {context}"
        );
        assert_eq!(
            doc.cached_row_keys, expected.row_keys,
            "cached_row_keys mismatch after {context}"
        );
        assert_eq!(
            doc.cached_ordered_nums, expected.ordered_nums,
            "cached_ordered_nums mismatch after {context}"
        );
        assert_eq!(
            doc.cached_code_indices, expected.code_indices,
            "cached_code_indices mismatch after {context}"
        );
        assert_eq!(
            doc.cached_row_heights, expected.row_heights,
            "cached_row_heights mismatch after {context}"
        );
        assert_eq!(
            doc.cached_row_offsets, expected.row_offsets,
            "cached_row_offsets mismatch after {context}"
        );
    }

    #[test]
    fn incremental_metadata_splice_matches_full_rebuild_across_all_structural_ops() {
        let initial = "\
# Intro

Alpha paragraph

1. First item
2. Second item

```rust
let a = 1;
```

| Col A | Col B |
| --- | --- |
| 1 | 2 |

Tail paragraph
";
        let path = temp_markdown("incremental-splice-ops", initial);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        assert_doc_metadata_matches_full_rebuild(open_document(&rt.state), "initial load");

        // 1. Enter split on "Alpha paragraph"
        let alpha_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        click(&mut rt, &format!("rich-block-{alpha_id}"));
        rt.key(KeyEvent {
            key: Key::Home,
            mods: Mods::default(),
        });
        for _ in 0..5 {
            rt.key(KeyEvent {
                key: Key::Right,
                mods: Mods::default(),
            });
        }
        let rev_before = open_document(&rt.state).structure_rev;
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_ne!(open_document(&rt.state).structure_rev, rev_before);
        assert_doc_metadata_matches_full_rebuild(open_document(&rt.state), "Enter split");

        // 2. Backspace merge on the newly split paragraph
        let split_right_id = open_document(&rt.state).blocks.id_at(2).unwrap();
        rt.update(|s, _| {
            let doc = s.active_document_mut().unwrap();
            doc.block_revs.insert(split_right_id, 7);
            doc.block_rects
                .insert(split_right_id, [0.0, 0.0, 100.0, 20.0]);
            doc.rich_field_doc_rects
                .insert(split_right_id, [0.0, 0.0, 100.0, 20.0]);
            doc.table_cell_doc_rects
                .insert(split_right_id, Default::default());
            doc.block_doc_y.insert(split_right_id, 42.0);
        });
        rt.key(KeyEvent {
            key: Key::Backspace,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        {
            let doc = open_document(&rt.state);
            assert_doc_metadata_matches_full_rebuild(doc, "Backspace merge");
            assert!(!doc.block_revs.contains_key(&split_right_id));
            assert!(!doc.block_rects.contains_key(&split_right_id));
            assert!(!doc.rich_field_doc_rects.contains_key(&split_right_id));
            assert!(!doc.table_cell_doc_rects.contains_key(&split_right_id));
            assert!(!doc.block_doc_y.contains_key(&split_right_id));
        }

        // 3. Tab indent & Backspace outdent on second numbered list item
        let second_item_id = open_document(&rt.state).blocks.id_at(3).unwrap();
        click(&mut rt, &format!("rich-block-{second_item_id}"));
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_doc_metadata_matches_full_rebuild(open_document(&rt.state), "Tab list indent");

        rt.key(KeyEvent {
            key: Key::Home,
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Backspace,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_doc_metadata_matches_full_rebuild(open_document(&rt.state), "Backspace outdent");

        // 4. Rule conversion (`---` + Enter) and Fence conversion (`` ```py `` + Enter)
        let tail_idx = open_document(&rt.state).blocks.len() - 1;
        let tail_id = open_document(&rt.state).blocks.id_at(tail_idx).unwrap();
        rt.update(|s, _| {
            let doc = s.active_document_mut().unwrap();
            if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(tail_id)
            {
                edit.text = "---".to_owned();
                edit.set_caret(3);
            }
            doc.focus_rich_block(tail_id, Some(3));
        });
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_doc_metadata_matches_full_rebuild(open_document(&rt.state), "Rule conversion");

        let after_rule_id = open_document(&rt.state)
            .blocks
            .id_at(open_document(&rt.state).blocks.len() - 1)
            .unwrap();
        rt.update(|s, _| {
            let doc = s.active_document_mut().unwrap();
            if let Some(EditorBlock::Rich { edit, .. }) =
                doc.blocks.materialize_by_id_mut(after_rule_id)
            {
                edit.text = "```py".to_owned();
                edit.set_caret(5);
            }
            doc.focus_rich_block(after_rule_id, Some(5));
        });
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_doc_metadata_matches_full_rebuild(open_document(&rt.state), "Fence conversion");

        // 5. Slash command, format change, table row add, block move, duplicate, delete, splice undo/redo
        rt.update(|s, tx| {
            let doc = s.active_document_mut().unwrap();

            // Slash command on block 1 -> Heading 2
            let b1_id = doc.blocks.id_at(1).unwrap();
            doc.apply_slash_command(
                b1_id,
                crate::slash::SlashCommand::Heading2,
                crate::i18n::Language::En,
                tx,
            );
            assert_doc_metadata_matches_full_rebuild(doc, "slash command");

            // Format change back to Paragraph
            if let Some(EditorBlock::Rich { kind, .. }) = doc.blocks.materialize_mut(1) {
                *kind = RichBlockKind::Paragraph;
            }
            doc.refresh_block_metadata();
            assert_doc_metadata_matches_full_rebuild(doc, "format change");

            // Table row add
            let table_id = doc.blocks.first_table_id().unwrap();
            if let Some(EditorBlock::Table { table, .. }) =
                doc.blocks.materialize_by_id_mut(table_id)
            {
                let cols = table.headers.len();
                table
                    .rows
                    .push((0..cols).map(|_| rune::TextEdit::new("cell")).collect());
            }
            doc.refresh_block_metadata();
            assert_doc_metadata_matches_full_rebuild(doc, "table row add");

            // Block move
            let rev_before_move = doc.structure_rev;
            doc.move_block_slot(1, 3);
            assert_ne!(doc.structure_rev, rev_before_move);
            assert_doc_metadata_matches_full_rebuild(doc, "block move");

            // Block duplicate
            doc.duplicate_editor_block(1);
            assert_doc_metadata_matches_full_rebuild(doc, "block duplicate");

            // Block delete
            doc.delete_editor_block(1);
            assert_doc_metadata_matches_full_rebuild(doc, "block delete");

            // Multi-block splice + undo + redo
            let tok = doc.begin_splice_history(1, 3);
            let new_h_id = doc.alloc_block_id();
            doc.blocks.splice_blocks(
                1,
                2,
                vec![EditorBlock::Rich {
                    id: new_h_id,
                    kind: RichBlockKind::Heading(2),
                    edit: crate::rich_md::new_rich_edit("Spliced Heading", Vec::new()),
                }],
            );
            doc.refresh_block_metadata();
            doc.mark_blocks_modified();
            doc.finish_splice_history(tok, 2);
            assert_doc_metadata_matches_full_rebuild(doc, "multi-block splice");

            assert!(doc.apply_undo(tx));
            assert_doc_metadata_matches_full_rebuild(doc, "splice undo");

            assert!(doc.apply_redo(tx));
            assert_doc_metadata_matches_full_rebuild(doc, "splice redo");
        });
    }

    #[test]
    fn incremental_metadata_splice_preserves_untouched_row_keys_and_skips_raw_rescans_at_scale_125()
    {
        let mut md = String::new();
        for i in 0..50 {
            md.push_str(&format!(
                "## Section {i}\n\nParagraph {i} with some text content.\n\n1. Item {i}a\n2. Item {i}b\n\n"
            ));
        }

        let mut doc = OpenDocument::file(md, PathBuf::from("scaled-splice.md"));
        assert_eq!(doc.blocks.len(), 200);
        assert!(doc.sync_text_scale(1.25));
        assert_doc_metadata_matches_full_rebuild(&doc, "initial scale 1.25");

        let untouched_before_idx = 10;
        let untouched_after_idx = 180;

        // 1. Enter split at index 101 (Paragraph 25)
        let split_idx = 101;
        let key_ptr_before = doc.cached_row_keys[untouched_before_idx].as_ptr();
        let key_ptr_after = doc.cached_row_keys[untouched_after_idx].as_ptr();
        doc.blocks.reset_raw_height_scan_count();

        let new_id = doc.alloc_block_id();
        if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(split_idx) {
            let (left, right) = crate::rich_md::split_rich_edit(edit, 9);
            *edit = left;
            doc.blocks.insert_block(
                split_idx + 1,
                EditorBlock::Rich {
                    id: new_id,
                    kind: RichBlockKind::Paragraph,
                    edit: right,
                },
            );
        }
        doc.refresh_block_metadata();

        assert_eq!(
            doc.cached_row_keys[untouched_before_idx].as_ptr(),
            key_ptr_before,
            "Enter split must not reallocate untouched row keys before the edit"
        );
        assert_eq!(
            doc.cached_row_keys[untouched_after_idx + 1].as_ptr(),
            key_ptr_after,
            "Enter split must not reallocate untouched row keys after the edit"
        );
        assert!(
            doc.blocks.raw_height_scan_count() <= 1,
            "Enter split rescanned {} Raw blocks at scale 1.25 (expected <= 1 for adjacent new_end)",
            doc.blocks.raw_height_scan_count()
        );
        assert_doc_metadata_matches_full_rebuild(&doc, "Enter split at scale 1.25");

        // 2. Backspace merge at index 102 back into 101
        let key_ptr_before = doc.cached_row_keys[untouched_before_idx].as_ptr();
        let key_ptr_after = doc.cached_row_keys[untouched_after_idx + 1].as_ptr();
        doc.blocks.reset_raw_height_scan_count();

        let removed = doc.blocks.remove_block_taking(split_idx + 1);
        if let (
            Some(EditorBlock::Rich { edit: left, .. }),
            Some(EditorBlock::Rich { edit: right, .. }),
        ) = (doc.blocks.materialize_mut(split_idx), removed)
        {
            crate::rich_md::merge_rich_edits(left, &right);
        }
        doc.refresh_block_metadata();

        assert_eq!(
            doc.cached_row_keys[untouched_before_idx].as_ptr(),
            key_ptr_before,
            "Backspace merge must not reallocate untouched row keys before the edit"
        );
        assert_eq!(
            doc.cached_row_keys[untouched_after_idx].as_ptr(),
            key_ptr_after,
            "Backspace merge must not reallocate untouched row keys after the edit"
        );
        assert!(
            doc.blocks.raw_height_scan_count() <= 1,
            "Backspace merge rescanned {} Raw blocks at scale 1.25 (expected <= 1)",
            doc.blocks.raw_height_scan_count()
        );
        assert_doc_metadata_matches_full_rebuild(&doc, "Backspace merge at scale 1.25");

        // 3. Tab indent at index 103 (numbered list item)
        let list_idx = 103;
        let vec_ptr_before = doc.cached_row_keys.as_ptr();
        let key_ptr_before = doc.cached_row_keys[untouched_before_idx].as_ptr();
        let key_ptr_after = doc.cached_row_keys[untouched_after_idx].as_ptr();
        doc.blocks.reset_raw_height_scan_count();

        if let Some(EditorBlock::Rich { kind, .. }) = doc.blocks.materialize_mut(list_idx)
            && let Some(lvl) = kind.list_level()
        {
            *kind = kind.with_list_level(lvl + 1);
        }
        doc.refresh_block_metadata();

        assert_eq!(
            doc.cached_row_keys.as_ptr(),
            vec_ptr_before,
            "Tab indent must update cached_row_keys in place without reallocating the Vec"
        );
        assert_eq!(
            doc.cached_row_keys[untouched_before_idx].as_ptr(),
            key_ptr_before
        );
        assert_eq!(
            doc.cached_row_keys[untouched_after_idx].as_ptr(),
            key_ptr_after
        );
        assert!(
            doc.blocks.raw_height_scan_count() <= 1,
            "Tab indent rescanned {} Raw blocks at scale 1.25 (expected <= 1)",
            doc.blocks.raw_height_scan_count()
        );
        assert_doc_metadata_matches_full_rebuild(&doc, "Tab indent at scale 1.25");
    }

    #[test]
    fn incremental_metadata_splice_edge_cases() {
        // 1. Heading collision suffixes (h2-...-0, h2-...-1, h2-...-2)
        let md = "## Dup\n\nPara\n\n## Dup\n\n```rs\nlet x = 1;\n```\n\n1. A\n2. B\n\nMiddle\n\n1. C\n2. D\n\n```rs\nlet y = 2;\n```\n";
        let mut doc = OpenDocument::file(md.to_owned(), PathBuf::from("edge-cases.md"));
        assert_doc_metadata_matches_full_rebuild(&doc, "edge cases initial");
        assert!(doc.cached_headings[0].key.ends_with("-0"));
        assert!(doc.cached_headings[1].key.ends_with("-1"));

        // Insert another "## Dup" at index 0 -> shifts existing -0/-1 to -1/-2
        let new_h = doc.alloc_block_id();
        doc.blocks.insert_block(
            0,
            EditorBlock::Rich {
                id: new_h,
                kind: RichBlockKind::Heading(2),
                edit: crate::rich_md::new_rich_edit("Dup", Vec::new()),
            },
        );
        doc.refresh_block_metadata();
        assert_eq!(doc.cached_headings.len(), 3);
        assert!(doc.cached_headings[0].key.ends_with("-0"));
        assert!(doc.cached_headings[1].key.ends_with("-1"));
        assert!(doc.cached_headings[2].key.ends_with("-2"));
        assert_doc_metadata_matches_full_rebuild(&doc, "insert colliding heading");

        // Remove first colliding heading -> shifts -1/-2 back to -0/-1
        doc.blocks.remove_block(0);
        doc.refresh_block_metadata();
        assert_eq!(doc.cached_headings.len(), 2);
        assert!(doc.cached_headings[0].key.ends_with("-0"));
        assert!(doc.cached_headings[1].key.ends_with("-1"));
        assert_doc_metadata_matches_full_rebuild(&doc, "remove colliding heading");

        // 2. Adjacent gap change at new_end: convert heading at idx 0 to paragraph (changes gap before Para at idx 1)
        if let Some(EditorBlock::Rich { kind, .. }) = doc.blocks.materialize_mut(0) {
            *kind = RichBlockKind::Paragraph;
        }
        doc.refresh_block_metadata();
        assert_doc_metadata_matches_full_rebuild(&doc, "adjacent gap change at new_end");

        // 3. Ordered list counter resets across non-list blocks:
        // Remove "Middle" (now at idx 6) so [1. A, 2. B] and [1. C, 2. D] merge into [1, 2, 3, 4]
        assert_eq!(doc.cached_ordered_nums[4], Some(1));
        assert_eq!(doc.cached_ordered_nums[5], Some(2));
        assert_eq!(doc.cached_ordered_nums[6], None);
        assert_eq!(doc.cached_ordered_nums[7], Some(1));
        assert_eq!(doc.cached_ordered_nums[8], Some(2));

        doc.blocks.remove_block(6);
        doc.refresh_block_metadata();
        assert_eq!(
            &doc.cached_ordered_nums[4..8],
            &[Some(1), Some(2), Some(3), Some(4)]
        );
        assert_doc_metadata_matches_full_rebuild(
            &doc,
            "ordered list merge across removed non-list",
        );

        // Re-insert a non-list paragraph at idx 6 -> splits back into [1, 2] and [1, 2]
        let sep_id = doc.alloc_block_id();
        doc.blocks.insert_block(
            6,
            EditorBlock::Rich {
                id: sep_id,
                kind: RichBlockKind::Paragraph,
                edit: crate::rich_md::new_rich_edit("Separator", Vec::new()),
            },
        );
        doc.refresh_block_metadata();
        assert_eq!(
            &doc.cached_ordered_nums[4..9],
            &[Some(1), Some(2), None, Some(1), Some(2)]
        );
        assert_doc_metadata_matches_full_rebuild(&doc, "ordered list split by inserted non-list");

        // 4. Code index shifts after inserting and deleting a code block
        let code_idx_first = 3;
        let code_idx_last = doc.blocks.len() - 1;
        assert_eq!(doc.cached_code_indices[code_idx_first], Some(0));
        assert_eq!(doc.cached_code_indices[code_idx_last], Some(1));

        let new_code_id = doc.alloc_block_id();
        doc.blocks.insert_block(
            0,
            EditorBlock::Code {
                id: new_code_id,
                language: Some("rs".to_owned()),
                fence: crate::blocks::FenceKind::Fenced {
                    marker: '`',
                    len: 3,
                    info: "rs".to_owned(),
                    indent: String::new(),
                },
                edit: rune::TextEdit::new("let z = 3;"),
            },
        );
        doc.refresh_block_metadata();
        assert_eq!(doc.cached_code_indices[0], Some(0));
        assert_eq!(doc.cached_code_indices[code_idx_first + 1], Some(1));
        assert_eq!(doc.cached_code_indices[code_idx_last + 1], Some(2));
        assert_doc_metadata_matches_full_rebuild(&doc, "insert code block shift");

        doc.blocks.remove_block(0);
        doc.refresh_block_metadata();
        assert_eq!(doc.cached_code_indices[code_idx_first], Some(0));
        assert_eq!(doc.cached_code_indices[code_idx_last], Some(1));
        assert_doc_metadata_matches_full_rebuild(&doc, "remove code block shift");

        // 5. refresh_single_block_metadata clears matching single-block delta
        let para_id = doc.blocks.id_at(1).unwrap();
        if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(para_id) {
            edit.text.push_str(" edited");
        }
        doc.refresh_single_block_metadata(para_id);
        assert_eq!(
            doc.blocks.take_pending_metadata_delta(),
            crate::doc_store::PendingMetadataDelta::None
        );

        // 6. clear() falls back to full rebuild cleanly
        doc.blocks.clear();
        doc.refresh_block_metadata();
        assert_doc_metadata_matches_full_rebuild(&doc, "after clear");
    }

    #[test]
    #[ignore = "run in release mode with -- --ignored --nocapture"]
    fn incremental_splice_metadata_refresh_outperforms_full_rebuild_on_large_doc() {
        let mut md = String::new();
        for i in 0..500 {
            md.push_str(&format!(
                "# Heading {i}\n\nParagraph {i} body text for benchmark.\n\n1. Numbered {i}a\n2. Numbered {i}b\n\n"
            ));
        }

        let measure = |scale: f32,
                       use_full_rebuild: bool|
         -> (std::time::Duration, std::time::Duration) {
            let mut doc = OpenDocument::file(md.clone(), PathBuf::from("large_splice_bench.md"));
            assert_eq!(doc.blocks.len(), 2000);
            if (scale - 1.0).abs() >= 1e-4 {
                doc.sync_text_scale(scale);
            }
            let target_idx = 1001; // Paragraph in the middle
            let mut samples = Vec::with_capacity(120);

            for i in 0..120 {
                if i % 2 == 0 {
                    // Simulate Enter split (materialize_mut + insert_block)
                    let new_id = doc.alloc_block_id();
                    if let Some(EditorBlock::Rich { edit, .. }) =
                        doc.blocks.materialize_mut(target_idx)
                    {
                        let (left, right) =
                            crate::rich_md::split_rich_edit(edit, 9.min(edit.text.len()));
                        *edit = left;
                        doc.blocks.insert_block(
                            target_idx + 1,
                            EditorBlock::Rich {
                                id: new_id,
                                kind: RichBlockKind::Paragraph,
                                edit: right,
                            },
                        );
                    }
                } else {
                    // Simulate Backspace merge (remove_block_taking + materialize_mut)
                    let removed = doc.blocks.remove_block_taking(target_idx + 1);
                    if let (
                        Some(EditorBlock::Rich { edit: left, .. }),
                        Some(EditorBlock::Rich { edit: right, .. }),
                    ) = (doc.blocks.materialize_mut(target_idx), removed)
                    {
                        crate::rich_md::merge_rich_edits(left, &right);
                    }
                }

                let start = std::time::Instant::now();
                if use_full_rebuild {
                    let metadata =
                        crate::document::compute_block_metadata(&doc.blocks, doc.cached_text_scale);
                    doc.apply_block_metadata(metadata);
                } else {
                    doc.refresh_block_metadata();
                }
                samples.push(start.elapsed());
            }

            samples.sort_unstable();
            let median = samples[samples.len() / 2];
            let p95 = samples[(samples.len() * 95) / 100];
            (median, p95)
        };

        for scale in [1.0f32, 1.25f32] {
            let (full_median, full_p95) = measure(scale, true);
            let (inc_median, inc_p95) = measure(scale, false);
            eprintln!(
                "2000-block splice metadata refresh (scale={scale}, 120 ops): \
                 full median={full_median:?} p95={full_p95:?} | \
                 incremental median={inc_median:?} p95={inc_p95:?}"
            );
            assert!(
                inc_median < full_median,
                "expected incremental splice refresh ({inc_median:?}) to beat full rebuild ({full_median:?}) at scale={scale}"
            );
            assert!(
                inc_p95 < full_p95,
                "expected incremental splice p95 ({inc_p95:?}) to beat full rebuild p95 ({full_p95:?}) at scale={scale}"
            );
        }
    }

    #[test]
    fn dropping_multiple_markdown_files_opens_all_tabs_in_one_batch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.json");
        let files: Vec<PathBuf> = (0..3)
            .map(|i| {
                let p = dir.path().join(format!("note-{i}.md"));
                std::fs::write(&p, format!("# Note {i}\n")).expect("write temp md");
                p
            })
            .collect();

        let mut rt = runtime();
        close_active_tab_button(&mut rt);
        rt.update(|s, _| {
            s.load_config(cfg_path.clone(), None);
        });
        rt.frame(0.0);
        let baseline_writes = rt.state.config_write_count();

        rt.drop_files(files.clone(), Some((500.0, 360.0)));
        rt.frame(0.0);
        rt.update(|s, _| s.flush_config_sync());

        assert_eq!(
            rt.state.tabs.len(),
            3,
            "all three dropped files should open; errors={:?}",
            rt.state.errors.items()
        );
        let opened_paths: Vec<PathBuf> = rt
            .state
            .tabs
            .iter()
            .filter_map(|t| {
                t.as_document()
                    .and_then(|d| d.path().map(std::path::Path::to_path_buf))
            })
            .collect();
        assert_eq!(opened_paths, files);
        assert_eq!(
            rt.state.config_write_count() - baseline_writes,
            1,
            "multi-file drop should persist session state once at batch completion"
        );
        assert!(rt.state.errors.is_empty());
    }

    #[test]
    fn dropping_image_onto_empty_tab_shows_error_without_loading_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let img_path = dir.path().join("photo.png");
        // Write invalid UTF-8 bytes to prove load_file is not invoked.
        std::fs::write(&img_path, [0x89, 0x50, 0x4E, 0x47, 0xFF, 0xFE]).expect("write png");

        let mut rt = runtime();
        close_active_tab_button(&mut rt);
        assert!(rt.find("empty-state").is_some());

        rt.drop_files(vec![img_path], Some((500.0, 360.0)));
        rt.frame(0.0);

        assert!(
            rt.state.active_document().is_none(),
            "dropping an image onto an empty tab must not open a document"
        );
        assert!(rt.find("empty-state").is_some());
        assert!(rt.find("error-bar").is_some());
        assert_eq!(
            rt.state
                .errors
                .items()
                .last()
                .map(|item| crate::i18n::app_error_message(
                    rt.state.appearance.language,
                    &item.error
                )),
            Some(
                crate::i18n::strings(rt.state.appearance.language)
                    .drop_image_open_doc_first
                    .to_owned()
            )
        );
    }

    fn empty_runtime() -> Runtime<State> {
        settings::register_bundled_fonts();
        let env = Env {
            system_dark: false,
            scale: 2.0,
        };
        let mut rt = Runtime::new(State::default(), view, DEFAULT_WINDOW_SIZE, env);
        rt.set_font_families(settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT);
        rt.frame(0.0);
        rt
    }

    #[test]
    fn per_window_sidebar_and_folder_tree_swap_cleanly_in_window_slot() {
        let tmp_a = tempfile::tempdir().unwrap();
        let tmp_b = tempfile::tempdir().unwrap();
        std::fs::write(tmp_a.path().join("a.md"), "# A\n").unwrap();
        std::fs::write(tmp_b.path().join("b.md"), "# B\n").unwrap();

        let mut state = State::default();
        state.open_folder(tmp_a.path());
        state.folder_scan_worker.flush();
        assert!(state.apply_completed_folder_scans());
        assert!(state.sidebar_open);
        assert_eq!(state.folder_tree.root.as_deref(), Some(tmp_a.path()));

        // Switch to secondary window: starts with closed sidebar and no folder root.
        state.window_meta.insert(
            "win-2".to_owned(),
            crate::windows::WindowMeta {
                open: true,
                ..Default::default()
            },
        );
        state.swap_loaded_window("win-2");
        assert!(!state.sidebar_open);
        assert!(state.folder_tree.root.is_none());

        state.open_folder(tmp_b.path());
        state.folder_scan_worker.flush();
        assert!(state.apply_completed_folder_scans());
        assert!(state.sidebar_open);
        assert_eq!(state.folder_tree.root.as_deref(), Some(tmp_b.path()));

        // Swapping back to primary window restores window A's sidebar and folder root.
        state.swap_loaded_window(crate::windows::PRIMARY_WINDOW_KEY);
        assert!(state.sidebar_open);
        assert_eq!(state.folder_tree.root.as_deref(), Some(tmp_a.path()));
        assert_eq!(state.folder_tree.flat_rows.len(), 1);
        assert_eq!(state.folder_tree.flat_rows[0].name, "a.md");

        // Swapping back to win-2 restores window B's folder root.
        state.swap_loaded_window("win-2");
        assert!(state.sidebar_open);
        assert_eq!(state.folder_tree.root.as_deref(), Some(tmp_b.path()));
        assert_eq!(state.folder_tree.flat_rows.len(), 1);
        assert_eq!(state.folder_tree.flat_rows[0].name, "b.md");
    }

    #[test]
    fn dual_mode_sidebar_auto_loads_parent_folder_preserves_width_and_opens_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let sub = root.join("guides");
        std::fs::create_dir(&sub).unwrap();
        let f1 = root.join("intro.md");
        let f2 = root.join("second.md");
        let f3 = sub.join("deep.md");
        std::fs::write(&f1, "# Intro\n\nBody\n").unwrap();
        std::fs::write(&f2, "# Second\n\nBody\n").unwrap();
        std::fs::write(&f3, "# Deep\n\nBody\n").unwrap();

        let mut rt = empty_runtime();
        rt.update(|s, _| {
            load_file(s, &f1);
        });
        rt.state.folder_scan_worker.flush();
        rt.update(|s, _| {
            s.apply_completed_folder_scans();
        });
        rt.frame(1.0 / 60.0);

        // Opening a file auto-populates its parent directory when unpinned.
        assert!(!rt.state.folder_tree.pinned);
        assert_eq!(
            rt.state.folder_tree.root_canonical,
            std::fs::canonicalize(root).ok()
        );

        // Toggle sidebar open via ToggleSidebar shortcut (mod+shift+b) and widen it.
        let toggle_ev = KeyEvent {
            key: Key::Command('b'),
            mods: Mods {
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        };
        assert!(dispatch_key(&mut rt, toggle_ev.clone()));
        assert!(rt.state.sidebar_open);
        rt.update(|s, _| {
            s.outline_width = 300.0;
        });
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }

        // Switch to Files mode via sidebar tab button: sidebar width is preserved.
        click(&mut rt, "sidebar-tab-files");
        assert_eq!(
            rt.state.sidebar_mode,
            crate::folder_tree::SidebarMode::Files
        );
        assert_eq!(rt.state.outline_width, 300.0);
        assert!(rt.find("files-tree-list").is_some());

        // Click second.md in the tree: opens it in a tab.
        let second_key = format!(
            "tree-file-{}",
            rt.state
                .folder_tree
                .root
                .as_ref()
                .unwrap()
                .join("second.md")
                .to_string_lossy()
        );
        click(&mut rt, &second_key);
        assert_eq!(rt.state.tabs.len(), 2);
        assert_eq!(
            open_document(&rt.state).path().and_then(|p| p.file_name()),
            Some(std::ffi::OsStr::new("second.md"))
        );

        // Clicking intro.md again focuses the existing tab instead of duplicating it.
        let intro_key = format!(
            "tree-file-{}",
            rt.state
                .folder_tree
                .root
                .as_ref()
                .unwrap()
                .join("intro.md")
                .to_string_lossy()
        );
        click(&mut rt, &intro_key);
        assert_eq!(rt.state.tabs.len(), 2);
        assert_eq!(
            open_document(&rt.state).path().and_then(|p| p.file_name()),
            Some(std::ffi::OsStr::new("intro.md"))
        );

        // Switch back to Outline mode: width stays 300.0 and headings render.
        click(&mut rt, "sidebar-tab-outline");
        assert_eq!(
            rt.state.sidebar_mode,
            crate::folder_tree::SidebarMode::Outline
        );
        assert_eq!(rt.state.outline_width, 300.0);

        // Toggle sidebar closed via shortcut.
        assert!(dispatch_key(&mut rt, toggle_ev));
        assert!(!rt.state.sidebar_open);
    }

    #[test]
    fn sidebar_works_on_empty_tab_and_open_initial_paths_opens_directory() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("hello.md"), "# Hello\n").unwrap();

        let mut rt = empty_runtime();
        assert!(rt.find("open-folder-button").is_some());
        assert!(rt.find("outline-toggle").is_some());

        // Toggling sidebar on an empty tab opens it cleanly.
        click(&mut rt, "outline-toggle");
        assert!(rt.state.sidebar_open);
        assert!(rt.find("outline-panel").is_some());

        // Opening a directory via open_initial_paths pins it and switches to Files mode.
        rt.update(|s, _| {
            open_initial_paths(s, &[tmp.path().to_path_buf()]);
        });
        rt.state.folder_scan_worker.flush();
        rt.update(|s, _| {
            s.apply_completed_folder_scans();
        });
        rt.frame(1.0 / 60.0);

        assert!(rt.state.sidebar_open);
        assert!(rt.state.folder_tree.pinned);
        assert_eq!(
            rt.state.sidebar_mode,
            crate::folder_tree::SidebarMode::Files
        );
        assert_eq!(rt.state.folder_tree.flat_rows.len(), 1);
        assert_eq!(rt.state.folder_tree.flat_rows[0].name, "hello.md");

        // Creating a new file in the root folder creates untitled.md and opens it in a tab.
        click(&mut rt, "files-new-file");
        rt.state.folder_scan_worker.flush();
        rt.update(|s, _| {
            s.apply_completed_folder_scans();
        });
        rt.frame(1.0 / 60.0);
        assert!(tmp.path().join("untitled.md").exists());
        assert_eq!(
            open_document(&rt.state).path().and_then(|p| p.file_name()),
            Some(std::ffi::OsStr::new("untitled.md"))
        );

        // Refresh on window focus picks up externally created files.
        std::fs::write(tmp.path().join("external.md"), "# Ext\n").unwrap();
        rt.update(|s, tx| {
            crate::windows::handle_window_focus(s, true, tx);
        });
        rt.state.folder_scan_worker.flush();
        rt.update(|s, _| {
            s.apply_completed_folder_scans();
        });
        assert!(
            rt.state
                .folder_tree
                .flat_rows
                .iter()
                .any(|r| r.name == "external.md")
        );
    }

    fn assert_doc_synced_to_scale(doc: &OpenDocument, expected_scale: f32) {
        assert!(
            (doc.cached_text_scale - expected_scale).abs() < 1e-4,
            "expected cached_text_scale={expected_scale}, got {}",
            doc.cached_text_scale
        );
        let expected_heights = doc.blocks.all_row_heights(expected_scale);
        assert_eq!(doc.cached_row_heights, expected_heights);
        assert_eq!(doc.cached_row_offsets.len(), expected_heights.len() + 1);
        let mut acc = 0.0f32;
        for (i, &h) in expected_heights.iter().enumerate() {
            assert!(
                (doc.cached_row_offsets[i] - acc).abs() < 1e-2,
                "offset mismatch at {i}: got {}, expected {acc}",
                doc.cached_row_offsets[i]
            );
            acc += h;
        }
        assert!(
            (doc.cached_row_offsets[expected_heights.len()] - acc).abs() < 1e-2,
            "final offset mismatch: got {}, expected {acc}",
            doc.cached_row_offsets[expected_heights.len()]
        );
    }

    #[test]
    fn zoom_syncs_only_active_preview_tab_across_tabs_and_windows() {
        let md = generate_markdown_of_size(64 * 1024);
        let mut state = State::default();

        // Populate 4 Preview tabs in primary window.
        for i in 0..4 {
            let doc = OpenDocument::new_with_text_scale(
                md.clone(),
                DocumentOrigin::File(PathBuf::from(format!("primary-{i}.md"))),
                1.0,
            );
            assert_eq!(doc.mode, DocumentMode::Preview);
            state.open_document_in_tab(doc);
        }
        assert_eq!(state.tabs.len(), 4);
        assert_eq!(state.active, 3);

        // Populate 3 Preview tabs in a secondary window.
        let mut other_tabs = Vec::new();
        for i in 0..3 {
            let id = state.alloc_tab_id();
            let doc = OpenDocument::new_with_text_scale(
                md.clone(),
                DocumentOrigin::File(PathBuf::from(format!("win1-{i}.md"))),
                1.0,
            );
            assert_eq!(doc.mode, DocumentMode::Preview);
            other_tabs.push(Tab::document(id, doc));
        }
        state.other_windows.insert(
            "win-1".to_owned(),
            crate::windows::WindowSlot::with_tabs(other_tabs, 0),
        );

        let before_set = crate::doc_store::block_store_all_row_heights_count_on_current_thread();
        assert!(state.set_text_scale(1.25));
        let after_set = crate::doc_store::block_store_all_row_heights_count_on_current_thread();
        assert_eq!(
            after_set - before_set,
            1,
            "set_text_scale must recompute row heights only for the active Preview tab"
        );

        let before_zoom = crate::doc_store::block_store_all_row_heights_count_on_current_thread();
        assert!(state.zoom_in());
        let after_zoom = crate::doc_store::block_store_all_row_heights_count_on_current_thread();
        assert_eq!(
            after_zoom - before_zoom,
            1,
            "zoom_in must recompute row heights only for the active Preview tab"
        );

        let expected_active = state.effective_text_scale();
        assert!(
            (state
                .active_document()
                .expect("active doc")
                .cached_text_scale
                - expected_active)
                .abs()
                < 1e-4
        );
        for (i, tab) in state.tabs.iter().enumerate() {
            if i != state.active {
                let doc = tab.as_document().expect("hidden doc");
                assert!(
                    (doc.cached_text_scale - 1.0).abs() < 1e-4,
                    "hidden tab {i} should stay at old scale until activated"
                );
            }
        }
        for tab in &state.other_windows["win-1"].tabs {
            let doc = tab.as_document().expect("other window doc");
            assert!(
                (doc.cached_text_scale - 1.0).abs() < 1e-4,
                "secondary window tab should stay at old scale until focused"
            );
        }

        // Source-mode active tab must not call all_row_heights on zoom.
        state.active_document_mut().expect("active doc").mode = DocumentMode::Source;
        let before_source_zoom =
            crate::doc_store::block_store_all_row_heights_count_on_current_thread();
        assert!(state.zoom_in());
        assert_eq!(
            crate::doc_store::block_store_all_row_heights_count_on_current_thread(),
            before_source_zoom,
            "Source-mode active tab must not recompute Preview row heights on zoom"
        );
    }

    #[test]
    fn dropping_mixed_files_handles_both_sets_without_silent_discard() {
        let dir = tempfile::tempdir().expect("tempdir");
        let doc_a = dir.path().join("alpha.md");
        let doc_b = dir.path().join("beta.md");
        let img = dir.path().join("diagram.png");
        std::fs::write(&doc_a, "# Alpha\n").expect("write alpha");
        std::fs::write(&doc_b, "# Beta\n").expect("write beta");
        std::fs::write(&img, [0x89, 0x50, 0x4E, 0x47]).expect("write png");

        // 1. Mixed drop on an empty tab opens documents and reports that images were not inserted.
        let mut rt = runtime();
        close_active_tab_button(&mut rt);
        rt.drop_files(vec![doc_a.clone(), img.clone()], Some((500.0, 360.0)));
        rt.frame(0.0);

        assert_eq!(
            rt.state
                .active_document()
                .and_then(|d| d.path().map(std::path::Path::to_path_buf)),
            Some(doc_a.clone())
        );
        assert!(rt.find("error-bar").is_some());
        assert_eq!(
            rt.state
                .errors
                .items()
                .last()
                .map(|item| crate::i18n::app_error_message(
                    rt.state.appearance.language,
                    &item.error
                )),
            Some(
                crate::i18n::strings(rt.state.appearance.language)
                    .drop_mixed_images_skipped
                    .to_owned()
            )
        );

        // 2. Mixed drop on an open document embeds the image in the current doc AND opens the new doc.
        rt.drop_files(vec![doc_b.clone(), img], Some((500.0, 360.0)));
        rt.frame(0.0);

        assert_eq!(rt.state.tabs.len(), 2);
        let alpha_md = rt.state.tabs[0]
            .as_document()
            .expect("alpha doc")
            .markdown_text();
        assert!(
            alpha_md.contains("![diagram](diagram.png)"),
            "expected image embedded in previously active document, got: {alpha_md}"
        );
        assert_eq!(
            rt.state
                .active_document()
                .and_then(|d| d.path().map(std::path::Path::to_path_buf)),
            Some(doc_b)
        );
        assert!(rt.state.errors.is_empty());
    }

    #[test]
    fn hovering_files_over_open_document_renders_root_drop_overlay_without_blocking_drop() {
        let dir = tempfile::tempdir().expect("tempdir");
        let doc_path = dir.path().join("open.md");
        let img_path = dir.path().join("shot.png");
        std::fs::write(&doc_path, "Hello\n").expect("write md");
        std::fs::write(&img_path, [0x89, 0x50, 0x4E, 0x47]).expect("write png");

        let mut rt = runtime();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file("Hello\n".to_owned(), doc_path.clone()),
            )];
            s.active = 0;
        });
        rt.frame(0.0);

        let block_id = open_document(&rt.state).blocks.id_at(0).unwrap();
        click(&mut rt, &format!("rich-block-{block_id}"));
        rt.frame(0.0);
        assert_eq!(open_document(&rt.state).focused_block, Some(block_id));
        assert!(rt.find("drop-indicator").is_none());

        // Simulate OS drag hover over the open document.
        rt.update(|s, _| s.drag_over = true);
        rt.frame(0.0);
        assert!(
            rt.find("drop-indicator").is_some(),
            "hovering files over an open document must render the root drop-indicator overlay"
        );
        assert_eq!(
            open_document(&rt.state).focused_block,
            Some(block_id),
            "root drop overlay must not steal focus from the editor"
        );

        // Dropping while the overlay is visible must still reach the window handler and clear drag_over.
        rt.drop_files(vec![img_path], Some((500.0, 360.0)));
        rt.frame(0.0);
        assert!(!rt.state.drag_over);
        assert!(rt.find("drop-indicator").is_none());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("![shot](shot.png)")
        );
    }

    #[test]
    fn open_folder_and_toggle_sidebar_shortcuts_dispatch_and_handle_missing_root() {
        let mut rt = empty_runtime();
        // OpenFolder shortcut (mod+alt+o) is handled by handle_key.
        let open_folder_ev = KeyEvent {
            key: Key::Command('o'),
            mods: Mods {
                cmd: cfg!(target_os = "macos"),
                ctrl: !cfg!(target_os = "macos"),
                alt: true,
                ..Mods::default()
            },
        };
        assert!(dispatch_key(&mut rt, open_folder_ev));

        // Opening a non-existent folder shows inline status error without panicking.
        let missing = std::env::temp_dir().join("mdx-definitely-missing-folder-999999");
        rt.update(|s, _| {
            s.open_folder(&missing);
        });
        rt.state.folder_scan_worker.flush();
        rt.update(|s, _| {
            s.apply_completed_folder_scans();
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.folder_tree.status_error.is_some());
        assert!(rt.find("files-root-error").is_some());
    }

    #[test]
    fn zoom_and_apply_loaded_config_use_effective_text_scale_under_system_scaling() {
        let md = generate_markdown_of_size(64 * 1024);
        let mut rt = Runtime::new(
            State::default(),
            view,
            DEFAULT_WINDOW_SIZE,
            Env {
                system_dark: false,
                scale: 1.0,
            },
        );
        rt.set_system_text_scale(1.25);
        rt.frame(1.0 / 60.0);

        rt.update(|s, _| {
            let eff = s.effective_text_scale();
            assert!((eff - 1.25).abs() < 1e-4);
            let doc = OpenDocument::new_with_text_scale(
                md.clone(),
                DocumentOrigin::File(PathBuf::from("system-scale.md")),
                eff,
            );
            assert_eq!(doc.mode, DocumentMode::Preview);
            s.open_document_in_tab(doc);
        });
        rt.frame(1.0 / 60.0);

        // 1. zoom_in + preview layout under system_text_scale = 1.25 recomputes row heights once.
        let before_zoom = crate::doc_store::block_store_all_row_heights_count_on_current_thread();
        rt.update(|s, _| {
            assert!(s.zoom_in());
        });
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        let after_zoom = crate::doc_store::block_store_all_row_heights_count_on_current_thread();
        assert!(
            after_zoom - before_zoom <= 1,
            "zoom_in + preview frame under system_text_scale=1.25 must run all_row_heights at most once, ran {}",
            after_zoom - before_zoom
        );
        let expected_after_zoom = rt.state.effective_text_scale();
        assert!(
            (rt.state
                .active_document()
                .expect("active doc")
                .cached_text_scale
                - expected_after_zoom)
                .abs()
                < 1e-4
        );

        // 2. apply_loaded_config + preview layout under system_text_scale = 1.25 recomputes once.
        let cfg = crate::settings::PersistedConfig {
            text_scale: 1.5,
            ..Default::default()
        };
        let before_cfg = crate::doc_store::block_store_all_row_heights_count_on_current_thread();
        rt.update(|s, tx| {
            s.apply_loaded_config(
                std::env::temp_dir().join("mdx-test-scale-config.toml"),
                crate::settings::ConfigLoadOutcome::Loaded(Box::new(cfg.clone())),
                Some(tx),
            );
        });
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        let after_cfg = crate::doc_store::block_store_all_row_heights_count_on_current_thread();
        assert!(
            after_cfg - before_cfg <= 1,
            "apply_loaded_config + preview frame under system_text_scale=1.25 must run all_row_heights at most once, ran {}",
            after_cfg - before_cfg
        );
        let expected_after_cfg = rt.state.effective_text_scale();
        assert!((expected_after_cfg - 1.875).abs() < 1e-4);
        assert!(
            (rt.state
                .active_document()
                .expect("active doc")
                .cached_text_scale
                - expected_after_cfg)
                .abs()
                < 1e-4
        );
    }

    #[test]
    fn lazy_tab_and_window_activation_syncs_cached_scale_heights_and_offsets() {
        let md = generate_markdown_of_size(64 * 1024);
        let mut state = State::default();
        state.set_system_text_scale(1.25);

        // Open 3 Preview tabs in primary window at initial scale 1.0.
        for i in 0..3 {
            let doc = OpenDocument::new_with_text_scale(
                md.clone(),
                DocumentOrigin::File(PathBuf::from(format!("lazy-primary-{i}.md"))),
                1.0,
            );
            assert_eq!(doc.mode, DocumentMode::Preview);
            state.open_document_in_tab(doc);
        }
        // Reset tabs 0 and 1 back to 1.0 to simulate tabs created before system scaling or zoom.
        for i in 0..2 {
            state.tabs[i]
                .as_document_mut()
                .expect("doc")
                .sync_text_scale(1.0);
        }

        // Open 2 Preview tabs in a secondary window at scale 1.0.
        let mut win1_tabs = Vec::new();
        for i in 0..2 {
            let id = state.alloc_tab_id();
            let doc = OpenDocument::new_with_text_scale(
                md.clone(),
                DocumentOrigin::File(PathBuf::from(format!("lazy-win1-{i}.md"))),
                1.0,
            );
            assert_eq!(doc.mode, DocumentMode::Preview);
            win1_tabs.push(Tab::document(id, doc));
        }
        state.other_windows.insert(
            "win-1".to_owned(),
            crate::windows::WindowSlot::with_tabs(win1_tabs, 0),
        );

        assert!(state.set_text_scale(1.5));
        let effective = state.effective_text_scale();
        assert!((effective - 1.875).abs() < 1e-4);

        // 1. select_tab_by_id syncs newly selected hidden tab.
        let tab0_key = state.tabs[0].key_id();
        state.select_tab_by_id(&tab0_key);
        assert_doc_synced_to_scale(state.active_document().expect("tab 0"), effective);

        // 2. close_tab_by_id exposes hidden tab 1 and syncs it.
        state.close_tab_by_id(&tab0_key);
        assert_doc_synced_to_scale(state.active_document().expect("tab 1"), effective);

        // 3. swap_loaded_window syncs incoming window's active tab, leaving its hidden tab lazy.
        state.swap_loaded_window("win-1");
        assert_doc_synced_to_scale(state.active_document().expect("win-1 active"), effective);
        let win1_hidden = state.tabs[1].as_document().expect("win-1 hidden");
        assert!(
            (win1_hidden.cached_text_scale - 1.0).abs() < 1e-4,
            "secondary window hidden tab should remain unsynced until selected"
        );
    }

    #[test]
    fn background_hidden_tab_reload_adopts_effective_text_scale_without_ui_rescan() {
        let dir =
            std::env::temp_dir().join(format!("mdx-lazy-bg-reload-scale-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path0 = dir.join("tab0.md");
        let path1 = dir.join("tab1.md");
        let md = generate_markdown_of_size(64 * 1024);
        std::fs::write(&path0, &md).expect("write tab0");
        std::fs::write(&path1, &md).expect("write tab1");

        let mut state = State {
            force_async_doc_io: true,
            ..Default::default()
        };
        let mut tx = Tx::default();

        load_file(&mut state, &path0);
        state.doc_io_worker.flush();
        assert!(state.apply_completed_document_io(&mut tx));

        load_file(&mut state, &path1);
        state.doc_io_worker.flush();
        assert!(state.apply_completed_document_io(&mut tx));

        let tab0_key = state.tabs[0].key_id();
        let tab1_id = state.tabs[1].id;
        state.select_tab_by_id(&tab0_key);

        // Zoom while tab 1 is hidden: tab 0 syncs to 1.5, tab 1 stays at 1.0.
        assert!(state.set_text_scale(1.5));
        assert!(
            (state.tabs[1]
                .as_document()
                .expect("hidden tab 1")
                .cached_text_scale
                - 1.0)
                .abs()
                < 1e-4
        );

        // Reload hidden tab 1 from disk; worker should compute metadata at effective scale 1.5.
        std::fs::write(&path1, format!("{md}\n\n## Reloaded\n\nBody.\n")).expect("update tab1");
        assert!(reload_tab_from_disk_force(&mut state, tab1_id, &mut tx));
        state.doc_io_worker.flush();

        let heights_before =
            crate::doc_store::block_store_all_row_heights_count_on_current_thread();
        assert!(state.apply_completed_document_io(&mut tx));
        assert_eq!(
            crate::doc_store::block_store_all_row_heights_count_on_current_thread(),
            heights_before,
            "background reload at current effective scale must not rescan row heights on UI thread"
        );
        let tab1_doc = state.tabs[1].as_document().expect("reloaded hidden tab 1");
        assert_doc_synced_to_scale(tab1_doc, 1.5);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "repeatable performance benchmark; run with --ignored --nocapture"]
    fn zoom_ten_large_tabs_across_two_windows_benchmark() {
        let md = generate_markdown_of_size(256 * 1024);

        let build_state = || {
            let mut state = State::default();
            for i in 0..5 {
                let doc = OpenDocument::new_with_text_scale(
                    md.clone(),
                    DocumentOrigin::File(PathBuf::from(format!("bench-primary-{i}.md"))),
                    1.0,
                );
                assert_eq!(doc.mode, DocumentMode::Preview);
                state.open_document_in_tab(doc);
            }
            let mut other_tabs = Vec::new();
            for i in 0..5 {
                let id = state.alloc_tab_id();
                let doc = OpenDocument::new_with_text_scale(
                    md.clone(),
                    DocumentOrigin::File(PathBuf::from(format!("bench-win1-{i}.md"))),
                    1.0,
                );
                assert_eq!(doc.mode, DocumentMode::Preview);
                other_tabs.push(Tab::document(id, doc));
            }
            state.other_windows.insert(
                "win-1".to_owned(),
                crate::windows::WindowSlot::with_tabs(other_tabs, 0),
            );
            state
        };

        // Baseline (BEFORE): eager all-tab, all-window sync_text_scale(1.25).
        let mut eager_state = build_state();
        let t_eager = std::time::Instant::now();
        for tab in &mut eager_state.tabs {
            if let Some(doc) = tab.as_document_mut() {
                doc.sync_text_scale(1.25);
            }
        }
        for slot in eager_state.other_windows.values_mut() {
            for tab in &mut slot.tabs {
                if let Some(doc) = tab.as_document_mut() {
                    doc.sync_text_scale(1.25);
                }
            }
        }
        let eager_elapsed = t_eager.elapsed();

        // Optimized (AFTER): lazy active-tab-only set_text_scale(1.25).
        let mut lazy_state = build_state();
        let heights_before =
            crate::doc_store::block_store_all_row_heights_count_on_current_thread();
        let t_lazy = std::time::Instant::now();
        assert!(lazy_state.set_text_scale(1.25));
        let lazy_elapsed = t_lazy.elapsed();
        let heights_after = crate::doc_store::block_store_all_row_heights_count_on_current_thread();

        assert_eq!(heights_after - heights_before, 1);
        eprintln!(
            "BENCH ZOOM (10 x 256KiB tabs across 2 windows, scale=1.25): eager={:.3}ms lazy={:.3}ms speedup={:.2}x",
            eager_elapsed.as_secs_f64() * 1000.0,
            lazy_elapsed.as_secs_f64() * 1000.0,
            eager_elapsed.as_secs_f64() / lazy_elapsed.as_secs_f64().max(1e-9),
        );
    }

    #[test]
    fn slash_menu_closes_on_second_slash_and_resets_selection() {
        let path = temp_markdown("slash-path-close", "# Top\n\nBody.\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        click_block_add(&mut rt, 0);
        rt.key(KeyEvent {
            key: Key::Text("/".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("slash-menu").is_some());

        rt.key(KeyEvent {
            key: Key::Down,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(open_document(&rt.state).slash_selected, 1);

        rt.key(KeyEvent {
            key: Key::Text("usr".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("slash-menu").is_some());

        rt.key(KeyEvent {
            key: Key::Text("/".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("slash-menu").is_none());
        assert_eq!(open_document(&rt.state).slash_selected, 0);

        rt.key(KeyEvent {
            key: Key::Text("local/bin".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("slash-menu").is_none());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("/usr/local/bin")
        );
    }

    #[test]
    fn dropping_image_on_code_rule_and_html_blocks_inserts_paragraph_after_with_undo() {
        let dir = tempfile::tempdir().expect("tempdir");
        let doc_path = dir.path().join("blocks.md");
        let img_path = dir.path().join("pic.png");
        std::fs::write(&img_path, [0x89, 0x50, 0x4E, 0x47]).expect("write png");

        let cases = [
            ("code", "```rust\nlet x = 1;\n```\n\nAfter\n"),
            ("rule", "---\n\nAfter\n"),
            ("html", "<div>hello</div>\n\nAfter\n"),
        ];

        for (label, initial_md) in cases {
            let mut rt = runtime();
            rt.update(|s, _| {
                s.tabs = vec![Tab::document(
                    1,
                    OpenDocument::file(initial_md.to_owned(), doc_path.clone()),
                )];
                s.active = 0;
            });
            rt.frame(0.0);

            let first_id = open_document(&rt.state).blocks.id_at(0).expect(label);
            let before_len = open_document(&rt.state).blocks.len();
            let before_md = open_document(&rt.state).markdown_text();

            rt.update(|s, _| {
                s.active_document_mut().unwrap().focused_block = Some(first_id);
            });
            rt.frame(0.0);

            rt.drop_files(vec![img_path.clone()], Some((500.0, 360.0)));
            rt.frame(0.0);

            let doc = open_document(&rt.state);
            assert_eq!(
                doc.blocks.len(),
                before_len + 1,
                "{label}: dropping image should insert a new paragraph block"
            );
            let inserted_id = doc.blocks.id_at(1).expect("inserted block at index 1");
            assert_eq!(
                doc.focused_block,
                Some(inserted_id),
                "{label}: focus should move to the inserted image paragraph"
            );
            let inserted_md = doc.markdown_text();
            assert!(
                inserted_md.contains("![pic](pic.png)"),
                "{label}: expected image markdown in document, got: {inserted_md}"
            );
            let pic_pos = inserted_md.find("![pic](pic.png)").unwrap();
            let after_pos = inserted_md.find("After").unwrap();
            assert!(
                pic_pos < after_pos,
                "{label}: image paragraph must be inserted immediately after focused block, before 'After'"
            );

            // Undo must cleanly remove the inserted paragraph.
            dispatch_key(
                &mut rt,
                KeyEvent {
                    key: Key::Text("z".into()),
                    mods: Mods {
                        cmd: true,
                        ..Mods::default()
                    },
                },
            );
            assert_eq!(
                open_document(&rt.state).blocks.len(),
                before_len,
                "{label}: undo should remove inserted image paragraph"
            );
            assert_eq!(
                open_document(&rt.state).markdown_text(),
                before_md,
                "{label}: undo should restore original markdown"
            );
        }
    }

    #[test]
    fn slash_menu_escape_dismissal_stays_sticky_until_slash_deleted_or_focus_leaves() {
        let path = temp_markdown("slash-sticky-escape", "# Top\n\nBody.\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        click_block_add(&mut rt, 0);
        let para_id = open_document(&rt.state)
            .focused_block
            .expect("focused para");

        rt.key(KeyEvent {
            key: Key::Text("/note".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("slash-menu").is_some());

        // Press Escape to dismiss.
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("slash-menu").is_none());
        assert_eq!(
            open_document(&rt.state).slash_dismissed_block,
            Some(para_id)
        );

        // Typing more characters keeps the slash menu closed.
        rt.key(KeyEvent {
            key: Key::Text("s".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("slash-menu").is_none());
        assert_eq!(
            open_document(&rt.state).slash_dismissed_block,
            Some(para_id)
        );

        // Deleting back past the leading '/' clears dismissal so a new '/' reopens the menu.
        for _ in 0..6 {
            rt.key(KeyEvent {
                key: Key::Backspace,
                mods: Mods::default(),
            });
        }
        rt.frame(0.0);
        assert_eq!(open_document(&rt.state).slash_dismissed_block, None);

        rt.key(KeyEvent {
            key: Key::Text("/note".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("slash-menu").is_some());

        // Dismiss again, then move focus to another block; dismissal must clear.
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(
            open_document(&rt.state).slash_dismissed_block,
            Some(para_id)
        );

        let other_id = open_document(&rt.state)
            .blocks
            .id_at(2)
            .expect("body block id");
        let other_key = format!("rich-block-{other_id}");
        rt.click(&other_key);
        rt.frame(0.0);
        assert_eq!(open_document(&rt.state).focused_block, Some(other_id));
        assert_eq!(open_document(&rt.state).slash_dismissed_block, None);
    }

    #[test]
    fn slash_menu_does_not_open_on_non_paragraph_rich_blocks() {
        let md = "# Heading\n\n- Bullet\n\n1. Numbered\n\n- [ ] Task\n\n> Quote\n";
        let path = temp_markdown("slash-non-para", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        let block_ids: Vec<u64> = {
            let doc = open_document(&rt.state);
            (0..doc.blocks.len())
                .filter_map(|i| doc.blocks.id_at(i))
                .collect()
        };
        assert_eq!(block_ids.len(), 5);

        for bid in block_ids {
            let key = format!("rich-block-{bid}");
            rt.click(&key);
            rt.update(|s, _| {
                let doc = s.active_document_mut().unwrap();
                if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(bid)
                {
                    edit.text.clear();
                    edit.set_caret(0);
                }
            });
            rt.frame(0.0);
            rt.key(KeyEvent {
                key: Key::Text("/".into()),
                mods: Mods::default(),
            });
            rt.frame(0.0);
            let starts_with_slash = open_document(&rt.state)
                .blocks
                .with_block_by_id(bid, Some(bid), |b| {
                    b.rich_edit().is_some_and(|e| e.text == "/")
                })
                .unwrap_or(false);
            assert!(
                starts_with_slash,
                "expected '/' to be inserted at start of block {bid}"
            );
            assert!(
                rt.find("slash-menu").is_none(),
                "slash menu should not open on non-paragraph block {bid}"
            );
        }
    }

    #[test]
    fn stale_clipboard_image_save_cleans_up_orphaned_png_and_notifies_user() {
        // 1. Target tab closed while image_save_worker is saving the PNG.
        {
            let dir = tempfile::tempdir().expect("tempdir");
            let doc_path = dir.path().join("closed-tab.md");
            let mut rt = runtime();
            rt.update(|s, _| {
                s.tabs = vec![Tab::document(
                    1,
                    OpenDocument::file("Hello\n".to_owned(), doc_path.clone()),
                )];
                s.active = 0;
                s.image_save_worker
                    .set_artificial_delay(Some(std::time::Duration::from_millis(60)));
            });
            rt.frame(1.0 / 60.0);

            let block_id = open_document(&rt.state).blocks.id_at(0).unwrap();
            click(&mut rt, &format!("rich-block-{block_id}"));
            rt.frame(1.0 / 60.0);

            rt.paste_content(
                rune::ClipboardContent::new("").with_image(synthetic_clipboard_png(512)),
            );
            rt.frame(1.0 / 60.0);

            // Close the tab before the background save completes.
            rt.update(|s, _| {
                s.tabs = vec![Tab::empty(2)];
                s.active = 0;
            });

            rt.state.image_save_worker.flush();
            assert_eq!(rt.state.image_save_worker.jobs_completed(), 1);

            rt.update(|s, tx| {
                assert!(
                    poll_app(s, tx.clock(), tx),
                    "discarding an orphaned image save should mark state changed"
                );
            });
            rt.frame(1.0 / 60.0);

            assert_eq!(
                rt.state
                    .errors
                    .items()
                    .last()
                    .map(|item| crate::i18n::app_error_message(
                        rt.state.appearance.language,
                        &item.error
                    )),
                Some(
                    crate::i18n::strings(rt.state.appearance.language)
                        .paste_image_target_gone
                        .to_owned()
                )
            );
            assert!(rt.find("error-bar").is_some());
            let remaining_pngs: Vec<_> = std::fs::read_dir(dir.path().join("assets"))
                .expect("assets dir created by worker")
                .filter_map(Result::ok)
                .collect();
            assert!(
                remaining_pngs.is_empty(),
                "expected zero orphaned PNG files after closing tab, found: {remaining_pngs:?}"
            );
        }

        // 2. Target rich block deleted while image_save_worker is saving the PNG.
        {
            let dir = tempfile::tempdir().expect("tempdir");
            let doc_path = dir.path().join("deleted-block.md");
            let mut rt = runtime();
            rt.update(|s, _| {
                s.tabs = vec![Tab::document(
                    1,
                    OpenDocument::file("First\n\nSecond\n".to_owned(), doc_path.clone()),
                )];
                s.active = 0;
                s.image_save_worker
                    .set_artificial_delay(Some(std::time::Duration::from_millis(60)));
            });
            rt.frame(1.0 / 60.0);

            let first_block_id = open_document(&rt.state).blocks.id_at(0).unwrap();
            click(&mut rt, &format!("rich-block-{first_block_id}"));
            rt.frame(1.0 / 60.0);

            rt.paste_content(
                rune::ClipboardContent::new("").with_image(synthetic_clipboard_png(512)),
            );
            rt.frame(1.0 / 60.0);

            // Delete the target block before the worker finishes.
            rt.update(|s, _| {
                assert!(s.active_document_mut().unwrap().delete_editor_block(0));
            });

            rt.state.image_save_worker.flush();
            rt.update(|s, tx| {
                assert!(poll_app(s, tx.clock(), tx));
            });
            rt.frame(1.0 / 60.0);

            assert_eq!(
                rt.state
                    .errors
                    .items()
                    .last()
                    .map(|item| crate::i18n::app_error_message(
                        rt.state.appearance.language,
                        &item.error
                    )),
                Some(
                    crate::i18n::strings(rt.state.appearance.language)
                        .paste_image_target_gone
                        .to_owned()
                )
            );
            let remaining_pngs: Vec<_> = std::fs::read_dir(dir.path().join("assets"))
                .expect("assets dir created by worker")
                .filter_map(Result::ok)
                .collect();
            assert!(
                remaining_pngs.is_empty(),
                "expected zero orphaned PNG files after deleting block, found: {remaining_pngs:?}"
            );
        }

        // 3. Target table cell deleted while image_save_worker is saving the PNG.
        {
            let dir = tempfile::tempdir().expect("tempdir");
            let doc_path = dir.path().join("deleted-cell.md");
            let mut rt = runtime();
            rt.update(|s, _| {
                s.tabs = vec![Tab::document(
                    1,
                    OpenDocument::file(
                        "| A | B |\n|---|---|\n| one | two |\n\nTail\n".to_owned(),
                        doc_path.clone(),
                    ),
                )];
                s.active = 0;
                s.image_save_worker
                    .set_artificial_delay(Some(std::time::Duration::from_millis(60)));
            });
            rt.frame(1.0 / 60.0);

            let table_id = open_document(&rt.state)
                .blocks
                .first_table_id()
                .expect("table block");
            click(&mut rt, &table::cell_key(table_id, 1, 1));
            rt.frame(1.0 / 60.0);

            rt.paste_content(
                rune::ClipboardContent::new("").with_image(synthetic_clipboard_png(512)),
            );
            rt.frame(1.0 / 60.0);

            // Delete the table block before the worker finishes.
            rt.update(|s, _| {
                let idx = s
                    .active_document()
                    .unwrap()
                    .blocks
                    .position_by_id(table_id)
                    .unwrap();
                assert!(s.active_document_mut().unwrap().delete_editor_block(idx));
            });

            rt.state.image_save_worker.flush();
            rt.update(|s, tx| {
                assert!(poll_app(s, tx.clock(), tx));
            });
            rt.frame(1.0 / 60.0);

            assert_eq!(
                rt.state
                    .errors
                    .items()
                    .last()
                    .map(|item| crate::i18n::app_error_message(
                        rt.state.appearance.language,
                        &item.error
                    )),
                Some(
                    crate::i18n::strings(rt.state.appearance.language)
                        .paste_image_target_gone
                        .to_owned()
                )
            );
            let remaining_pngs: Vec<_> = std::fs::read_dir(dir.path().join("assets"))
                .expect("assets dir created by worker")
                .filter_map(Result::ok)
                .collect();
            assert!(
                remaining_pngs.is_empty(),
                "expected zero orphaned PNG files after deleting table cell, found: {remaining_pngs:?}"
            );
        }
    }

    #[test]
    fn selecting_text_on_slash_prefixed_block_shows_format_toolbar() {
        let path = temp_markdown("slash-format-toolbar", "# Top\n\n/api/v1/users\n\n/note\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        let (path_id, note_id) = {
            let doc = open_document(&rt.state);
            (
                doc.blocks.id_at(1).expect("path block id"),
                doc.blocks.id_at(2).expect("note block id"),
            )
        };

        for (bid, start, end) in [(path_id, 1, 4), (note_id, 1, 5)] {
            rt.update(|s, _| {
                let doc = s.active_document_mut().unwrap();
                doc.focus_rich_block(bid, None);
                doc.slash_dismissed_block = None;
                if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(bid)
                {
                    edit.anchor = start;
                    edit.focus = end;
                    edit.focused = true;
                }
            });
            rt.frame(1.0 / 60.0);
            assert!(
                rt.find("slash-menu").is_none(),
                "slash menu must stay hidden when text is selected on block {bid}"
            );
            assert!(
                rt.find("format-toolbar").is_some(),
                "format toolbar must show when text is selected on block {bid}"
            );
            assert!(open_document(&rt.state).has_rich_format_selection());
        }
    }

    #[test]
    fn source_mode_formatting_shortcuts_and_single_step_undo_restore_selection() {
        let mut rt = runtime();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::new("hello world".to_owned(), DocumentOrigin::Untitled),
            )];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);

        assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);
        click(&mut rt, "input");
        rt.update(|s, _| {
            let doc = s.active_document_mut().unwrap();
            doc.edit.set_selection(6, 11);
        });
        rt.frame(1.0 / 60.0);

        let cmd_key = |ch: &str, shift: bool| KeyEvent {
            key: Key::Text(ch.into()),
            mods: Mods {
                cmd: true,
                shift,
                ..Mods::default()
            },
        };

        // Bold (Cmd+B) + Undo restores exact text and selection
        rt.key(cmd_key("b", false));
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).edit.text, "hello **world**");
        assert_eq!(
            (
                open_document(&rt.state).edit.anchor,
                open_document(&rt.state).edit.focus
            ),
            (8, 13)
        );
        dispatch_key(&mut rt, cmd_key("z", false));
        assert_eq!(open_document(&rt.state).edit.text, "hello world");
        assert_eq!(
            (
                open_document(&rt.state).edit.anchor,
                open_document(&rt.state).edit.focus
            ),
            (6, 11)
        );

        // Italic (Cmd+I), Code (Cmd+E and Cmd+`), Strike (Cmd+Shift+X)
        rt.key(cmd_key("i", false));
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).edit.text, "hello *world*");
        rt.key(cmd_key("i", false));
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).edit.text, "hello world");

        rt.key(cmd_key("e", false));
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).edit.text, "hello `world`");
        rt.key(cmd_key("`", false));
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).edit.text, "hello world");

        rt.key(cmd_key("x", true));
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).edit.text, "hello ~~world~~");
        dispatch_key(&mut rt, cmd_key("z", false));
        assert_eq!(open_document(&rt.state).edit.text, "hello world");
        assert_eq!(
            (
                open_document(&rt.state).edit.anchor,
                open_document(&rt.state).edit.focus
            ),
            (6, 11)
        );

        // Link (Cmd+K) on selection wraps as [world](url) with url selected
        rt.key(cmd_key("k", false));
        rt.frame(1.0 / 60.0);
        {
            let edit = &open_document(&rt.state).edit;
            assert_eq!(edit.text, "hello [world](url)");
            assert_eq!(&edit.text[edit.anchor..edit.focus], "url");
        }
        dispatch_key(&mut rt, cmd_key("z", false));
        assert_eq!(open_document(&rt.state).edit.text, "hello world");
        assert_eq!(
            (
                open_document(&rt.state).edit.anchor,
                open_document(&rt.state).edit.focus
            ),
            (6, 11)
        );

        // Empty selection Cmd+K inserts [](url) with caret inside brackets
        rt.update(|s, _| {
            let doc = s.active_document_mut().unwrap();
            doc.edit.set_caret(0);
        });
        rt.key(cmd_key("k", false));
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).edit.text, "[](url)hello world");
        assert_eq!(
            (
                open_document(&rt.state).edit.anchor,
                open_document(&rt.state).edit.focus
            ),
            (1, 1)
        );
    }

    #[test]
    fn source_mode_tab_and_shift_tab_indent_without_losing_focus() {
        let mut rt = runtime();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::new("- one\n- two\n- three".to_owned(), DocumentOrigin::Untitled),
            )];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);

        click(&mut rt, "input");
        rt.update(|s, _| {
            let doc = s.active_document_mut().unwrap();
            doc.edit.set_selection(0, 11);
        });
        rt.frame(1.0 / 60.0);

        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(open_document(&rt.state).edit.focused);
        assert_eq!(
            open_document(&rt.state).edit.text,
            "  - one\n  - two\n- three"
        );
        assert_eq!(
            (
                open_document(&rt.state).edit.anchor,
                open_document(&rt.state).edit.focus
            ),
            (2, 15)
        );

        // Undo restores exact prior text and selection in one step
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("z".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
        );
        assert_eq!(open_document(&rt.state).edit.text, "- one\n- two\n- three");
        assert_eq!(
            (
                open_document(&rt.state).edit.anchor,
                open_document(&rt.state).edit.focus
            ),
            (0, 11)
        );

        // Tab then Shift+Tab returns to original text while keeping focus
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);
        assert!(open_document(&rt.state).edit.focused);
        assert_eq!(open_document(&rt.state).edit.text, "- one\n- two\n- three");
        assert_eq!(
            (
                open_document(&rt.state).edit.anchor,
                open_document(&rt.state).edit.focus
            ),
            (0, 11)
        );

        // Extra Shift+Tab when already at column 0 keeps focus in editor
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);
        assert!(open_document(&rt.state).edit.focused);
    }

    #[test]
    fn source_mode_smart_paste_urls_images_html_and_deferred_png_save() {
        let dir = tempfile::tempdir().expect("tempdir");
        let doc_path = dir.path().join("note.md");

        // 1. Unsaved untitled document: URL over selection, HTML stays plain text, raw PNG errors
        let mut rt = runtime();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::new("read docs here".to_owned(), DocumentOrigin::Untitled),
            )];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);
        click(&mut rt, "input");
        rt.update(|s, _| {
            let doc = s.active_document_mut().unwrap();
            doc.edit.set_selection(5, 9);
        });
        rt.frame(1.0 / 60.0);

        rt.paste_content(rune::ClipboardContent::new("https://docs.rs/mdx"));
        rt.frame(1.0 / 60.0);
        assert_eq!(
            open_document(&rt.state).edit.text,
            "read [docs](https://docs.rs/mdx) here"
        );
        let after_paren = "read [docs](https://docs.rs/mdx)".len();
        assert_eq!(
            (
                open_document(&rt.state).edit.anchor,
                open_document(&rt.state).edit.focus
            ),
            (after_paren, after_paren)
        );

        // Undo restores exact prior text and selection
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("z".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
        );
        assert_eq!(open_document(&rt.state).edit.text, "read docs here");
        assert_eq!(
            (
                open_document(&rt.state).edit.anchor,
                open_document(&rt.state).edit.focus
            ),
            (5, 9)
        );

        // Unsaved clipboard PNG shows paste_image_save_first error
        let img = synthetic_clipboard_png(1024);
        rt.paste_content(rune::ClipboardContent::new("").with_image(img.clone()));
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.errors.items().first().map(|item| {
                crate::i18n::app_error_message(rt.state.appearance.language, &item.error)
            }),
            Some(
                crate::i18n::strings(rt.state.appearance.language)
                    .paste_image_save_first
                    .to_owned()
            )
        );
        assert!(!rt.state.image_save_worker.has_worker());

        // HTML paste does not convert into rich marks in Source mode
        rt.update(|s, _| {
            s.errors.clear_for_clipboard_image(1);
            let doc = s.active_document_mut().unwrap();
            doc.edit.set_caret(doc.edit.text.len());
        });
        rt.paste_content(rune::ClipboardContent::new(" plain").with_html("<p><b>plain</b></p>"));
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).edit.text, "read docs here plain");
        assert!(!open_document(&rt.state).edit.is_rich());

        // 2. Saved document in Source mode: local image path + deferred clipboard PNG save
        rt.update(|s, _| {
            let mut doc = OpenDocument::file("See ".to_owned(), doc_path.clone());
            doc.switch_to_source();
            s.tabs = vec![Tab::document(2, doc)];
            s.active = 0;
            s.image_save_worker
                .set_artificial_delay(Some(std::time::Duration::from_millis(40)));
        });
        rt.frame(1.0 / 60.0);
        click(&mut rt, "input");
        rt.update(|s, _| {
            let doc = s.active_document_mut().unwrap();
            doc.edit.set_caret(doc.edit.text.len());
        });
        rt.frame(1.0 / 60.0);

        // Local image path text
        let local_img = dir.path().join("img/diagram.png");
        rt.paste_content(rune::ClipboardContent::new(local_img.display().to_string()));
        rt.frame(1.0 / 60.0);
        assert_eq!(
            open_document(&rt.state).edit.text,
            "See ![diagram](img/diagram.png)"
        );

        // Undo local image path paste
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("z".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
        );
        assert_eq!(open_document(&rt.state).edit.text, "See ");

        // Deferred clipboard PNG save in Source mode
        let expected_bytes = img.png().to_vec();
        rt.paste_content(rune::ClipboardContent::new("").with_image(img));
        rt.frame(1.0 / 60.0);
        assert!(rt.state.image_save_worker.has_worker());
        assert_eq!(open_document(&rt.state).edit.text, "See ");

        rt.state.image_save_worker.flush();
        rt.update(|s, tx| {
            assert!(poll_app(s, tx.clock(), tx));
        });
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state.errors.is_empty(),
            "unexpected error: {:?}",
            rt.state.errors.items()
        );
        let md = open_document(&rt.state).edit.text.clone();
        assert!(
            md.starts_with("See ![paste-")
                && md.contains("](assets/paste-")
                && md.ends_with(".png)"),
            "expected relative markdown image link inserted at caret in source mode, got: {md}"
        );
        let rel_start = md.find("(assets/").unwrap() + 1;
        let rel_end = md[rel_start..].find(')').unwrap() + rel_start;
        let saved_file = dir.path().join(&md[rel_start..rel_end]);
        assert_eq!(
            std::fs::read(&saved_file).expect("read saved png"),
            expected_bytes
        );

        // Undo deferred PNG paste in one step
        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("z".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
        );
        assert_eq!(open_document(&rt.state).edit.text, "See ");
    }

    #[test]
    fn error_bar_shows_plain_language_headlines_details_and_recovery_actions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing_path = dir.path().join("missing-note.md");

        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &missing_path));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }

        let bar = element_info(&rt, "error-bar");
        assert_eq!(bar.role, "alert");
        let headline = bar.label.as_deref().unwrap_or("");
        assert!(
            headline.contains("找不到") && headline.contains("missing-note.md"),
            "expected plain-language Zh headline, got: {headline}"
        );
        assert!(
            !headline.contains("os error") && !headline.contains("No such file"),
            "raw OS diagnostic must not appear in primary headline: {headline}"
        );

        // Contextual recovery actions for ReadFile: Retry, Open Another File, Details, Dismiss.
        assert!(rt.find("error-bar-retry").is_some());
        assert!(rt.find("error-bar-open").is_some());
        assert!(rt.find("error-bar-save-as").is_none());
        assert!(rt.find("error-bar-details").is_some());
        assert!(rt.find("error-bar-detail-text").is_none());
        assert!(rt.find("error-bar-copy-details").is_none());

        // Expanding Details reveals raw diagnostic text and Copy Details button.
        click(&mut rt, "error-bar-details");
        assert!(rt.state.errors.items()[0].details_expanded);
        assert!(rt.find("error-bar-detail-text").is_some());
        assert!(rt.find("error-bar-copy-details").is_some());

        // Recreate the file and click Retry — succeeds and clears the error banner.
        std::fs::write(&missing_path, "# Recovered\n").expect("write recovered file");
        click(&mut rt, "error-bar-retry");
        assert!(rt.state.errors.is_empty());
        assert!(rt.find("error-bar").is_none());
        assert_eq!(open_document(&rt.state).markdown_text(), "# Recovered\n");

        // SaveFile error offers Retry and Save As; clicking Save As opens save dialog.
        let tab_id = rt.state.active_tab().id;
        rt.update(|s, _| {
            let io_err = std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "permission denied (os error 13)",
            );
            s.push_error(crate::error::AppError::save_file(
                missing_path.clone(),
                &io_err,
                tab_id,
            ));
        });
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        let save_bar = element_info(&rt, "error-bar");
        let save_headline = save_bar.label.as_deref().unwrap_or("");
        assert!(
            save_headline.contains("没有写入") && save_headline.contains("missing-note.md"),
            "expected plain-language save error headline, got: {save_headline}"
        );
        assert!(
            !save_headline.contains("os error 13"),
            "raw OS error must not appear in save headline: {save_headline}"
        );
        assert!(rt.find("error-bar-retry").is_some());
        assert!(rt.find("error-bar-save-as").is_some());
        click(&mut rt, "error-bar-save-as");
        assert!(
            rt.file_dialog().is_some(),
            "clicking Save As on save error banner must open save file dialog"
        );
        let alt_path = dir.path().join("saved-copy.md");
        rt.resolve_file_dialog(Some(alt_path.clone())).unwrap();
        rt.frame(0.0);
        rt.state.flush_document_saves_sync();
        rt.update(|s, tx| {
            s.apply_completed_document_saves(tx);
        });
        rt.frame(0.0);
        assert!(rt.state.errors.is_empty());
        assert_eq!(std::fs::read_to_string(&alt_path).unwrap(), "# Recovered\n");
    }

    #[test]
    fn error_queue_preserves_distinct_errors_deduplicates_and_caps_at_max() {
        let mut rt = runtime();
        let tab_id = rt.state.active_tab().id;
        let io1 = std::io::Error::new(std::io::ErrorKind::NotFound, "not found a");
        let io2 = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied b");
        let err1 = crate::error::AppError::read_file(PathBuf::from("/tmp/a.md"), &io1, None, false);
        let err2 = crate::error::AppError::save_file(PathBuf::from("/tmp/b.md"), &io2, tab_id);
        let err3 = crate::error::AppError::open_dialog(&"dialog failed");
        let err4 = crate::error::AppError::paste_image_requires_saved_doc(tab_id);

        rt.update(|s, _| {
            s.push_error(err1.clone());
            s.push_error(err2.clone());
            // Duplicate of err2 must not increase queue length.
            s.push_error(err2.clone());
        });
        rt.frame(0.0);
        assert_eq!(rt.state.errors.items().len(), 2);
        assert!(rt.find("error-bar").is_some());
        assert!(rt.find("error-bar-1").is_some());

        // Pushing 3rd and 4th distinct errors caps queue at MAX_ERROR_QUEUE (3).
        rt.update(|s, _| {
            s.push_error(err3);
            s.push_error(err4);
        });
        rt.frame(0.0);
        assert_eq!(rt.state.errors.items().len(), crate::error::MAX_ERROR_QUEUE);

        // Escape dismisses latest banner one at a time.
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        ));
        assert_eq!(rt.state.errors.items().len(), 2);
    }

    #[test]
    fn language_switch_dynamically_re_localizes_all_error_surfaces_and_plaintext_code_block() {
        let dir = tempfile::tempdir().expect("tempdir");
        let doc_path = dir.path().join("code.md");
        let md = "```\nplain snippet\n```\n";

        let err = default_editor::DefaultEditorError::RegistryWrite {
            detail: "EACCES".to_owned(),
        };
        let stub = StubDefaultEditor::new(
            default_editor::DefaultEditorStatus::NotDefault,
            Err(err.clone()),
        );
        let update_err = updater::UpdateError::ChecksumMismatch {
            detail: "sha256 mismatch".to_owned(),
        };

        let mut rt = runtime();
        let backend_stub = Arc::clone(&stub);
        let update_err_for_state = update_err.clone();
        rt.update(move |s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(md.to_owned(), doc_path),
            )];
            s.active = 0;
            s.default_editor_backend = Arc::new(StubDefaultEditorBackend(backend_stub));
            let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "ENOENT");
            s.push_error(crate::error::AppError::read_file(
                PathBuf::from("/tmp/missing.md"),
                &io_err,
                None,
                false,
            ));
            s.updater.phase = updater::UpdatePhase::Failed {
                release: crate::scenes::scene_release_info(),
                error: update_err_for_state,
            };
        });
        rt.frame(0.0);

        // 1. Unlabeled code block trigger shows localized Plaintext label in Zh, then En.
        assert_eq!(
            crate::code_lang::code_language_display(Some(""), Language::Zh),
            "纯文本"
        );
        assert_eq!(
            crate::code_lang::code_language_display(Some(""), Language::En),
            "Plaintext"
        );
        let code_block_id = open_document(&rt.state).blocks.id_at(0).unwrap();
        let trigger_key = format!("code-lang-{code_block_id}");
        let zh_trigger = element_info(&rt, &trigger_key);
        assert!(
            zh_trigger.label.as_deref().unwrap_or("").contains("纯文本"),
            "expected Zh plaintext code block trigger, got: {:?}",
            zh_trigger.label
        );

        // 2. Error bar headline in Zh.
        let zh_bar = element_info(&rt, "error-bar");
        assert!(zh_bar.label.as_deref().unwrap_or("").contains("找不到"));

        // Switch to English without recreating errors.
        rt.update(|s, _| s.appearance.language = Language::En);
        rt.frame(0.0);

        let en_bar = element_info(&rt, "error-bar");
        assert!(
            en_bar
                .label
                .as_deref()
                .unwrap_or("")
                .contains("Could not find"),
            "error bar must dynamically re-localize to En, got: {:?}",
            en_bar.label
        );
        let en_trigger = element_info(&rt, &trigger_key);
        assert!(
            en_trigger
                .label
                .as_deref()
                .unwrap_or("")
                .contains("Plaintext"),
            "unlabeled code block must dynamically re-localize to En, got: {:?}",
            en_trigger.label
        );

        // 3. Default editor error in General settings dynamically re-localizes.
        click(&mut rt, "settings-button");
        click(&mut rt, "settings-nav-general");
        settle_default_editor(&mut rt);
        click(&mut rt, "set-default-md-editor");
        settle_default_editor(&mut rt);
        let en_feedback = element_info(&rt, "default-md-editor-feedback");
        assert_eq!(
            en_feedback.label.as_deref(),
            Some(crate::i18n::default_editor_error_message(
                Language::En,
                &err
            ))
            .as_deref()
        );
        rt.update(|s, _| s.appearance.language = Language::Zh);
        rt.frame(0.0);
        let zh_feedback = element_info(&rt, "default-md-editor-feedback");
        assert_eq!(
            zh_feedback.label.as_deref(),
            Some(crate::i18n::default_editor_error_message(
                Language::Zh,
                &err
            ))
            .as_deref()
        );
        click(&mut rt, "settings-close");

        // 4. Updater error dialog dynamically re-localizes.
        rt.update(|s, _| {
            s.updater.dialog = Some(updater::UpdateDialogKind::Error);
        });
        rt.frame(0.0);
        let zh_upd = element_info(&rt, "update-error-message");
        assert_eq!(
            zh_upd.label.as_deref(),
            Some(crate::i18n::update_error_message(Language::Zh, &update_err)).as_deref()
        );
        rt.update(|s, _| s.appearance.language = Language::En);
        rt.frame(0.0);
        let en_upd = element_info(&rt, "update-error-message");
        assert_eq!(
            en_upd.label.as_deref(),
            Some(crate::i18n::update_error_message(Language::En, &update_err)).as_deref()
        );
    }

    #[test]
    fn code_card_lazy_copy_works_for_collapsed_and_expanded_standard_mermaid_and_diff() {
        let mut rust_body = String::new();
        for i in 1..=20 {
            rust_body.push_str(&format!("let line_{i} = {i};\n"));
        }
        let rust_expected = rust_body.trim_end_matches('\n').to_owned();

        let mermaid_body = "flowchart LR\n    A[Start] --> B[End]";

        let mut diff_body = String::new();
        for i in 1..=20 {
            diff_body.push_str(&format!("+added line {i}\n"));
        }
        let diff_expected = diff_body.trim_end_matches('\n').to_owned();

        let md = format!(
            "# Copy test\n\n```rust\n{rust_body}```\n\n```mermaid\n{mermaid_body}\n```\n\n```diff\n{diff_body}```\n"
        );

        let mut rt = runtime();
        rt.set_viewport((1200.0, 1400.0), 2.0);
        let cb = rune::clipboard::memory();
        rt.use_clipboard(&cb);
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(md.clone(), PathBuf::from("lazy-copy.md")),
            )];
            s.active = 0;
        });
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let rust_id = block_id_at(&rt.state, 1);
        let mermaid_id = block_id_at(&rt.state, 2);
        let diff_id = block_id_at(&rt.state, 3);

        let scroll_and_click = |rt: &mut Runtime<State>, key: &str| {
            let owned = key.to_owned();
            rt.update(move |_, tx| tx.scroll_key_to(owned.as_str(), 160.0));
            rt.frame(1.0 / 60.0);
            click(rt, key);
        };

        // 1. Collapsed standard code card copies full 20-line source (not just 14 preview lines).
        scroll_and_click(&mut rt, "copy-code-0");
        assert_eq!(open_document(&rt.state).copied_block, Some(rust_id));
        assert_eq!(cb.text().as_deref(), Some(&rust_expected));

        // 2. Expanded standard code card copies full source.
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.copied_block = None;
            doc.expanded_code.push(rust_id);
        });
        rt.frame(1.0 / 60.0);
        scroll_and_click(&mut rt, "copy-code-0");
        assert_eq!(open_document(&rt.state).copied_block, Some(rust_id));
        assert_eq!(cb.text().as_deref(), Some(&rust_expected));

        // Collapse rust again so mermaid and diff stay compact.
        rt.update(|s, _| {
            open_document_mut(s).expanded_code.clear();
        });
        rt.frame(1.0 / 60.0);

        // 3. Mermaid code card copies full mermaid source.
        scroll_and_click(&mut rt, "copy-code-1");
        assert_eq!(open_document(&rt.state).copied_block, Some(mermaid_id));
        assert_eq!(
            cb.text().expect("copied mermaid text").as_str(),
            mermaid_body
        );

        // 4. Diff code card renders on its Markdown path without full_source clones, and
        //    copies the complete 20-line diff source lazily when wrapped in code_frame (e.g. during find).
        assert!(rt.find(&format!("code-block-{diff_id}")).is_some());
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.copied_block = None;
            doc.find_replace.open = true;
            doc.find_replace.query = rune::TextEdit::new("added line 1");
            doc.refresh_find_matches();
        });
        rt.frame(1.0 / 60.0);
        scroll_and_click(&mut rt, "copy-code-2");
        assert_eq!(open_document(&rt.state).copied_block, Some(diff_id));
        assert_eq!(cb.text().as_deref(), Some(&diff_expected));

        // 5. Expanded diff code card copies full diff source.
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.copied_block = None;
            doc.expanded_code.push(diff_id);
        });
        rt.frame(1.0 / 60.0);
        scroll_and_click(&mut rt, "copy-code-2");
        assert_eq!(open_document(&rt.state).copied_block, Some(diff_id));
        assert_eq!(cb.text().as_deref(), Some(&diff_expected));
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.find_replace.open = false;
            doc.find_replace.query = rune::TextEdit::new("");
            doc.refresh_find_matches();
        });
        rt.frame(1.0 / 60.0);

        // 6. Queued copy press after block deletion exits cleanly without panicking.
        rt.update(|_, tx| tx.scroll_key_to("copy-code-0", 160.0));
        rt.frame(1.0 / 60.0);
        let (copy_x, copy_y) = rt.find("copy-code-0").expect("copy-code-0 button");
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.copied_block = None;
            doc.delete_editor_block(1);
        });
        rt.pointer_down(copy_x, copy_y);
        rt.pointer_up(copy_x, copy_y);
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).copied_block, None);
    }

    #[test]
    fn code_card_inner_memo_skips_code_view_on_ui_flags_and_invalidates_on_content_or_style() {
        use crate::ui::code_block::{
            code_source_view_build_count, reset_code_source_view_build_counter,
        };
        use crate::ui::preview::{preview_built_block_ids, reset_preview_row_build_counter};

        let mut rust_body = String::new();
        for i in 1..=20 {
            rust_body.push_str(&format!("let alpha_{i} = {i};\n"));
        }
        let md = format!("Before paragraph\n\n```rust\n{rust_body}```\n\nAfter paragraph\n");

        let mut rt = runtime();
        reset_code_source_view_build_counter();
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(md.clone(), PathBuf::from("code-inner-memo.md")),
            )];
            s.active = 0;
        });
        rt.frame(0.0);

        let before_id = block_id_at(&rt.state, 0);
        let code_id = block_id_at(&rt.state, 1);
        let after_id = block_id_at(&rt.state, 2);
        assert_eq!(
            code_source_view_build_count(),
            1,
            "initial render should build CodeView once"
        );

        // Helper: each UI flag toggle must rebuild the outer row without rebuilding CodeView.
        let assert_ui_flag_hits_inner_memo = |label: &str| {
            assert!(
                preview_built_block_ids().contains(&code_id),
                "{label}: expected outer doc-row memo to rebuild"
            );
            assert_eq!(
                code_source_view_build_count(),
                0,
                "{label}: toggling UI flag must not invoke CodeView::build"
            );
        };

        // 1. copied_here
        reset_preview_row_build_counter();
        reset_code_source_view_build_counter();
        rt.update(|s, _| {
            open_document_mut(s).copied_block = Some(code_id);
        });
        rt.frame(1.0 / 60.0);
        assert_ui_flag_hits_inner_memo("copied_here");

        // 2. lang_picker_here
        reset_preview_row_build_counter();
        reset_code_source_view_build_counter();
        click(&mut rt, &format!("code-lang-{code_id}"));
        assert_ui_flag_hits_inner_memo("lang_picker_here open");
        reset_preview_row_build_counter();
        reset_code_source_view_build_counter();
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_ui_flag_hits_inner_memo("lang_picker_here close");

        // 3. menu_open_here
        reset_preview_row_build_counter();
        reset_code_source_view_build_counter();
        rt.update(|s, _| {
            open_document_mut(s).block_menu = Some(1);
        });
        rt.frame(1.0 / 60.0);
        assert_ui_flag_hits_inner_memo("menu_open_here");
        rt.update(|s, _| {
            open_document_mut(s).block_menu = None;
        });
        rt.frame(1.0 / 60.0);

        // 4. gutter_focused_here
        reset_preview_row_build_counter();
        reset_code_source_view_build_counter();
        rt.update(|s, _| {
            open_document_mut(s).focused_gutter_block = Some(code_id);
        });
        rt.frame(1.0 / 60.0);
        assert_ui_flag_hits_inner_memo("gutter_focused_here");

        // 5. focused_here
        reset_preview_row_build_counter();
        reset_code_source_view_build_counter();
        rt.update(|s, _| {
            open_document_mut(s).focused_block = Some(code_id);
        });
        rt.frame(1.0 / 60.0);
        assert_ui_flag_hits_inner_memo("focused_here");

        // 6. block_selected
        reset_preview_row_build_counter();
        reset_code_source_view_build_counter();
        rt.update(|s, _| {
            open_document_mut(s).selection = Some(selection::PreviewSelection::Blocks(
                selection::MultiBlockSelection {
                    anchor: selection::DocPoint {
                        block_id: before_id,
                        offset: 0,
                    },
                    focus: selection::DocPoint {
                        block_id: after_id,
                        offset: 5,
                    },
                },
            ));
        });
        rt.frame(1.0 / 60.0);
        assert_ui_flag_hits_inner_memo("block_selected");

        // Now verify every content/presentation change invalidates the inner memo.

        // A. Block text change
        reset_code_source_view_build_counter();
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            if let Some(edit) = find_code_block_mut(&mut doc.blocks, code_id) {
                edit.text.push_str("\nlet alpha_21 = 21;");
            }
            doc.bump_block_rev(code_id);
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            code_source_view_build_count(),
            1,
            "block text change must rebuild CodeView"
        );

        // B. Language change
        reset_code_source_view_build_counter();
        rt.update(|s, _| {
            assert!(open_document_mut(s).set_code_block_language(code_id, "python"));
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            code_source_view_build_count(),
            1,
            "language change must rebuild CodeView"
        );

        // C. Expand state change
        reset_code_source_view_build_counter();
        rt.update(|s, _| {
            open_document_mut(s).expanded_code.push(code_id);
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            code_source_view_build_count(),
            1,
            "expand state change must rebuild CodeView"
        );

        // D. Narrow pane width below PROSE_MAX_WIDTH
        reset_code_source_view_build_counter();
        rt.set_viewport((520.0, 800.0), 2.0);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            code_source_view_build_count(),
            1,
            "narrow pane width below PROSE_MAX_WIDTH must rebuild CodeView"
        );

        // E. Theme change (k.dark)
        reset_code_source_view_build_counter();
        rt.update(|s, _| {
            s.appearance.theme = Theme::Dark;
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            code_source_view_build_count(),
            1,
            "theme change must rebuild CodeView"
        );

        // F. Text scale change
        reset_code_source_view_build_counter();
        rt.update(|s, _| {
            s.appearance.text_scale = 1.5;
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            code_source_view_build_count(),
            1,
            "text scale change must rebuild CodeView"
        );

        // G. Find matches change
        reset_code_source_view_build_counter();
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.find_replace.open = true;
            doc.find_replace.query = rune::TextEdit::new("alpha_1");
            doc.refresh_find_matches();
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            code_source_view_build_count(),
            1,
            "find matches change must rebuild CodeView"
        );
    }

    #[test]
    fn locale_detection_maps_zh_and_non_zh_and_persisted_config_overrides_default() {
        assert_eq!(Language::from_locale("zh_CN.UTF-8"), Language::Zh);
        assert_eq!(Language::from_locale("zh-Hans"), Language::Zh);
        assert_eq!(Language::from_locale("ZH_TW"), Language::Zh);
        assert_eq!(Language::from_locale("en_US.UTF-8"), Language::En);
        assert_eq!(Language::from_locale("ja_JP.UTF-8"), Language::En);
        assert_eq!(Language::from_locale("C.UTF-8"), Language::En);
        assert_eq!(Language::from_locale("POSIX"), Language::En);
        assert_eq!(Language::from_locale(""), Language::En);

        // Precedence: LC_ALL > LC_MESSAGES > LANG > LANGUAGE.
        assert_eq!(
            Language::detect_from_env(|key| match key {
                "LC_ALL" => Some("zh_CN.UTF-8".to_owned()),
                "LANG" => Some("en_US.UTF-8".to_owned()),
                _ => None,
            }),
            Some(Language::Zh)
        );
        assert_eq!(
            Language::detect_from_env(|key| match key {
                "LC_ALL" => Some("C.UTF-8".to_owned()),
                "LANG" => Some("zh_TW.UTF-8".to_owned()),
                _ => None,
            }),
            Some(Language::Zh)
        );
        assert_eq!(
            Language::detect_from_env(|key| match key {
                "LANG" => Some("en_US.UTF-8".to_owned()),
                _ => None,
            }),
            Some(Language::En)
        );
        assert_eq!(Language::detect_from_env(|_| None), None);

        // Persisted config.json with explicit language overrides system default.
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.json");
        std::fs::write(&cfg_path, r#"{"language":"zh"}"#).expect("write zh config");
        let loaded_zh = settings::load_config_from(&cfg_path)
            .into_loaded()
            .expect("loaded zh config");
        assert_eq!(loaded_zh.language, Language::Zh);

        std::fs::write(&cfg_path, r#"{"language":"en"}"#).expect("write en config");
        let loaded_en = settings::load_config_from(&cfg_path)
            .into_loaded()
            .expect("loaded en config");
        assert_eq!(loaded_en.language, Language::En);
    }

    #[test]
    fn code_card_ui_flag_toggle_benchmark_1k_lines_100_toggles() {
        use crate::ui::code_block::{
            code_card_build_duration, code_source_view_build_count, render_code_source_view,
            reset_code_source_view_build_counter,
        };
        use crate::ui::preview::{preview_built_block_ids, reset_preview_row_build_counter};
        use std::time::Instant;

        let mut rust_body = String::with_capacity(1_000 * 48);
        for i in 0..1_000usize {
            rust_body.push_str(&format!(
                "pub fn compute_{i}(x: usize) -> usize {{ x.wrapping_mul({i}) + 1 }}\n"
            ));
        }
        let md = format!("```rust\n{rust_body}```\n");

        // Measure the pre-optimization per-toggle cost on an expanded 1,000-line card:
        // eager full_source clone + unmemoized CodeView::build across 100 rebuilds.
        let k = kit(false);
        let unmemoized_start = Instant::now();
        for _ in 0..100usize {
            let cloned_source = std::hint::black_box(rust_body.clone());
            let built = render_code_source_view(&cloned_source, Some("rust"), 760.0, &[], &k);
            std::hint::black_box(built);
        }
        let unmemoized_elapsed = unmemoized_start.elapsed();

        for (label, expand) in [("collapsed_1k", false), ("expanded_1k", true)] {
            let mut rt = runtime();
            rt.update(|s, _| {
                s.tabs = vec![Tab::document(
                    1,
                    OpenDocument::file(md.clone(), PathBuf::from(format!("bench-{label}.md"))),
                )];
                s.active = 0;
            });
            rt.frame(0.0);

            let code_id = block_id_at(&rt.state, 0);
            if expand {
                rt.update(|s, _| {
                    open_document_mut(s).expanded_code.push(code_id);
                });
                rt.frame(1.0 / 60.0);
            }

            reset_preview_row_build_counter();
            reset_code_source_view_build_counter();
            let start = Instant::now();
            for i in 0..100usize {
                rt.update(|s, _| {
                    let doc = open_document_mut(s);
                    doc.copied_block = if i % 2 == 0 { Some(code_id) } else { None };
                });
                rt.frame(1.0 / 60.0);
            }
            let elapsed = start.elapsed();
            let card_rebuild_elapsed = code_card_build_duration();
            let row_rebuilds = preview_built_block_ids()
                .into_iter()
                .filter(|&id| id == code_id)
                .count();
            let code_view_builds = code_source_view_build_count();
            eprintln!(
                "BENCH {label} (100 UI flag toggles): card_rebuild={card_rebuild_elapsed:?} (before_unmemoized={unmemoized_elapsed:?}), frame_total={elapsed:?}, row_rebuilds={row_rebuilds}, code_view_builds={code_view_builds}"
            );
            assert_eq!(row_rebuilds, 100);
            assert_eq!(
                code_view_builds, 0,
                "{label}: UI flag toggles must not rebuild CodeView"
            );
            if expand {
                assert!(
                    card_rebuild_elapsed < unmemoized_elapsed,
                    "memoized card rebuild ({card_rebuild_elapsed:?}) should beat unmemoized CodeView rebuild ({unmemoized_elapsed:?})"
                );
            }
        }
    }

    #[test]
    fn drop_hover_over_open_document_triggers_zero_view_rebuilds() {
        let mut rt = runtime();
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.active_document().is_some());
        assert!(!rt.state.drag_over);

        // 12 enter/leave cycles = 24 drop-hover callbacks (12 true + 12 false) over an open document.
        reset_view_rebuild_count();
        for _ in 0..12 {
            rt.drag_files(vec![PathBuf::from("hover.md")], Some((500.0, 360.0)));
            rt.frame(0.001);
            rt.drag_files_leave();
            rt.frame(0.001);
        }
        let open_doc_rebuilds = view_rebuild_count();
        assert_eq!(
            open_doc_rebuilds, 0,
            "24 drop-hover events over an open document must schedule zero view rebuilds, got {open_doc_rebuilds}"
        );
        assert!(
            !rt.state.drag_over,
            "drag_over must remain false while hovering over an open document"
        );

        // Repeated identical true and false events over an open document also trigger zero rebuilds.
        reset_view_rebuild_count();
        for _ in 0..24 {
            rt.drag_files(vec![PathBuf::from("hover.md")], Some((500.0, 360.0)));
            rt.frame(0.001);
        }
        for _ in 0..24 {
            rt.drag_files_leave();
            rt.frame(0.001);
        }
        assert_eq!(
            view_rebuild_count(),
            0,
            "repeated drop-hover true/false events over an open document must schedule zero view rebuilds"
        );
        assert!(!rt.state.drag_over);

        // Dropping a file onto the open document still opens it via on_drop_files.
        let path = temp_markdown("open-doc-drop", "# Dropped onto open doc\n");
        let tabs_before = rt.state.tabs.len();
        rt.drop_files(vec![path.clone()], Some((500.0, 360.0)));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(rt.state.tabs.len(), tabs_before + 1);
        assert!(!rt.state.drag_over);
    }

    #[test]
    fn drop_hover_over_open_document_clears_stale_drag_over_and_avoids_rebuilds() {
        let path = temp_markdown("drop-hover-stale-open", "# Opened while hovering\n");
        let mut rt = runtime();
        close_active_tab_button(&mut rt);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.active_document().is_none());

        // Enter drop-hover on the empty state so drag_over becomes true.
        rt.drag_files(vec![PathBuf::from("hover.md")], Some((500.0, 360.0)));
        rt.frame(0.001);
        assert!(rt.state.drag_over);
        assert!(rt.find("drop-indicator").is_some());

        // Open a document while drag_over is true -> clears drag_over immediately.
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.001);
        std::fs::remove_file(&path).unwrap();
        assert!(rt.state.active_document().is_some());
        assert!(
            !rt.state.drag_over,
            "opening a document while drag_over is true must clear drag_over"
        );

        // Subsequent drag-hover leave/enter over the open document triggers zero rebuilds
        // once the empty-state hover target is cleared.
        rt.drag_files_leave();
        rt.frame(0.001);
        reset_view_rebuild_count();
        for _ in 0..12 {
            rt.drag_files(vec![PathBuf::from("hover.md")], Some((500.0, 360.0)));
            rt.frame(0.001);
            rt.drag_files_leave();
            rt.frame(0.001);
        }
        assert_eq!(
            view_rebuild_count(),
            0,
            "drop-hover over an open document must schedule zero view rebuilds"
        );
        assert!(!rt.state.drag_over);

        // Closing the tab returns to empty state without a stuck drop-indicator.
        close_active_tab_button(&mut rt);
        assert!(rt.state.active_document().is_none());
        assert!(!rt.state.drag_over);
        assert!(rt.find("drop-indicator").is_none());
    }

    #[test]
    fn drop_hover_on_empty_state_rebuilds_only_on_transitions() {
        let mut rt = runtime();
        close_active_tab_button(&mut rt);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.active_document().is_none());
        assert!(rt.find("empty-state").is_some());
        assert!(rt.find("drop-indicator").is_none());
        assert!(!rt.state.drag_over);

        // Hover entry transitions false -> true: exactly 1 view rebuild, shows drop-indicator.
        reset_view_rebuild_count();
        rt.drag_files(vec![PathBuf::from("hover.md")], Some((500.0, 360.0)));
        rt.frame(0.001);
        assert_eq!(
            view_rebuild_count(),
            1,
            "empty-state drop-hover entry should trigger exactly one view rebuild"
        );
        assert!(rt.state.drag_over);
        assert!(rt.find("drop-indicator").is_some());

        // 24 repeated true hover events: 0 view rebuilds, drop-indicator stays visible.
        reset_view_rebuild_count();
        for _ in 0..24 {
            rt.drag_files(vec![PathBuf::from("hover.md")], Some((500.0, 360.0)));
            rt.frame(0.001);
        }
        assert_eq!(
            view_rebuild_count(),
            0,
            "24 repeated drop-hover true events on empty state must schedule zero view rebuilds"
        );
        assert!(rt.state.drag_over);
        assert!(rt.find("drop-indicator").is_some());

        // Hover exit transitions true -> false: exactly 1 view rebuild, hides drop-indicator.
        reset_view_rebuild_count();
        rt.drag_files_leave();
        rt.frame(0.001);
        assert_eq!(
            view_rebuild_count(),
            1,
            "empty-state drop-hover exit should trigger exactly one view rebuild"
        );
        assert!(!rt.state.drag_over);
        assert!(rt.find("drop-indicator").is_none());

        // 24 repeated false hover events: 0 view rebuilds, drop-indicator stays hidden.
        reset_view_rebuild_count();
        for _ in 0..24 {
            rt.drag_files_leave();
            rt.frame(0.001);
        }
        assert_eq!(
            view_rebuild_count(),
            0,
            "24 repeated drop-hover false events on empty state must schedule zero view rebuilds"
        );
        assert!(!rt.state.drag_over);
        assert!(rt.find("drop-indicator").is_none());
    }

    #[test]
    fn narrow_pane_resize_skips_rich_and_rule_row_rebuilds() {
        use crate::ui::preview::{
            preview_built_block_ids, preview_row_build_count, reset_preview_row_build_counter,
        };

        let md = concat!(
            "# Heading\n\n",
            "Paragraph with **bold** and `inline code`.\n\n",
            "---\n\n",
            "```rust\nfn main() {}\n```\n\n",
            "| Col A | Col B |\n|:--|:--|\n| 1 | 2 |\n\n",
            "<div>Raw HTML block</div>\n",
        );

        let mut rt = runtime();
        rt.set_viewport((760.0, 1200.0), 2.0);
        rt.update(|s, _| {
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file(md.to_owned(), PathBuf::from("narrow-resize-memo.md")),
            )];
            s.active = 0;
        });

        // Prime initial frames so layout_size("document-body") is settled at 760px (< 884px)
        // and all blocks are materialized and memoized.
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);

        let mut rich_ids = Vec::new();
        let mut rule_id = None;
        let mut code_id = None;
        let mut table_id = None;
        let mut html_id = None;
        let doc = open_document(&rt.state);
        for i in 0..doc.blocks.len() {
            let id = block_id_at(&rt.state, i);
            doc.blocks.with_block(i, None, |block| match block {
                EditorBlock::Rich { .. } => rich_ids.push(id),
                EditorBlock::Rule { .. } => rule_id = Some(id),
                EditorBlock::Code { .. } => code_id = Some(id),
                EditorBlock::Table { .. } => table_id = Some(id),
                EditorBlock::Html { .. } => html_id = Some(id),
            });
        }
        assert!(
            rich_ids.len() >= 2,
            "expected heading and paragraph Rich blocks, got {rich_ids:?}"
        );
        let rule_id = rule_id.expect("Rule block");
        let code_id = code_id.expect("Code block");
        let table_id = table_id.expect("Table block");
        let html_id = html_id.expect("Html block");

        // Resize the window across narrow widths (pane_w < 884px): Rich and Rule rows must hit
        // memo cache while Code, Table, and Html rows still rebuild.
        reset_preview_row_build_counter();
        for width in [740.0f32, 700.0f32] {
            rt.set_viewport((width, 1200.0), 2.0);
            rt.frame(1.0 / 60.0);
            rt.frame(1.0 / 60.0);
        }
        let window_built_ids = preview_built_block_ids();
        let window_builds = preview_row_build_count();
        for id in &rich_ids {
            assert!(
                !window_built_ids.contains(id),
                "Rich block (id={id}) must not rebuild on narrow window resize, got built_ids={window_built_ids:?}"
            );
        }
        assert!(
            !window_built_ids.contains(&rule_id),
            "Rule block (id={rule_id}) must not rebuild on narrow window resize, got built_ids={window_built_ids:?}"
        );
        for (kind, id) in [("Code", code_id), ("Table", table_id), ("Html", html_id)] {
            assert!(
                window_built_ids.contains(&id),
                "{kind} block (id={id}) must still rebuild on narrow window resize, got built_ids={window_built_ids:?}"
            );
        }
        assert_eq!(
            window_builds, 6,
            "expected only Code, Table, and Html blocks to rebuild across 2 narrow window resizes, got {window_builds} (built_ids={window_built_ids:?})"
        );

        // Resizing the outline panel while pane_w < 884px must also skip Rich and Rule rebuilds.
        rt.set_viewport((860.0, 1200.0), 2.0);
        rt.update(|s, tx| {
            s.sidebar_open = true;
            s.outline_width = 200.0;
            tx.instant();
        });
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);

        reset_preview_row_build_counter();
        rt.update(|s, tx| {
            s.outline_width = 224.0;
            tx.instant();
        });
        rt.frame(1.0 / 60.0);
        let outline_built_ids = preview_built_block_ids();
        let outline_builds = preview_row_build_count();
        for id in &rich_ids {
            assert!(
                !outline_built_ids.contains(id),
                "Rich block (id={id}) must not rebuild on outline resize, got built_ids={outline_built_ids:?}"
            );
        }
        assert!(
            !outline_built_ids.contains(&rule_id),
            "Rule block (id={rule_id}) must not rebuild on outline resize, got built_ids={outline_built_ids:?}"
        );
        for (kind, id) in [("Code", code_id), ("Table", table_id), ("Html", html_id)] {
            assert!(
                outline_built_ids.contains(&id),
                "{kind} block (id={id}) must still rebuild on outline resize, got built_ids={outline_built_ids:?}"
            );
        }
        assert_eq!(
            outline_builds, 3,
            "expected only Code, Table, and Html blocks to rebuild on outline resize, got {outline_builds} (built_ids={outline_built_ids:?})"
        );
    }

    #[test]
    #[ignore = "benchmark for lazy raw-slot splice history"]
    fn bench_lazy_raw_slot_splice_history() {
        use std::hint::black_box;
        use std::time::Instant;

        let mut md = String::new();
        for i in 0..2_000 {
            match i % 20 {
                0 => md.push_str(&format!("# Section Heading {i}\n\n")),
                5 => md.push_str(&format!(
                    "```rust\nfn sample_{i}(x: usize) -> usize {{ x * 2 + {i} }}\n```\n\n"
                )),
                10 => md.push_str(&format!(
                    "| **Col A {i}** | `Col B` | *Col C* |\n| --- | --- | --- |\n| val 1 | val 2 | [link](https://example.com/{i}) |\n\n"
                )),
                15 => md.push_str(&format!("- Bullet item **{i}** with `inline_code` and *emphasis*\n\n")),
                _ => md.push_str(&format!(
                    "Paragraph {i} with **bold text**, *italic emphasis*, `code_span`, and [link](https://example.com/{i}).\n\n"
                )),
            }
        }

        let mut samples_ns = [0u128; 7];
        let mut last_mats = 0usize;
        let mut last_heap_bytes = 0usize;
        let mut last_raw_after_undo = 0usize;
        let mut last_total_blocks = 0usize;

        for slot in &mut samples_ns {
            let mut doc = OpenDocument::file(md.clone(), PathBuf::from("bench-splice.md"));
            let mut tx = rune::Tx::default();
            // Warm first 20 viewport blocks in live_cache.
            for idx in 0..20 {
                doc.blocks.with_block(idx, None, |b| black_box(b.id()));
            }
            doc.blocks.reset_raw_materialization_count();

            let t0 = Instant::now();
            assert!(doc.select_all_blocks(&mut tx));
            doc.delete_selection(&mut tx);
            let heap_bytes = doc.history.history_heap_bytes();
            assert!(doc.apply_undo(&mut tx));
            *slot = t0.elapsed().as_nanos();

            last_mats = doc.blocks.raw_materialization_count();
            last_heap_bytes = heap_bytes;
            last_total_blocks = doc.blocks.len();
            last_raw_after_undo = (0..doc.blocks.len())
                .filter(|&i| doc.blocks.is_raw_at(i))
                .count();
            black_box(doc.blocks.len());
        }

        samples_ns.sort_unstable();
        let median_ms = samples_ns[samples_ns.len() / 2] as f64 / 1e6;
        eprintln!(
            "2000-block select_all+delete+undo: median={median_ms:.3}ms raw_materializations={last_mats} history_heap_bytes={last_heap_bytes} raw_after_undo={last_raw_after_undo}/{last_total_blocks}"
        );
    }

    #[test]
    fn lazy_raw_slot_splice_history_preserves_cache_and_restores_raw_slots() {
        let mut md = String::new();
        for i in 0..600 {
            match i % 20 {
                0 => md.push_str(&format!("# Heading {i}\n\n")),
                5 => md.push_str(&format!(
                    "```rust\nfn example_{i}(n: usize) -> usize {{ n + {i} }}\n```\n\n"
                )),
                10 => md.push_str(&format!(
                    "| **Col A {i}** | `Col B` |\n| --- | --- |\n| row 1 | row 2 |\n\n"
                )),
                15 => md.push_str(&format!(
                    "- List item **{i}** with `code` and *emphasis*\n\n"
                )),
                _ => md.push_str(&format!(
                    "Paragraph {i} with **bold**, *italic*, `inline_code`, and [link](https://example.com/{i}) padding text.\n\n"
                )),
            }
        }

        let md = format!("{}\n", md.trim_end());
        let mut doc = OpenDocument::file(md.clone(), PathBuf::from("lazy-splice.md"));
        let mut tx = rune::Tx::default();
        let total_blocks = doc.blocks.len();
        assert!(total_blocks >= 500);
        let original_md = doc.blocks.to_markdown();
        assert_eq!(original_md, md);

        // Warm visible viewport blocks (indices 0..20) in live_cache.
        let mut warmed_ids = Vec::new();
        for idx in 0..20 {
            let id = doc
                .blocks
                .with_block(idx, None, |b| b.id())
                .expect("warm viewport block");
            warmed_ids.push(id);
            assert!(doc.blocks.live_cache_contains(id));
            assert!(doc.blocks.is_raw_at(idx));
        }

        // Snapshotting the full document via begin_splice_history must trigger zero
        // raw materializations and must not evict any warmed viewport entries.
        doc.blocks.reset_raw_materialization_count();
        let snap_tok = doc.begin_splice_history(0, total_blocks);
        assert_eq!(snap_tok.1.len(), total_blocks);
        assert_eq!(
            doc.blocks.raw_materialization_count(),
            0,
            "snapshotting raw slots must not materialize any raw block"
        );
        for &id in &warmed_ids {
            assert!(
                doc.blocks.live_cache_contains(id),
                "warmed viewport block {id} was evicted by full-span snapshotting"
            );
        }

        // 1. Delete flow: select_all_blocks + delete_selection.
        assert!(doc.select_all_blocks(&mut tx));
        // select_all_blocks only inspects the last block to find its end offset.
        assert_eq!(doc.blocks.raw_materialization_count(), 1);
        doc.blocks.reset_raw_materialization_count();

        doc.delete_selection(&mut tx);
        assert_eq!(
            doc.blocks.raw_materialization_count(),
            0,
            "delete_selection must not materialize any untouched raw blocks"
        );
        let deleted_md = doc.blocks.to_markdown();
        assert_ne!(deleted_md, original_md);

        // History heap bytes should only reflect RawBlockMeta overhead (heading_text
        // strings for the 30 headings) + the single remaining edited block, far below
        // the full document text size (>50 KB).
        let heap_bytes = doc.history.history_heap_bytes();
        assert!(
            heap_bytes < 2_000,
            "expected compact raw-slot history heap bytes, got {heap_bytes} (doc len={})",
            original_md.len()
        );

        // Undo restores all previously raw blocks as BlockSlot::Raw and preserves exact Markdown.
        assert!(doc.apply_undo(&mut tx));
        assert_eq!(doc.blocks.len(), total_blocks);
        assert_eq!(doc.blocks.to_markdown(), original_md);
        for idx in 0..total_blocks {
            assert!(
                doc.blocks.is_raw_at(idx),
                "block {idx} should remain BlockSlot::Raw after undo"
            );
        }

        // Repeated redo/undo cycles on delete.
        for _ in 0..2 {
            assert!(doc.apply_redo(&mut tx));
            assert_eq!(doc.blocks.to_markdown(), deleted_md);
            assert!(doc.apply_undo(&mut tx));
            assert_eq!(doc.blocks.to_markdown(), original_md);
            assert!(doc.blocks.is_raw_at(0));
            assert!(doc.blocks.is_raw_at(total_blocks / 2));
            assert!(doc.blocks.is_raw_at(total_blocks - 1));
        }

        // 2. Cut flow (clipboard extraction + delete_selection).
        assert!(doc.select_all_blocks(&mut tx));
        let sel = doc.selection.expect("selection after select_all_blocks");
        let clip = crate::selection::extract_preview_selection_clipboard(&doc.blocks, sel);
        assert!(clip.is_some());
        doc.blocks.reset_raw_materialization_count();
        doc.delete_selection(&mut tx);
        // Only boundary block 0 (restored as Raw by undo) is read for start_prefix;
        // all 598 untouched interior raw blocks incur zero materializations.
        assert_eq!(doc.blocks.raw_materialization_count(), 1);
        let cut_md = doc.blocks.to_markdown();
        for _ in 0..2 {
            assert!(doc.apply_undo(&mut tx));
            assert_eq!(doc.blocks.to_markdown(), original_md);
            assert!(doc.blocks.is_raw_at(100));
            assert!(doc.apply_redo(&mut tx));
            assert_eq!(doc.blocks.to_markdown(), cut_md);
        }
        assert!(doc.apply_undo(&mut tx));
        assert_eq!(doc.blocks.to_markdown(), original_md);

        // 3. Replace flow (single-line typing over full selection).
        assert!(doc.select_all_blocks(&mut tx));
        doc.blocks.reset_raw_materialization_count();
        assert!(doc.replace_selection_with_text("Replaced content", &mut tx));
        assert_eq!(doc.blocks.raw_materialization_count(), 1);
        let replaced_md = doc.blocks.to_markdown();
        assert!(replaced_md.contains("Replaced content"));
        for _ in 0..2 {
            assert!(doc.apply_undo(&mut tx));
            assert_eq!(doc.blocks.to_markdown(), original_md);
            assert!(doc.blocks.is_raw_at(250));
            assert!(doc.apply_redo(&mut tx));
            assert_eq!(doc.blocks.to_markdown(), replaced_md);
        }
        assert!(doc.apply_undo(&mut tx));
        assert_eq!(doc.blocks.to_markdown(), original_md);

        // 4. Paste flow (multi-line replace_selection_with_text).
        assert!(doc.select_all_blocks(&mut tx));
        doc.blocks.reset_raw_materialization_count();
        assert!(doc.replace_selection_with_text("First line\nSecond line\nThird line", &mut tx));
        assert_eq!(doc.blocks.raw_materialization_count(), 1);
        let pasted_md = doc.blocks.to_markdown();
        assert!(pasted_md.contains("First line"));
        assert!(pasted_md.contains("Third line"));
        for _ in 0..2 {
            assert!(doc.apply_undo(&mut tx));
            assert_eq!(doc.blocks.to_markdown(), original_md);
            assert!(doc.blocks.is_raw_at(350));
            assert!(doc.apply_redo(&mut tx));
            assert_eq!(doc.blocks.to_markdown(), pasted_md);
        }
        assert!(doc.apply_undo(&mut tx));
        assert_eq!(doc.blocks.to_markdown(), original_md);

        // 5. Enter flow over full selection (matches input.rs Enter-over-selection path).
        assert!(doc.select_all_blocks(&mut tx));
        let sel = doc.selection.expect("selection for enter");
        let (span_start, span_end) = doc.selection_block_span(sel).expect("span");
        doc.blocks.reset_raw_materialization_count();
        let old_len = doc.blocks.len();
        let tok = doc.begin_splice_history(span_start, span_end);
        if let Some((target_id, at)) = doc.delete_selection_inner(&mut tx)
            && let Some(idx) = doc.blocks.position_by_id(target_id)
        {
            let split = doc
                .blocks
                .with_block(idx, doc.focused_block, |b| {
                    b.rich_edit()
                        .map(|e| crate::rich_md::split_rich_edit(e, at))
                })
                .flatten();
            if let Some((left, right)) = split {
                if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(idx) {
                    *edit = left;
                }
                let next_id = doc.alloc_block_id();
                doc.blocks.insert_block(
                    idx + 1,
                    EditorBlock::Rich {
                        id: next_id,
                        kind: RichBlockKind::Paragraph,
                        edit: right,
                    },
                );
                doc.focus_rich_block(next_id, Some(0));
                doc.bump_block_rev(target_id);
                doc.refresh_block_metadata();
                doc.mark_blocks_modified();
            }
        }
        let removed_span = span_end - span_start;
        let after_count = doc.blocks.len() + removed_span - old_len;
        doc.finish_splice_history(tok, span_start + after_count);
        assert_eq!(doc.blocks.raw_materialization_count(), 1);
        let enter_md = doc.blocks.to_markdown();
        for _ in 0..2 {
            assert!(doc.apply_undo(&mut tx));
            assert_eq!(doc.blocks.to_markdown(), original_md);
            assert!(doc.blocks.is_raw_at(450));
            assert!(doc.apply_redo(&mut tx));
            assert_eq!(doc.blocks.to_markdown(), enter_md);
        }
        assert!(doc.apply_undo(&mut tx));
        assert_eq!(doc.blocks.to_markdown(), original_md);
    }
}
