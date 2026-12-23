use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use rune::{El, ScrollSpec, col, memo, row, text};
use rune_kit::{Kit, MarkdownStyle, ScrollBar};

use crate::i18n::{Language, mermaid_diagram_label, strings};
use crate::table::subtle_scrollbar_style;

pub(crate) const DEFAULT_MERMAID_TEMPLATE: &str = "flowchart LR\n    A[Start] --> B[End]";
pub(crate) const MERMAID_WIDTH_MIN: f32 = 240.0;
pub(crate) const MERMAID_WIDTH_MAX: f32 = 758.0;

pub(crate) fn quantize_mermaid_width(max_width: f32) -> f32 {
    crate::ui::quantize_width_bucket(max_width, MERMAID_WIDTH_MIN, MERMAID_WIDTH_MAX)
}

pub(crate) fn is_mermaid_language(language: Option<&str>) -> bool {
    language.is_some_and(|lang| {
        lang.eq_ignore_ascii_case("mermaid") || lang.eq_ignore_ascii_case("mmd")
    })
}

pub(crate) fn mermaid_diagram_alt(lang: Language, body: &str) -> String {
    let t = strings(lang);
    let mut diagram_kind: Option<&'static str> = None;
    let mut title: Option<String> = None;
    let mut in_frontmatter = false;

    for (idx, raw_line) in body.lines().enumerate() {
        let line = raw_line.trim();
        if idx == 0 && line == "---" {
            in_frontmatter = true;
            continue;
        }
        if in_frontmatter {
            if line == "---" {
                in_frontmatter = false;
                continue;
            }
            if title.is_none()
                && let Some(rest) = line.strip_prefix("title:")
            {
                let trimmed = rest.trim().trim_matches('"').trim_matches('\'');
                if !trimmed.is_empty() {
                    title = Some(trimmed.to_owned());
                }
            }
            continue;
        }
        if line.is_empty() || line.starts_with("%%") {
            continue;
        }
        if diagram_kind.is_none() {
            let first_word = line
                .split(|c: char| c.is_whitespace() || c == '{' || c == ':')
                .next()
                .unwrap_or("");
            let lower = first_word.to_ascii_lowercase();
            diagram_kind = Some(match lower.as_str() {
                "flowchart" | "graph" => t.mermaid_flowchart,
                "sequencediagram" => t.mermaid_sequence,
                "classdiagram" | "classdiagram-v2" => t.mermaid_class,
                "statediagram" | "statediagram-v2" => t.mermaid_state,
                "erdiagram" => t.mermaid_er,
                "gantt" => t.mermaid_gantt,
                "pie" => {
                    if title.is_none()
                        && let Some(pos) = line.to_ascii_lowercase().find("title ")
                    {
                        let candidate = line[pos + 6..].trim().trim_matches('"');
                        if !candidate.is_empty() {
                            title = Some(candidate.to_owned());
                        }
                    }
                    t.mermaid_pie
                }
                "journey" => t.mermaid_journey,
                "gitgraph" => t.mermaid_git_graph,
                "mindmap" => t.mermaid_mindmap,
                "timeline" => t.mermaid_timeline,
                "quadrantchart" => t.mermaid_quadrant,
                "requirementdiagram" => t.mermaid_requirement,
                "c4context" | "c4container" | "c4component" | "c4dynamic" | "c4deployment" => {
                    t.mermaid_c4
                }
                _ => t.slash_mermaid,
            });
            continue;
        }
        if title.is_none() {
            let lower_line = line.to_ascii_lowercase();
            if let Some(rest) = lower_line
                .strip_prefix("title ")
                .map(|_| line[6..].trim())
                .or_else(|| lower_line.strip_prefix("title:").map(|_| line[6..].trim()))
                .or_else(|| {
                    lower_line
                        .strip_prefix("accTitle:")
                        .or_else(|| lower_line.strip_prefix("acctitle:"))
                        .map(|_| line[9..].trim())
                })
            {
                let candidate = rest.trim_matches('"').trim_matches('\'');
                if !candidate.is_empty() {
                    title = Some(candidate.to_owned());
                    break;
                }
            }
        }
    }

    mermaid_diagram_label(
        lang,
        diagram_kind.unwrap_or(t.slash_mermaid),
        title.as_deref(),
    )
}

pub(crate) fn mermaid_node_border(k: &Kit) -> rune::Color {
    k.alpha(k.c.text_base, if k.dark { 0.48 } else { 0.52 })
}

pub(crate) fn mermaid_style(k: &Kit, max_width: f32) -> MarkdownStyle {
    let c = &k.c;
    let hairline = k.alpha(c.text_base, if k.dark { 0.16 } else { 0.12 });
    let node_fill = if k.dark { c.layer_02 } else { c.bg_base };
    let node_border = mermaid_node_border(k);
    let line = k.alpha(c.text_base, if k.dark { 0.56 } else { 0.48 });
    let cluster_fill = k.alpha(c.text_base, if k.dark { 0.04 } else { 0.03 });
    MarkdownStyle::from_kit(k)
        .diagram(node_fill, node_border, line)
        .diagram_surface(c.bg_base, hairline, cluster_fill)
        .diagram_max_width(max_width.max(240.0))
}

pub(crate) fn estimate_mermaid_height_lines(line_count: usize) -> f32 {
    (160.0 + line_count.max(1) as f32 * 12.0).clamp(180.0, 420.0)
}

#[cfg(test)]
thread_local! {
    static MERMAID_DRAW_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_mermaid_draw_count() {
    MERMAID_DRAW_COUNT.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn mermaid_draw_count() -> usize {
    MERMAID_DRAW_COUNT.with(std::cell::Cell::get)
}

thread_local! {
    static MERMAID_ERROR_STATE: RefCell<HashMap<String, u64>> = RefCell::new(HashMap::new());
}

pub(crate) fn render_mermaid_drawing(
    block_id: u64,
    body: &str,
    max_width: f32,
    lang: Language,
    k: &Kit,
) -> Result<El, String> {
    let avail = quantize_mermaid_width(max_width);
    let inner_max_w = (avail - 32.0).max(200.0);
    let style = mermaid_style(k, inner_max_w);
    #[cfg(test)]
    MERMAID_DRAW_COUNT.with(|c| c.set(c.get() + 1));
    match rune_kit::mermaid::try_drawing(body, &style, inner_max_w) {
        Ok(drawing) => {
            let content = row().px(16.0).py(16.0).center().child(drawing.el);
            let body_el = if drawing.size[0] > inner_max_w + 0.5 {
                let scroller = col()
                    .w_full()
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .scroll_x()
                    .child(content);
                ScrollBar::scroll_bar_styled(scroller, subtle_scrollbar_style(k).horizontal())
            } else {
                col().w_full().center().child(content)
            };
            let alt = mermaid_diagram_alt(lang, body);
            Ok(crate::ui::accessible_image(
                body_el.key(format!("mermaid-diagram-{block_id}")),
                alt,
            ))
        }
        Err(err) => Err(err.to_string()),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_mermaid_memo<V, F>(
    memo_key: String,
    block_id: u64,
    body: &str,
    max_width: f32,
    lang: Language,
    k: &Kit,
    content_version: V,
    error_footer: Option<F>,
) -> El
where
    V: Hash,
    F: FnOnce() -> El,
{
    let quantized_w = quantize_mermaid_width(max_width);
    let quantized_w_bits = quantized_w.to_bits();
    let mut hasher = DefaultHasher::new();
    content_version.hash(&mut hasher);
    quantized_w_bits.hash(&mut hasher);
    k.dark.hash(&mut hasher);
    lang.hash(&mut hasher);
    let version_hash = hasher.finish();

    let diagram_el = memo(
        memo_key.clone(),
        (content_version, quantized_w_bits, k.dark, lang),
        || match render_mermaid_drawing(block_id, body, quantized_w, lang, k) {
            Ok(diagram) => {
                MERMAID_ERROR_STATE.with(|state| {
                    state.borrow_mut().remove(&memo_key);
                });
                col().w_full().child(diagram)
            }
            Err(err_msg) => {
                MERMAID_ERROR_STATE.with(|state| {
                    state.borrow_mut().insert(memo_key.clone(), version_hash);
                });
                col()
                    .w_full()
                    .child(render_mermaid_error_banner(block_id, &err_msg, lang, k))
            }
        },
    );

    let is_error = MERMAID_ERROR_STATE.with(|state| {
        state
            .borrow()
            .get(&memo_key)
            .is_some_and(|&h| h == version_hash)
    });
    if is_error && let Some(build_footer) = error_footer {
        col().w_full().child(diagram_el).child(build_footer())
    } else {
        diagram_el
    }
}

pub(crate) fn render_mermaid_error_banner(
    block_id: u64,
    message: &str,
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let c = &k.c;
    let border = k.alpha(c.danger.icon, if k.dark { 0.35 } else { 0.25 });
    let bg = k.alpha(c.danger.bg, if k.dark { 0.55 } else { 0.85 });
    let a11y_label = if message.trim().is_empty() {
        format!("{}. {}", t.mermaid_error_title, t.mermaid_error_hint)
    } else {
        format!(
            "{}: {}. {}",
            t.mermaid_error_title,
            message.trim(),
            t.mermaid_error_hint
        )
    };
    let mut banner = col()
        .key(format!("mermaid-error-{block_id}"))
        .label(a11y_label)
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(2.0)
        .fill(bg)
        .border_sides([0.0, 0.0, 0.5, 0.0], border)
        .child(
            text(t.mermaid_error_title.to_owned())
                .font(crate::ui::scaled_text_style(k, 12.0, 600.0, 17.0))
                .color(c.danger.fg)
                .wrap()
                .wrap_anywhere()
                .w_full(),
        )
        .child(
            text(t.mermaid_error_hint.to_owned())
                .font(crate::ui::scaled_text_style(k, 11.5, 400.0, 16.0))
                .color(c.text_muted)
                .wrap()
                .wrap_anywhere()
                .w_full(),
        );
    if !message.trim().is_empty() {
        banner = banner.child(
            text(message.to_owned())
                .font(crate::ui::scaled_text_style(k, 11.5, 400.0, 16.0))
                .color(c.text_faint)
                .wrap()
                .wrap_anywhere()
                .w_full(),
        );
    }
    crate::ui::alert_banner(banner)
}
