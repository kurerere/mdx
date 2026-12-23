use crate::rich_md::RichBlockKind;
use rune::{Align, Block, Color, Family, MarkRange, OpticalSize, RichStyle, TextEdit, TextStyle};
use rune_kit::Kit;
use std::rc::Rc;

const MAX_LAYOUT_CACHE_ENTRIES: usize = 8;

#[inline]
fn f32_key_bits(v: f32) -> u32 {
    if v == 0.0 {
        0.0f32.to_bits()
    } else {
        v.to_bits()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ColorKey([u32; 4]);

impl From<Color> for ColorKey {
    fn from(c: Color) -> Self {
        Self([
            f32_key_bits(c.r),
            f32_key_bits(c.g),
            f32_key_bits(c.b),
            f32_key_bits(c.a),
        ])
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpticalSizeKey {
    Auto,
    FontDefault,
    Fixed(u32),
}

impl From<OpticalSize> for OpticalSizeKey {
    fn from(opsz: OpticalSize) -> Self {
        match opsz {
            OpticalSize::Auto => Self::Auto,
            OpticalSize::FontDefault => Self::FontDefault,
            OpticalSize::Fixed(v) => Self::Fixed(f32_key_bits(v)),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct TextStyleKey {
    size: u32,
    weight: u32,
    family: Family,
    line_height: u32,
    tracking: u32,
    variations: &'static str,
    features: &'static str,
    optical_size: OpticalSizeKey,
    italic: bool,
}

impl From<TextStyle> for TextStyleKey {
    fn from(s: TextStyle) -> Self {
        Self {
            size: f32_key_bits(s.size),
            weight: f32_key_bits(s.weight),
            family: s.family,
            line_height: f32_key_bits(s.line_height),
            tracking: f32_key_bits(s.tracking),
            variations: s.variations,
            features: s.features,
            optical_size: s.optical_size.into(),
            italic: s.italic,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct RichStyleKey {
    code_fg: Option<ColorKey>,
    code_bg: ColorKey,
    code_block_bg: ColorKey,
    link: ColorKey,
    quote_bar: ColorKey,
    marker: Option<ColorKey>,
}

impl From<RichStyle> for RichStyleKey {
    fn from(s: RichStyle) -> Self {
        Self {
            code_fg: s.code_fg.map(ColorKey::from),
            code_bg: s.code_bg.into(),
            code_block_bg: s.code_block_bg.into(),
            link: s.link.into(),
            quote_bar: s.quote_bar.into(),
            marker: s.marker.map(ColorKey::from),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AlignKey {
    Start,
    Center,
    End,
}

impl From<Align> for AlignKey {
    fn from(a: Align) -> Self {
        match a {
            Align::Start => Self::Start,
            Align::Center => Self::Center,
            Align::End => Self::End,
        }
    }
}

struct LayoutCacheEntry {
    text: String,
    is_plain: bool,
    marks: Vec<MarkRange>,
    blocks: Vec<Block>,
    font_style: TextStyleKey,
    rich_style: Option<RichStyleKey>,
    align: AlignKey,
    max_width_bits: Option<u32>,
    font_epoch: u64,
    layout: Rc<rune::text::parley::Layout<rune::text::Ink>>,
}

impl LayoutCacheEntry {
    #[allow(clippy::too_many_arguments)]
    fn matches(
        &self,
        edit: &TextEdit,
        is_plain: bool,
        font_style: TextStyleKey,
        rich_style: Option<RichStyleKey>,
        align: AlignKey,
        max_width_bits: Option<u32>,
        font_epoch: u64,
    ) -> bool {
        self.font_epoch == font_epoch
            && self.max_width_bits == max_width_bits
            && self.align == align
            && self.is_plain == is_plain
            && self.text.len() == edit.text.len()
            && self.font_style == font_style
            && self.rich_style == rich_style
            && self.text == edit.text
            && (is_plain
                || (self.marks.as_slice() == edit.marks()
                    && self.blocks.as_slice() == edit.blocks()))
    }
}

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
    layouts: Vec<LayoutCacheEntry>,
    #[cfg(test)]
    layout_hits: u64,
    #[cfg(test)]
    layout_misses: u64,
}

thread_local! {
    static HIT_TEXT_SYSTEM: std::cell::RefCell<Option<HitTextCache>> =
        const { std::cell::RefCell::new(None) };
}

fn with_hit_text_cache<R>(sans: &str, mono: &str, f: impl FnOnce(&mut HitTextCache) -> R) -> R {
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
                    layouts: Vec::with_capacity(MAX_LAYOUT_CACHE_ENTRIES),
                    #[cfg(test)]
                    layout_hits: 0,
                    #[cfg(test)]
                    layout_misses: 0,
                });
            }
            Some(cache) => {
                if cache.sans != sans || cache.mono != mono {
                    cache.ts.set_families(sans, mono);
                    sans.clone_into(&mut cache.sans);
                    mono.clone_into(&mut cache.mono);
                    cache.epoch = rune::text::font_epoch();
                    cache.layouts.clear();
                } else if cache.epoch != current_epoch {
                    cache.ts = rune::text::TextSystem::new(&[], (sans, mono));
                    cache.epoch = rune::text::font_epoch();
                    cache.layouts.clear();
                }
            }
        }
        let cache = slot.as_mut().expect("hit text system initialized");
        cache.calls = cache.calls.wrapping_add(1);
        if cache.calls.is_multiple_of(256) {
            cache.ts.end_commit();
        }
        f(cache)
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
    let is_plain = edit.is_plain();
    let can_cache = edit.preedit().is_none() && !edit.has_concealed() && !edit.has_replacements();
    let parley_align = match align {
        Align::Start => rune::text::parley::Alignment::Start,
        Align::Center => rune::text::parley::Alignment::Center,
        Align::End => rune::text::parley::Alignment::End,
    };
    let options = rune::text::RichLayoutOptions::new()
        .align(parley_align)
        .wrap_anywhere();
    let max_width = (box_w > 0.0 && box_w.is_finite()).then_some(box_w);
    let max_width_bits = max_width.map(f32::to_bits);
    let font_style_key = TextStyleKey::from(font_style);
    let rich_style_key = (!is_plain).then(|| RichStyleKey::from(rich_style));
    let align_key = AlignKey::from(align);

    let idx = with_hit_text_cache(sans_family, mono_family, |cache| {
        let layout = if can_cache {
            if let Some(pos) = cache.layouts.iter().position(|entry| {
                entry.matches(
                    edit,
                    is_plain,
                    font_style_key,
                    rich_style_key,
                    align_key,
                    max_width_bits,
                    cache.epoch,
                )
            }) {
                #[cfg(test)]
                {
                    cache.layout_hits += 1;
                }
                if pos != 0 {
                    cache.layouts[..=pos].rotate_right(1);
                }
                Rc::clone(&cache.layouts[0].layout)
            } else {
                #[cfg(test)]
                {
                    cache.layout_misses += 1;
                }
                let flat_spans = if is_plain {
                    Vec::new()
                } else {
                    let (spans, _, _, _) = edit.rich_display_specs(font_style, rich_style);
                    rune::text::flatten_spans(&spans)
                };
                let layout = cache.ts.layout_rich_with(
                    &edit.text,
                    &flat_spans,
                    font_style,
                    1.0,
                    max_width,
                    options,
                );
                if cache.layouts.len() == MAX_LAYOUT_CACHE_ENTRIES {
                    cache.layouts.pop();
                }
                cache.layouts.insert(
                    0,
                    LayoutCacheEntry {
                        text: edit.text.clone(),
                        is_plain,
                        marks: if is_plain {
                            Vec::new()
                        } else {
                            edit.marks().to_vec()
                        },
                        blocks: if is_plain {
                            Vec::new()
                        } else {
                            edit.blocks().to_vec()
                        },
                        font_style: font_style_key,
                        rich_style: rich_style_key,
                        align: align_key,
                        max_width_bits,
                        font_epoch: cache.epoch,
                        layout: Rc::clone(&layout),
                    },
                );
                layout
            }
        } else {
            #[cfg(test)]
            {
                cache.layout_misses += 1;
            }
            let flat_spans = if is_plain {
                Vec::new()
            } else {
                let (spans, _, _, _) = edit.rich_display_specs(font_style, rich_style);
                rune::text::flatten_spans(&spans)
            };
            cache
                .ts
                .layout_rich_with(&edit.text, &flat_spans, font_style, 1.0, max_width, options)
        };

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

#[cfg(test)]
pub(crate) fn rich_text_style(kind: RichBlockKind, k: &Kit) -> TextStyle {
    rich_text_style_with_line_height(kind, k, crate::settings::LINE_HEIGHT_DEFAULT)
}

pub(crate) fn rich_text_style_with_line_height(
    kind: RichBlockKind,
    k: &Kit,
    line_height: f32,
) -> TextStyle {
    let lh_scale = crate::settings::line_height_scale(line_height);
    if let Some(lvl) = kind.heading_level() {
        let (size, weight, lh) = match lvl {
            1 => (26.0, 700.0, 36.0),
            2 => (20.0, 600.0, 30.0),
            3 => (16.5, 600.0, 25.0),
            4 => (15.0, 600.0, 22.5),
            _ => (14.0, 600.0, 21.0),
        };
        return TextStyle {
            size: k.text_size(size),
            weight,
            line_height: k.text_size(lh * lh_scale),
            ..k.ty.body
        };
    }
    if kind.is_quote() {
        TextStyle {
            size: k.text_size(14.5),
            line_height: k.text_size(23.0 * lh_scale),
            ..k.ty.body
        }
    } else {
        TextStyle {
            size: k.text_size(15.0),
            line_height: k.text_size(25.0 * lh_scale),
            ..k.ty.body
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings;
    use rune::Mark;

    fn reset_hit_test_cache() {
        HIT_TEXT_SYSTEM.with_borrow_mut(|slot| {
            *slot = None;
        });
    }

    fn cache_stats() -> (u64, u64, usize) {
        HIT_TEXT_SYSTEM.with_borrow(|slot| {
            slot.as_ref().map_or((0, 0, 0), |c| {
                (c.layout_hits, c.layout_misses, c.layouts.len())
            })
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn uncached_hit_test_rich_edit(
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
        let mut ts = rune::text::TextSystem::new(&[], (sans_family, mono_family));
        let layout =
            ts.layout_rich_with(&edit.text, &flat_spans, font_style, 1.0, max_width, options);
        let y = if center_y {
            let text_h = rune::text::layout_height(&layout, font_style, 1.0);
            let y_off = ((box_h - text_h) * 0.5).max(0.0);
            (click_y - y_off).max(0.0)
        } else {
            click_y
        };
        let idx = rune::text::cursor_from_point(&layout, click_x, y).index();
        edit.text.floor_char_boundary(idx.min(edit.text.len()))
    }

    #[test]
    fn hit_test_rich_edit_reuses_cached_layout_for_plain_and_rich_drags() {
        settings::register_bundled_fonts();
        reset_hit_test_cache();

        let style = TextStyle::new(15.0, 400.0).lh(25.0);
        let rich_style = RichStyle::default();
        let (sans, mono) = settings::AppearanceSettings::default().font_families();

        let plain = TextEdit::new("Hello world, this is a plain paragraph for drag hit testing.");
        let mut rich = TextEdit::new("Hello bold and inline code world for rich drag hit testing.");
        rich.set_selection(6, 10);
        rich.set_mark(Mark::Bold);
        rich.set_selection(15, 26);
        rich.set_mark(Mark::Code);
        rich.set_selection(0, 0);

        let points = [
            (0.0, 5.0),
            (24.0, 10.0),
            (95.0, 12.0),
            (180.0, 12.0),
            (40.0, 32.0),
            (220.0, 36.0),
        ];

        for &(cx, cy) in &points {
            let expected = uncached_hit_test_rich_edit(
                &plain,
                style,
                rich_style,
                Align::Start,
                false,
                &sans,
                &mono,
                200.0,
                80.0,
                cx,
                cy,
            );
            let actual = hit_test_rich_edit(
                &plain,
                style,
                rich_style,
                Align::Start,
                false,
                &sans,
                &mono,
                200.0,
                80.0,
                cx,
                cy,
            );
            assert_eq!(actual, expected, "plain mismatch at ({cx}, {cy})");
        }
        assert_eq!(cache_stats(), (points.len() as u64 - 1, 1, 1));

        for &(cx, cy) in &points {
            let expected = uncached_hit_test_rich_edit(
                &rich,
                style,
                rich_style,
                Align::Start,
                true,
                &sans,
                &mono,
                200.0,
                80.0,
                cx,
                cy,
            );
            let actual = hit_test_rich_edit(
                &rich,
                style,
                rich_style,
                Align::Start,
                true,
                &sans,
                &mono,
                200.0,
                80.0,
                cx,
                cy,
            );
            assert_eq!(actual, expected, "rich mismatch at ({cx}, {cy})");
        }
        assert_eq!(cache_stats(), ((points.len() as u64 - 1) * 2, 2, 2));

        // Switching back to `plain` should hit the LRU cache without reshaping.
        let expected = uncached_hit_test_rich_edit(
            &plain,
            style,
            rich_style,
            Align::Start,
            false,
            &sans,
            &mono,
            200.0,
            80.0,
            60.0,
            10.0,
        );
        let actual = hit_test_rich_edit(
            &plain,
            style,
            rich_style,
            Align::Start,
            false,
            &sans,
            &mono,
            200.0,
            80.0,
            60.0,
            10.0,
        );
        assert_eq!(actual, expected);
        assert_eq!(cache_stats(), ((points.len() as u64 - 1) * 2 + 1, 2, 2));
    }

    #[test]
    fn hit_test_rich_edit_invalidates_on_input_and_font_changes_and_bounds_lru() {
        settings::register_bundled_fonts();
        reset_hit_test_cache();

        let style = TextStyle::new(15.0, 400.0).lh(25.0);
        let bold_style = TextStyle::new(15.0, 700.0).lh(25.0);
        let rich_style = RichStyle::default();
        let (sans, mono) = settings::AppearanceSettings::default().font_families();

        let mut edit = TextEdit::new("Alpha beta gamma delta epsilon zeta eta theta");
        let base_expected = uncached_hit_test_rich_edit(
            &edit,
            style,
            rich_style,
            Align::Start,
            false,
            &sans,
            &mono,
            180.0,
            60.0,
            70.0,
            10.0,
        );
        let base_actual = hit_test_rich_edit(
            &edit,
            style,
            rich_style,
            Align::Start,
            false,
            &sans,
            &mono,
            180.0,
            60.0,
            70.0,
            10.0,
        );
        assert_eq!(base_actual, base_expected);
        assert_eq!(cache_stats(), (0, 1, 1));

        // Width change misses cache and matches uncached.
        let narrow_expected = uncached_hit_test_rich_edit(
            &edit,
            style,
            rich_style,
            Align::Start,
            false,
            &sans,
            &mono,
            90.0,
            60.0,
            70.0,
            30.0,
        );
        let narrow_actual = hit_test_rich_edit(
            &edit,
            style,
            rich_style,
            Align::Start,
            false,
            &sans,
            &mono,
            90.0,
            60.0,
            70.0,
            30.0,
        );
        assert_eq!(narrow_actual, narrow_expected);
        assert_eq!(cache_stats(), (0, 2, 2));

        // Style change misses cache and matches uncached.
        let bold_expected = uncached_hit_test_rich_edit(
            &edit,
            bold_style,
            rich_style,
            Align::Start,
            false,
            &sans,
            &mono,
            180.0,
            60.0,
            70.0,
            10.0,
        );
        let bold_actual = hit_test_rich_edit(
            &edit,
            bold_style,
            rich_style,
            Align::Start,
            false,
            &sans,
            &mono,
            180.0,
            60.0,
            70.0,
            10.0,
        );
        assert_eq!(bold_actual, bold_expected);
        assert_eq!(cache_stats(), (0, 3, 3));

        // Alignment change misses cache and matches uncached.
        let center_expected = uncached_hit_test_rich_edit(
            &edit,
            style,
            rich_style,
            Align::Center,
            false,
            &sans,
            &mono,
            180.0,
            60.0,
            70.0,
            10.0,
        );
        let center_actual = hit_test_rich_edit(
            &edit,
            style,
            rich_style,
            Align::Center,
            false,
            &sans,
            &mono,
            180.0,
            60.0,
            70.0,
            10.0,
        );
        assert_eq!(center_actual, center_expected);
        assert_eq!(cache_stats(), (0, 4, 4));

        // Adding a mark to the same text misses cache and matches uncached.
        edit.set_selection(0, 10);
        edit.set_mark(Mark::Code);
        let marked_expected = uncached_hit_test_rich_edit(
            &edit,
            style,
            rich_style,
            Align::Start,
            false,
            &sans,
            &mono,
            180.0,
            60.0,
            70.0,
            10.0,
        );
        let marked_actual = hit_test_rich_edit(
            &edit,
            style,
            rich_style,
            Align::Start,
            false,
            &sans,
            &mono,
            180.0,
            60.0,
            70.0,
            10.0,
        );
        assert_eq!(marked_actual, marked_expected);
        assert_eq!(cache_stats(), (0, 5, 5));

        // Changing font family clears cached layouts and misses.
        let alt_sans = if sans == "sans-serif" {
            "monospace"
        } else {
            "sans-serif"
        };
        let alt_expected = uncached_hit_test_rich_edit(
            &edit,
            style,
            rich_style,
            Align::Start,
            false,
            alt_sans,
            &mono,
            180.0,
            60.0,
            70.0,
            10.0,
        );
        let alt_actual = hit_test_rich_edit(
            &edit,
            style,
            rich_style,
            Align::Start,
            false,
            alt_sans,
            &mono,
            180.0,
            60.0,
            70.0,
            10.0,
        );
        assert_eq!(alt_actual, alt_expected);
        assert_eq!(cache_stats(), (0, 6, 1));

        // Simulating a font_epoch change invalidates cached layouts.
        HIT_TEXT_SYSTEM.with_borrow_mut(|slot| {
            let cache = slot.as_mut().expect("cache initialized");
            cache.epoch = cache.epoch.wrapping_sub(1);
        });
        let post_epoch_actual = hit_test_rich_edit(
            &edit,
            style,
            rich_style,
            Align::Start,
            false,
            alt_sans,
            &mono,
            180.0,
            60.0,
            70.0,
            10.0,
        );
        assert_eq!(post_epoch_actual, alt_expected);
        assert_eq!(cache_stats(), (0, 7, 1));

        // Filling beyond MAX_LAYOUT_CACHE_ENTRIES keeps cache bounded.
        for i in 0..(MAX_LAYOUT_CACHE_ENTRIES + 5) {
            let e = TextEdit::new(format!("Paragraph number {i} with distinct content"));
            let _ = hit_test_rich_edit(
                &e,
                style,
                rich_style,
                Align::Start,
                false,
                alt_sans,
                &mono,
                200.0,
                40.0,
                20.0,
                10.0,
            );
        }
        let (_, _, len) = cache_stats();
        assert_eq!(len, MAX_LAYOUT_CACHE_ENTRIES);
    }
}
