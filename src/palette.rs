use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use rune::{El, Key, Orientation, ScrollSpec, TextEdit, Tx, col, icon, row, text, text_input};
use rune_kit::{Keybind, KeybindVariant, Kit, ScrollBar, glyphs};

use crate::app::{OverlayKind, State, file_name, load_file};
use crate::folder_tree::MAX_INDEXED_FILES;
use crate::i18n::{self, Language, strings};
use crate::settings::{ProseWidth, Theme, ThemePreset};
use crate::shortcuts::ShortcutAction;
use crate::ui::{scaled_row_height, subtle_horizontal_rule, surface};

pub(crate) const MAX_VISIBLE_RESULTS: usize = 50;

#[cfg(test)]
std::thread_local! {
    static PALETTE_ITEMS_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Default)]
struct FnvHasher(u64);

impl FnvHasher {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    #[inline]
    fn new() -> Self {
        Self(Self::OFFSET_BASIS)
    }
}

impl Hasher for FnvHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PaletteStateFingerprint {
    language: Language,
    theme: Theme,
    light_preset: ThemePreset,
    dark_preset: ThemePreset,
    prose_width: ProseWidth,
    line_height_bits: u32,
    folder_scan_gen: u64,
    folder_index_rev: u64,
    folder_index_loading: bool,
    folder_index_len: usize,
    folder_show_all: bool,
    folder_root_hash: u64,
    folder_bounds_hash: u64,
    tabs_and_recent_hash: u64,
}

impl PaletteStateFingerprint {
    fn from_state(s: &State) -> Self {
        let mut root_hasher = FnvHasher::new();
        if let Some(root) = &s.folder_tree.root {
            1u8.hash(&mut root_hasher);
            root.hash(&mut root_hasher);
        } else {
            0u8.hash(&mut root_hasher);
        }

        let indexed = s.folder_tree.indexed_files();
        let mut bounds_hasher = FnvHasher::new();
        indexed.len().hash(&mut bounds_hasher);
        if let Some(first) = indexed.first() {
            first.path.hash(&mut bounds_hasher);
        }
        if let Some(last) = indexed.last() {
            last.path.hash(&mut bounds_hasher);
        }

        let mut tabs_hasher = FnvHasher::new();
        s.active.hash(&mut tabs_hasher);
        s.secondary_tab_id.hash(&mut tabs_hasher);
        s.focused_pane.hash(&mut tabs_hasher);
        s.tabs.len().hash(&mut tabs_hasher);
        for tab in &s.tabs {
            tab.id.hash(&mut tabs_hasher);
            if let Some(doc) = tab.as_document() {
                1u8.hash(&mut tabs_hasher);
                doc.is_dirty().hash(&mut tabs_hasher);
                doc.find_replace_open().hash(&mut tabs_hasher);
                if let Some(p) = doc.path() {
                    1u8.hash(&mut tabs_hasher);
                    p.hash(&mut tabs_hasher);
                } else {
                    0u8.hash(&mut tabs_hasher);
                }
                if let Some(cp) = doc.canonical_path() {
                    1u8.hash(&mut tabs_hasher);
                    cp.hash(&mut tabs_hasher);
                } else {
                    0u8.hash(&mut tabs_hasher);
                }
            } else {
                0u8.hash(&mut tabs_hasher);
            }
        }
        s.recent.len().hash(&mut tabs_hasher);
        for path in &s.recent {
            path.hash(&mut tabs_hasher);
        }

        Self {
            language: s.appearance.language,
            theme: s.appearance.theme,
            light_preset: s.appearance.light_preset,
            dark_preset: s.appearance.dark_preset,
            prose_width: s.appearance.prose_width,
            line_height_bits: s.appearance.line_height.to_bits(),
            folder_scan_gen: s.folder_tree.scan_gen,
            folder_index_rev: s.folder_tree.file_index_rev,
            folder_index_loading: s.folder_tree.is_file_index_loading(),
            folder_index_len: indexed.len(),
            folder_show_all: s.folder_tree.show_all_files,
            folder_root_hash: root_hasher.finish(),
            folder_bounds_hash: bounds_hasher.finish(),
            tabs_and_recent_hash: tabs_hasher.finish(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PaletteCacheKey {
    mode: CommandPaletteMode,
    filter_query: String,
    state: PaletteStateFingerprint,
}

impl PaletteCacheKey {
    fn for_state(s: &State, mode: CommandPaletteMode, filter_query: String) -> Self {
        Self {
            mode,
            filter_query,
            state: PaletteStateFingerprint::from_state(s),
        }
    }

    #[inline]
    fn matches(&self, s: &State, mode: CommandPaletteMode, filter_query: &str) -> bool {
        self.mode == mode
            && self.filter_query == filter_query
            && self.state == PaletteStateFingerprint::from_state(s)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommandPaletteMode {
    Files,
    Commands,
}

#[derive(Clone, Debug)]
pub(crate) struct CommandPaletteState {
    pub(crate) query: TextEdit,
    pub(crate) selected: usize,
    pub(crate) cached_items: Vec<PaletteItem>,
    cache_key: Option<PaletteCacheKey>,
}

impl CommandPaletteState {
    pub(crate) fn new(mode: CommandPaletteMode) -> Self {
        let mut query = match mode {
            CommandPaletteMode::Files => TextEdit::new(""),
            CommandPaletteMode::Commands => {
                let mut q = TextEdit::new(">");
                q.set_caret(1);
                q
            }
        };
        query.focused = true;
        Self {
            query,
            selected: 0,
            cached_items: Vec::new(),
            cache_key: None,
        }
    }

    pub(crate) fn mode(&self) -> CommandPaletteMode {
        if self.query.text.starts_with('>') {
            CommandPaletteMode::Commands
        } else {
            CommandPaletteMode::Files
        }
    }

    pub(crate) fn filter_query(&self) -> &str {
        if let Some(rest) = self.query.text.strip_prefix('>') {
            rest.trim()
        } else {
            self.query.text.trim()
        }
    }

    pub(crate) fn cache_matches(
        &self,
        s: &State,
        mode: CommandPaletteMode,
        filter_query: &str,
    ) -> bool {
        self.cache_key
            .as_ref()
            .is_some_and(|key| key.matches(s, mode, filter_query))
    }

    pub(crate) fn cached_items_if_valid(
        &self,
        s: &State,
        mode: CommandPaletteMode,
        filter_query: &str,
    ) -> Option<&[PaletteItem]> {
        self.cache_matches(s, mode, filter_query)
            .then_some(self.cached_items.as_slice())
    }

    pub(crate) fn invalidate_cache(&mut self) {
        self.cache_key = None;
        self.cached_items.clear();
    }

    pub(crate) fn set_mode(&mut self, mode: CommandPaletteMode) {
        let current = self.mode();
        if current == mode {
            return;
        }
        let body = self.filter_query().to_owned();
        let next_text = match mode {
            CommandPaletteMode::Files => body,
            CommandPaletteMode::Commands => {
                if body.is_empty() {
                    ">".to_owned()
                } else {
                    format!(">{body}")
                }
            }
        };
        let end = next_text.len();
        self.query.text = next_text;
        self.query.set_caret(end);
        self.selected = 0;
        self.invalidate_cache();
    }

    pub(crate) fn toggle_mode(&mut self) {
        let next = match self.mode() {
            CommandPaletteMode::Files => CommandPaletteMode::Commands,
            CommandPaletteMode::Commands => CommandPaletteMode::Files,
        };
        self.set_mode(next);
    }
}

pub(crate) fn refresh_palette_cache(s: &mut State) {
    let Some((mode, filter_query)) = s.command_palette.as_ref().and_then(|palette| {
        let mode = palette.mode();
        let filter_query = palette.filter_query();
        if palette.cache_matches(s, mode, filter_query) {
            None
        } else {
            Some((mode, filter_query.to_owned()))
        }
    }) else {
        return;
    };
    let items = palette_items(s, mode, &filter_query);
    let key = PaletteCacheKey::for_state(s, mode, filter_query);
    if let Some(palette) = &mut s.command_palette {
        palette.cached_items = items;
        palette.cache_key = Some(key);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileItemSource {
    Recent,
    Folder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaletteCommand {
    Shortcut(ShortcutAction),
    SelectThemePreset(ThemePreset),
    FollowSystemTheme,
    SetProseWidth(ProseWidth),
    IncreaseLineHeight,
    DecreaseLineHeight,
    ResetLineHeight,
    SetLanguage(Language),
}

impl PaletteCommand {
    pub(crate) const APPEARANCE_ALL: &'static [PaletteCommand] = &[
        Self::SelectThemePreset(ThemePreset::Light),
        Self::SelectThemePreset(ThemePreset::Dark),
        Self::SelectThemePreset(ThemePreset::Sepia),
        Self::SelectThemePreset(ThemePreset::Nord),
        Self::SelectThemePreset(ThemePreset::SolarizedLight),
        Self::SelectThemePreset(ThemePreset::SolarizedDark),
        Self::FollowSystemTheme,
        Self::SetProseWidth(ProseWidth::Narrow),
        Self::SetProseWidth(ProseWidth::Standard),
        Self::SetProseWidth(ProseWidth::Wide),
        Self::SetProseWidth(ProseWidth::Full),
        Self::IncreaseLineHeight,
        Self::DecreaseLineHeight,
        Self::ResetLineHeight,
        Self::SetLanguage(Language::En),
        Self::SetLanguage(Language::Zh),
    ];

    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::Shortcut(action) => action.id(),
            Self::SelectThemePreset(ThemePreset::Light) => "theme-light",
            Self::SelectThemePreset(ThemePreset::Dark) => "theme-dark",
            Self::SelectThemePreset(ThemePreset::Sepia) => "theme-sepia",
            Self::SelectThemePreset(ThemePreset::Nord) => "theme-nord",
            Self::SelectThemePreset(ThemePreset::SolarizedLight) => "theme-solarized-light",
            Self::SelectThemePreset(ThemePreset::SolarizedDark) => "theme-solarized-dark",
            Self::FollowSystemTheme => "theme-system",
            Self::SetProseWidth(ProseWidth::Narrow) => "prose-width-narrow",
            Self::SetProseWidth(ProseWidth::Standard) => "prose-width-standard",
            Self::SetProseWidth(ProseWidth::Wide) => "prose-width-wide",
            Self::SetProseWidth(ProseWidth::Full) => "prose-width-full",
            Self::IncreaseLineHeight => "line-height-increase",
            Self::DecreaseLineHeight => "line-height-decrease",
            Self::ResetLineHeight => "line-height-reset",
            Self::SetLanguage(Language::En) => "language-en",
            Self::SetLanguage(Language::Zh) => "language-zh",
        }
    }

    pub(crate) const fn shortcut_action(self) -> Option<ShortcutAction> {
        match self {
            Self::Shortcut(action) => Some(action),
            _ => None,
        }
    }

    pub(crate) fn label(self, lang: Language) -> String {
        let t = strings(lang);
        match self {
            Self::Shortcut(action) => action.label(lang).to_owned(),
            Self::SelectThemePreset(preset) => i18n::palette_theme_command_label(lang, preset),
            Self::FollowSystemTheme => t.palette_cmd_follow_system_theme.to_owned(),
            Self::SetProseWidth(width) => i18n::palette_prose_width_command_label(lang, width),
            Self::IncreaseLineHeight => t.line_height_increase.to_owned(),
            Self::DecreaseLineHeight => t.line_height_decrease.to_owned(),
            Self::ResetLineHeight => t.line_height_reset.to_owned(),
            Self::SetLanguage(Language::En) => t.palette_cmd_language_en.to_owned(),
            Self::SetLanguage(Language::Zh) => t.palette_cmd_language_zh.to_owned(),
        }
    }

    pub(crate) fn group_label(self, lang: Language) -> &'static str {
        match self {
            Self::Shortcut(action) => action.group().label(lang),
            _ => strings(lang).palette_group_appearance,
        }
    }

    pub(crate) fn is_active(self, s: &State) -> bool {
        match self {
            Self::Shortcut(_)
            | Self::IncreaseLineHeight
            | Self::DecreaseLineHeight
            | Self::ResetLineHeight => false,
            Self::SelectThemePreset(preset) => match s.appearance.theme {
                Theme::Light => s.appearance.light_preset.sanitize_light() == preset,
                Theme::Dark => s.appearance.dark_preset.sanitize_dark() == preset,
                Theme::System => false,
            },
            Self::FollowSystemTheme => s.appearance.theme == Theme::System,
            Self::SetProseWidth(width) => s.appearance.prose_width == width,
            Self::SetLanguage(language) => s.appearance.language == language,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PaletteItem {
    OpenTab {
        tab_idx: usize,
        tab_id: u64,
        title: String,
        subtitle: String,
        is_dirty: bool,
        is_active: bool,
    },
    File {
        path: PathBuf,
        title: String,
        subtitle: String,
        source: FileItemSource,
    },
    Command {
        command: PaletteCommand,
        label: String,
        group_label: String,
        is_active: bool,
    },
}

impl PaletteItem {
    pub(crate) fn row_key(&self) -> String {
        match self {
            Self::OpenTab { tab_id, .. } => format!("palette-tab-{tab_id}"),
            Self::File { path, .. } => format!("palette-file-{}", path.to_string_lossy()),
            Self::Command { command, .. } => format!("palette-cmd-{}", command.id()),
        }
    }
}

#[inline]
fn is_boundary_byte(b: u8) -> bool {
    matches!(b, b'/' | b'\\' | b'-' | b'_' | b'.' | b' ')
}

#[inline]
fn is_boundary_char(c: char) -> bool {
    matches!(c, '/' | '\\' | '-' | '_' | '.' | ' ')
}

struct FuzzyMatcher<'a> {
    query: &'a str,
    query_is_ascii: bool,
    query_lower_chars: Vec<char>,
    c_orig: Vec<char>,
    c_lower: Vec<char>,
}

impl<'a> FuzzyMatcher<'a> {
    fn new(query: &'a str) -> Self {
        let query = query.trim();
        let query_is_ascii = query.is_ascii();
        let query_lower_chars = if query.is_empty() || query_is_ascii {
            Vec::new()
        } else {
            query.chars().flat_map(char::to_lowercase).collect()
        };
        Self {
            query,
            query_is_ascii,
            query_lower_chars,
            c_orig: Vec::new(),
            c_lower: Vec::new(),
        }
    }

    #[inline]
    fn score(&mut self, candidate: &str) -> Option<i32> {
        if self.query.is_empty() {
            return Some(0);
        }
        if candidate.is_empty() {
            return None;
        }
        if self.query_is_ascii && candidate.is_ascii() {
            return fuzzy_score_ascii(self.query.as_bytes(), candidate.as_bytes());
        }
        if self.query_lower_chars.is_empty() {
            self.query_lower_chars = self.query.chars().flat_map(char::to_lowercase).collect();
        }
        fuzzy_score_unicode_with_scratch(
            &self.query_lower_chars,
            candidate,
            &mut self.c_orig,
            &mut self.c_lower,
        )
    }

    fn score_file_candidate(&mut self, title: &str, full_rel_path: &str) -> Option<i32> {
        let mut best = self.score(title).map(|s| s + 60);
        if !full_rel_path.is_empty()
            && full_rel_path != title
            && let Some(rel_score) = self.score(full_rel_path)
        {
            best = Some(best.map_or(rel_score, |b| b.max(rel_score)));
        }
        best
    }

    fn score_command_candidate(&mut self, label: &str, group_label: &str) -> Option<i32> {
        let mut best = self.score(label).map(|s| s + 60);
        if let Some(g) = self.score(group_label) {
            best = Some(best.map_or(g, |b| b.max(g)));
        }
        if best.is_none() {
            let combined = format!("{group_label} {label}");
            if let Some(comb) = self.score(&combined) {
                best = Some(comb);
            }
        }
        best
    }
}

/// Fast case-insensitive fuzzy matcher.
/// Uses a zero-allocation ASCII fast path and falls back to Unicode char matching.
#[cfg(test)]
pub(crate) fn fuzzy_score(query: &str, candidate: &str) -> Option<i32> {
    let query = query.trim();
    if query.is_empty() {
        return Some(0);
    }
    if candidate.is_empty() {
        return None;
    }

    if query.is_ascii() && candidate.is_ascii() {
        return fuzzy_score_ascii(query.as_bytes(), candidate.as_bytes());
    }
    let q_chars: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    let mut c_orig = Vec::new();
    let mut c_lower = Vec::new();
    fuzzy_score_unicode_with_scratch(&q_chars, candidate, &mut c_orig, &mut c_lower)
}

fn fuzzy_score_ascii(q: &[u8], c: &[u8]) -> Option<i32> {
    if q.len() > c.len() {
        return None;
    }

    let mut score: i32 = 0;
    let mut qi = 0usize;
    let mut last_match: Option<usize> = None;
    let mut first_match: Option<usize> = None;

    for (ci, &cb) in c.iter().enumerate() {
        if cb.eq_ignore_ascii_case(&q[qi]) {
            if first_match.is_none() {
                first_match = Some(ci);
            }
            score += 10;
            if let Some(prev) = last_match {
                if ci == prev + 1 {
                    score += 18;
                } else {
                    score -= ((ci - prev - 1) as i32).min(12);
                }
            }
            if ci == 0
                || is_boundary_byte(c[ci - 1])
                || (c[ci - 1].is_ascii_lowercase() && cb.is_ascii_uppercase())
            {
                score += 24;
            }
            last_match = Some(ci);
            qi += 1;
            if qi == q.len() {
                break;
            }
        }
    }

    if qi < q.len() {
        return None;
    }

    if c.len() == q.len() {
        score += 200;
    } else if first_match == Some(0) && last_match == Some(q.len() - 1) {
        score += 120;
    }
    score -= (c.len() as i32).min(120) / 4;
    score -= (first_match.unwrap_or(0) as i32).min(40);
    Some(score)
}

fn fuzzy_score_unicode_with_scratch(
    q_chars: &[char],
    candidate: &str,
    c_orig: &mut Vec<char>,
    c_lower: &mut Vec<char>,
) -> Option<i32> {
    c_orig.clear();
    c_orig.extend(candidate.chars());
    if q_chars.len() > c_orig.len() {
        return None;
    }
    c_lower.clear();
    c_lower.extend(
        c_orig
            .iter()
            .map(|&ch| ch.to_lowercase().next().unwrap_or(ch)),
    );

    let mut score: i32 = 0;
    let mut qi = 0usize;
    let mut last_match: Option<usize> = None;
    let mut first_match: Option<usize> = None;

    for (ci, &ch) in c_lower.iter().enumerate() {
        if ch == q_chars[qi] {
            if first_match.is_none() {
                first_match = Some(ci);
            }
            score += 10;
            if let Some(prev) = last_match {
                if ci == prev + 1 {
                    score += 18;
                } else {
                    score -= ((ci - prev - 1) as i32).min(12);
                }
            }
            if ci == 0
                || is_boundary_char(c_orig[ci - 1])
                || (c_orig[ci - 1].is_lowercase() && c_orig[ci].is_uppercase())
            {
                score += 24;
            }
            last_match = Some(ci);
            qi += 1;
            if qi == q_chars.len() {
                break;
            }
        }
    }

    if qi < q_chars.len() {
        return None;
    }

    if c_lower.len() == q_chars.len() {
        score += 200;
    } else if first_match == Some(0) && last_match == Some(q_chars.len() - 1) {
        score += 120;
    }
    score -= (c_lower.len() as i32).min(120) / 4;
    score -= (first_match.unwrap_or(0) as i32).min(40);
    Some(score)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileCandidateRef {
    OpenTab(usize),
    Recent(usize),
    Folder(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ScoredFileCandidate {
    score: i32,
    tier: u8,
    order: usize,
    candidate: FileCandidateRef,
}

impl ScoredFileCandidate {
    #[inline]
    fn cmp_best_first(&self, other: &Self) -> Ordering {
        other
            .score
            .cmp(&self.score)
            .then_with(|| self.tier.cmp(&other.tier))
            .then_with(|| self.order.cmp(&other.order))
    }
}

impl Ord for ScoredFileCandidate {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        // BinaryHeap is a max-heap, so ordering worse candidates as Greater
        // keeps the worst of the top-K at the root for O(1) rejection and
        // makes `into_sorted_vec()` return items in exact best-first order.
        self.cmp_best_first(other)
    }
}

impl PartialOrd for ScoredFileCandidate {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[inline]
fn push_top_k(heap: &mut BinaryHeap<ScoredFileCandidate>, item: ScoredFileCandidate) {
    if heap.len() < MAX_VISIBLE_RESULTS {
        heap.push(item);
    } else if let Some(mut worst) = heap.peek_mut()
        && item < *worst
    {
        *worst = item;
    }
}

fn display_dir_for_path(path: &Path, root: Option<&Path>) -> String {
    if let Some(root) = root
        && let Ok(rel) = path.strip_prefix(root)
    {
        if let Some(parent) = rel.parent() {
            let mut parts = Vec::new();
            for comp in parent.components() {
                let s = comp.as_os_str().to_string_lossy();
                if !s.is_empty() && s != "." {
                    parts.push(s.into_owned());
                }
            }
            return parts.join("/");
        }
        return String::new();
    }
    path.parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn relative_dir_from_rel_path(rel_path: &str) -> &str {
    match rel_path.rsplit_once('/') {
        Some((dir, _)) => dir,
        None => "",
    }
}

pub(crate) fn palette_items(
    s: &State,
    mode: CommandPaletteMode,
    filter_query: &str,
) -> Vec<PaletteItem> {
    #[cfg(test)]
    PALETTE_ITEMS_CALLS.with(|calls| calls.set(calls.get() + 1));

    let lang = s.appearance.language;
    let query = filter_query.trim();
    let mut matcher = FuzzyMatcher::new(query);

    match mode {
        CommandPaletteMode::Commands => {
            let mut scored: Vec<(i32, usize, PaletteItem)> = Vec::new();
            let mut order = 0usize;
            for &action in ShortcutAction::ALL {
                if !crate::input::is_shortcut_action_available(s, action) {
                    continue;
                }
                let command = PaletteCommand::Shortcut(action);
                let label = command.label(lang);
                let group_label = command.group_label(lang).to_owned();
                let score = if query.is_empty() {
                    0
                } else {
                    let Some(sc) = matcher.score_command_candidate(&label, &group_label) else {
                        continue;
                    };
                    sc
                };
                scored.push((
                    score,
                    order,
                    PaletteItem::Command {
                        command,
                        label,
                        group_label,
                        is_active: false,
                    },
                ));
                order += 1;
            }
            for &command in PaletteCommand::APPEARANCE_ALL {
                let label = command.label(lang);
                let group_label = command.group_label(lang).to_owned();
                let score = if query.is_empty() {
                    0
                } else {
                    let Some(sc) = matcher.score_command_candidate(&label, &group_label) else {
                        continue;
                    };
                    sc
                };
                scored.push((
                    score,
                    order,
                    PaletteItem::Command {
                        command,
                        label,
                        group_label,
                        is_active: command.is_active(s),
                    },
                ));
                order += 1;
            }
            if !query.is_empty() {
                scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            }
            scored
                .into_iter()
                .take(MAX_VISIBLE_RESULTS)
                .map(|(_, _, item)| item)
                .collect()
        }
        CommandPaletteMode::Files => {
            let root = s.folder_tree.root.as_deref();
            let mut seen_paths: HashSet<PathBuf> = HashSet::new();
            let mut top_k: BinaryHeap<ScoredFileCandidate> =
                BinaryHeap::with_capacity(MAX_VISIBLE_RESULTS);
            let mut order = 0usize;

            // 1. Open document tabs (always deduplicated first so open tabs activate in-place).
            for (tab_idx, tab) in s.tabs.iter().enumerate() {
                let Some(doc) = tab.as_document() else {
                    continue;
                };
                if let Some(p) = doc.path() {
                    seen_paths.insert(p.to_path_buf());
                    if p.is_relative()
                        && let Some(r) = root
                    {
                        seen_paths.insert(r.join(p));
                    }
                }
                if let Some(cp) = doc.canonical_path() {
                    seen_paths.insert(cp.to_path_buf());
                }
                let score = if query.is_empty() {
                    0
                } else {
                    let title = tab.title(lang);
                    let subtitle = doc
                        .path()
                        .map(|p| display_dir_for_path(p, root))
                        .unwrap_or_default();
                    let full_rel = if subtitle.is_empty() {
                        Cow::Borrowed(title.as_str())
                    } else {
                        Cow::Owned(format!("{subtitle}/{title}"))
                    };
                    let Some(sc) = matcher.score_file_candidate(&title, &full_rel) else {
                        continue;
                    };
                    sc + 25
                };
                push_top_k(
                    &mut top_k,
                    ScoredFileCandidate {
                        score,
                        tier: 0,
                        order,
                        candidate: FileCandidateRef::OpenTab(tab_idx),
                    },
                );
                order += 1;
            }

            // 2. Recent files (deduplicated against open tabs).
            for (recent_idx, path) in s.recent.iter().enumerate() {
                if seen_paths.contains(path) {
                    continue;
                }
                seen_paths.insert(path.clone());
                let score = if query.is_empty() {
                    0
                } else {
                    let title = file_name(path);
                    let subtitle = display_dir_for_path(path, root);
                    let full_rel = if subtitle.is_empty() {
                        Cow::Borrowed(title.as_str())
                    } else {
                        Cow::Owned(format!("{subtitle}/{title}"))
                    };
                    let Some(sc) = matcher.score_file_candidate(&title, &full_rel) else {
                        continue;
                    };
                    sc + 10
                };
                push_top_k(
                    &mut top_k,
                    ScoredFileCandidate {
                        score,
                        tier: 1,
                        order,
                        candidate: FileCandidateRef::Recent(recent_idx),
                    },
                );
                order += 1;
            }

            // 3. Recursively indexed folder files (deduplicated against open tabs & recent).
            // Folder entries are already unique from scan_recursive_files, so avoid inserting
            // every entry into `seen_paths` on the hot filtering path.
            let indexed_files = s.folder_tree.indexed_files();
            for (folder_idx, entry) in indexed_files.iter().enumerate() {
                if !seen_paths.is_empty()
                    && (seen_paths.contains(&entry.path)
                        || entry
                            .canonical_path
                            .as_ref()
                            .is_some_and(|cp| seen_paths.contains(cp)))
                {
                    continue;
                }
                if query.is_empty() {
                    if top_k.len() >= MAX_VISIBLE_RESULTS {
                        break;
                    }
                    push_top_k(
                        &mut top_k,
                        ScoredFileCandidate {
                            score: 0,
                            tier: 2,
                            order,
                            candidate: FileCandidateRef::Folder(folder_idx),
                        },
                    );
                    order += 1;
                } else if let Some(sc) =
                    matcher.score_file_candidate(&entry.file_name, &entry.relative_path)
                {
                    push_top_k(
                        &mut top_k,
                        ScoredFileCandidate {
                            score: sc,
                            tier: 2,
                            order,
                            candidate: FileCandidateRef::Folder(folder_idx),
                        },
                    );
                    order += 1;
                }
            }

            // Materialize strings and paths only for the top-K winners.
            top_k
                .into_sorted_vec()
                .into_iter()
                .filter_map(|winner| match winner.candidate {
                    FileCandidateRef::OpenTab(tab_idx) => {
                        let tab = s.tabs.get(tab_idx)?;
                        let doc = tab.as_document()?;
                        let title = tab.title(lang);
                        let subtitle = doc
                            .path()
                            .map(|p| display_dir_for_path(p, root))
                            .unwrap_or_default();
                        Some(PaletteItem::OpenTab {
                            tab_idx,
                            tab_id: tab.id,
                            title,
                            subtitle,
                            is_dirty: doc.is_dirty(),
                            is_active: tab_idx == s.focused_tab_index(),
                        })
                    }
                    FileCandidateRef::Recent(recent_idx) => {
                        let path = s.recent.get(recent_idx)?;
                        let title = file_name(path);
                        let subtitle = display_dir_for_path(path, root);
                        Some(PaletteItem::File {
                            path: path.clone(),
                            title,
                            subtitle,
                            source: FileItemSource::Recent,
                        })
                    }
                    FileCandidateRef::Folder(folder_idx) => {
                        let entry = indexed_files.get(folder_idx)?;
                        let subtitle = relative_dir_from_rel_path(&entry.relative_path);
                        Some(PaletteItem::File {
                            path: entry.path.clone(),
                            title: entry.file_name.clone(),
                            subtitle: subtitle.to_owned(),
                            source: FileItemSource::Folder,
                        })
                    }
                })
                .collect()
        }
    }
}

pub(crate) fn execute_palette_item(s: &mut State, item: PaletteItem, tx: &mut Tx) {
    match item {
        PaletteItem::OpenTab { tab_idx, .. } => {
            s.command_palette = None;
            s.clear_overlay_focus(OverlayKind::CommandPalette);
            if tab_idx < s.tabs.len() {
                let id = s.tabs[tab_idx].key_id();
                s.select_tab_by_id(&id);
                if let Some((target, keyboard)) = s.fallback_focus_target() {
                    s.focus_validated_target(target, keyboard, tx);
                }
            }
        }
        PaletteItem::File { path, .. } => {
            s.command_palette = None;
            s.clear_overlay_focus(OverlayKind::CommandPalette);
            load_file(s, &path);
            if let Some((target, keyboard)) = s.fallback_focus_target() {
                s.focus_validated_target(target, keyboard, tx);
            }
        }
        PaletteItem::Command { command, .. } => match command {
            PaletteCommand::Shortcut(ShortcutAction::QuickSwitcher) => {
                if let Some(palette) = &mut s.command_palette {
                    palette.set_mode(CommandPaletteMode::Files);
                    palette.query.focused = true;
                    s.ensure_recursive_file_index();
                    s.refresh_command_palette_cache();
                } else {
                    s.open_command_palette(CommandPaletteMode::Files, tx);
                }
                tx.focus("command-palette-input", false);
            }
            PaletteCommand::Shortcut(ShortcutAction::CommandPalette) => {
                if let Some(palette) = &mut s.command_palette {
                    palette.set_mode(CommandPaletteMode::Commands);
                    palette.query.focused = true;
                    s.refresh_command_palette_cache();
                } else {
                    s.open_command_palette(CommandPaletteMode::Commands, tx);
                }
                tx.focus("command-palette-input", false);
            }
            PaletteCommand::Shortcut(action) => {
                s.command_palette = None;
                let prev_focus = s.remove_overlay_focus(OverlayKind::CommandPalette);
                crate::input::dispatch_shortcut_action(s, action, tx);
                let preserves_previous_focus = matches!(
                    action,
                    ShortcutAction::ZoomIn
                        | ShortcutAction::ZoomOut
                        | ShortcutAction::ZoomReset
                        | ShortcutAction::ToggleSidebar
                        | ShortcutAction::ToggleOutline
                        | ShortcutAction::ToggleFocusMode
                        | ShortcutAction::ToggleTypewriterMode
                        | ShortcutAction::ToggleFold
                        | ShortcutAction::FoldAll
                        | ShortcutAction::UnfoldAll
                        | ShortcutAction::Save
                        | ShortcutAction::ExportHtml
                        | ShortcutAction::ExportPdf
                        | ShortcutAction::Print
                        | ShortcutAction::CopyAsHtml
                        | ShortcutAction::CopyAsMarkdown
                        | ShortcutAction::Reload
                );
                if preserves_previous_focus
                    && s.settings.is_none()
                    && s.unsaved_confirm.is_none()
                    && s.save_conflict.is_none()
                    && s.command_palette.is_none()
                    && let Some(entry) = prev_focus
                {
                    s.focus_validated_target(entry.trigger_key, entry.keyboard, tx);
                }
            }
            appearance_cmd => {
                s.command_palette = None;
                let prev_focus = s.remove_overlay_focus(OverlayKind::CommandPalette);
                match appearance_cmd {
                    PaletteCommand::SelectThemePreset(preset) => {
                        s.appearance.select_preset(preset);
                        s.persist_config();
                    }
                    PaletteCommand::FollowSystemTheme => {
                        s.appearance.theme = Theme::System;
                        s.persist_config();
                    }
                    PaletteCommand::SetProseWidth(width) => {
                        s.set_prose_width(width);
                    }
                    PaletteCommand::IncreaseLineHeight => {
                        s.step_line_height_up();
                    }
                    PaletteCommand::DecreaseLineHeight => {
                        s.step_line_height_down();
                    }
                    PaletteCommand::ResetLineHeight => {
                        s.reset_line_height();
                    }
                    PaletteCommand::SetLanguage(language) => {
                        s.appearance.language = language;
                        s.persist_config();
                    }
                    PaletteCommand::Shortcut(_) => unreachable!(),
                }
                if s.settings.is_none()
                    && s.unsaved_confirm.is_none()
                    && s.save_conflict.is_none()
                    && s.command_palette.is_none()
                    && let Some(entry) = prev_focus
                {
                    s.focus_validated_target(entry.trigger_key, entry.keyboard, tx);
                }
            }
        },
    }
}

pub(crate) fn command_palette_overlay(
    s: &State,
    k: &Kit,
    viewport: [f32; 2],
    overlays: &mut Vec<El>,
) {
    let Some(palette) = &s.command_palette else {
        return;
    };

    let lang = s.appearance.language;
    let t = strings(lang);
    let c = &k.c;
    let mode = palette.mode();
    let filter_query = palette.filter_query();
    let items: Cow<'_, [PaletteItem]> =
        if let Some(cached) = palette.cached_items_if_valid(s, mode, filter_query) {
            Cow::Borrowed(cached)
        } else {
            Cow::Owned(palette_items(s, mode, filter_query))
        };
    let selected = if items.is_empty() {
        0
    } else {
        palette.selected.min(items.len() - 1)
    };

    let dialog_w = 560.0_f32.min((viewport[0] - 32.0).max(320.0));
    let surface = surface::surface_tokens(k);
    let active_bg = k.alpha(c.text_base, if k.dark { 0.11 } else { 0.06 });
    let badge_bg = k.alpha(c.text_base, if k.dark { 0.09 } else { 0.05 });
    let mode_active_bg = if k.dark { active_bg } else { surface.card };
    let open_badge = crate::ui::accent_badge_palette(k);

    let dialog_title = match mode {
        CommandPaletteMode::Files => t.shortcut_quick_switcher,
        CommandPaletteMode::Commands => t.shortcut_command_palette,
    };
    let active_option_key = items.get(selected).map(PaletteItem::row_key);

    let placeholder = match mode {
        CommandPaletteMode::Files => t.palette_files_placeholder,
        CommandPaletteMode::Commands => t.palette_commands_placeholder,
    };

    let search = crate::ui::accessible_combobox_input(
        scaled_row_height(
            text_input(&palette.query, k.ty.ui)
                .single_line()
                .key("command-palette-input")
                .grow(1.0)
                .min_w(0.0),
            k,
            36.0,
            4.0,
        ),
        dialog_title,
        true,
        Some("command-palette-list"),
        active_option_key.as_deref(),
    )
    .px(4.0)
    .color(c.text_base)
    .caret(c.text_base, k.selection())
    .placeholder(placeholder, c.text_faint)
    .on_edit(|s: &mut State| {
        &mut s
            .command_palette
            .as_mut()
            .expect("command palette missing")
            .query
    })
    .on_focus_change(|s: &mut State, focused, _| {
        if let Some(palette) = &mut s.command_palette {
            palette.query.focused = focused;
        }
    })
    .on_input_change(|s: &mut State, _| {
        let is_files_mode = if let Some(palette) = &mut s.command_palette {
            palette.selected = 0;
            palette.mode() == CommandPaletteMode::Files
        } else {
            false
        };
        if is_files_mode {
            s.ensure_recursive_file_index();
        }
        s.refresh_command_palette_cache();
    })
    .on_input_key(|s: &mut State, ev, tx| {
        if ev.key == Key::Escape {
            s.dismiss_command_palette(tx);
            return true;
        }
        match ev.key {
            Key::Down => {
                s.ensure_command_palette_cache_valid();
                if let Some(palette) = &mut s.command_palette {
                    let count = palette.cached_items.len();
                    if count > 0 {
                        palette.selected = (palette.selected + 1) % count;
                        let key = palette.cached_items[palette.selected].row_key();
                        tx.scroll_into_view_in("command-palette-list", key);
                    }
                }
                true
            }
            Key::Up => {
                s.ensure_command_palette_cache_valid();
                if let Some(palette) = &mut s.command_palette {
                    let count = palette.cached_items.len();
                    if count > 0 {
                        palette.selected = if palette.selected == 0 {
                            count - 1
                        } else {
                            palette.selected - 1
                        };
                        let key = palette.cached_items[palette.selected].row_key();
                        tx.scroll_into_view_in("command-palette-list", key);
                    }
                }
                true
            }
            _ => false,
        }
    })
    .on_submit(|s: &mut State, tx| {
        s.ensure_command_palette_cache_valid();
        let picked = s.command_palette.as_ref().and_then(|p| {
            if p.cached_items.is_empty() {
                None
            } else {
                Some(p.cached_items[p.selected.min(p.cached_items.len() - 1)].clone())
            }
        });
        if let Some(item) = picked {
            execute_palette_item(s, item, tx);
        }
    });

    let mode_pill_min_h = k
        .text_size(crate::ui::MIN_TARGET_SIZE)
        .round()
        .max(crate::ui::MIN_TARGET_SIZE);
    let mode_pill = |target_mode: CommandPaletteMode,
                     label: &'static str,
                     key: &'static str,
                     other_key: &'static str| {
        let active = mode == target_mode;
        let pill = row()
            .key(key)
            .min_w(crate::ui::MIN_TARGET_SIZE)
            .min_h(mode_pill_min_h)
            .px(8.0)
            .py(3.0)
            .radius(5.0)
            .center()
            .fill(if active {
                mode_active_bg
            } else {
                rune::Color::TRANSPARENT
            })
            .hover(c.hover)
            .child(
                text(label)
                    .font(k.ty.small_medium)
                    .color(if active { c.text_base } else { c.text_muted })
                    .a11y_hidden(),
            );
        crate::ui::accessible_tab(
            pill,
            label,
            active,
            Some("command-palette-list"),
            true,
            k,
            move |s: &mut State, tx: &mut Tx| {
                if let Some(palette) = &mut s.command_palette {
                    palette.set_mode(target_mode);
                    palette.query.focused = true;
                }
                if target_mode == CommandPaletteMode::Files {
                    s.ensure_recursive_file_index();
                }
                s.refresh_command_palette_cache();
                tx.focus("command-palette-input", false);
            },
        )
        .on_key(move |s: &mut State, ev, tx| {
            if matches!(ev.key, Key::Left | Key::Right)
                && !ev.mods.cmd
                && !ev.mods.ctrl
                && !ev.mods.alt
                && !ev.mods.shift
            {
                let is_files_mode = if let Some(palette) = &mut s.command_palette {
                    palette.toggle_mode();
                    palette.mode() == CommandPaletteMode::Files
                } else {
                    false
                };
                if is_files_mode {
                    s.ensure_recursive_file_index();
                }
                s.refresh_command_palette_cache();
                tx.focus(other_key, true);
                return true;
            }
            false
        })
    };

    let mode_switcher = row()
        .key("palette-mode-switcher")
        .role("tablist")
        .orientation(Orientation::Horizontal)
        .gap(2.0)
        .padding(2.0)
        .radius(7.0)
        .fill(surface.recessed)
        .center_y()
        .child(mode_pill(
            CommandPaletteMode::Files,
            t.palette_files_mode,
            "palette-mode-files",
            "palette-mode-commands",
        ))
        .child(mode_pill(
            CommandPaletteMode::Commands,
            t.palette_commands_mode,
            "palette-mode-commands",
            "palette-mode-files",
        ));

    let header = row()
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .child(icon(k.glyph.search, 15.0).color(c.text_muted).a11y_hidden())
        .child(search)
        .child(mode_switcher);

    let mut list = col().w_full().gap(2.0);
    if items.is_empty() {
        let empty_msg = match mode {
            CommandPaletteMode::Files => t.palette_no_files,
            CommandPaletteMode::Commands => t.palette_no_commands,
        };
        list = list.child(crate::ui::status_region(
            row()
                .key("command-palette-empty-status")
                .label(empty_msg)
                .w_full()
                .px(12.0)
                .py(24.0)
                .center()
                .child(text(empty_msg).font(k.ty.ui_compact).color(c.text_faint)),
        ));
    } else {
        for (idx, item) in items.iter().enumerate() {
            let is_selected = idx == selected;
            let row_key = item.row_key();
            let item_clone = item.clone();
            let (a11y_label, row_el) = match item {
                PaletteItem::OpenTab {
                    title,
                    subtitle,
                    is_dirty,
                    ..
                } => {
                    let mut left = row().grow(1.0).min_w(0.0).center_y().gap(8.0).child(
                        icon(&glyphs::FILE_TEXT, 14.0)
                            .color(if is_selected {
                                c.text_accent
                            } else {
                                c.text_muted
                            })
                            .a11y_hidden(),
                    );
                    let mut text_col = col().grow(1.0).min_w(0.0).gap(1.0).child(
                        row()
                            .w_full()
                            .center_y()
                            .gap(6.0)
                            .child(
                                text(title.clone())
                                    .font(k.ty.ui_compact)
                                    .color(c.text_base)
                                    .truncate()
                                    .a11y_hidden(),
                            )
                            .children(is_dirty.then(|| {
                                row()
                                    .w(6.0)
                                    .h(6.0)
                                    .radius(3.0)
                                    .fill(c.text_accent)
                                    .a11y_hidden()
                            })),
                    );
                    if !subtitle.is_empty() {
                        text_col = text_col.child(
                            text(subtitle.clone())
                                .font(k.ty.small)
                                .color(c.text_faint)
                                .truncate()
                                .a11y_hidden(),
                        );
                    }
                    left = left.child(text_col);

                    let badge = row().px(6.0).py(2.0).radius(4.0).fill(open_badge.bg).child(
                        text(t.palette_open_badge)
                            .font(k.ty.small_medium)
                            .color(open_badge.fg)
                            .a11y_hidden(),
                    );
                    let r = scaled_row_height(row().key(row_key).w_full(), k, 36.0, 4.0)
                        .px(10.0)
                        .py(4.0)
                        .center_y()
                        .justify_between()
                        .gap(10.0)
                        .radius(6.0)
                        .hover(c.hover)
                        .press(c.pressed)
                        .child(left)
                        .child(badge);
                    (format!("{title} ({})", t.palette_open_badge), r)
                }
                PaletteItem::File {
                    title,
                    subtitle,
                    source,
                    ..
                } => {
                    let mut left = row().grow(1.0).min_w(0.0).center_y().gap(8.0).child(
                        icon(&glyphs::FILE_TEXT, 14.0)
                            .color(c.text_muted)
                            .a11y_hidden(),
                    );
                    let mut text_col = col().grow(1.0).min_w(0.0).gap(1.0).child(
                        text(title.clone())
                            .font(k.ty.ui_compact)
                            .color(c.text_base)
                            .truncate()
                            .a11y_hidden(),
                    );
                    if !subtitle.is_empty() {
                        text_col = text_col.child(
                            text(subtitle.clone())
                                .font(k.ty.small)
                                .color(c.text_faint)
                                .truncate()
                                .a11y_hidden(),
                        );
                    }
                    left = left.child(text_col);

                    let badge_text = match source {
                        FileItemSource::Recent => t.palette_recent_badge,
                        FileItemSource::Folder => t.palette_folder_badge,
                    };
                    let badge = row().px(6.0).py(2.0).radius(4.0).fill(badge_bg).child(
                        text(badge_text)
                            .font(k.ty.small)
                            .color(c.text_muted)
                            .a11y_hidden(),
                    );
                    let r = scaled_row_height(row().key(row_key).w_full(), k, 36.0, 4.0)
                        .px(10.0)
                        .py(4.0)
                        .center_y()
                        .justify_between()
                        .gap(10.0)
                        .radius(6.0)
                        .hover(c.hover)
                        .press(c.pressed)
                        .child(left)
                        .child(badge);
                    (format!("{title} ({badge_text})"), r)
                }
                PaletteItem::Command {
                    command,
                    label,
                    group_label,
                    is_active,
                } => {
                    let caps = command
                        .shortcut_action()
                        .map(|action| s.shortcuts.keycaps(action))
                        .unwrap_or_default();
                    let left = row()
                        .grow(1.0)
                        .min_w(0.0)
                        .center_y()
                        .gap(8.0)
                        .child(
                            text(group_label.clone())
                                .font(k.ty.small)
                                .color(c.text_faint)
                                .a11y_hidden(),
                        )
                        .child(
                            text(label.clone())
                                .font(k.ty.ui_compact)
                                .color(c.text_base)
                                .truncate()
                                .a11y_hidden(),
                        );
                    let mut r = scaled_row_height(row().key(row_key).w_full(), k, 34.0, 4.0)
                        .px(10.0)
                        .py(4.0)
                        .center_y()
                        .justify_between()
                        .gap(10.0)
                        .radius(6.0)
                        .hover(c.hover)
                        .press(c.pressed)
                        .child(left);
                    if *is_active {
                        let badge = row().px(6.0).py(2.0).radius(4.0).fill(open_badge.bg).child(
                            text(t.palette_active_badge)
                                .font(k.ty.small_medium)
                                .color(open_badge.fg)
                                .a11y_hidden(),
                        );
                        r = r.child(badge);
                    }
                    if !caps.is_empty() {
                        r = r.child(
                            Keybind::new(&caps)
                                .variant(KeybindVariant::Neutral)
                                .build(k)
                                .a11y_hidden(),
                        );
                    }
                    let a11y_label = if *is_active {
                        format!("{group_label}: {label} ({})", t.palette_active_badge)
                    } else {
                        format!("{group_label}: {label}")
                    };
                    (a11y_label, r)
                }
            };

            let row_el = if is_selected {
                row_el.fill(active_bg)
            } else {
                row_el
            };
            let btn = crate::ui::accessible_listbox_option(
                row_el,
                a11y_label,
                is_selected,
                true,
                k,
                move |s: &mut State, tx: &mut Tx| {
                    execute_palette_item(s, item_clone.clone(), tx);
                },
            );
            list = list.child(btn);
        }
    }

    let scroll_list = crate::ui::accessible_listbox(
        col()
            .key("command-palette-list")
            .w_full()
            .max_h(360.0)
            .padding(6.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(list),
        dialog_title,
    )
    .scroll_bar(k);

    let mut panel = col()
        .key("command-palette-panel")
        .w_full()
        .fill(surface.card)
        .radius(surface::CONFIRM_DIALOG_RADIUS)
        .clip_rounded(surface::CONFIRM_DIALOG_RADIUS)
        .child(header)
        .child(subtle_horizontal_rule(k));

    if mode == CommandPaletteMode::Files && s.folder_tree.is_file_index_loading() {
        panel = panel
            .child(crate::ui::status_region(
                row()
                    .key("command-palette-indexing")
                    .label(t.palette_indexing)
                    .w_full()
                    .px(12.0)
                    .py(5.0)
                    .fill(surface.recessed)
                    .child(
                        text(t.palette_indexing)
                            .font(k.ty.small)
                            .color(c.text_muted),
                    ),
            ))
            .child(subtle_horizontal_rule(k));
    } else if mode == CommandPaletteMode::Files && s.folder_tree.is_file_index_truncated() {
        let truncated_msg = i18n::palette_truncated_notice(lang, MAX_INDEXED_FILES);
        panel = panel
            .child(crate::ui::status_region(
                row()
                    .key("command-palette-truncated")
                    .label(truncated_msg.clone())
                    .w_full()
                    .px(12.0)
                    .py(5.0)
                    .fill(surface.recessed)
                    .child(text(truncated_msg).font(k.ty.small).color(c.text_muted)),
            ))
            .child(subtle_horizontal_rule(k));
    }

    let result_count = i18n::palette_result_count(lang, mode, items.len());
    let footer = row()
        .key("command-palette-footer")
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(7.0)
        .fill(surface.recessed)
        .center_y()
        .justify_between()
        .flex_wrap()
        .gap(8.0)
        .child(
            row()
                .min_w(0.0)
                .shrink()
                .center_y()
                .flex_wrap()
                .gap(10.0)
                .child(crate::ui::status_region(
                    row()
                        .key("command-palette-status")
                        .label(result_count.clone())
                        .child(text(result_count).font(k.ty.small).color(c.text_faint)),
                ))
                .child(
                    text(t.palette_hint_tab)
                        .font(k.ty.small)
                        .color(c.text_faint),
                ),
        )
        .child(
            text(t.palette_hint_nav)
                .font(k.ty.small)
                .color(c.text_faint),
        );

    panel = panel
        .child(scroll_list)
        .child(subtle_horizontal_rule(k))
        .child(footer);

    surface::build_custom_modal(
        "command-palette",
        dialog_title,
        dialog_w,
        None,
        None,
        panel,
        k,
        overlays,
        |s: &mut State, tx: &mut Tx| {
            s.dismiss_command_palette(tx);
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{DEFAULT_WINDOW_SIZE, State, Tab};
    use crate::document::{DocumentMode, DocumentOrigin, OpenDocument};
    use crate::folder_tree::{IndexedFile, RecursiveFileIndex};
    use crate::i18n::Language;
    use crate::settings::SettingsDialogState;
    use rune::{App, AppSpec, Env, Key, KeyEvent, Mods};

    fn cmd_chord_event(ch: char, shift: bool) -> KeyEvent {
        KeyEvent {
            key: Key::Command(ch),
            mods: Mods {
                cmd: true,
                ctrl: !cfg!(target_os = "macos"),
                logo: cfg!(target_os = "macos"),
                shift,
                ..Mods::default()
            },
        }
    }

    fn headless_app_runtime() -> rune::Runtime<State> {
        App::new(AppSpec {
            poll: Some(crate::app::poll_app),
            ..AppSpec::new(
                "mdx-palette-test",
                DEFAULT_WINDOW_SIZE,
                State::default,
                crate::view,
            )
        })
        .on_key_capture(crate::input::handle_key)
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::default())
    }

    #[test]
    fn fuzzy_score_ranks_exact_prefix_boundary_and_subsequence() {
        let exact = fuzzy_score("readme", "readme").unwrap();
        let prefix = fuzzy_score("readme", "readme.md").unwrap();
        let boundary = fuzzy_score("rm", "read_me.md").unwrap();
        let scattered = fuzzy_score("rm", "arbitrary_name.md").unwrap();

        assert!(exact > prefix);
        assert!(boundary > scattered);
        assert!(fuzzy_score("README", "readme.md").is_some());
        assert!(fuzzy_score("xyz", "readme.md").is_none());
        assert!(fuzzy_score("设置", "打开设置").is_some());
        assert!(fuzzy_score("导出", "导出 PDF").is_some());
    }

    #[test]
    fn palette_mode_switching_via_gt_prefix_and_tab() {
        let mut p = CommandPaletteState::new(CommandPaletteMode::Files);
        assert_eq!(p.mode(), CommandPaletteMode::Files);
        assert_eq!(p.filter_query(), "");

        p.query.text = ">save".to_owned();
        assert_eq!(p.mode(), CommandPaletteMode::Commands);
        assert_eq!(p.filter_query(), "save");

        p.toggle_mode();
        assert_eq!(p.mode(), CommandPaletteMode::Files);
        assert_eq!(p.query.text, "save");
        assert_eq!(p.query.focus, 4);

        p.toggle_mode();
        assert_eq!(p.mode(), CommandPaletteMode::Commands);
        assert_eq!(p.query.text, ">save");
        assert_eq!(p.query.focus, 5);
    }

    #[test]
    fn palette_filtering_5000_files_completes_under_16ms() {
        let mut s = State::default();
        let root = PathBuf::from("/workspace");
        let files: Vec<IndexedFile> = (0..5_000)
            .map(|i| {
                let rel = format!(
                    "dir_{:02}/sub_{:02}/note_{:04}.md",
                    i / 200,
                    (i / 20) % 10,
                    i
                );
                let name = format!("note_{:04}.md", i);
                IndexedFile {
                    path: root.join(&rel),
                    canonical_path: None,
                    relative_path: rel,
                    file_name: name,
                    is_markdown: true,
                }
            })
            .collect();
        s.folder_tree.root = Some(root.clone());
        s.folder_tree.file_index = Some(RecursiveFileIndex {
            root,
            show_all_files: false,
            scan_gen: s.folder_tree.scan_gen,
            loading: false,
            files,
            truncated: false,
        });

        let start = std::time::Instant::now();
        let results = palette_items(&s, CommandPaletteMode::Files, "sub_03/note_4");
        let elapsed = start.elapsed();

        assert!(!results.is_empty());
        assert!(results.len() <= MAX_VISIBLE_RESULTS);
        assert!(
            elapsed.as_millis() < 16,
            "expected <16ms for 5,000 files, took {:?}",
            elapsed
        );
    }

    #[test]
    fn palette_deduplicates_open_tabs_and_preserves_dirty_edits_on_switch() {
        let tmp = tempfile::tempdir().unwrap();
        let file_a = tmp.path().join("alpha.md");
        let file_b = tmp.path().join("beta.md");
        std::fs::write(&file_a, "# Alpha\n").unwrap();
        std::fs::write(&file_b, "# Beta\n").unwrap();

        let mut s = State::default();
        s.appearance.language = Language::En;
        let mut doc_a = OpenDocument::file("# Alpha\n".to_owned(), file_a.clone());
        doc_a.switch_to_source();
        doc_a.edit.text = "# Alpha edited\n".to_owned();
        doc_a.mark_source_modified();
        assert!(doc_a.is_dirty());

        let doc_b = OpenDocument::file("# Beta\n".to_owned(), file_b.clone());
        s.tabs = vec![Tab::document(1, doc_a), Tab::document(2, doc_b)];
        s.active = 1;
        s.next_tab_id = 3;
        s.recent.push(file_a.clone());
        s.folder_tree.root = Some(tmp.path().to_path_buf());
        s.folder_tree.file_index = Some(RecursiveFileIndex {
            root: tmp.path().to_path_buf(),
            show_all_files: false,
            scan_gen: s.folder_tree.scan_gen,
            loading: false,
            files: vec![
                IndexedFile {
                    path: file_a.clone(),
                    canonical_path: std::fs::canonicalize(&file_a).ok(),
                    relative_path: "alpha.md".to_owned(),
                    file_name: "alpha.md".to_owned(),
                    is_markdown: true,
                },
                IndexedFile {
                    path: file_b.clone(),
                    canonical_path: std::fs::canonicalize(&file_b).ok(),
                    relative_path: "beta.md".to_owned(),
                    file_name: "beta.md".to_owned(),
                    is_markdown: true,
                },
            ],
            truncated: false,
        });

        let items = palette_items(&s, CommandPaletteMode::Files, "alpha");
        assert_eq!(items.len(), 1, "open tab should be deduplicated once");
        assert!(matches!(
            &items[0],
            PaletteItem::OpenTab {
                tab_idx: 0,
                is_dirty: true,
                ..
            }
        ));

        let mut tx = Tx::default();
        execute_palette_item(&mut s, items[0].clone(), &mut tx);
        assert_eq!(s.active, 0);
        assert!(s.active_document().unwrap().is_dirty());
        assert_eq!(s.active_document().unwrap().edit.text, "# Alpha edited\n");
    }

    #[test]
    fn palette_command_mode_filters_document_only_commands_and_dispatches() {
        let mut s = State::default();
        s.appearance.language = Language::En;
        // Empty tab -> no active document
        let empty_cmds = palette_items(&s, CommandPaletteMode::Commands, "");
        let actions: Vec<ShortcutAction> = empty_cmds
            .iter()
            .filter_map(|item| match item {
                PaletteItem::Command {
                    command: PaletteCommand::Shortcut(action),
                    ..
                } => Some(*action),
                _ => None,
            })
            .collect();
        assert!(!actions.contains(&ShortcutAction::Find));
        assert!(!actions.contains(&ShortcutAction::Save));
        assert!(!actions.contains(&ShortcutAction::ExportPdf));
        assert!(!actions.contains(&ShortcutAction::ToggleMode));
        assert!(!actions.contains(&ShortcutAction::ToggleOutline));
        assert!(actions.contains(&ShortcutAction::OpenFile));
        assert!(actions.contains(&ShortcutAction::ToggleSidebar));
        assert!(actions.contains(&ShortcutAction::OpenSettings));

        // With active document -> document commands appear and execute via shared dispatch
        s.tabs = vec![Tab::document(
            1,
            OpenDocument::new("# Hello\n".to_owned(), DocumentOrigin::Untitled),
        )];
        s.active = 0;
        let doc_cmds = palette_items(&s, CommandPaletteMode::Commands, "Preview");
        let toggle = doc_cmds
            .into_iter()
            .find(|item| {
                matches!(
                    item,
                    PaletteItem::Command {
                        command: PaletteCommand::Shortcut(ShortcutAction::ToggleMode),
                        ..
                    }
                )
            })
            .expect("ToggleMode command should be present");
        let mut tx = Tx::default();
        let initial_mode = s.active_document().unwrap().mode;
        execute_palette_item(&mut s, toggle, &mut tx);
        let expected_mode = match initial_mode {
            DocumentMode::Preview => DocumentMode::Source,
            DocumentMode::Source | DocumentMode::Split => DocumentMode::Preview,
        };
        assert_eq!(s.active_document().unwrap().mode, expected_mode);
        assert!(s.command_palette.is_none());
    }

    #[test]
    fn palette_shortcuts_restore_focus_and_respect_blocking_dialogs() {
        let mut rt = headless_app_runtime();
        rt.update(|s, _| {
            s.appearance.language = Language::En;
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::new("# Doc\n".to_owned(), DocumentOrigin::Untitled),
            )];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);
        rt.update(|_, tx| {
            tx.focus("settings-button", true);
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.elements()
                .iter()
                .find(|e| e.focused)
                .and_then(|e| e.key.as_deref()),
            Some("settings-button")
        );

        // Open Quick Switcher via mod+p
        rt.key(cmd_chord_event('p', false));
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state
                .command_palette
                .as_ref()
                .map(CommandPaletteState::mode),
            Some(CommandPaletteMode::Files)
        );
        assert_eq!(
            rt.elements()
                .iter()
                .find(|e| e.focused)
                .and_then(|e| e.key.as_deref()),
            Some("command-palette-input")
        );

        // Escape dismisses and restores focus via overlay_focus_stack
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.command_palette.is_none());
        assert_eq!(
            rt.elements()
                .iter()
                .find(|e| e.focused)
                .and_then(|e| e.key.as_deref()),
            Some("settings-button")
        );

        // Open Command Palette via mod+shift+p
        rt.key(cmd_chord_event('p', true));
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state
                .command_palette
                .as_ref()
                .map(CommandPaletteState::mode),
            Some(CommandPaletteMode::Commands)
        );
        assert_eq!(
            rt.state
                .command_palette
                .as_ref()
                .map(|p| p.query.text.as_str()),
            Some(">")
        );

        // Close and open blocking settings dialog; mod+p must NOT open palette
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state.command_palette.is_none(),
            "Escape should dismiss command palette"
        );
        rt.update(|s, _| {
            s.settings = Some(SettingsDialogState::default());
        });
        rt.frame(1.0 / 60.0);
        rt.key(cmd_chord_event('p', false));
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state.command_palette.is_none(),
            "mod+p must not open palette while settings dialog is open"
        );
    }

    fn find_a11y_node<'a>(node: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
        if node.get("key").and_then(|v| v.as_str()) == Some(key) {
            return Some(node);
        }
        node.get("children")
            .and_then(|v| v.as_array())
            .and_then(|children| children.iter().find_map(|child| find_a11y_node(child, key)))
    }

    fn find_a11y_role<'a>(
        node: &'a serde_json::Value,
        role: &str,
    ) -> Option<&'a serde_json::Value> {
        if node.get("role").and_then(|v| v.as_str()) == Some(role) {
            return Some(node);
        }
        node.get("children")
            .and_then(|v| v.as_array())
            .and_then(|children| {
                children
                    .iter()
                    .find_map(|child| find_a11y_role(child, role))
            })
    }

    fn a11y_states(node: &serde_json::Value) -> Vec<&str> {
        node.get("states")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn palette_exposes_combobox_listbox_status_dynamic_dialog_title_and_min_target_pills() {
        let mut rt = headless_app_runtime();
        let root = PathBuf::from("/workspace");
        let file_a = root.join("alpha.md");
        let file_b = root.join("beta.md");

        rt.update(|s, _| {
            s.appearance.language = Language::En;
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::file("# Alpha\n".to_owned(), file_a.clone()),
            )];
            s.active = 0;
            s.folder_tree.root = Some(root.clone());
            s.folder_tree.file_index = Some(RecursiveFileIndex {
                root: root.clone(),
                show_all_files: false,
                scan_gen: s.folder_tree.scan_gen,
                loading: false,
                files: vec![
                    IndexedFile {
                        path: file_a.clone(),
                        canonical_path: None,
                        relative_path: "alpha.md".to_owned(),
                        file_name: "alpha.md".to_owned(),
                        is_markdown: true,
                    },
                    IndexedFile {
                        path: file_b.clone(),
                        canonical_path: None,
                        relative_path: "beta.md".to_owned(),
                        file_name: "beta.md".to_owned(),
                        is_markdown: true,
                    },
                ],
                truncated: true,
            });
        });
        rt.frame(1.0 / 60.0);

        // Open Quick Switcher (Files mode)
        rt.key(cmd_chord_event('p', false));
        rt.frame(1.0 / 60.0);

        let files_tree = rt.accessibility_json();
        let dialog = find_a11y_role(&files_tree, "dialog").expect("palette dialog");
        assert_eq!(dialog["name"], "Quick Switcher");

        let input = find_a11y_node(&files_tree, "command-palette-input").expect("palette input");
        assert_eq!(input["role"], "editable-combo-box");
        assert_eq!(input["hasPopup"], "listbox");
        assert_eq!(input["autoComplete"], "list");
        assert_eq!(
            input["controls"],
            serde_json::json!(["command-palette-list"])
        );
        assert!(a11y_states(input).contains(&"expanded"));
        assert!(
            input
                .get("activeDescendant")
                .and_then(|v| v.as_str())
                .is_some(),
            "open palette input should expose activeDescendant"
        );

        let listbox = find_a11y_node(&files_tree, "command-palette-list").expect("palette listbox");
        assert_eq!(listbox["role"], "list-box");
        assert_eq!(listbox["name"], "Quick Switcher");

        let tablist = find_a11y_node(&files_tree, "palette-mode-switcher").expect("mode tablist");
        assert_eq!(tablist["role"], "tab-list");
        let files_tab = find_a11y_node(&files_tree, "palette-mode-files").expect("files tab");
        assert_eq!(files_tab["role"], "tab");
        assert!(a11y_states(files_tab).contains(&"selected"));
        let cmds_tab = find_a11y_node(&files_tree, "palette-mode-commands").expect("commands tab");
        assert_eq!(cmds_tab["role"], "tab");
        assert!(a11y_states(cmds_tab).contains(&"unselected"));

        // Mode pills meet WCAG 2.2 SC 2.5.8 minimum 24x24px target size
        for key in ["palette-mode-files", "palette-mode-commands"] {
            let rect = rt
                .elements()
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .map(|e| e.rect)
                .unwrap_or_else(|| panic!("missing {key}"));
            assert!(
                rect[2] >= 24.0 && rect[3] >= 24.0,
                "{key} target size must be at least 24x24px, got {:?}",
                rect
            );
        }

        // Truncated notice and result count expose role("status")
        let truncated =
            find_a11y_node(&files_tree, "command-palette-truncated").expect("truncated notice");
        assert_eq!(truncated["role"], "status");
        let status = find_a11y_node(&files_tree, "command-palette-status").expect("result status");
        assert_eq!(status["role"], "status");
        assert_eq!(status["name"], "2 files");

        // Indexing state exposes role("status")
        rt.update(|s, _| {
            if let Some(idx) = &mut s.folder_tree.file_index {
                idx.loading = true;
            }
        });
        rt.frame(1.0 / 60.0);
        let indexing_tree = rt.accessibility_json();
        let indexing =
            find_a11y_node(&indexing_tree, "command-palette-indexing").expect("indexing notice");
        assert_eq!(indexing["role"], "status");

        // Empty state exposes role("status")
        rt.update(|s, _| {
            if let Some(idx) = &mut s.folder_tree.file_index {
                idx.loading = false;
            }
            if let Some(p) = &mut s.command_palette {
                p.query.text = "zzz_no_such_file".to_owned();
                let len = p.query.text.len();
                p.query.set_caret(len);
            }
            s.refresh_command_palette_cache();
        });
        rt.frame(1.0 / 60.0);
        let empty_tree = rt.accessibility_json();
        let empty_status =
            find_a11y_node(&empty_tree, "command-palette-empty-status").expect("empty status");
        assert_eq!(empty_status["role"], "status");
        assert_eq!(empty_status["name"], "No matching files");

        // Switch to Commands mode -> dialog title updates dynamically
        rt.key(cmd_chord_event('p', true));
        rt.frame(1.0 / 60.0);
        let cmd_tree = rt.accessibility_json();
        let cmd_dialog = find_a11y_role(&cmd_tree, "dialog").expect("commands dialog");
        assert_eq!(cmd_dialog["name"], "Command Palette");
        let cmd_tab = find_a11y_node(&cmd_tree, "palette-mode-commands").expect("commands tab");
        assert!(a11y_states(cmd_tab).contains(&"selected"));
    }

    #[test]
    fn palette_tab_traverses_mode_tabs_and_open_focuses_document() {
        let tmp = tempfile::tempdir().unwrap();
        let file_a = tmp.path().join("alpha.md");
        let file_b = tmp.path().join("beta.md");
        std::fs::write(&file_a, "# Alpha\n").unwrap();
        std::fs::write(&file_b, "# Beta\n").unwrap();

        let mut rt = headless_app_runtime();
        rt.update(|s, _| {
            s.appearance.language = Language::En;
            let mut doc_a = OpenDocument::file("# Alpha\n".to_owned(), file_a.clone());
            doc_a.switch_to_source();
            let mut doc_b = OpenDocument::file("# Beta\n".to_owned(), file_b.clone());
            doc_b.switch_to_source();
            s.tabs = vec![Tab::document(1, doc_a), Tab::document(2, doc_b)];
            s.active = 0;
            s.next_tab_id = 3;
            s.folder_tree.root = Some(tmp.path().to_path_buf());
            s.folder_tree.file_index = Some(RecursiveFileIndex {
                root: tmp.path().to_path_buf(),
                show_all_files: false,
                scan_gen: s.folder_tree.scan_gen,
                loading: false,
                files: vec![
                    IndexedFile {
                        path: file_a.clone(),
                        canonical_path: std::fs::canonicalize(&file_a).ok(),
                        relative_path: "alpha.md".to_owned(),
                        file_name: "alpha.md".to_owned(),
                        is_markdown: true,
                    },
                    IndexedFile {
                        path: file_b.clone(),
                        canonical_path: std::fs::canonicalize(&file_b).ok(),
                        relative_path: "beta.md".to_owned(),
                        file_name: "beta.md".to_owned(),
                        is_markdown: true,
                    },
                ],
                truncated: false,
            });
        });
        rt.frame(1.0 / 60.0);

        // Open Quick Switcher
        rt.key(cmd_chord_event('p', false));
        rt.frame(1.0 / 60.0);
        let focused_key = |rt: &rune::Runtime<State>| {
            rt.elements()
                .iter()
                .find(|e| e.focused)
                .and_then(|e| e.key.clone())
        };
        assert_eq!(focused_key(&rt).as_deref(), Some("command-palette-input"));

        // Pressing Tab reaches palette-mode-files, then palette-mode-commands
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(focused_key(&rt).as_deref(), Some("palette-mode-files"));
        assert_eq!(
            rt.state
                .command_palette
                .as_ref()
                .map(CommandPaletteState::mode),
            Some(CommandPaletteMode::Files),
            "Tab must traverse focus instead of hijacking mode toggle"
        );

        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(focused_key(&rt).as_deref(), Some("palette-mode-commands"));

        // Left arrow on tablist switches mode and moves focus to the other tab
        rt.key(KeyEvent {
            key: Key::Left,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(focused_key(&rt).as_deref(), Some("palette-mode-files"));
        assert_eq!(
            rt.state
                .command_palette
                .as_ref()
                .map(CommandPaletteState::mode),
            Some(CommandPaletteMode::Commands)
        );

        // Shift+Tab returns focus to command-palette-input
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(focused_key(&rt).as_deref(), Some("command-palette-input"));

        // Switch back to Files mode and activate OpenTab (beta.md) -> focuses source editor
        rt.key(cmd_chord_event('p', false));
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: Key::Down,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.command_palette.is_none());
        assert_eq!(rt.state.active, 1);
        assert!(
            rt.elements()
                .iter()
                .find(|e| e.focused)
                .is_some_and(|e| e.path.contains("source-editor")),
            "activating OpenTab in source mode should focus source-editor"
        );

        // Activate File from disk (new file gamma.md) -> focuses active document fallback (tab or editor)
        let file_c = tmp.path().join("gamma.md");
        std::fs::write(&file_c, "# Gamma\n").unwrap();
        rt.update(|s, tx| {
            execute_palette_item(
                s,
                PaletteItem::File {
                    path: file_c.clone(),
                    title: "gamma.md".to_owned(),
                    subtitle: String::new(),
                    source: FileItemSource::Folder,
                },
                tx,
            );
        });
        rt.frame(1.0 / 60.0);
        let focused = rt
            .elements()
            .iter()
            .find(|e| e.focused)
            .and_then(|e| e.key.clone());
        assert!(
            focused.is_some(),
            "activating File from palette must focus the active document or tab fallback"
        );
    }

    fn reset_palette_items_call_count() {
        PALETTE_ITEMS_CALLS.with(|calls| calls.set(0));
    }

    fn palette_items_call_count() -> usize {
        PALETTE_ITEMS_CALLS.with(std::cell::Cell::get)
    }

    /// Reference implementation matching the pre-optimization full-clone + full-sort path.
    fn palette_items_baseline_full_sort(s: &State, filter_query: &str) -> Vec<PaletteItem> {
        let lang = s.appearance.language;
        let query = filter_query.trim();
        let root = s.folder_tree.root.as_deref();
        let mut seen_paths: HashSet<PathBuf> = HashSet::new();
        let mut scored: Vec<(i32, u8, usize, PaletteItem)> = Vec::new();
        let mut order = 0usize;

        let score_file = |title: &str, full_rel_path: &str| -> Option<i32> {
            let mut best = fuzzy_score(query, title).map(|sc| sc + 60);
            if !full_rel_path.is_empty()
                && full_rel_path != title
                && let Some(rel_score) = fuzzy_score(query, full_rel_path)
            {
                best = Some(best.map_or(rel_score, |b| b.max(rel_score)));
            }
            best
        };

        for (tab_idx, tab) in s.tabs.iter().enumerate() {
            let Some(doc) = tab.as_document() else {
                continue;
            };
            let title = tab.title(lang);
            let subtitle = doc
                .path()
                .map(|p| display_dir_for_path(p, root))
                .unwrap_or_default();
            if let Some(p) = doc.path() {
                seen_paths.insert(p.to_path_buf());
                if p.is_relative()
                    && let Some(r) = root
                {
                    seen_paths.insert(r.join(p));
                }
            }
            if let Some(cp) = doc.canonical_path() {
                seen_paths.insert(cp.to_path_buf());
            }
            let score = if query.is_empty() {
                0
            } else {
                let full_rel = if subtitle.is_empty() {
                    title.clone()
                } else {
                    format!("{subtitle}/{title}")
                };
                let Some(sc) = score_file(&title, &full_rel) else {
                    continue;
                };
                sc + 25
            };
            scored.push((
                score,
                0,
                order,
                PaletteItem::OpenTab {
                    tab_idx,
                    tab_id: tab.id,
                    title,
                    subtitle,
                    is_dirty: doc.is_dirty(),
                    is_active: tab_idx == s.active,
                },
            ));
            order += 1;
        }

        for path in &s.recent {
            if seen_paths.contains(path) {
                continue;
            }
            seen_paths.insert(path.clone());
            let title = file_name(path);
            let subtitle = display_dir_for_path(path, root);
            let score = if query.is_empty() {
                0
            } else {
                let full_rel = if subtitle.is_empty() {
                    title.clone()
                } else {
                    format!("{subtitle}/{title}")
                };
                let Some(sc) = score_file(&title, &full_rel) else {
                    continue;
                };
                sc + 10
            };
            scored.push((
                score,
                1,
                order,
                PaletteItem::File {
                    path: path.clone(),
                    title,
                    subtitle,
                    source: FileItemSource::Recent,
                },
            ));
            order += 1;
        }

        for entry in s.folder_tree.indexed_files() {
            if !seen_paths.is_empty()
                && (seen_paths.contains(&entry.path)
                    || entry
                        .canonical_path
                        .as_ref()
                        .is_some_and(|cp| seen_paths.contains(cp)))
            {
                continue;
            }
            if query.is_empty() {
                if scored.len() >= MAX_VISIBLE_RESULTS {
                    break;
                }
                let subtitle = relative_dir_from_rel_path(&entry.relative_path);
                scored.push((
                    0,
                    2,
                    order,
                    PaletteItem::File {
                        path: entry.path.clone(),
                        title: entry.file_name.clone(),
                        subtitle: subtitle.to_owned(),
                        source: FileItemSource::Folder,
                    },
                ));
                order += 1;
            } else if let Some(sc) = score_file(&entry.file_name, &entry.relative_path) {
                let subtitle = relative_dir_from_rel_path(&entry.relative_path);
                scored.push((
                    sc,
                    2,
                    order,
                    PaletteItem::File {
                        path: entry.path.clone(),
                        title: entry.file_name.clone(),
                        subtitle: subtitle.to_owned(),
                        source: FileItemSource::Folder,
                    },
                ));
                order += 1;
            }
        }

        if !query.is_empty() {
            scored.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| a.1.cmp(&b.1))
                    .then_with(|| a.2.cmp(&b.2))
            });
        }
        scored
            .into_iter()
            .take(MAX_VISIBLE_RESULTS)
            .map(|(_, _, _, item)| item)
            .collect()
    }

    fn make_indexed_workspace_state(count: usize, unicode: bool) -> State {
        let mut s = State::default();
        s.appearance.language = Language::En;
        let root = PathBuf::from("/workspace");
        let files: Vec<IndexedFile> = (0..count)
            .map(|i| {
                let (rel, name) = if unicode {
                    let name = format!("笔记_{:04}_Übung.md", i);
                    let rel = format!("目录_{:02}/子_{:02}/{name}", i / 200, (i / 20) % 10);
                    (rel, name)
                } else {
                    let name = format!("note_{:04}.md", i);
                    let rel = format!("dir_{:02}/sub_{:02}/{name}", i / 200, (i / 20) % 10);
                    (rel, name)
                };
                IndexedFile {
                    path: root.join(&rel),
                    canonical_path: None,
                    relative_path: rel,
                    file_name: name,
                    is_markdown: true,
                }
            })
            .collect();
        s.folder_tree.root = Some(root.clone());
        s.folder_tree.file_index = Some(RecursiveFileIndex {
            root,
            show_all_files: false,
            scan_gen: s.folder_tree.scan_gen,
            loading: false,
            files,
            truncated: false,
        });
        s
    }

    #[test]
    fn palette_bounded_top_k_matches_full_sort_across_ascii_unicode_duplicates_and_ties() {
        let mut s = make_indexed_workspace_state(300, false);
        let root = s.folder_tree.root.clone().unwrap();

        // Add Unicode entries and intentionally tied filenames across directories.
        let extra = s.folder_tree.file_index.as_mut().unwrap();
        for i in 0..80 {
            let name = format!("笔记_same_{:02}.md", i % 5);
            let rel = format!("文档_{:02}/{name}", i);
            extra.files.push(IndexedFile {
                path: root.join(&rel),
                canonical_path: None,
                relative_path: rel,
                file_name: name,
                is_markdown: true,
            });
        }
        for i in 0..80 {
            let name = "shared_tie.md".to_owned();
            let rel = format!("tie_{:02}/{name}", i);
            extra.files.push(IndexedFile {
                path: root.join(&rel),
                canonical_path: None,
                relative_path: rel,
                file_name: name,
                is_markdown: true,
            });
        }

        // Duplicate paths across open tabs, recent files, and folder index.
        let open_path = root.join("dir_00/sub_00/note_0005.md");
        let recent_path = root.join("dir_00/sub_01/note_0025.md");
        let dup_recent_path = open_path.clone();
        s.tabs = vec![
            Tab::document(1, OpenDocument::file("# Open\n".to_owned(), open_path)),
            Tab::document(
                2,
                OpenDocument::new("# Untitled\n".to_owned(), DocumentOrigin::Untitled),
            ),
        ];
        s.active = 0;
        s.recent = vec![dup_recent_path, recent_path];

        for query in [
            "",
            "note",
            "sub_01/note",
            "shared_tie",
            "笔记",
            "文档_1/笔记",
            "NO_MATCH_XYZ",
        ] {
            let expected = palette_items_baseline_full_sort(&s, query);
            let actual = palette_items(&s, CommandPaletteMode::Files, query);
            assert_eq!(
                actual, expected,
                "bounded top-K output diverged from full sort for query {query:?}"
            );
        }
    }

    #[test]
    fn palette_cache_avoids_rescans_on_idle_hover_scroll_navigation_and_submit() {
        let mut rt = headless_app_runtime();
        let root = PathBuf::from("/workspace");
        let open_path = root.join("dir_00/sub_00/note_0000.md");
        let second_open_path = root.join("dir_00/sub_00/note_0001.md");

        rt.update(|s, _| {
            let mut ws = make_indexed_workspace_state(200, false);
            ws.tabs = vec![
                Tab::document(
                    1,
                    OpenDocument::file("# First\n".to_owned(), open_path.clone()),
                ),
                Tab::document(
                    2,
                    OpenDocument::file("# Second\n".to_owned(), second_open_path.clone()),
                ),
            ];
            ws.active = 0;
            ws.next_tab_id = 3;
            s.appearance.language = Language::En;
            s.tabs = ws.tabs;
            s.active = ws.active;
            s.next_tab_id = ws.next_tab_id;
            s.folder_tree = ws.folder_tree;
        });
        rt.frame(1.0 / 60.0);

        // Open Quick Switcher via mod+p (populates cache once).
        reset_palette_items_call_count();
        rt.key(cmd_chord_event('p', false));
        rt.frame(1.0 / 60.0);
        assert_eq!(
            palette_items_call_count(),
            1,
            "opening palette should compute results once and reuse cache during frame render"
        );

        // Idle frames (caret blink), pointer hover, and arrow navigation must do 0 scans.
        reset_palette_items_call_count();
        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
        }
        rt.pointer_move(640.0, 260.0);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(640.0, 310.0);
        rt.frame(1.0 / 60.0);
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
        assert_eq!(
            palette_items_call_count(),
            0,
            "idle redraws, hover, and arrow navigation must not invoke palette_items"
        );

        // Typing a character triggers filtering at most once (0 times in on_input_key).
        reset_palette_items_call_count();
        rt.key(KeyEvent {
            key: Key::Text("n".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            palette_items_call_count(),
            1,
            "typing a character should filter at most once and reuse cache on subsequent frames"
        );

        // Arrow down to select the second open tab and press Enter without rescanning.
        reset_palette_items_call_count();
        rt.key(KeyEvent {
            key: Key::Down,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            palette_items_call_count(),
            0,
            "arrow navigation and Enter submission must read cached results without rescanning"
        );
        assert!(rt.state.command_palette.is_none());
        assert_eq!(rt.state.active, 1);
    }

    #[test]
    fn palette_cache_refreshes_when_background_recursive_index_completes() {
        let mut s = State::default();
        s.appearance.language = Language::En;
        let root = PathBuf::from("/workspace");
        s.folder_tree.root = Some(root.clone());
        s.folder_tree.mark_recursive_index_loading();

        let mut tx = Tx::default();
        s.open_command_palette(CommandPaletteMode::Files, &mut tx);
        assert!(s.command_palette.as_ref().unwrap().cached_items.is_empty());

        let new_file = IndexedFile {
            path: root.join("fresh.md"),
            canonical_path: None,
            relative_path: "fresh.md".to_owned(),
            file_name: "fresh.md".to_owned(),
            is_markdown: true,
        };
        let applied = s.folder_tree.apply_recursive_index_result(
            root,
            s.folder_tree.show_all_files,
            s.folder_tree.scan_gen,
            Ok(crate::folder_tree::RecursiveIndexOutcome {
                files: vec![new_file],
                truncated: false,
            }),
        );
        assert!(applied);
        // Even before explicit refresh, cache key must mismatch so overlay cannot serve stale data.
        assert!(!s.command_palette.as_ref().unwrap().cache_matches(
            &s,
            CommandPaletteMode::Files,
            ""
        ));

        s.refresh_command_palette_cache();
        let cached = &s.command_palette.as_ref().unwrap().cached_items;
        assert_eq!(cached.len(), 1);
        assert!(matches!(
            &cached[0],
            PaletteItem::File { title, .. } if title == "fresh.md"
        ));
    }

    #[test]
    fn palette_10000_files_bounded_top_k_outperforms_full_clone_and_sort() {
        let s = make_indexed_workspace_state(MAX_INDEXED_FILES, false);
        let query = "note";

        // Warm up and verify exact equivalence first.
        let expected = palette_items_baseline_full_sort(&s, query);
        let actual = palette_items(&s, CommandPaletteMode::Files, query);
        assert_eq!(actual.len(), MAX_VISIBLE_RESULTS);
        assert_eq!(actual, expected);

        let mut best_baseline = std::time::Duration::MAX;
        let mut best_optimized = std::time::Duration::MAX;
        for _ in 0..5 {
            let t0 = std::time::Instant::now();
            let b = palette_items_baseline_full_sort(&s, query);
            best_baseline = best_baseline.min(t0.elapsed());
            std::hint::black_box(b);

            let t1 = std::time::Instant::now();
            let o = palette_items(&s, CommandPaletteMode::Files, query);
            best_optimized = best_optimized.min(t1.elapsed());
            std::hint::black_box(o);
        }

        assert!(
            best_optimized < best_baseline,
            "expected bounded top-K ({best_optimized:?}) to outperform full clone+sort ({best_baseline:?}) on {MAX_INDEXED_FILES} files"
        );
    }

    #[test]
    #[ignore = "release performance benchmark (run with cargo test --release -- --ignored --nocapture)"]
    fn palette_10000_files_release_benchmark_under_16ms() {
        let ascii_state = make_indexed_workspace_state(MAX_INDEXED_FILES, false);
        let unicode_state = make_indexed_workspace_state(MAX_INDEXED_FILES, true);

        let t0 = std::time::Instant::now();
        let baseline_ascii = palette_items_baseline_full_sort(&ascii_state, "note");
        let baseline_ascii_ms = t0.elapsed();

        let t1 = std::time::Instant::now();
        let opt_ascii = palette_items(&ascii_state, CommandPaletteMode::Files, "note");
        let opt_ascii_ms = t1.elapsed();
        assert_eq!(opt_ascii, baseline_ascii);

        let t2 = std::time::Instant::now();
        let baseline_uni = palette_items_baseline_full_sort(&unicode_state, "笔记_4");
        let baseline_uni_ms = t2.elapsed();

        let t3 = std::time::Instant::now();
        let opt_uni = palette_items(&unicode_state, CommandPaletteMode::Files, "笔记_4");
        let opt_uni_ms = t3.elapsed();
        assert_eq!(opt_uni, baseline_uni);

        println!(
            "10k ASCII: baseline={baseline_ascii_ms:?}, optimized={opt_ascii_ms:?}; 10k Unicode: baseline={baseline_uni_ms:?}, optimized={opt_uni_ms:?}"
        );
        assert!(
            opt_ascii_ms.as_millis() < 16,
            "10k ASCII query exceeded 16ms frame budget: {opt_ascii_ms:?}"
        );
        assert!(
            opt_uni_ms.as_millis() < 16,
            "10k Unicode query exceeded 16ms frame budget: {opt_uni_ms:?}"
        );
        assert!(opt_ascii_ms < baseline_ascii_ms);
        assert!(opt_uni_ms < baseline_uni_ms);
    }

    #[test]
    fn palette_appearance_commands_filter_all_variants_and_track_active_badges() {
        // Guardrail: ShortcutAction::ALL stays at 37 entries without appearance commands.
        assert_eq!(ShortcutAction::ALL.len(), 37);

        let mut s = State::default();
        s.appearance.language = Language::En;
        s.appearance.theme = Theme::Light;
        s.appearance.light_preset = ThemePreset::Light;
        s.appearance.prose_width = ProseWidth::Standard;

        let all_cmds = palette_items(&s, CommandPaletteMode::Commands, "");
        let appearance_items: Vec<(PaletteCommand, bool, String)> = all_cmds
            .iter()
            .filter_map(|item| match item {
                PaletteItem::Command {
                    command,
                    group_label,
                    is_active,
                    ..
                } if command.shortcut_action().is_none() => {
                    Some((*command, *is_active, group_label.clone()))
                }
                _ => None,
            })
            .collect();

        // All 16 appearance commands are present under the "Appearance" group.
        assert_eq!(appearance_items.len(), PaletteCommand::APPEARANCE_ALL.len());
        for &expected in PaletteCommand::APPEARANCE_ALL {
            assert!(
                appearance_items
                    .iter()
                    .any(|(cmd, _, grp)| { *cmd == expected && grp == "Appearance" }),
                "missing appearance command {expected:?}"
            );
        }

        // Active badges reflect Light preset, Standard prose width, and English language.
        let active_cmds: Vec<PaletteCommand> = appearance_items
            .iter()
            .filter_map(|(cmd, active, _)| active.then_some(*cmd))
            .collect();
        assert_eq!(
            active_cmds,
            vec![
                PaletteCommand::SelectThemePreset(ThemePreset::Light),
                PaletteCommand::SetProseWidth(ProseWidth::Standard),
                PaletteCommand::SetLanguage(Language::En),
            ]
        );

        // Searching finds specific appearance commands in English.
        let sepia_results = palette_items(&s, CommandPaletteMode::Commands, "sepia");
        assert!(sepia_results.iter().any(|item| matches!(
            item,
            PaletteItem::Command {
                command: PaletteCommand::SelectThemePreset(ThemePreset::Sepia),
                ..
            }
        )));
        let wide_results = palette_items(&s, CommandPaletteMode::Commands, "wide");
        assert!(wide_results.iter().any(|item| matches!(
            item,
            PaletteItem::Command {
                command: PaletteCommand::SetProseWidth(ProseWidth::Wide),
                ..
            }
        )));
        let lang_results = palette_items(&s, CommandPaletteMode::Commands, "english");
        assert!(lang_results.iter().any(|item| matches!(
            item,
            PaletteItem::Command {
                command: PaletteCommand::SetLanguage(Language::En),
                ..
            }
        )));
        let lh_results = palette_items(&s, CommandPaletteMode::Commands, "line height");
        for expected in [
            PaletteCommand::IncreaseLineHeight,
            PaletteCommand::DecreaseLineHeight,
            PaletteCommand::ResetLineHeight,
        ] {
            assert!(lh_results.iter().any(|item| matches!(
                item,
                PaletteItem::Command { command, .. } if *command == expected
            )));
        }

        // Fingerprint invalidates cache when appearance changes.
        let mut tx = Tx::default();
        s.open_command_palette(CommandPaletteMode::Commands, &mut tx);
        assert!(s.command_palette.as_ref().unwrap().cache_matches(
            &s,
            CommandPaletteMode::Commands,
            ""
        ));

        s.appearance.select_preset(ThemePreset::Sepia);
        assert!(!s.command_palette.as_ref().unwrap().cache_matches(
            &s,
            CommandPaletteMode::Commands,
            ""
        ));
        s.refresh_command_palette_cache();

        s.appearance.theme = Theme::System;
        assert!(!s.command_palette.as_ref().unwrap().cache_matches(
            &s,
            CommandPaletteMode::Commands,
            ""
        ));
        s.refresh_command_palette_cache();
        let cached = &s.command_palette.as_ref().unwrap().cached_items;
        assert!(cached.iter().any(|item| matches!(
            item,
            PaletteItem::Command {
                command: PaletteCommand::FollowSystemTheme,
                is_active: true,
                ..
            }
        )));
        assert!(!cached.iter().any(|item| matches!(
            item,
            PaletteItem::Command {
                command: PaletteCommand::SelectThemePreset(_),
                is_active: true,
                ..
            }
        )));

        s.appearance.prose_width = ProseWidth::Full;
        assert!(!s.command_palette.as_ref().unwrap().cache_matches(
            &s,
            CommandPaletteMode::Commands,
            ""
        ));
        s.refresh_command_palette_cache();

        s.appearance.line_height = 1.9;
        assert!(!s.command_palette.as_ref().unwrap().cache_matches(
            &s,
            CommandPaletteMode::Commands,
            ""
        ));

        // Chinese localization works for group labels and appearance command search.
        s.appearance.language = Language::Zh;
        let zh_cmds = palette_items(&s, CommandPaletteMode::Commands, "护眼");
        assert!(zh_cmds.iter().any(|item| matches!(
            item,
            PaletteItem::Command {
                command: PaletteCommand::SelectThemePreset(ThemePreset::Sepia),
                group_label,
                ..
            } if group_label == "外观"
        )));
    }

    #[test]
    fn palette_appearance_commands_execute_persist_config_and_restore_focus() {
        let dir = tempfile::tempdir().expect("tempdir");
        let config_path = dir.path().join("config.json");

        let mut rt = headless_app_runtime();
        rt.update(|s, _| {
            s.config_path = Some(config_path.clone());
            s.appearance.language = Language::En;
            s.appearance.theme = Theme::Light;
            s.appearance.light_preset = ThemePreset::Light;
            s.appearance.prose_width = ProseWidth::Standard;
            s.appearance.line_height = crate::settings::LINE_HEIGHT_DEFAULT;
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::new("# Reading\n".to_owned(), DocumentOrigin::Untitled),
            )];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);

        // Focus a control, open Command Palette, and verify active badge in a11y tree.
        rt.update(|_, tx| {
            tx.focus("settings-button", true);
        });
        rt.frame(1.0 / 60.0);
        rt.key(cmd_chord_event('p', true));
        rt.frame(1.0 / 60.0);

        let tree = rt.accessibility_json();
        let light_row =
            find_a11y_node(&tree, "palette-cmd-theme-light").expect("light theme command row");
        assert!(
            light_row["name"]
                .as_str()
                .is_some_and(|name| name.contains("(Active)")),
            "active appearance row should announce active badge: {:?}",
            light_row["name"]
        );

        // Execute ThemePreset::Sepia and verify state, config persistence, and focus restoration.
        let sepia_item = PaletteItem::Command {
            command: PaletteCommand::SelectThemePreset(ThemePreset::Sepia),
            label: PaletteCommand::SelectThemePreset(ThemePreset::Sepia).label(Language::En),
            group_label: PaletteCommand::SelectThemePreset(ThemePreset::Sepia)
                .group_label(Language::En)
                .to_owned(),
            is_active: false,
        };
        rt.update(|s, tx| {
            execute_palette_item(s, sepia_item, tx);
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.command_palette.is_none());
        assert_eq!(rt.state.appearance.theme, Theme::Light);
        assert_eq!(rt.state.appearance.light_preset, ThemePreset::Sepia);
        assert_eq!(
            rt.elements()
                .iter()
                .find(|e| e.focused)
                .and_then(|e| e.key.as_deref()),
            Some("settings-button")
        );

        // Execute ProseWidth::Wide, FollowSystemTheme, line height step/reset, and Language::Zh.
        let exec = |rt: &mut rune::Runtime<State>, cmd: PaletteCommand| {
            rt.key(cmd_chord_event('p', true));
            rt.frame(1.0 / 60.0);
            let item = PaletteItem::Command {
                command: cmd,
                label: cmd.label(rt.state.appearance.language),
                group_label: cmd.group_label(rt.state.appearance.language).to_owned(),
                is_active: cmd.is_active(&rt.state),
            };
            rt.update(|s, tx| {
                execute_palette_item(s, item, tx);
            });
            rt.frame(1.0 / 60.0);
        };

        exec(&mut rt, PaletteCommand::SetProseWidth(ProseWidth::Wide));
        assert_eq!(rt.state.appearance.prose_width, ProseWidth::Wide);

        let before_lh = rt.state.appearance.line_height;
        exec(&mut rt, PaletteCommand::IncreaseLineHeight);
        assert!(rt.state.appearance.line_height > before_lh);
        exec(&mut rt, PaletteCommand::DecreaseLineHeight);
        assert!((rt.state.appearance.line_height - before_lh).abs() < 1e-4);
        exec(&mut rt, PaletteCommand::IncreaseLineHeight);
        exec(&mut rt, PaletteCommand::ResetLineHeight);
        assert!(
            (rt.state.appearance.line_height - crate::settings::LINE_HEIGHT_DEFAULT).abs() < 1e-4
        );

        exec(&mut rt, PaletteCommand::FollowSystemTheme);
        assert_eq!(rt.state.appearance.theme, Theme::System);

        exec(&mut rt, PaletteCommand::SetLanguage(Language::Zh));
        assert_eq!(rt.state.appearance.language, Language::Zh);
        assert_eq!(
            rt.elements()
                .iter()
                .find(|e| e.focused)
                .and_then(|e| e.key.as_deref()),
            Some("settings-button")
        );

        // Wait briefly for the background config writer to flush and verify persisted config.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            rt.update(|s, _| {
                s.apply_completed_config_writes();
            });
            if rt.state.pending_persisted_config.is_none() && config_path.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let persisted = crate::settings::load_config_from(&config_path)
            .into_loaded()
            .expect("persisted config");
        assert_eq!(persisted.theme, Theme::System);
        assert_eq!(persisted.light_preset, ThemePreset::Sepia);
        assert_eq!(persisted.prose_width, ProseWidth::Wide);
        assert_eq!(persisted.language, Language::Zh);
    }
}
