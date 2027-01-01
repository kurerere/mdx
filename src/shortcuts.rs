use serde::{Deserialize, Serialize};

use rune::{Chord, ChordKey, ChordMod, HelpKey, Key, KeyEvent, KeyPlatform, Tx};

use crate::i18n::{Language, strings};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutGroup {
    Search,
    File,
    View,
}

impl ShortcutGroup {
    pub fn label(self, lang: Language) -> &'static str {
        let t = strings(lang);
        match self {
            Self::Search => t.shortcuts_group_search,
            Self::File => t.shortcuts_group_file,
            Self::View => t.shortcuts_group_view,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShortcutAction {
    QuickSwitcher,
    CommandPalette,
    Find,
    Replace,
    Reload,
    FindNext,
    FindPrev,
    OpenFile,
    NewDocument,
    NewTab,
    CloseTab,
    Save,
    SaveAs,
    ExportHtml,
    ExportPdf,
    Print,
    CopyAsHtml,
    CopyAsMarkdown,
    ToggleMode,
    ToggleOutline,
    ToggleFocusMode,
    ToggleTypewriterMode,
    ToggleFold,
    FoldAll,
    UnfoldAll,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    OpenSettings,
}

impl ShortcutAction {
    pub const ALL: &'static [ShortcutAction] = &[
        Self::QuickSwitcher,
        Self::CommandPalette,
        Self::Find,
        Self::Replace,
        Self::Reload,
        Self::FindNext,
        Self::FindPrev,
        Self::OpenFile,
        Self::NewDocument,
        Self::NewTab,
        Self::CloseTab,
        Self::Save,
        Self::SaveAs,
        Self::ExportHtml,
        Self::ExportPdf,
        Self::Print,
        Self::CopyAsHtml,
        Self::CopyAsMarkdown,
        Self::ToggleMode,
        Self::ToggleOutline,
        Self::ToggleFocusMode,
        Self::ToggleTypewriterMode,
        Self::ToggleFold,
        Self::FoldAll,
        Self::UnfoldAll,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::ZoomReset,
        Self::OpenSettings,
    ];

    pub const GROUPS: &'static [(ShortcutGroup, &'static [ShortcutAction])] = &[
        (
            ShortcutGroup::Search,
            &[
                Self::QuickSwitcher,
                Self::CommandPalette,
                Self::Find,
                Self::Replace,
                Self::Reload,
                Self::FindNext,
                Self::FindPrev,
            ],
        ),
        (
            ShortcutGroup::File,
            &[
                Self::OpenFile,
                Self::NewDocument,
                Self::NewTab,
                Self::CloseTab,
                Self::Save,
                Self::SaveAs,
                Self::ExportHtml,
                Self::ExportPdf,
                Self::Print,
                Self::CopyAsHtml,
                Self::CopyAsMarkdown,
            ],
        ),
        (
            ShortcutGroup::View,
            &[
                Self::ToggleMode,
                Self::ToggleOutline,
                Self::ToggleFocusMode,
                Self::ToggleTypewriterMode,
                Self::ToggleFold,
                Self::FoldAll,
                Self::UnfoldAll,
                Self::ZoomIn,
                Self::ZoomOut,
                Self::ZoomReset,
                Self::OpenSettings,
            ],
        ),
    ];

    pub const fn group(self) -> ShortcutGroup {
        match self {
            Self::QuickSwitcher
            | Self::CommandPalette
            | Self::Find
            | Self::Replace
            | Self::Reload
            | Self::FindNext
            | Self::FindPrev => ShortcutGroup::Search,
            Self::OpenFile
            | Self::NewDocument
            | Self::NewTab
            | Self::CloseTab
            | Self::Save
            | Self::SaveAs
            | Self::ExportHtml
            | Self::ExportPdf
            | Self::Print
            | Self::CopyAsHtml
            | Self::CopyAsMarkdown => ShortcutGroup::File,
            Self::ToggleMode
            | Self::ToggleOutline
            | Self::ToggleFocusMode
            | Self::ToggleTypewriterMode
            | Self::ToggleFold
            | Self::FoldAll
            | Self::UnfoldAll
            | Self::ZoomIn
            | Self::ZoomOut
            | Self::ZoomReset
            | Self::OpenSettings => ShortcutGroup::View,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::QuickSwitcher => "quick-switcher",
            Self::CommandPalette => "command-palette",
            Self::Find => "find",
            Self::Replace => "replace",
            Self::Reload => "reload",
            Self::FindNext => "find-next",
            Self::FindPrev => "find-prev",
            Self::OpenFile => "open-file",
            Self::NewDocument => "new-document",
            Self::NewTab => "new-tab",
            Self::CloseTab => "close-tab",
            Self::Save => "save",
            Self::SaveAs => "save-as",
            Self::ExportHtml => "export-html",
            Self::ExportPdf => "export-pdf",
            Self::Print => "print",
            Self::CopyAsHtml => "copy-as-html",
            Self::CopyAsMarkdown => "copy-as-markdown",
            Self::ToggleMode => "toggle-mode",
            Self::ToggleOutline => "toggle-outline",
            Self::ToggleFocusMode => "toggle-focus-mode",
            Self::ToggleTypewriterMode => "toggle-typewriter-mode",
            Self::ToggleFold => "toggle-fold",
            Self::FoldAll => "fold-all",
            Self::UnfoldAll => "unfold-all",
            Self::ZoomIn => "zoom-in",
            Self::ZoomOut => "zoom-out",
            Self::ZoomReset => "zoom-reset",
            Self::OpenSettings => "open-settings",
        }
    }

    pub const fn default_spec(self) -> &'static str {
        match self {
            Self::QuickSwitcher => "mod+p",
            Self::CommandPalette => "mod+shift+p",
            Self::Find => "mod+f",
            Self::Replace => "mod+h",
            Self::Reload => "mod+r",
            Self::FindNext => "mod+g",
            Self::FindPrev => "mod+shift+g",
            Self::OpenFile => "mod+o",
            Self::NewDocument => "mod+n",
            Self::NewTab => "mod+t",
            Self::CloseTab => "mod+w",
            Self::Save => "mod+s",
            Self::SaveAs => "mod+shift+s",
            Self::ExportHtml => "mod+shift+e",
            Self::ExportPdf => "mod+alt+p",
            Self::Print => "mod+shift+alt+p",
            Self::CopyAsHtml => "mod+shift+c",
            Self::CopyAsMarkdown => "mod+alt+c",
            Self::ToggleMode => "mod+/",
            Self::ToggleOutline => "mod+shift+b",
            Self::ToggleFocusMode => "f8",
            Self::ToggleTypewriterMode => "f9",
            Self::ToggleFold => "mod+alt+[",
            Self::FoldAll => "mod+shift+alt+[",
            Self::UnfoldAll => "mod+shift+alt+]",
            Self::ZoomIn => "mod+=",
            Self::ZoomOut => "mod+-",
            Self::ZoomReset => "mod+0",
            Self::OpenSettings => "mod+comma",
        }
    }

    pub fn default_chord(self) -> Chord {
        Chord::parse(self.default_spec()).expect("built-in default shortcut must parse")
    }

    pub fn label(self, lang: Language) -> &'static str {
        let t = strings(lang);
        match self {
            Self::QuickSwitcher => t.shortcut_quick_switcher,
            Self::CommandPalette => t.shortcut_command_palette,
            Self::Find => t.shortcut_find,
            Self::Replace => t.shortcut_replace,
            Self::Reload => t.shortcut_reload,
            Self::FindNext => t.shortcut_find_next,
            Self::FindPrev => t.shortcut_find_prev,
            Self::OpenFile => t.open_file,
            Self::NewDocument => t.new_document,
            Self::NewTab => t.new_tab_action,
            Self::CloseTab => t.close_tab,
            Self::Save => t.shortcut_save,
            Self::SaveAs => t.shortcut_save_as,
            Self::ExportHtml => t.export_html,
            Self::ExportPdf => t.export_pdf,
            Self::Print => t.print_document,
            Self::CopyAsHtml => t.copy_as_html,
            Self::CopyAsMarkdown => t.copy_as_markdown,
            Self::ToggleMode => t.shortcut_toggle_mode,
            Self::ToggleOutline => t.shortcut_toggle_outline,
            Self::ToggleFocusMode => t.shortcut_toggle_focus_mode,
            Self::ToggleTypewriterMode => t.shortcut_toggle_typewriter_mode,
            Self::ToggleFold => t.shortcut_toggle_fold,
            Self::FoldAll => t.shortcut_fold_all,
            Self::UnfoldAll => t.shortcut_unfold_all,
            Self::ZoomIn => t.shortcut_zoom_in,
            Self::ZoomOut => t.shortcut_zoom_out,
            Self::ZoomReset => t.shortcut_zoom_reset,
            Self::OpenSettings => t.settings,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ShortcutConfig {
    pub quick_switcher: String,
    pub command_palette: String,
    pub find: String,
    pub replace: String,
    pub reload: String,
    pub find_next: String,
    pub find_prev: String,
    pub open_file: String,
    pub new_document: String,
    pub new_tab: String,
    pub close_tab: String,
    pub save: String,
    pub save_as: String,
    pub export_html: String,
    pub export_pdf: String,
    pub print: String,
    pub copy_as_html: String,
    pub copy_as_markdown: String,
    pub toggle_mode: String,
    pub toggle_outline: String,
    pub toggle_focus_mode: String,
    pub toggle_typewriter_mode: String,
    pub toggle_fold: String,
    pub fold_all: String,
    pub unfold_all: String,
    pub zoom_in: String,
    pub zoom_out: String,
    pub zoom_reset: String,
    pub open_settings: String,
}

#[derive(Deserialize)]
#[serde(default)]
struct ShortcutConfigDe {
    quick_switcher: String,
    command_palette: String,
    find: String,
    replace: String,
    reload: String,
    find_next: String,
    find_prev: String,
    open_file: String,
    new_document: String,
    new_tab: String,
    close_tab: String,
    save: String,
    save_as: String,
    export_html: String,
    export_pdf: String,
    print: String,
    copy_as_html: String,
    copy_as_markdown: String,
    toggle_mode: String,
    toggle_outline: Option<String>,
    toggle_sidebar: Option<String>,
    toggle_focus_mode: String,
    toggle_typewriter_mode: String,
    toggle_fold: String,
    fold_all: String,
    unfold_all: String,
    zoom_in: String,
    zoom_out: String,
    zoom_reset: String,
    open_settings: String,
}

impl Default for ShortcutConfigDe {
    fn default() -> Self {
        let d = ShortcutConfig::default();
        Self {
            quick_switcher: d.quick_switcher,
            command_palette: d.command_palette,
            find: d.find,
            replace: d.replace,
            reload: d.reload,
            find_next: d.find_next,
            find_prev: d.find_prev,
            open_file: d.open_file,
            new_document: d.new_document,
            new_tab: d.new_tab,
            close_tab: d.close_tab,
            save: d.save,
            save_as: d.save_as,
            export_html: d.export_html,
            export_pdf: d.export_pdf,
            print: d.print,
            copy_as_html: d.copy_as_html,
            copy_as_markdown: d.copy_as_markdown,
            toggle_mode: d.toggle_mode,
            toggle_outline: None,
            toggle_sidebar: None,
            toggle_focus_mode: d.toggle_focus_mode,
            toggle_typewriter_mode: d.toggle_typewriter_mode,
            toggle_fold: d.toggle_fold,
            fold_all: d.fold_all,
            unfold_all: d.unfold_all,
            zoom_in: d.zoom_in,
            zoom_out: d.zoom_out,
            zoom_reset: d.zoom_reset,
            open_settings: d.open_settings,
        }
    }
}

impl<'de> Deserialize<'de> for ShortcutConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = ShortcutConfigDe::deserialize(deserializer)?;
        let toggle_outline = match (raw.toggle_outline, raw.toggle_sidebar) {
            (Some(outline), Some(sidebar)) => {
                if outline.trim().eq_ignore_ascii_case("mod+shift+o") && !sidebar.trim().is_empty()
                {
                    sidebar
                } else {
                    outline
                }
            }
            (Some(outline), None) => outline,
            (None, Some(sidebar)) => sidebar,
            (None, None) => ShortcutAction::ToggleOutline.default_spec().to_owned(),
        };
        Ok(Self {
            quick_switcher: raw.quick_switcher,
            command_palette: raw.command_palette,
            find: raw.find,
            replace: raw.replace,
            reload: raw.reload,
            find_next: raw.find_next,
            find_prev: raw.find_prev,
            open_file: raw.open_file,
            new_document: raw.new_document,
            new_tab: raw.new_tab,
            close_tab: raw.close_tab,
            save: raw.save,
            save_as: raw.save_as,
            export_html: raw.export_html,
            export_pdf: raw.export_pdf,
            print: raw.print,
            copy_as_html: raw.copy_as_html,
            copy_as_markdown: raw.copy_as_markdown,
            toggle_mode: raw.toggle_mode,
            toggle_outline,
            toggle_focus_mode: raw.toggle_focus_mode,
            toggle_typewriter_mode: raw.toggle_typewriter_mode,
            toggle_fold: raw.toggle_fold,
            fold_all: raw.fold_all,
            unfold_all: raw.unfold_all,
            zoom_in: raw.zoom_in,
            zoom_out: raw.zoom_out,
            zoom_reset: raw.zoom_reset,
            open_settings: raw.open_settings,
        })
    }
}

impl Default for ShortcutConfig {
    fn default() -> Self {
        Self {
            quick_switcher: ShortcutAction::QuickSwitcher.default_spec().to_owned(),
            command_palette: ShortcutAction::CommandPalette.default_spec().to_owned(),
            find: ShortcutAction::Find.default_spec().to_owned(),
            replace: ShortcutAction::Replace.default_spec().to_owned(),
            reload: ShortcutAction::Reload.default_spec().to_owned(),
            find_next: ShortcutAction::FindNext.default_spec().to_owned(),
            find_prev: ShortcutAction::FindPrev.default_spec().to_owned(),
            open_file: ShortcutAction::OpenFile.default_spec().to_owned(),
            new_document: ShortcutAction::NewDocument.default_spec().to_owned(),
            new_tab: ShortcutAction::NewTab.default_spec().to_owned(),
            close_tab: ShortcutAction::CloseTab.default_spec().to_owned(),
            save: ShortcutAction::Save.default_spec().to_owned(),
            save_as: ShortcutAction::SaveAs.default_spec().to_owned(),
            export_html: ShortcutAction::ExportHtml.default_spec().to_owned(),
            export_pdf: ShortcutAction::ExportPdf.default_spec().to_owned(),
            print: ShortcutAction::Print.default_spec().to_owned(),
            copy_as_html: ShortcutAction::CopyAsHtml.default_spec().to_owned(),
            copy_as_markdown: ShortcutAction::CopyAsMarkdown.default_spec().to_owned(),
            toggle_mode: ShortcutAction::ToggleMode.default_spec().to_owned(),
            toggle_outline: ShortcutAction::ToggleOutline.default_spec().to_owned(),
            toggle_focus_mode: ShortcutAction::ToggleFocusMode.default_spec().to_owned(),
            toggle_typewriter_mode: ShortcutAction::ToggleTypewriterMode
                .default_spec()
                .to_owned(),
            toggle_fold: ShortcutAction::ToggleFold.default_spec().to_owned(),
            fold_all: ShortcutAction::FoldAll.default_spec().to_owned(),
            unfold_all: ShortcutAction::UnfoldAll.default_spec().to_owned(),
            zoom_in: ShortcutAction::ZoomIn.default_spec().to_owned(),
            zoom_out: ShortcutAction::ZoomOut.default_spec().to_owned(),
            zoom_reset: ShortcutAction::ZoomReset.default_spec().to_owned(),
            open_settings: ShortcutAction::OpenSettings.default_spec().to_owned(),
        }
    }
}

impl ShortcutConfig {
    pub fn spec(&self, action: ShortcutAction) -> &str {
        match action {
            ShortcutAction::QuickSwitcher => &self.quick_switcher,
            ShortcutAction::CommandPalette => &self.command_palette,
            ShortcutAction::Find => &self.find,
            ShortcutAction::Replace => &self.replace,
            ShortcutAction::Reload => &self.reload,
            ShortcutAction::FindNext => &self.find_next,
            ShortcutAction::FindPrev => &self.find_prev,
            ShortcutAction::OpenFile => &self.open_file,
            ShortcutAction::NewDocument => &self.new_document,
            ShortcutAction::NewTab => &self.new_tab,
            ShortcutAction::CloseTab => &self.close_tab,
            ShortcutAction::Save => &self.save,
            ShortcutAction::SaveAs => &self.save_as,
            ShortcutAction::ExportHtml => &self.export_html,
            ShortcutAction::ExportPdf => &self.export_pdf,
            ShortcutAction::Print => &self.print,
            ShortcutAction::CopyAsHtml => &self.copy_as_html,
            ShortcutAction::CopyAsMarkdown => &self.copy_as_markdown,
            ShortcutAction::ToggleMode => &self.toggle_mode,
            ShortcutAction::ToggleOutline => &self.toggle_outline,
            ShortcutAction::ToggleFocusMode => &self.toggle_focus_mode,
            ShortcutAction::ToggleTypewriterMode => &self.toggle_typewriter_mode,
            ShortcutAction::ToggleFold => &self.toggle_fold,
            ShortcutAction::FoldAll => &self.fold_all,
            ShortcutAction::UnfoldAll => &self.unfold_all,
            ShortcutAction::ZoomIn => &self.zoom_in,
            ShortcutAction::ZoomOut => &self.zoom_out,
            ShortcutAction::ZoomReset => &self.zoom_reset,
            ShortcutAction::OpenSettings => &self.open_settings,
        }
    }

    fn spec_mut(&mut self, action: ShortcutAction) -> &mut String {
        match action {
            ShortcutAction::QuickSwitcher => &mut self.quick_switcher,
            ShortcutAction::CommandPalette => &mut self.command_palette,
            ShortcutAction::Find => &mut self.find,
            ShortcutAction::Replace => &mut self.replace,
            ShortcutAction::Reload => &mut self.reload,
            ShortcutAction::FindNext => &mut self.find_next,
            ShortcutAction::FindPrev => &mut self.find_prev,
            ShortcutAction::OpenFile => &mut self.open_file,
            ShortcutAction::NewDocument => &mut self.new_document,
            ShortcutAction::NewTab => &mut self.new_tab,
            ShortcutAction::CloseTab => &mut self.close_tab,
            ShortcutAction::Save => &mut self.save,
            ShortcutAction::SaveAs => &mut self.save_as,
            ShortcutAction::ExportHtml => &mut self.export_html,
            ShortcutAction::ExportPdf => &mut self.export_pdf,
            ShortcutAction::Print => &mut self.print,
            ShortcutAction::CopyAsHtml => &mut self.copy_as_html,
            ShortcutAction::CopyAsMarkdown => &mut self.copy_as_markdown,
            ShortcutAction::ToggleMode => &mut self.toggle_mode,
            ShortcutAction::ToggleOutline => &mut self.toggle_outline,
            ShortcutAction::ToggleFocusMode => &mut self.toggle_focus_mode,
            ShortcutAction::ToggleTypewriterMode => &mut self.toggle_typewriter_mode,
            ShortcutAction::ToggleFold => &mut self.toggle_fold,
            ShortcutAction::FoldAll => &mut self.fold_all,
            ShortcutAction::UnfoldAll => &mut self.unfold_all,
            ShortcutAction::ZoomIn => &mut self.zoom_in,
            ShortcutAction::ZoomOut => &mut self.zoom_out,
            ShortcutAction::ZoomReset => &mut self.zoom_reset,
            ShortcutAction::OpenSettings => &mut self.open_settings,
        }
    }

    pub fn chord(&self, action: ShortcutAction) -> Option<Chord> {
        let raw = self.spec(action).trim();
        if raw.is_empty() || raw.eq_ignore_ascii_case("none") {
            return None;
        }
        Chord::parse(raw)
            .ok()
            .or_else(|| Some(action.default_chord()))
    }

    pub fn matches(&self, action: ShortcutAction, ev: &KeyEvent, tx: &Tx) -> bool {
        self.chord(action).is_some_and(|c| c.matches_tx(ev, tx))
    }

    pub fn set(&mut self, action: ShortcutAction, chord: Option<Chord>) {
        *self.spec_mut(action) = match chord {
            Some(c) => c.to_string(),
            None => "none".to_owned(),
        };
    }

    pub fn reset(&mut self, action: ShortcutAction) {
        *self.spec_mut(action) = action.default_spec().to_owned();
    }

    pub fn reset_all(&mut self) {
        *self = Self::default();
    }

    pub fn is_default(&self, action: ShortcutAction) -> bool {
        self.chord(action)
            .is_some_and(|c| c.same_keys(&action.default_chord(), KeyPlatform::current()))
    }

    pub fn is_all_default(&self) -> bool {
        ShortcutAction::ALL.iter().all(|&a| self.is_default(a))
    }

    pub fn find_conflict(&self, target: ShortcutAction, chord: Chord) -> Option<ShortcutAction> {
        self.find_conflict_on(target, chord, KeyPlatform::current())
    }

    pub fn find_conflict_on(
        &self,
        target: ShortcutAction,
        chord: Chord,
        platform: KeyPlatform,
    ) -> Option<ShortcutAction> {
        ShortcutAction::ALL.iter().copied().find(|&other| {
            other != target
                && self
                    .chord(other)
                    .is_some_and(|existing| existing.same_keys(&chord, platform))
        })
    }

    pub fn label(&self, action: ShortcutAction) -> String {
        self.chord(action).map(|c| c.label()).unwrap_or_default()
    }

    pub fn keycaps(&self, action: ShortcutAction) -> Vec<String> {
        self.chord(action)
            .map(|c| c.keycaps_on(KeyPlatform::current()))
            .unwrap_or_default()
    }

    pub fn help_keys(&self, action: ShortcutAction) -> Vec<HelpKey> {
        self.keycaps(action)
            .into_iter()
            .map(|cap| {
                if let Some(icon) = HelpKey::modifier_icon(&cap) {
                    HelpKey::icon(icon, cap)
                } else {
                    HelpKey::text(cap)
                }
            })
            .collect()
    }
}

pub(crate) fn chord_from_event(ev: &KeyEvent, tx: &Tx) -> Option<Chord> {
    chord_from_event_on(ev, tx, KeyPlatform::current())
}

pub(crate) fn chord_from_event_on(ev: &KeyEvent, tx: &Tx, platform: KeyPlatform) -> Option<Chord> {
    let base_ascii = tx
        .key_base()
        .filter(|c| c.is_ascii_graphic() || *c == ' ')
        .map(|c| c.to_ascii_lowercase());

    let (chord_key, is_function) = match &ev.key {
        Key::Function(n) if (1..=24).contains(n) => (ChordKey::Function(*n), true),
        Key::Enter => (ChordKey::Enter, false),
        Key::Tab => (ChordKey::Tab, false),
        Key::Backspace => (ChordKey::Backspace, false),
        Key::Delete => (ChordKey::Delete, false),
        Key::Insert => (ChordKey::Insert, false),
        Key::Home => (ChordKey::Home, false),
        Key::End => (ChordKey::End, false),
        Key::PageUp => (ChordKey::PageUp, false),
        Key::PageDown => (ChordKey::PageDown, false),
        Key::Left => (ChordKey::Left, false),
        Key::Right => (ChordKey::Right, false),
        Key::Up => (ChordKey::Up, false),
        Key::Down => (ChordKey::Down, false),
        Key::Command(c) => (
            ChordKey::Char(base_ascii.unwrap_or(*c).to_ascii_lowercase()),
            false,
        ),
        Key::Text(s) => {
            let mut chars = s.chars();
            let ch = match (chars.next(), chars.next()) {
                (Some(c), None) => c,
                _ => return None,
            };
            let resolved = base_ascii.unwrap_or(ch);
            if !resolved.is_ascii_graphic() && resolved != ' ' {
                return None;
            }
            (ChordKey::Char(resolved.to_ascii_lowercase()), false)
        }
        _ => return None,
    };

    let m = ev.mods;
    let mut chord = Chord::new(chord_key);
    let mut has_non_shift_mod = false;

    if platform == KeyPlatform::Mac {
        if m.cmd || m.logo {
            chord = chord.with(ChordMod::Primary);
            has_non_shift_mod = true;
        }
        if m.ctrl {
            chord = chord.with(ChordMod::Ctrl);
            has_non_shift_mod = true;
        }
    } else {
        if m.cmd || m.ctrl {
            chord = chord.with(ChordMod::Primary);
            has_non_shift_mod = true;
        }
        if m.logo {
            chord = chord.with(ChordMod::Super);
            has_non_shift_mod = true;
        }
    }

    if m.alt {
        chord = chord.with(ChordMod::Alt);
        has_non_shift_mod = true;
    }
    if m.shift {
        chord = chord.with(ChordMod::Shift);
    }

    if !is_function && !has_non_shift_mod {
        return None;
    }

    Chord::parse(&chord.to_string()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mods;

    #[test]
    fn default_shortcuts_match_user_preferences_and_round_trip() {
        let cfg = ShortcutConfig::default();
        assert!(cfg.is_all_default());
        assert_eq!(cfg.spec(ShortcutAction::Find), "mod+f");
        assert_eq!(cfg.spec(ShortcutAction::Reload), "mod+r");
        assert_eq!(cfg.spec(ShortcutAction::Replace), "mod+h");
        assert_eq!(cfg.spec(ShortcutAction::FindNext), "mod+g");
        assert_eq!(cfg.spec(ShortcutAction::FindPrev), "mod+shift+g");
        assert_eq!(cfg.spec(ShortcutAction::ToggleOutline), "mod+shift+b");
        assert!(cfg.chord(ShortcutAction::ToggleOutline).is_some());

        let json = serde_json::to_string(&cfg).unwrap();
        assert!(!json.contains("toggle_sidebar"));
        let parsed: ShortcutConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, cfg);

        let legacy: ShortcutConfig = serde_json::from_str(r#"{"reload":"f5"}"#).unwrap();
        assert_eq!(legacy.spec(ShortcutAction::Reload), "f5");
        assert_eq!(legacy.spec(ShortcutAction::Find), "mod+f");
        assert_eq!(legacy.spec(ShortcutAction::Replace), "mod+h");
        assert_eq!(legacy.spec(ShortcutAction::ToggleOutline), "mod+shift+b");

        let migrated_only: ShortcutConfig =
            serde_json::from_str(r#"{"toggle_sidebar":"mod+b"}"#).unwrap();
        assert_eq!(migrated_only.spec(ShortcutAction::ToggleOutline), "mod+b");

        let migrated_both: ShortcutConfig =
            serde_json::from_str(r#"{"toggle_outline":"mod+shift+o","toggle_sidebar":"mod+b"}"#)
                .unwrap();
        assert_eq!(migrated_both.spec(ShortcutAction::ToggleOutline), "mod+b");

        let migrated_defaults: ShortcutConfig = serde_json::from_str(
            r#"{"toggle_outline":"mod+shift+o","toggle_sidebar":"mod+shift+b"}"#,
        )
        .unwrap();
        assert_eq!(
            migrated_defaults.spec(ShortcutAction::ToggleOutline),
            "mod+shift+b"
        );

        let preserved_custom_outline: ShortcutConfig = serde_json::from_str(
            r#"{"toggle_outline":"mod+alt+o","toggle_sidebar":"mod+shift+b"}"#,
        )
        .unwrap();
        assert_eq!(
            preserved_custom_outline.spec(ShortcutAction::ToggleOutline),
            "mod+alt+o"
        );

        let explicit_new_outline: ShortcutConfig =
            serde_json::from_str(r#"{"toggle_outline":"mod+shift+o"}"#).unwrap();
        assert_eq!(
            explicit_new_outline.spec(ShortcutAction::ToggleOutline),
            "mod+shift+o"
        );
    }

    #[test]
    fn chord_from_event_rejects_bare_keys_and_accepts_modifiers_and_fn_keys() {
        let tx = Tx::default();
        assert!(
            chord_from_event_on(
                &KeyEvent {
                    key: Key::Text("a".into()),
                    mods: Mods::default(),
                },
                &tx,
                KeyPlatform::Windows,
            )
            .is_none()
        );
        assert!(
            chord_from_event_on(
                &KeyEvent {
                    key: Key::Text("a".into()),
                    mods: Mods {
                        shift: true,
                        ..Mods::default()
                    },
                },
                &tx,
                KeyPlatform::Windows,
            )
            .is_none()
        );

        let f5 = chord_from_event_on(
            &KeyEvent {
                key: Key::Function(5),
                mods: Mods::default(),
            },
            &tx,
            KeyPlatform::Windows,
        )
        .unwrap();
        assert_eq!(f5.to_string(), "f5");

        let ctrl_shift_r = chord_from_event_on(
            &KeyEvent {
                key: Key::Command('r'),
                mods: Mods {
                    cmd: true,
                    ctrl: true,
                    shift: true,
                    ..Mods::default()
                },
            },
            &tx,
            KeyPlatform::Windows,
        )
        .unwrap();
        assert!(
            ctrl_shift_r.same_keys(&Chord::parse("mod+shift+r").unwrap(), KeyPlatform::Windows)
        );
    }

    #[test]
    fn conflict_detection_and_reset_work_across_platforms() {
        let mut cfg = ShortcutConfig::default();
        let mod_r = Chord::parse("mod+r").unwrap();
        assert_eq!(
            cfg.find_conflict_on(ShortcutAction::Find, mod_r, KeyPlatform::Windows),
            Some(ShortcutAction::Reload)
        );
        // On Windows/Linux, "ctrl+r" and "mod+r" are identical.
        let ctrl_r = Chord::parse("ctrl+r").unwrap();
        assert_eq!(
            cfg.find_conflict_on(ShortcutAction::Find, ctrl_r, KeyPlatform::Windows),
            Some(ShortcutAction::Reload)
        );
        // On macOS, "ctrl+r" and "mod+r" (Cmd+R) are distinct.
        assert_eq!(
            cfg.find_conflict_on(ShortcutAction::Find, ctrl_r, KeyPlatform::Mac),
            None
        );

        cfg.set(ShortcutAction::Reload, Some(Chord::parse("f5").unwrap()));
        assert!(!cfg.is_default(ShortcutAction::Reload));
        assert!(!cfg.is_all_default());

        cfg.reset(ShortcutAction::Reload);
        assert!(cfg.is_default(ShortcutAction::Reload));
        assert!(cfg.is_all_default());
    }

    #[test]
    fn shortcut_config_ignores_removed_legacy_fields() {
        let legacy_json = r#"{"find":"mod+f","replace":"mod+h","find_in_folder":"mod+shift+f","open_folder":"mod+alt+o","toggle_split":"mod+\\","open_to_side":"mod+alt+\\","swap_split_panes":"mod+shift+alt+\\","focus_other_pane":"mod+alt+]","close_secondary_pane":"mod+alt+w"}"#;
        let cfg: ShortcutConfig = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(cfg.find, "mod+f");
        assert_eq!(cfg.replace, "mod+h");
    }

    #[test]
    fn focus_and_typewriter_shortcuts_parse_detect_conflicts_and_default_on_legacy_json() {
        let cfg = ShortcutConfig::default();
        let f8 = cfg
            .chord(ShortcutAction::ToggleFocusMode)
            .expect("f8 must parse");
        let f9 = cfg
            .chord(ShortcutAction::ToggleTypewriterMode)
            .expect("f9 must parse");
        assert_eq!(f8.to_string(), "f8");
        assert_eq!(f9.to_string(), "f9");

        assert_eq!(
            cfg.find_conflict_on(ShortcutAction::Reload, f8, KeyPlatform::Windows),
            Some(ShortcutAction::ToggleFocusMode)
        );
        assert_eq!(
            cfg.find_conflict_on(ShortcutAction::Reload, f9, KeyPlatform::Mac),
            Some(ShortcutAction::ToggleTypewriterMode)
        );
        assert_eq!(
            cfg.find_conflict_on(ShortcutAction::ToggleFocusMode, f8, KeyPlatform::Windows),
            None
        );

        let legacy: ShortcutConfig =
            serde_json::from_str(r#"{"find":"mod+f"}"#).expect("legacy shortcuts");
        assert_eq!(legacy.toggle_focus_mode, "f8");
        assert_eq!(legacy.toggle_typewriter_mode, "f9");
    }

    #[test]
    fn quick_switcher_command_palette_and_export_pdf_defaults_have_no_conflicts_and_preserve_legacy_json()
     {
        let cfg = ShortcutConfig::default();
        assert_eq!(cfg.spec(ShortcutAction::QuickSwitcher), "mod+p");
        assert_eq!(cfg.spec(ShortcutAction::CommandPalette), "mod+shift+p");
        assert_eq!(cfg.spec(ShortcutAction::ExportPdf), "mod+alt+p");

        for platform in [KeyPlatform::Windows, KeyPlatform::Linux, KeyPlatform::Mac] {
            for &action in ShortcutAction::ALL {
                let chord = cfg
                    .chord(action)
                    .expect("every default action must have a valid chord");
                assert_eq!(
                    cfg.find_conflict_on(action, chord, platform),
                    None,
                    "default shortcut conflict for {:?} on {:?}",
                    action,
                    platform
                );
            }
        }

        // Legacy config without quick_switcher/command_palette preserves custom export_pdf.
        let legacy: ShortcutConfig =
            serde_json::from_str(r#"{"export_pdf":"mod+shift+p","find":"mod+k"}"#).unwrap();
        assert_eq!(legacy.spec(ShortcutAction::ExportPdf), "mod+shift+p");
        assert_eq!(legacy.spec(ShortcutAction::Find), "mod+k");
        assert_eq!(legacy.spec(ShortcutAction::QuickSwitcher), "mod+p");
        assert_eq!(legacy.spec(ShortcutAction::CommandPalette), "mod+shift+p");
    }
}
