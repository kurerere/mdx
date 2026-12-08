use crate::rich_md::RichBlockKind;
use rune::{Align, RichStyle, TextEdit, TextStyle};
use rune_kit::Kit;

pub(crate) fn rich_style_for_kit(k: &Kit) -> RichStyle {
    let c = &k.c;
    let link_color = if k.dark {
        rune::oklch(0.72, 0.14, 250.0)
    } else {
        rune::oklch(0.52, 0.16, 252.0)
    };
    RichStyle {
        code_fg: Some(c.text_base),
        code_bg: k.alpha(c.text_base, if k.dark { 0.12 } else { 0.06 }),
        code_block_bg: k.alpha(c.text_base, if k.dark { 0.09 } else { 0.032 }),
        link: link_color,
        quote_bar: k.alpha(c.text_base, if k.dark { 0.28 } else { 0.18 }),
        marker: Some(c.text_muted),
    }
}

pub(crate) struct HitTextCache {
    sans: String,
    mono: String,
    epoch: u64,
    calls: u32,
    ts: rune::text::TextSystem,
}

thread_local! {
    static HIT_TEXT_SYSTEM: std::cell::RefCell<Option<HitTextCache>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) fn with_hit_text_system<R>(
    sans: &str,
    mono: &str,
    f: impl FnOnce(&mut rune::text::TextSystem) -> R,
) -> R {
    HIT_TEXT_SYSTEM.with_borrow_mut(|slot| {
        let current_epoch = rune::text::font_epoch();
        match slot.as_mut() {
            None => {
                *slot = Some(HitTextCache {
                    sans: sans.to_owned(),
                    mono: mono.to_owned(),
                    epoch: current_epoch,
                    calls: 0,
                    ts: rune::text::TextSystem::new(&[], (sans, mono)),
                });
            }
            Some(cache) => {
                if cache.sans != sans || cache.mono != mono {
                    cache.ts.set_families(sans, mono);
                    sans.clone_into(&mut cache.sans);
                    mono.clone_into(&mut cache.mono);
                    cache.epoch = rune::text::font_epoch();
                } else if cache.epoch != current_epoch {
                    cache.ts = rune::text::TextSystem::new(&[], (sans, mono));
                    cache.epoch = rune::text::font_epoch();
                }
            }
        }
        let cache = slot.as_mut().expect("hit text system initialized");
        cache.calls = cache.calls.wrapping_add(1);
        if cache.calls.is_multiple_of(256) {
            cache.ts.end_commit();
        }
        f(&mut cache.ts)
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn hit_test_rich_edit(
    edit: &TextEdit,
    font_style: TextStyle,
    rich_style: RichStyle,
    align: Align,
    center_y: bool,
    sans_family: &str,
    mono_family: &str,
    box_w: f32,
    box_h: f32,
    click_x: f32,
    click_y: f32,
) -> usize {
    if edit.text.is_empty() {
        return 0;
    }
    let flat_spans = if edit.is_plain() {
        Vec::new()
    } else {
        let (spans, _, _, _) = edit.rich_display_specs(font_style, rich_style);
        rune::text::flatten_spans(&spans)
    };
    let parley_align = match align {
        Align::Start => rune::text::parley::Alignment::Start,
        Align::Center => rune::text::parley::Alignment::Center,
        Align::End => rune::text::parley::Alignment::End,
    };
    let options = rune::text::RichLayoutOptions::new()
        .align(parley_align)
        .wrap_anywhere();
    let max_width = (box_w > 0.0 && box_w.is_finite()).then_some(box_w);
    let idx = with_hit_text_system(sans_family, mono_family, |ts| {
        let layout =
            ts.layout_rich_with(&edit.text, &flat_spans, font_style, 1.0, max_width, options);
        let y = if center_y {
            let text_h = rune::text::layout_height(&layout, font_style, 1.0);
            let y_off = ((box_h - text_h) * 0.5).max(0.0);
            (click_y - y_off).max(0.0)
        } else {
            click_y
        };
        rune::text::cursor_from_point(&layout, click_x, y).index()
    });
    edit.text.floor_char_boundary(idx.min(edit.text.len()))
}

pub(crate) fn rich_text_style(kind: RichBlockKind, k: &Kit) -> TextStyle {
    if let Some(lvl) = kind.heading_level() {
        let (size, weight, lh) = match lvl {
            1 => (26.0, 700.0, 36.0),
            2 => (20.0, 600.0, 30.0),
            3 => (16.5, 600.0, 25.0),
            4 => (15.0, 600.0, 22.5),
            _ => (14.0, 600.0, 21.0),
        };
        return TextStyle {
            size,
            weight,
            line_height: lh,
            ..k.ty.body
        };
    }
    if kind.is_quote() {
        TextStyle {
            size: 14.5,
            line_height: 23.0,
            ..k.ty.body
        }
    } else {
        TextStyle {
            size: 15.0,
            line_height: 25.0,
            ..k.ty.body
        }
    }
}
