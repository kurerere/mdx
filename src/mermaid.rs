use std::hash::Hash;

use rune::{El, ScrollSpec, TextStyle, col, memo, row, text};
use rune_kit::{Kit, MarkdownStyle, ScrollBar};

use crate::table::subtle_scrollbar_style;

pub(crate) const DEFAULT_MERMAID_TEMPLATE: &str = "flowchart LR\n    A[Start] --> B[End]";

pub(crate) fn is_mermaid_language(language: Option<&str>) -> bool {
    language.is_some_and(|lang| {
        lang.eq_ignore_ascii_case("mermaid") || lang.eq_ignore_ascii_case("mmd")
    })
}

pub(crate) fn mermaid_style(k: &Kit, max_width: f32) -> MarkdownStyle {
    let c = &k.c;
    let hairline = k.alpha(c.text_base, if k.dark { 0.16 } else { 0.12 });
    let node_fill = if k.dark { c.layer_02 } else { c.bg_base };
    let node_border = k.alpha(c.text_base, if k.dark { 0.20 } else { 0.18 });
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

pub(crate) fn render_mermaid_drawing(
    block_id: u64,
    body: &str,
    max_width: f32,
    k: &Kit,
) -> Result<El, String> {
    let avail = max_width.max(240.0);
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
            Ok(body_el.key(format!("mermaid-diagram-{block_id}")))
        }
        Err(err) => Err(err.to_string()),
    }
}

pub(crate) fn render_mermaid_memo<V, F>(
    memo_key: String,
    block_id: u64,
    body: &str,
    max_width: f32,
    k: &Kit,
    extra_version: V,
    error_footer: Option<F>,
) -> El
where
    V: Hash,
    F: FnOnce() -> El,
{
    memo(
        memo_key,
        (body, max_width.to_bits(), k.dark, extra_version),
        || match render_mermaid_drawing(block_id, body, max_width, k) {
            Ok(diagram) => col().w_full().child(diagram),
            Err(err_msg) => {
                let mut container = col()
                    .w_full()
                    .child(render_mermaid_error_banner(block_id, &err_msg, k));
                if let Some(build_footer) = error_footer {
                    container = container.child(build_footer());
                }
                container
            }
        },
    )
}

pub(crate) fn render_mermaid_error_banner(block_id: u64, message: &str, k: &Kit) -> El {
    let c = &k.c;
    let border = k.alpha(c.danger.icon, if k.dark { 0.35 } else { 0.25 });
    let bg = k.alpha(c.danger.bg, if k.dark { 0.55 } else { 0.85 });
    row()
        .key(format!("mermaid-error-{block_id}"))
        .w_full()
        .px(12.0)
        .py(8.0)
        .fill(bg)
        .border_sides([0.0, 0.0, 0.5, 0.0], border)
        .child(
            text(message.to_owned())
                .font(TextStyle {
                    size: 12.0,
                    line_height: 17.0,
                    ..k.ty.ui_compact
                })
                .color(c.danger.fg)
                .wrap()
                .wrap_anywhere()
                .w_full(),
        )
}
