use rune::{Align, Cursor, El, ScrollSpec, Side, TextStyle, col, el, row, text};
use rune_kit::{Kit, ScrollBar};

use crate::State;
use crate::i18n::{Language, strings};
use crate::rich_md::{EditorBlock, RichBlockKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SlashCommand {
    Heading1,
    Heading2,
    Heading3,
    Paragraph,
    BulletList,
    OrderedList,
    TaskList,
    Quote,
    CodeBlock,
    Mermaid,
    Table,
    Rule,
}

const ALL_COMMANDS: &[SlashCommand] = &[
    SlashCommand::Heading1,
    SlashCommand::Heading2,
    SlashCommand::Heading3,
    SlashCommand::Paragraph,
    SlashCommand::BulletList,
    SlashCommand::OrderedList,
    SlashCommand::TaskList,
    SlashCommand::Quote,
    SlashCommand::CodeBlock,
    SlashCommand::Mermaid,
    SlashCommand::Table,
    SlashCommand::Rule,
];

impl SlashCommand {
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Heading1 => "h1",
            Self::Heading2 => "h2",
            Self::Heading3 => "h3",
            Self::Paragraph => "text",
            Self::BulletList => "bullet",
            Self::OrderedList => "numbered",
            Self::TaskList => "todo",
            Self::Quote => "quote",
            Self::CodeBlock => "code",
            Self::Mermaid => "mermaid",
            Self::Table => "table",
            Self::Rule => "rule",
        }
    }

    pub(crate) fn label(self, lang: Language) -> &'static str {
        let t = strings(lang);
        match self {
            Self::Heading1 => t.slash_heading1,
            Self::Heading2 => t.slash_heading2,
            Self::Heading3 => t.slash_heading3,
            Self::Paragraph => t.slash_paragraph,
            Self::BulletList => t.slash_bullet_list,
            Self::OrderedList => t.slash_ordered_list,
            Self::TaskList => t.slash_task_list,
            Self::Quote => t.slash_quote,
            Self::CodeBlock => t.slash_code_block,
            Self::Mermaid => t.slash_mermaid,
            Self::Table => t.slash_table,
            Self::Rule => t.slash_rule,
        }
    }

    pub(crate) fn badge(self) -> &'static str {
        match self {
            Self::Heading1 => "H1",
            Self::Heading2 => "H2",
            Self::Heading3 => "H3",
            Self::Paragraph => "T",
            Self::BulletList => "•",
            Self::OrderedList => "1.",
            Self::TaskList => "☑",
            Self::Quote => "❝",
            Self::CodeBlock => "</>",
            Self::Mermaid => "◇",
            Self::Table => "⊞",
            Self::Rule => "—",
        }
    }

    pub(crate) fn hint(self) -> &'static str {
        match self {
            Self::Heading1 => "#",
            Self::Heading2 => "##",
            Self::Heading3 => "###",
            Self::Paragraph => "",
            Self::BulletList => "-",
            Self::OrderedList => "1.",
            Self::TaskList => "- [ ]",
            Self::Quote => ">",
            Self::CodeBlock => "```",
            Self::Mermaid => "```mermaid",
            Self::Table => "| |",
            Self::Rule => "---",
        }
    }

    fn aliases(self) -> &'static [&'static str] {
        match self {
            Self::Heading1 => &["h1", "heading1", "title", "biaoti", "bt1"],
            Self::Heading2 => &["h2", "heading2", "subtitle", "biaoti2", "bt2"],
            Self::Heading3 => &["h3", "heading3", "biaoti3", "bt3"],
            Self::Paragraph => &["p", "text", "para", "paragraph", "zhengwen"],
            Self::BulletList => &["ul", "list", "bullet", "wuxuliebiao"],
            Self::OrderedList => &["ol", "numbered", "ordered", "youxuliebiao"],
            Self::TaskList => &["todo", "task", "check", "checkbox", "daiban"],
            Self::Quote => &["quote", "blockquote", "yinyong"],
            Self::CodeBlock => &["code", "fence", "daima"],
            Self::Mermaid => &[
                "mermaid",
                "mmd",
                "diagram",
                "flowchart",
                "chart",
                "tubiao",
                "liuchengtu",
            ],
            Self::Table => &["table", "biaoge"],
            Self::Rule => &["hr", "rule", "divider", "line", "fengexian"],
        }
    }

    pub(crate) fn matches(self, query: &str) -> bool {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return true;
        }
        self.label(Language::Zh).to_ascii_lowercase().contains(&q)
            || self.label(Language::En).to_ascii_lowercase().contains(&q)
            || self.hint().contains(&q)
            || self.aliases().iter().any(|a| a.contains(&q))
    }
}

pub(crate) fn filter_commands(query: &str) -> Vec<SlashCommand> {
    ALL_COMMANDS
        .iter()
        .copied()
        .filter(|cmd| cmd.matches(query))
        .collect()
}

pub(crate) fn active_slash_query(block: &EditorBlock, dismissed_id: Option<u64>) -> Option<&str> {
    let EditorBlock::Rich { id, edit, .. } = block else {
        return None;
    };
    if dismissed_id == Some(*id) {
        return None;
    }
    let rest = edit.text.strip_prefix('/')?;
    (!rest.contains('\n')).then_some(rest)
}

pub(crate) fn slash_menu_overlay(s: &State, k: &Kit, overlays: &mut Vec<El>) {
    let Some(doc) = s.active_document() else {
        return;
    };
    let Some(focused_id) = doc.focused_block else {
        return;
    };
    let Some(query) = doc
        .blocks
        .with_block_by_id(focused_id, doc.focused_block, |block| {
            active_slash_query(block, doc.slash_dismissed_block).map(str::to_owned)
        })
        .flatten()
    else {
        return;
    };

    let lang = s.appearance.language;
    let t = strings(lang);
    let c = &k.c;
    let hairline = k.alpha(c.text_base, if k.dark { 0.16 } else { 0.10 });
    let commands = filter_commands(&query);
    let selected = if commands.is_empty() {
        0
    } else {
        doc.slash_selected.min(commands.len() - 1)
    };

    let mut list = col().w_full().padding(4.0).gap(2.0);
    if commands.is_empty() {
        list = list.child(
            row().w_full().px(10.0).py(8.0).child(
                text(t.no_matching_commands)
                    .font(k.ty.ui_compact)
                    .color(c.text_faint),
            ),
        );
    } else {
        for (idx, cmd) in commands.into_iter().enumerate() {
            let cmd_label = cmd.label(lang);
            let active_row = idx == selected;
            let row_bg = if active_row {
                c.layer_02
            } else {
                rune::Color::TRANSPARENT
            };
            let badge_bg = k.alpha(c.text_base, if k.dark { 0.08 } else { 0.05 });
            let mut item = row()
                .key(format!("slash-item-{}", cmd.id()))
                .role("button")
                .label(cmd_label)
                .w_full()
                .h(34.0)
                .px(8.0)
                .center_y()
                .justify_between()
                .radius(6.0)
                .fill(row_bg)
                .hover(c.hover)
                .press(c.pressed)
                .cursor(Cursor::Pointer)
                .on_press_tx(move |s: &mut State, tx| {
                    let lang = s.appearance.language;
                    if let Some(doc) = s.active_document_mut() {
                        doc.apply_slash_command(focused_id, cmd, lang, tx);
                    }
                })
                .child(
                    row()
                        .center_y()
                        .gap(8.0)
                        .a11y_hidden()
                        .child(
                            row()
                                .size(24.0, 22.0)
                                .center()
                                .radius(5.0)
                                .fill(badge_bg)
                                .child(
                                    text(cmd.badge())
                                        .font(TextStyle::new(11.0, 600.0).lh(14.0))
                                        .color(c.text_muted),
                                ),
                        )
                        .child(text(cmd_label).font(k.ty.ui_compact).color(c.text_base)),
                );
            if !cmd.hint().is_empty() {
                item = item.child(
                    text(cmd.hint())
                        .font(k.ty.small)
                        .color(c.text_faint)
                        .a11y_hidden(),
                );
            }
            list = list.child(item);
        }
    }

    let scroll_list = col()
        .key("slash-menu-scroll")
        .w_full()
        .max_h(400.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(list)
        .scroll_bar(k);

    let menu = col()
        .key("slash-menu")
        .w(244.0)
        .radius(10.0)
        .fill(c.bg_base)
        .border(1.0, hairline)
        .clip_rounded(10.0)
        .child(scroll_list);
    let menu = k.elevate(menu, &k.elevation.overlay).anchored_fit(
        format!("rich-block-{focused_id}"),
        Side::Bottom,
        Align::Start,
        6.0,
    );
    overlays.push(menu);
}

fn convert_choice_label(id_suffix: &str, lang: Language) -> &'static str {
    let t = strings(lang);
    match id_suffix {
        "para" => t.convert_paragraph,
        "h1" => t.slash_heading1,
        "h2" => t.slash_heading2,
        "h3" => t.slash_heading3,
        "bullet" => t.slash_bullet_list,
        "numbered" => t.slash_ordered_list,
        "task" => t.convert_task,
        "quote" => t.convert_quote,
        _ => t.convert_paragraph,
    }
}

const CONVERT_CHOICES: &[(&str, &str, RichBlockKind)] = &[
    ("para", "T", RichBlockKind::Paragraph),
    ("h1", "H1", RichBlockKind::Heading(1)),
    ("h2", "H2", RichBlockKind::Heading(2)),
    ("h3", "H3", RichBlockKind::Heading(3)),
    ("bullet", "•", RichBlockKind::Bullet(0)),
    ("numbered", "1.", RichBlockKind::Numbered(0)),
    (
        "task",
        "☑",
        RichBlockKind::Task {
            level: 0,
            checked: false,
        },
    ),
    ("quote", "❝", RichBlockKind::Quote),
];

pub(crate) fn block_menu_overlay(s: &State, k: &Kit, overlays: &mut Vec<El>) {
    let Some(doc) = s.active_document() else {
        return;
    };
    let Some(idx) = doc.block_menu else {
        return;
    };
    let count = doc.blocks.len();
    let Some((block_id, rich_kind)) = doc.blocks.with_block(idx, doc.focused_block, |block| {
        let rich_kind = match block {
            EditorBlock::Rich { kind, .. } => Some(*kind),
            _ => None,
        };
        (block.id(), rich_kind)
    }) else {
        return;
    };

    let lang = s.appearance.language;
    let t = strings(lang);
    let c = &k.c;
    let hairline = k.alpha(c.text_base, if k.dark { 0.16 } else { 0.10 });
    overlays.push(
        el().key("block-menu-backdrop")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .fill(rune::Color::TRANSPARENT)
            .on_press(|s: &mut State| {
                if let Some(doc) = s.active_document_mut() {
                    doc.block_menu = None;
                }
            }),
    );

    let action_row = |key: &'static str,
                      label: &'static str,
                      danger: bool,
                      on_press: Box<dyn Fn(&mut State) + 'static>| {
        row()
            .key(key)
            .role("button")
            .label(label)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .w_full()
            .h(30.0)
            .px(10.0)
            .center_y()
            .radius(6.0)
            .hover(c.hover)
            .press(c.pressed)
            .on_press(move |s: &mut State| on_press(s))
            .child(
                text(label)
                    .font(k.ty.ui_compact)
                    .color(if danger { c.danger.fg } else { c.text_base })
                    .a11y_hidden(),
            )
    };

    let mut items = col().w_full().padding(4.0).gap(2.0);
    if let Some(cur_kind) = rich_kind {
        let mut strip = row().w_full().px(4.0).py(4.0).gap(2.0).center_y();
        for &(id_suffix, badge, target_kind) in CONVERT_CHOICES {
            let label = convert_choice_label(id_suffix, lang);
            let active = cur_kind == target_kind;
            strip = strip.child(
                row()
                    .key(format!("block-convert-{id_suffix}"))
                    .role("button")
                    .label(label)
                    .help(label)
                    .w(24.0)
                    .h(24.0)
                    .center()
                    .radius(5.0)
                    .fill(if active {
                        c.layer_02
                    } else {
                        rune::Color::TRANSPARENT
                    })
                    .hover(c.hover)
                    .press(c.pressed)
                    .cursor(Cursor::Pointer)
                    .on_press_tx(move |s: &mut State, tx| {
                        if let Some(doc) = s.active_document_mut() {
                            if let Some(EditorBlock::Rich { kind, edit, .. }) =
                                doc.blocks.materialize_mut(idx)
                            {
                                *kind = target_kind;
                                edit.focused = true;
                                doc.focused_block = Some(block_id);
                            }
                            doc.block_menu = None;
                            doc.bump_block_rev(block_id);
                            doc.refresh_block_metadata();
                            doc.mark_blocks_modified();
                            tx.focus(format!("rich-block-{block_id}"), false);
                        }
                    })
                    .child(
                        text(badge)
                            .font(TextStyle::new(11.0, 600.0).lh(14.0))
                            .color(if active { c.text_base } else { c.text_muted })
                            .a11y_hidden(),
                    ),
            );
        }
        items = items
            .child(strip)
            .child(el().w_full().h(1.0).my(2.0).fill(hairline));
    }

    if idx > 0 {
        items = items.child(action_row(
            "block-menu-up",
            t.move_up,
            false,
            Box::new(move |s: &mut State| {
                if let Some(doc) = s.active_document_mut() {
                    doc.move_block_slot(idx, idx - 1);
                    doc.block_menu = None;
                }
            }),
        ));
    }
    if idx + 1 < count {
        items = items.child(action_row(
            "block-menu-down",
            t.move_down,
            false,
            Box::new(move |s: &mut State| {
                if let Some(doc) = s.active_document_mut() {
                    doc.move_block_slot(idx, idx + 2);
                    doc.block_menu = None;
                }
            }),
        ));
    }
    items = items.child(action_row(
        "block-menu-duplicate",
        t.duplicate_block,
        false,
        Box::new(move |s: &mut State| {
            if let Some(doc) = s.active_document_mut() {
                doc.duplicate_editor_block(idx);
                doc.block_menu = None;
            }
        }),
    ));
    items = items.child(action_row(
        "block-menu-delete",
        t.delete,
        true,
        Box::new(move |s: &mut State| {
            if let Some(doc) = s.active_document_mut() {
                doc.delete_editor_block(idx);
                doc.block_menu = None;
            }
        }),
    ));

    let menu = col()
        .key("block-menu")
        .w(218.0)
        .radius(10.0)
        .fill(c.bg_base)
        .border(1.0, hairline)
        .child(items);
    let menu = k.elevate(menu, &k.elevation.overlay).anchored_fit(
        format!("block-drag-{idx}"),
        Side::Bottom,
        Align::Start,
        4.0,
    );
    overlays.push(menu);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_md::new_rich_edit;

    #[test]
    fn slash_commands_filter_by_alias_label_and_markdown_hint() {
        assert_eq!(filter_commands("").len(), ALL_COMMANDS.len());
        assert_eq!(filter_commands("h2"), vec![SlashCommand::Heading2]);
        assert_eq!(filter_commands("code"), vec![SlashCommand::CodeBlock]);
        assert_eq!(filter_commands("todo"), vec![SlashCommand::TaskList]);
        assert_eq!(filter_commands("表格"), vec![SlashCommand::Table]);
        assert!(filter_commands("zzzz").is_empty());
    }

    #[test]
    fn active_slash_query_respects_dismissed_flag_and_multiline() {
        let block = EditorBlock::Rich {
            id: 5,
            kind: RichBlockKind::Paragraph,
            edit: new_rich_edit("/h2", Vec::new()),
        };
        assert_eq!(active_slash_query(&block, None), Some("h2"));
        assert_eq!(active_slash_query(&block, Some(5)), None);

        let multiline = EditorBlock::Rich {
            id: 6,
            kind: RichBlockKind::Paragraph,
            edit: new_rich_edit("/a\nb", Vec::new()),
        };
        assert_eq!(active_slash_query(&multiline, None), None);
    }
}
