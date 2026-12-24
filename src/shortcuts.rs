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
    FindInFolder,
    Replace,
    Reload,
    FindNext,
    FindPrev,
    OpenFile,
    OpenFolder,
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
    ToggleSplit,
    OpenToSide,
    SwapSplitPanes,
    FocusOtherPane,
    CloseSecondaryPane,
    ToggleOutline,
    ToggleSidebar,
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
        Self::FindInFolder,
        Self::Replace,
        Self::Reload,
        Self::FindNext,
        Self::FindPrev,
        Self::OpenFile,
        Self::OpenFolder,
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
        Self::ToggleSplit,
        Self::OpenToSide,
        Self::SwapSplitPanes,
        Self::FocusOtherPane,
        Self::CloseSecondaryPane,
        Self::ToggleOutline,
        Self::ToggleSidebar,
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
                Self::FindInFolder,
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
                Self::OpenFolder,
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
                Self::ToggleSplit,
                Self::OpenToSide,
                Self::SwapSplitPanes,
                Self::FocusOtherPane,
                Self::CloseSecondaryPane,
                Self::ToggleOutline,
                Self::ToggleSidebar,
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
            | Self::FindInFolder
            | Self::Replace
            | Self::Reload
            | Self::FindNext
            | Self::FindPrev => ShortcutGroup::Search,
            Self::OpenFile
            | Self::OpenFolder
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
            | Self::ToggleSplit
            | Self::OpenToSide
            | Self::SwapSplitPanes
            | Self::FocusOtherPane
            | Self::CloseSecondaryPane
            | Self::ToggleOutline
            | Self::ToggleSidebar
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
            Self::FindInFolder => "find-in-folder",
            Self::Replace => "replace",
            Self::Reload => "reload",
            Self::FindNext => "find-next",
            Self::FindPrev => "find-prev",
            Self::OpenFile => "open-file",
            Self::OpenFolder => "open-folder",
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
            Self::ToggleSplit => "toggle-split",
            Self::OpenToSide => "open-to-side",
            Self::SwapSplitPanes => "swap-split-panes",
            Self::FocusOtherPane => "focus-other-pane",
            Self::CloseSecondaryPane => "close-secondary-pane",
            Self::ToggleOutline => "toggle-outline",
            Self::ToggleSidebar => "toggle-sidebar",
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
            Self::FindInFolder => "mod+shift+f",
            Self::Replace => "mod+h",
            Self::Reload => "mod+r",
            Self::FindNext => "mod+g",
            Self::FindPrev => "mod+shift+g",
            Self::OpenFile => "mod+o",
            Self::OpenFolder => "mod+alt+o",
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
            Self::ToggleSplit => "mod+\\",
            Self::OpenToSide => "mod+alt+\\",
            Self::SwapSplitPanes => "mod+shift+alt+\\",
            Self::FocusOtherPane => "mod+alt+]",
            Self::CloseSecondaryPane => "mod+alt+w",
            Self::ToggleOutline => "mod+shift+o",
            Self::ToggleSidebar => "mod+shift+b",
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
            Self::FindInFolder => t.shortcut_find_in_folder,
            Self::Replace => t.shortcut_replace,
            Self::Reload => t.shortcut_reload,
            Self::FindNext => t.shortcut_find_next,
            Self::FindPrev => t.shortcut_find_prev,
            Self::OpenFile => t.open_file,
            Self::OpenFolder => t.open_folder,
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
            Self::ToggleSplit => t.shortcut_toggle_split,
            Self::OpenToSide => t.open_to_side,
            Self::SwapSplitPanes => t.swap_split_panes,
            Self::FocusOtherPane => t.focus_other_pane,
            Self::CloseSecondaryPane => t.close_secondary_pane,
            Self::ToggleOutline => t.shortcut_toggle_outline,
            Self::ToggleSidebar => t.shortcut_toggle_sidebar,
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShortcutConfig {
    pub quick_switcher: String,
    pub command_palette: String,
    pub find: String,
    pub find_in_folder: String,
    pub replace: String,
    pub reload: String,
    pub find_next: String,
    pub find_prev: String,
    pub open_file: String,
    pub open_folder: String,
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
    pub toggle_split: String,
    pub open_to_side: String,
    pub swap_split_panes: String,
    pub focus_other_pane: String,
    pub close_secondary_pane: String,
    pub toggle_outline: String,
    pub toggle_sidebar: String,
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

impl Default for ShortcutConfig {
    fn default() -> Self {
        Self {
            quick_switcher: ShortcutAction::QuickSwitcher.default_spec().to_owned(),
            command_palette: ShortcutAction::CommandPalette.default_spec().to_owned(),
            find: ShortcutAction::Find.default_spec().to_owned(),
            find_in_folder: ShortcutAction::FindInFolder.default_spec().to_owned(),
            replace: ShortcutAction::Replace.default_spec().to_owned(),
            reload: ShortcutAction::Reload.default_spec().to_owned(),
            find_next: ShortcutAction::FindNext.default_spec().to_owned(),
            find_prev: ShortcutAction::FindPrev.default_spec().to_owned(),
            open_file: ShortcutAction::OpenFile.default_spec().to_owned(),
            open_folder: ShortcutAction::OpenFolder.default_spec().to_owned(),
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
            toggle_split: ShortcutAction::ToggleSplit.default_spec().to_owned(),
            open_to_side: ShortcutAction::OpenToSide.default_spec().to_owned(),
            swap_split_panes: ShortcutAction::SwapSplitPanes.default_spec().to_owned(),
            focus_other_pane: ShortcutAction::FocusOtherPane.default_spec().to_owned(),
            close_secondary_pane: ShortcutAction::CloseSecondaryPane.default_spec().to_owned(),
            toggle_outline: ShortcutAction::ToggleOutline.default_spec().to_owned(),
            toggle_sidebar: ShortcutAction::ToggleSidebar.default_spec().to_owned(),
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
            ShortcutAction::FindInFolder => &self.find_in_folder,
            ShortcutAction::Replace => &self.replace,
            ShortcutAction::Reload => &self.reload,
            ShortcutAction::FindNext => &self.find_next,
            ShortcutAction::FindPrev => &self.find_prev,
            ShortcutAction::OpenFile => &self.open_file,
            ShortcutAction::OpenFolder => &self.open_folder,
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
            ShortcutAction::ToggleSplit => &self.toggle_split,
            ShortcutAction::OpenToSide => &self.open_to_side,
            ShortcutAction::SwapSplitPanes => &self.swap_split_panes,
            ShortcutAction::FocusOtherPane => &self.focus_other_pane,
            ShortcutAction::CloseSecondaryPane => &self.close_secondary_pane,
            ShortcutAction::ToggleOutline => &self.toggle_outline,
            ShortcutAction::ToggleSidebar => &self.toggle_sidebar,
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
            ShortcutAction::FindInFolder => &mut self.find_in_folder,
            ShortcutAction::Replace => &mut self.replace,
            ShortcutAction::Reload => &mut self.reload,
            ShortcutAction::FindNext => &mut self.find_next,
            ShortcutAction::FindPrev => &mut self.find_prev,
            ShortcutAction::OpenFile => &mut self.open_file,
            ShortcutAction::OpenFolder => &mut self.open_folder,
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
            ShortcutAction::ToggleSplit => &mut self.toggle_split,
            ShortcutAction::OpenToSide => &mut self.open_to_side,
            ShortcutAction::SwapSplitPanes => &mut self.swap_split_panes,
            ShortcutAction::FocusOtherPane => &mut self.focus_other_pane,
            ShortcutAction::CloseSecondaryPane => &mut self.close_secondary_pane,
            ShortcutAction::ToggleOutline => &mut self.toggle_outline,
            ShortcutAction::ToggleSidebar => &mut self.toggle_sidebar,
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
        assert_eq!(cfg.spec(ShortcutAction::ToggleOutline), "mod+shift+o");
        assert!(cfg.chord(ShortcutAction::ToggleOutline).is_some());

        let json = serde_json::to_string(&cfg).unwrap();
        let parsed: ShortcutConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, cfg);

        // Legacy partial JSON fills missing fields with defaults.
        let legacy: ShortcutConfig = serde_json::from_str(r#"{"reload":"f5"}"#).unwrap();
        assert_eq!(legacy.spec(ShortcutAction::Reload), "f5");
        assert_eq!(legacy.spec(ShortcutAction::Find), "mod+f");
        assert_eq!(legacy.spec(ShortcutAction::Replace), "mod+h");
        assert_eq!(legacy.spec(ShortcutAction::ToggleOutline), "mod+shift+o");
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
    fn shortcut_config_deserializes_without_find_in_folder_using_default() {
        let legacy_json = r#"{"find":"mod+f","replace":"mod+h"}"#;
        let cfg: ShortcutConfig = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(cfg.find_in_folder, "mod+shift+f");
        assert_eq!(
            cfg.chord(ShortcutAction::FindInFolder),
            Some(ShortcutAction::FindInFolder.default_chord())
        );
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
