use std::io::ErrorKind;
use std::path::Path;

use serde::{Deserialize, Serialize};

use rune::KeyPlatform;
use rune_kit::shell::TabWords;

use crate::default_editor::DefaultEditorError;
use crate::error::AppError;
use crate::export::ExportCssFallback;
use crate::image_loader::ImageLoadError;
use crate::settings::{ProseWidth, ThemePreset};
use crate::updater::UpdateError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Zh,
    En,
}

impl Default for Language {
    fn default() -> Self {
        Self::detect_system()
    }
}

impl Language {
    pub const fn index(self) -> usize {
        match self {
            Self::Zh => 0,
            Self::En => 1,
        }
    }

    pub fn from_locale(locale: &str) -> Self {
        let trimmed = locale.trim();
        let primary = trimmed
            .split(['.', '@', '_', '-', ' ', ':'])
            .next()
            .unwrap_or("");
        if primary.eq_ignore_ascii_case("zh") {
            Self::Zh
        } else {
            Self::En
        }
    }

    pub fn detect_from_env<F>(mut get_var: F) -> Option<Self>
    where
        F: FnMut(&str) -> Option<String>,
    {
        fn is_posix_fallback(locale: &str) -> bool {
            let base = locale.split(['.', '@']).next().unwrap_or("").trim();
            base.eq_ignore_ascii_case("c") || base.eq_ignore_ascii_case("posix")
        }

        for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Some(val) = get_var(key) {
                let trimmed = val.trim();
                if !trimmed.is_empty() && !is_posix_fallback(trimmed) {
                    return Some(Self::from_locale(trimmed));
                }
            }
        }
        if let Some(val) = get_var("LANGUAGE") {
            for entry in val.split(':') {
                let trimmed = entry.trim();
                if !trimmed.is_empty() && !is_posix_fallback(trimmed) {
                    return Some(Self::from_locale(trimmed));
                }
            }
        }
        None
    }

    pub fn detect_system() -> Self {
        if let Some(lang) = Self::detect_from_env(|k| std::env::var(k).ok()) {
            return lang;
        }
        if let Some(locale) = detect_os_locale() {
            return Self::from_locale(&locale);
        }
        Self::En
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn detect_os_locale() -> Option<String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserDefaultLocaleName(lp_locale_name: *mut u16, cch_locale_name: i32) -> i32;
    }
    let mut buf = [0u16; 85];
    // SAFETY: `buf` is a valid writable UTF-16 buffer of length 85 (LOCALE_NAME_MAX_LENGTH).
    let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 1 {
        return None;
    }
    let end = (len as usize).saturating_sub(1).min(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn detect_os_locale() -> Option<String> {
    use std::ffi::c_void;
    use std::os::raw::c_char;

    type CFTypeRef = *const c_void;
    type CFArrayRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFIndex = isize;

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFLocaleCopyPreferredLanguages() -> CFArrayRef;
        fn CFArrayGetCount(the_array: CFArrayRef) -> CFIndex;
        fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: CFIndex) -> CFTypeRef;
        fn CFStringGetLength(the_string: CFStringRef) -> CFIndex;
        fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
        fn CFStringGetCString(
            the_string: CFStringRef,
            buffer: *mut c_char,
            buffer_size: CFIndex,
            encoding: u32,
        ) -> u8;
        fn CFRelease(cf: CFTypeRef);
    }

    // SAFETY: Standard CoreFoundation APIs; `langs` is released via `CFRelease` before returning.
    unsafe {
        let langs = CFLocaleCopyPreferredLanguages();
        if langs.is_null() {
            return None;
        }
        let out = if CFArrayGetCount(langs) > 0 {
            let first = CFArrayGetValueAtIndex(langs, 0) as CFStringRef;
            if first.is_null() {
                None
            } else {
                let len = CFStringGetLength(first);
                let max_bytes =
                    CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) + 1;
                if max_bytes <= 1 {
                    None
                } else {
                    let mut buf = vec![0u8; max_bytes as usize];
                    if CFStringGetCString(
                        first,
                        buf.as_mut_ptr().cast::<c_char>(),
                        max_bytes,
                        K_CF_STRING_ENCODING_UTF8,
                    ) != 0
                    {
                        let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                        std::str::from_utf8(&buf[..nul]).ok().map(str::to_owned)
                    } else {
                        None
                    }
                }
            }
        } else {
            None
        };
        CFRelease(langs);
        out
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn detect_os_locale() -> Option<String> {
    None
}

pub struct Strings {
    pub untitled_doc: &'static str,
    pub new_tab: &'static str,
    pub new_tab_action: &'static str,
    pub close_tab: &'static str,
    pub close_other_tabs: &'static str,
    pub close_left_tabs: &'static str,
    pub close_right_tabs: &'static str,
    pub move_tab_left: &'static str,
    pub move_tab_right: &'static str,
    pub move_tab_new_window: &'static str,
    pub tab_context_menu: &'static str,
    pub tab_busy: &'static str,
    pub tab_attention: &'static str,
    pub tab_unread: &'static str,
    pub tab_failed: &'static str,
    pub tab_saved: &'static str,

    pub settings: &'static str,
    pub close_settings: &'static str,
    pub preview: &'static str,
    pub source: &'static str,
    pub split: &'static str,
    pub outline: &'static str,
    pub files: &'static str,
    pub search: &'static str,
    pub search_in_folder_placeholder: &'static str,
    pub search_prompt: &'static str,
    pub search_scanning: &'static str,
    pub search_no_results: &'static str,
    pub search_clear: &'static str,
    pub backlinks: &'static str,
    pub no_backlinks: &'static str,
    pub backlinks_loading: &'static str,
    pub backlinks_open_folder_hint: &'static str,
    pub tags: &'static str,
    pub no_tags: &'static str,
    pub tags_loading: &'static str,
    pub tags_open_folder_hint: &'static str,
    pub refresh_tags: &'static str,
    pub tags_sort_by_name: &'static str,
    pub tags_sort_by_count: &'static str,
    pub filter_tag_in_search: &'static str,
    pub no_matching_notes: &'static str,
    pub wikilink_autocomplete_label: &'static str,
    pub slash_menu_label: &'static str,
    pub code_lang_list_label: &'static str,
    pub format_toolbar_label: &'static str,
    pub block_menu_label: &'static str,
    pub search_results_label: &'static str,
    pub release_notes_label: &'static str,
    pub open_folder: &'static str,
    pub open_folder_title: &'static str,
    pub new_file_in_folder: &'static str,
    pub new_subfolder_in_folder: &'static str,
    pub file_tree_context_menu: &'static str,
    pub ctx_new_file: &'static str,
    pub ctx_new_subfolder: &'static str,
    pub ctx_rename: &'static str,
    pub ctx_duplicate: &'static str,
    pub ctx_copy_path: &'static str,
    pub ctx_reveal_in_file_manager: &'static str,
    pub ctx_move_to_trash: &'static str,
    pub file_delete_confirm_title: &'static str,
    pub file_delete_permanent_title: &'static str,
    pub file_delete_move_to_trash: &'static str,
    pub file_delete_permanently: &'static str,
    pub inline_new_file_label: &'static str,
    pub inline_new_folder_label: &'static str,
    pub inline_rename_label: &'static str,
    pub refresh_folder: &'static str,
    pub refresh_backlinks: &'static str,
    pub show_all_files: &'static str,
    pub no_folder_open: &'static str,
    pub empty_folder: &'static str,
    pub filtered_empty_folder: &'static str,
    pub retry_folder: &'static str,
    pub loading_folder: &'static str,
    pub symlink_loop_skipped: &'static str,
    pub outline_minimap: &'static str,
    pub no_headings: &'static str,
    pub outline_no_document: &'static str,
    pub resize_outline: &'static str,
    pub resize_split: &'static str,
    pub split_ratio_presets: &'static str,
    pub split_paused_tooltip: &'static str,
    pub split_paused_notice: &'static str,
    pub dual_pane_paused_notice: &'static str,
    pub split_paused_close_sidebar: &'static str,
    pub narrow_sidebar: &'static str,
    pub widen_sidebar: &'static str,
    pub copy: &'static str,
    pub copied: &'static str,
    pub collapse: &'static str,
    pub edit: &'static str,
    pub done: &'static str,
    pub edit_code_block: &'static str,

    pub type_content: &'static str,
    pub block_placeholder: &'static str,
    pub mark_complete: &'static str,
    pub mark_incomplete: &'static str,
    pub insert_block_below: &'static str,
    pub block_actions_and_drag: &'static str,
    pub block_drag_help: &'static str,
    pub markdown_source: &'static str,
    pub markdown_placeholder: &'static str,

    pub drop_to_open: &'static str,
    pub drop_to_open_or_insert: &'static str,
    pub drop_image_open_doc_first: &'static str,
    pub drop_mixed_images_skipped: &'static str,
    pub open_file: &'static str,
    pub opening_file: &'static str,
    pub saving_file: &'static str,
    pub reloading_file: &'static str,
    pub new_document: &'static str,
    pub starter_templates: &'static str,
    pub new_from_template: &'static str,
    pub recent_files: &'static str,
    pub recent_folders: &'static str,
    pub clear_recent: &'static str,
    pub clear_recent_files: &'static str,
    pub clear_recent_folders: &'static str,
    pub switch_folder: &'static str,
    pub open_another_folder: &'static str,
    pub open_markdown_title: &'static str,
    pub save_markdown_title: &'static str,
    pub export_html_title: &'static str,
    pub export_pdf_title: &'static str,
    pub export_html: &'static str,
    pub export_pdf: &'static str,
    pub print_document: &'static str,
    pub copy_as_html: &'static str,
    pub copy_as_markdown: &'static str,
    pub copied_as_html: &'static str,
    pub copied_as_markdown: &'static str,
    pub exporting_html: &'static str,
    pub exporting_pdf: &'static str,
    pub printing_document: &'static str,
    pub export_open_file: &'static str,
    pub export_reveal_folder: &'static str,
    pub open_print_html: &'static str,
    pub open_in_browser: &'static str,
    pub dismiss_notice: &'static str,
    pub all_files_filter: &'static str,

    pub appearance: &'static str,
    pub general: &'static str,
    pub default_md_editor: &'static str,
    pub set_default_md_editor: &'static str,
    pub setting_default_md_editor: &'static str,
    pub default_md_editor_checking: &'static str,
    pub default_md_editor_active: &'static str,
    pub default_md_editor_unsupported: &'static str,
    pub default_md_editor_opened_settings: &'static str,
    pub auto_save: &'static str,
    pub auto_save_description: &'static str,
    pub auto_save_interval: &'static str,
    pub restore_session: &'static str,
    pub restore_session_description: &'static str,
    pub auto_pair: &'static str,
    pub spellcheck: &'static str,
    pub spellcheck_description: &'static str,
    pub spellcheck_language: &'static str,
    pub spellcheck_custom_dictionary: &'static str,
    pub spellcheck_custom_word_placeholder: &'static str,
    pub spellcheck_add_word: &'static str,
    pub spellcheck_remove_word: &'static str,
    pub spellcheck_custom_empty: &'static str,
    pub spellcheck_context_menu: &'static str,
    pub spellcheck_loading_suggestions: &'static str,
    pub spellcheck_no_suggestions: &'static str,
    pub spellcheck_add_to_dictionary: &'static str,
    pub spellcheck_ignore_in_document: &'static str,
    pub auto_update_links: &'static str,
    pub auto_update_links_description: &'static str,
    pub link_rewrite_in_progress: &'static str,
    pub link_rewrite_undo: &'static str,
    pub link_rewrite_undoing: &'static str,
    pub attachment_folder: &'static str,
    pub attachment_folder_description: &'static str,
    pub attachment_mode_same_folder: &'static str,
    pub attachment_mode_subfolder: &'static str,
    pub attachment_mode_custom_folder: &'static str,
    pub attachment_subfolder: &'static str,
    pub attachment_subfolder_hint: &'static str,
    pub attachment_custom_folder: &'static str,
    pub attachment_custom_folder_choose: &'static str,
    pub attachment_custom_folder_none: &'static str,
    pub attachment_custom_folder_dialog_title: &'static str,
    pub copy_dropped_images: &'static str,
    pub copy_dropped_images_description: &'static str,
    pub toggle_on: &'static str,
    pub toggle_off: &'static str,
    pub language: &'static str,
    pub lang_zh: &'static str,
    pub lang_en: &'static str,
    pub theme: &'static str,
    pub follow_system: &'static str,
    pub theme_light: &'static str,
    pub theme_dark: &'static str,
    pub theme_sepia: &'static str,
    pub theme_nord: &'static str,
    pub theme_solarized_light: &'static str,
    pub theme_solarized_dark: &'static str,
    pub markdown_preview_sample: &'static str,
    pub markdown_preview_body: &'static str,
    pub export_css: &'static str,
    pub export_css_choose: &'static str,
    pub export_css_clear: &'static str,
    pub export_css_none: &'static str,
    pub export_css_dialog_title: &'static str,
    pub text_size: &'static str,
    pub prose_width: &'static str,
    pub prose_width_narrow: &'static str,
    pub prose_width_standard: &'static str,
    pub prose_width_wide: &'static str,
    pub prose_width_full: &'static str,
    pub line_height: &'static str,
    pub line_height_decrease: &'static str,
    pub line_height_increase: &'static str,
    pub line_height_reset: &'static str,
    pub focus_mode: &'static str,
    pub typewriter_mode: &'static str,
    pub focus_mode_chip: &'static str,
    pub typewriter_mode_chip: &'static str,
    pub focus_mode_exit_tooltip: &'static str,
    pub typewriter_mode_exit_tooltip: &'static str,
    pub code_font: &'static str,
    pub base_font: &'static str,
    pub font_default: &'static str,
    pub font_monospace: &'static str,
    pub loading_system_fonts: &'static str,
    pub search_fonts: &'static str,
    pub no_fonts_found: &'static str,

    pub no_matching_commands: &'static str,
    pub move_up: &'static str,
    pub move_down: &'static str,
    pub copy_markdown: &'static str,
    pub duplicate_block: &'static str,
    pub delete: &'static str,

    pub slash_heading1: &'static str,
    pub slash_heading2: &'static str,
    pub slash_heading3: &'static str,
    pub slash_paragraph: &'static str,
    pub slash_bullet_list: &'static str,
    pub slash_ordered_list: &'static str,
    pub slash_task_list: &'static str,
    pub slash_quote: &'static str,
    pub slash_alert_note: &'static str,
    pub slash_alert_tip: &'static str,
    pub slash_alert_important: &'static str,
    pub slash_alert_warning: &'static str,
    pub slash_alert_caution: &'static str,
    pub alert_note: &'static str,
    pub alert_tip: &'static str,
    pub alert_important: &'static str,
    pub alert_warning: &'static str,
    pub alert_caution: &'static str,
    pub slash_code_block: &'static str,
    pub slash_mermaid: &'static str,
    pub slash_table: &'static str,
    pub slash_rule: &'static str,
    pub slash_toc: &'static str,
    pub slash_math_block: &'static str,
    pub slash_frontmatter: &'static str,
    pub frontmatter_title: &'static str,
    pub frontmatter_placeholder: &'static str,
    pub math_block_title: &'static str,
    pub math_placeholder: &'static str,
    pub math_error_title: &'static str,
    pub math_error_hint: &'static str,
    pub mermaid_placeholder: &'static str,
    pub mermaid_error_title: &'static str,
    pub mermaid_error_hint: &'static str,
    pub footnote_backref: &'static str,
    pub footnote_jump_def: &'static str,
    pub expand: &'static str,

    pub convert_paragraph: &'static str,
    pub convert_task: &'static str,
    pub convert_quote: &'static str,

    pub change_block_type: &'static str,
    pub turn_into: &'static str,
    pub bold: &'static str,
    pub italic: &'static str,
    pub strike: &'static str,
    pub inline_code: &'static str,
    pub link: &'static str,
    pub link_url: &'static str,
    pub open_link: &'static str,
    pub apply: &'static str,
    pub remove: &'static str,
    pub paste_image_target_gone: &'static str,
    pub image_generic: &'static str,
    pub image_loading: &'static str,
    pub image_load_failed: &'static str,
    pub image_retry: &'static str,
    pub image_error_hint: &'static str,
    pub image_alt_label: &'static str,
    pub image_alt_placeholder: &'static str,
    pub image_url_label: &'static str,
    pub image_url_placeholder: &'static str,
    pub image_edit_done: &'static str,

    pub align_default: &'static str,
    pub align_left: &'static str,
    pub align_center: &'static str,
    pub align_right: &'static str,
    pub add_row: &'static str,
    pub add_col: &'static str,
    pub del_row: &'static str,
    pub del_col: &'static str,
    pub table_exit_hint: &'static str,
    pub table_a11y_description: &'static str,
    pub table_toolbar: &'static str,
    pub export_table_region_label: &'static str,
    pub export_code_region_label: &'static str,
    pub export_math_region_label: &'static str,
    pub export_skip_to_content: &'static str,
    pub source_editor_exit_hint: &'static str,
    pub source_editor_a11y_description: &'static str,

    pub change_code_language: &'static str,
    pub search_language: &'static str,
    pub search_language_placeholder: &'static str,
    pub code_lang_plaintext: &'static str,

    pub heading4: &'static str,
    pub heading5: &'static str,
    pub heading6: &'static str,
    pub heading_generic: &'static str,
    pub task_item: &'static str,
    pub dismiss_error: &'static str,
    pub error_retry: &'static str,
    pub error_save_as: &'static str,
    pub error_open_another_file: &'static str,
    pub error_show_details: &'static str,
    pub error_hide_details: &'static str,
    pub error_copy_details: &'static str,
    pub config_retry: &'static str,
    pub dismiss_config_alert: &'static str,

    pub state_expanded: &'static str,
    pub state_collapsed: &'static str,

    pub mermaid_flowchart: &'static str,
    pub mermaid_sequence: &'static str,
    pub mermaid_class: &'static str,
    pub mermaid_state: &'static str,
    pub mermaid_er: &'static str,
    pub mermaid_gantt: &'static str,
    pub mermaid_pie: &'static str,
    pub mermaid_journey: &'static str,
    pub mermaid_git_graph: &'static str,
    pub mermaid_mindmap: &'static str,
    pub mermaid_timeline: &'static str,
    pub mermaid_quadrant: &'static str,
    pub mermaid_requirement: &'static str,
    pub mermaid_c4: &'static str,

    pub update_available_title: &'static str,
    pub update_downloading_title: &'static str,
    pub update_ready_title: &'static str,
    pub update_failed_title: &'static str,
    pub update_now: &'static str,
    pub update_later: &'static str,
    pub update_cancel: &'static str,
    pub update_hide: &'static str,
    pub update_restart_now: &'static str,
    pub update_restarting: &'static str,
    pub update_retry: &'static str,
    pub update_open_release: &'static str,
    pub update_unsaved_warning: &'static str,

    pub changelog_dismiss: &'static str,
    pub changelog_view_release: &'static str,
    pub changelog_empty: &'static str,

    pub unsaved_confirm_title: &'static str,
    pub unsaved_save: &'static str,
    pub unsaved_discard: &'static str,
    pub unsaved_cancel: &'static str,

    pub recovery_prompt_title: &'static str,
    pub recovery_keep_recovered: &'static str,
    pub recovery_apply_recovered: &'static str,
    pub recovery_keep_disk: &'static str,
    pub recovery_discard_drafts: &'static str,
    pub recovery_close: &'static str,
    pub recovery_status_conflict: &'static str,
    pub recovery_status_recovered: &'static str,
    pub recovery_confirm_discard_drafts: &'static str,
    pub recovery_confirm_discard_conflicts: &'static str,
    pub recovery_confirm_discard_drafts_warning: &'static str,
    pub recovery_confirm_discard_conflicts_warning: &'static str,
    pub recovery_prompt_draft_list_label: &'static str,

    pub find_placeholder: &'static str,
    pub replace_placeholder: &'static str,
    pub toggle_replace: &'static str,
    pub match_case: &'static str,
    pub whole_word: &'static str,
    pub use_regex: &'static str,
    pub previous_match: &'static str,
    pub next_match: &'static str,
    pub close_find: &'static str,
    pub replace_action: &'static str,
    pub replace_all_action: &'static str,
    pub replace_all_tooltip: &'static str,
    pub reload_confirm_title: &'static str,
    pub reload_confirm_action: &'static str,

    pub save_conflict_title: &'static str,
    pub save_conflict_overwrite: &'static str,
    pub save_conflict_reload: &'static str,
    pub save_conflict_save_as: &'static str,
    pub save_conflict_diff_unified: &'static str,
    pub save_conflict_diff_side_by_side: &'static str,
    pub save_conflict_diff_disk: &'static str,
    pub save_conflict_diff_memory: &'static str,
    pub save_conflict_diff_truncated: &'static str,
    pub save_conflict_diff_non_utf8: &'static str,
    pub save_conflict_diff_unreadable: &'static str,
    pub save_conflict_diff_identical: &'static str,
    pub save_conflict_diff_label: &'static str,
    pub external_change_notice: &'static str,
    pub external_change_review_action: &'static str,
    pub reload_skipped_notice: &'static str,
    pub reload_retry_action: &'static str,

    pub shortcuts: &'static str,
    pub shortcuts_group_search: &'static str,
    pub shortcuts_group_file: &'static str,
    pub shortcuts_group_view: &'static str,
    pub shortcut_quick_switcher: &'static str,
    pub shortcut_command_palette: &'static str,
    pub shortcut_find: &'static str,
    pub shortcut_find_in_folder: &'static str,
    pub shortcut_replace: &'static str,
    pub shortcut_reload: &'static str,
    pub shortcut_find_next: &'static str,
    pub shortcut_find_prev: &'static str,
    pub shortcut_save: &'static str,
    pub shortcut_save_as: &'static str,
    pub shortcut_toggle_mode: &'static str,
    pub shortcut_toggle_split: &'static str,
    pub open_to_side: &'static str,
    pub swap_split_panes: &'static str,
    pub focus_other_pane: &'static str,
    pub close_secondary_pane: &'static str,
    pub close_pane: &'static str,
    pub primary_pane: &'static str,
    pub secondary_pane: &'static str,
    pub focus_empty_pane: &'static str,
    pub focused_pane_badge: &'static str,
    pub shortcut_toggle_sidebar: &'static str,
    pub shortcut_toggle_outline: &'static str,
    pub shortcut_toggle_focus_mode: &'static str,
    pub shortcut_toggle_typewriter_mode: &'static str,
    pub shortcut_toggle_fold: &'static str,
    pub shortcut_fold_all: &'static str,
    pub shortcut_unfold_all: &'static str,
    pub fold_section: &'static str,
    pub unfold_section: &'static str,
    pub shortcut_zoom_in: &'static str,
    pub shortcut_zoom_out: &'static str,
    pub shortcut_zoom_reset: &'static str,
    pub shortcut_press_keys: &'static str,
    pub shortcut_unset: &'static str,
    pub shortcut_clear: &'static str,
    pub shortcut_reset: &'static str,
    pub shortcut_reset_all: &'static str,
    pub shortcut_conflict_replace: &'static str,
    pub shortcut_conflict_swap: &'static str,

    pub palette_files_mode: &'static str,
    pub palette_commands_mode: &'static str,
    pub palette_files_placeholder: &'static str,
    pub palette_commands_placeholder: &'static str,
    pub palette_open_badge: &'static str,
    pub palette_recent_badge: &'static str,
    pub palette_folder_badge: &'static str,
    pub palette_active_badge: &'static str,
    pub palette_group_appearance: &'static str,
    pub palette_cmd_follow_system_theme: &'static str,
    pub palette_cmd_language_en: &'static str,
    pub palette_cmd_language_zh: &'static str,
    pub palette_no_files: &'static str,
    pub palette_no_commands: &'static str,
    pub palette_indexing: &'static str,
    pub palette_hint_tab: &'static str,
    pub palette_hint_nav: &'static str,
}

pub static ZH: Strings = Strings {
    untitled_doc: "未命名.md",
    new_tab: "新标签页",
    new_tab_action: "新建标签页",
    close_tab: "关闭标签页",
    close_other_tabs: "关闭其他标签页",
    close_left_tabs: "关闭左侧标签页",
    close_right_tabs: "关闭右侧标签页",
    move_tab_left: "向左移动标签页",
    move_tab_right: "向右移动标签页",
    move_tab_new_window: "移动标签页到新窗口",
    tab_context_menu: "当前标签页操作",
    tab_busy: "处理中",
    tab_attention: "有未保存修改",
    tab_unread: "未读",
    tab_failed: "错误",
    tab_saved: "已保存",

    settings: "设置",
    close_settings: "关闭设置",
    preview: "预览",
    source: "源码",
    split: "分屏",
    outline: "大纲",
    files: "文件",
    search: "搜索",
    search_in_folder_placeholder: "在文件夹中搜索…",
    search_prompt: "输入关键词以搜索文件夹中的 Markdown 文件",
    search_scanning: "正在搜索…",
    search_no_results: "未找到匹配结果",
    search_clear: "清除搜索",
    backlinks: "反向链接",
    no_backlinks: "暂无反向链接",
    backlinks_loading: "正在索引链接…",
    backlinks_open_folder_hint: "打开文件夹中的文档以查看反向链接",
    tags: "标签",
    no_tags: "暂无标签",
    tags_loading: "正在索引标签…",
    tags_open_folder_hint: "打开文件夹以浏览标签",
    refresh_tags: "刷新标签",
    tags_sort_by_name: "按名称排序 (A–Z)",
    tags_sort_by_count: "按数量排序 (高–低)",
    filter_tag_in_search: "在搜索中筛选此标签",
    no_matching_notes: "无匹配笔记",
    wikilink_autocomplete_label: "笔记链接补全",
    slash_menu_label: "斜杠命令",
    code_lang_list_label: "代码语言",
    format_toolbar_label: "文本格式",
    block_menu_label: "块操作",
    search_results_label: "搜索结果",
    release_notes_label: "更新日志",
    open_folder: "打开文件夹",
    open_folder_title: "打开文件夹",
    new_file_in_folder: "新建 Markdown 文件",
    new_subfolder_in_folder: "新建子文件夹",
    file_tree_context_menu: "文件操作菜单",
    ctx_new_file: "新建文件",
    ctx_new_subfolder: "新建子文件夹",
    ctx_rename: "重命名",
    ctx_duplicate: "创建副本",
    ctx_copy_path: "复制路径",
    ctx_reveal_in_file_manager: if cfg!(target_os = "macos") {
        "在访达中显示"
    } else if cfg!(target_os = "windows") {
        "在文件资源管理器中显示"
    } else {
        "在文件管理器中显示"
    },
    ctx_move_to_trash: if cfg!(target_os = "macos") {
        "移到废纸篓"
    } else {
        "移至回收站"
    },
    file_delete_confirm_title: if cfg!(target_os = "macos") {
        "移到废纸篓？"
    } else {
        "移至回收站？"
    },
    file_delete_permanent_title: "永久删除？",
    file_delete_move_to_trash: if cfg!(target_os = "macos") {
        "移到废纸篓"
    } else {
        "移至回收站"
    },
    file_delete_permanently: "永久删除",
    inline_new_file_label: "新文件名",
    inline_new_folder_label: "新文件夹名",
    inline_rename_label: "重命名项目",
    refresh_folder: "刷新文件夹",
    refresh_backlinks: "刷新反向链接",
    show_all_files: "显示全部与隐藏文件",
    no_folder_open: "未打开文件夹",
    empty_folder: "文件夹为空",
    filtered_empty_folder: "当前文件夹中没有 Markdown 文件",
    retry_folder: "重试",
    loading_folder: "正在读取…",
    symlink_loop_skipped: "已跳过循环符号链接",
    outline_minimap: "文档大纲",
    no_headings: "暂无标题",
    outline_no_document: "未打开文档",
    resize_outline: "调整大纲宽度",
    resize_split: "调整分屏比例",
    split_ratio_presets: "分屏比例预设",
    split_paused_tooltip: "宽度低于 560 px 时暂停分屏，加宽后自动恢复",
    split_paused_notice: "内容区宽度低于 560 px，分屏已暂停，当前显示源码；空间足够时将自动恢复。",
    dual_pane_paused_notice: "内容区宽度低于 560 px，双窗格分屏已折叠，当前仅显示焦点窗格；空间足够时将自动恢复。",
    split_paused_close_sidebar: "关闭侧边栏",
    narrow_sidebar: "缩小侧边栏",
    widen_sidebar: "加宽侧边栏",
    copy: "复制",
    copied: "已复制",
    collapse: "收起",
    edit: "编辑",
    done: "完成",
    edit_code_block: "编辑代码块",

    type_content: "输入内容",
    block_placeholder: "输入内容，或输入 / 插入块…",
    mark_complete: "标记完成",
    mark_incomplete: "取消完成",
    insert_block_below: "在下方插入块",
    block_actions_and_drag: "块操作与排序",
    block_drag_help: "拖动排序 / 点击操作",
    markdown_source: "Markdown 源码",
    markdown_placeholder: "输入 Markdown…",

    drop_to_open: "释放以打开",
    drop_to_open_or_insert: "释放以打开文件或插入图片",
    drop_image_open_doc_first: "请先打开文档后再拖入图片",
    drop_mixed_images_skipped: "已打开文档；拖入的图片未插入，请先打开文档后再拖入图片",
    open_file: "打开文件",
    opening_file: "正在打开文档…",
    saving_file: "正在保存…",
    reloading_file: "正在刷新…",
    new_document: "新建文档",
    starter_templates: "快捷模板",
    new_from_template: "从模板新建",
    recent_files: "最近打开",
    recent_folders: "最近文件夹",
    clear_recent: "清空",
    clear_recent_files: "清空最近打开",
    clear_recent_folders: "清空最近文件夹",
    switch_folder: "切换文件夹",
    open_another_folder: "打开文件夹…",
    open_markdown_title: "打开 Markdown",
    save_markdown_title: "保存 Markdown",
    export_html_title: "导出 HTML",
    export_pdf_title: "导出 PDF",
    export_html: "导出 HTML",
    export_pdf: "导出 PDF",
    print_document: "打印",
    copy_as_html: "复制为 HTML",
    copy_as_markdown: "复制为 Markdown",
    copied_as_html: "已复制 HTML 到剪贴板",
    copied_as_markdown: "已复制 Markdown 到剪贴板",
    exporting_html: "正在导出 HTML…",
    exporting_pdf: "正在导出 PDF…",
    printing_document: "正在准备打印…",
    export_open_file: "打开",
    export_reveal_folder: "打开所在文件夹",
    open_print_html: "打开可打印 HTML",
    open_in_browser: "在浏览器中打开",
    dismiss_notice: "关闭提示",
    all_files_filter: "所有文件",

    appearance: "外观",
    general: "通用",
    default_md_editor: "默认 .md 编辑器",
    set_default_md_editor: "设为默认",
    setting_default_md_editor: "正在设置…",
    default_md_editor_checking: "正在检查…",
    default_md_editor_active: "已是默认",
    default_md_editor_unsupported: "当前系统不支持",
    default_md_editor_opened_settings: "已打开系统默认应用设置，请选择 mdx。",
    auto_save: "定时自动保存",
    auto_save_description: "按所选间隔自动保存已修改的本地文件，未命名草稿不会自动保存。",
    auto_save_interval: "自动保存间隔",
    restore_session: "启动时恢复上次标签页",
    restore_session_description: "正常启动时重新打开上次的标签页；关闭后，异常退出时的崩溃恢复仍会生效。",
    auto_pair: "自动配对括号与符号",
    spellcheck: "拼写检查",
    spellcheck_description: "在预览与源码模式下高亮拼写错误，自动跳过代码块、公式与链接。",
    spellcheck_language: "词典语言",
    spellcheck_custom_dictionary: "自定义词典",
    spellcheck_custom_word_placeholder: "输入要添加的单词…",
    spellcheck_add_word: "添加",
    spellcheck_remove_word: "移除单词",
    spellcheck_custom_empty: "尚未添加自定义词条。",
    spellcheck_context_menu: "拼写建议",
    spellcheck_loading_suggestions: "正在查找建议…",
    spellcheck_no_suggestions: "暂无拼写建议",
    spellcheck_add_to_dictionary: "添加到词典",
    spellcheck_ignore_in_document: "在本文档中忽略",
    auto_update_links: "重命名时自动更新内部链接",
    auto_update_links_description: "重命名笔记或文件夹时，自动更新工作区中的双链和相对 Markdown 链接。",
    link_rewrite_in_progress: "正在更新链接…",
    link_rewrite_undo: "撤销",
    link_rewrite_undoing: "正在撤销链接更新…",
    attachment_folder: "附件存放位置",
    attachment_folder_description: "设置粘贴图片和复制拖入图片时的默认保存位置。",
    attachment_mode_same_folder: "当前目录",
    attachment_mode_subfolder: "子文件夹",
    attachment_mode_custom_folder: "指定文件夹",
    attachment_subfolder: "子文件夹路径",
    attachment_subfolder_hint: "支持 ${filename} 变量（例如 assets 或 ${filename}.assets）。",
    attachment_custom_folder: "自定义文件夹",
    attachment_custom_folder_choose: "选择文件夹…",
    attachment_custom_folder_none: "未设置（回退到文档所在目录）",
    attachment_custom_folder_dialog_title: "选择附件保存文件夹",
    copy_dropped_images: "拖入图片时复制到附件目录",
    copy_dropped_images_description: "将拖入编辑器的本地图片复制到附件目录，而非直接链接原路径。",
    toggle_on: "已开启",
    toggle_off: "已关闭",
    language: "语言",
    lang_zh: "简体中文",
    lang_en: "English",
    theme: "主题",
    follow_system: "跟随系统",
    theme_light: "浅色",
    theme_dark: "深色",
    theme_sepia: "护眼纸色",
    theme_nord: "Nord 深蓝",
    theme_solarized_light: "Solarized 浅色",
    theme_solarized_dark: "Solarized 深色",
    markdown_preview_sample: "Markdown 预览",
    markdown_preview_body: "清晰排版，专注阅读与写作。",
    export_css: "导出自定义 CSS",
    export_css_choose: "选择文件…",
    export_css_clear: "清除",
    export_css_none: "未设置（使用内置主题样式）",
    export_css_dialog_title: "选择导出自定义 CSS 文件",
    text_size: "字体大小",
    prose_width: "正文宽度",
    prose_width_narrow: "窄",
    prose_width_standard: "标准",
    prose_width_wide: "宽",
    prose_width_full: "全宽",
    line_height: "行高",
    line_height_decrease: "减小行高",
    line_height_increase: "增大行高",
    line_height_reset: "重置行高",
    focus_mode: "专注模式",
    typewriter_mode: "打字机模式",
    focus_mode_chip: "专注",
    typewriter_mode_chip: "打字机",
    focus_mode_exit_tooltip: "退出专注模式",
    typewriter_mode_exit_tooltip: "退出打字机模式",
    code_font: "代码字体",
    base_font: "基础字体",
    font_default: "默认",
    font_monospace: "等宽",
    loading_system_fonts: "正在加载系统字体…",
    search_fonts: "搜索字体…",
    no_fonts_found: "未找到字体",

    no_matching_commands: "无匹配命令",
    move_up: "上移",
    move_down: "下移",
    copy_markdown: "复制 Markdown",
    duplicate_block: "复制块",
    delete: "删除",

    slash_heading1: "一级标题",
    slash_heading2: "二级标题",
    slash_heading3: "三级标题",
    slash_paragraph: "正文段落",
    slash_bullet_list: "无序列表",
    slash_ordered_list: "有序列表",
    slash_task_list: "待办清单",
    slash_quote: "引用块",
    slash_alert_note: "注意提示块",
    slash_alert_tip: "提示块",
    slash_alert_important: "重要提示块",
    slash_alert_warning: "警告提示块",
    slash_alert_caution: "小心提示块",
    alert_note: "注意",
    alert_tip: "提示",
    alert_important: "重要",
    alert_warning: "警告",
    alert_caution: "小心",
    slash_code_block: "代码块",
    slash_mermaid: "Mermaid 图表",
    slash_table: "表格",
    slash_rule: "分割线",
    slash_toc: "目录",
    slash_math_block: "数学公式",
    slash_frontmatter: "YAML 元数据",
    frontmatter_title: "YAML 元数据",
    frontmatter_placeholder: "title: 标题\ndate: 2026-01-01",
    math_block_title: "LaTeX 公式",
    math_placeholder: "点击输入 LaTeX 公式…",
    math_error_title: "LaTeX 公式渲染失败",
    math_error_hint: "点击公式块编辑并修正语法。",
    mermaid_placeholder: "点击输入 Mermaid 图表…",
    mermaid_error_title: "无法渲染 Mermaid 图表",
    mermaid_error_hint: "点击图表编辑源码并修正语法。",
    footnote_backref: "返回正文引用",
    footnote_jump_def: "跳转到脚注定义",
    expand: "展开",

    convert_paragraph: "正文",
    convert_task: "待办",
    convert_quote: "引用",

    change_block_type: "切换段落类型",
    turn_into: "转换块类型",
    bold: "粗体",
    italic: "斜体",
    strike: "删除线",
    inline_code: "行内代码",
    link: "链接",
    link_url: "链接地址",
    open_link: "打开",
    apply: "应用",
    remove: "移除",
    paste_image_target_gone: "剪贴板图片粘贴未完成：目标标签页或内容块已不存在",
    image_generic: "图片",
    image_loading: "正在加载图片…",
    image_load_failed: "无法加载图片",
    image_retry: "重试",
    image_error_hint: "点击卡片修改图片地址，或点击重试重新加载。",
    image_alt_label: "替代文本",
    image_alt_placeholder: "输入图片描述 (alt)…",
    image_url_label: "图片地址",
    image_url_placeholder: "输入本地路径或 HTTPS 链接…",
    image_edit_done: "完成",

    align_default: "默认",
    align_left: "左对齐",
    align_center: "居中",
    align_right: "右对齐",
    add_row: "+ 行",
    add_col: "+ 列",
    del_row: "删行",
    del_col: "删列",
    table_exit_hint: "Esc 退出",
    table_a11y_description: "按 Esc 退出表格，按 Alt+F10 聚焦表格工具栏",
    table_toolbar: "表格操作",
    export_table_region_label: "可滚动表格",
    export_code_region_label: "代码块",
    export_math_region_label: "数学公式",
    export_skip_to_content: "跳至正文",
    source_editor_exit_hint: "Esc 退出",
    source_editor_a11y_description: "按 Esc 退出源码编辑器",

    change_code_language: "切换代码语言",
    search_language: "搜索语言",
    search_language_placeholder: "搜索语言…",
    code_lang_plaintext: "纯文本",

    heading4: "四级标题",
    heading5: "五级标题",
    heading6: "六级标题",
    heading_generic: "标题",
    task_item: "待办事项",
    dismiss_error: "关闭错误提示",
    error_retry: "重试",
    error_save_as: "另存为",
    error_open_another_file: "打开其他文件",
    error_show_details: "详情",
    error_hide_details: "收起详情",
    error_copy_details: "复制详情",
    config_retry: "重试",
    dismiss_config_alert: "关闭设置提示",

    state_expanded: "已展开",
    state_collapsed: "已收起",

    mermaid_flowchart: "Mermaid 流程图",
    mermaid_sequence: "Mermaid 时序图",
    mermaid_class: "Mermaid 类图",
    mermaid_state: "Mermaid 状态图",
    mermaid_er: "Mermaid 实体关系图",
    mermaid_gantt: "Mermaid 甘特图",
    mermaid_pie: "Mermaid 饼图",
    mermaid_journey: "Mermaid 用户旅程图",
    mermaid_git_graph: "Mermaid Git 分支图",
    mermaid_mindmap: "Mermaid 思维导图",
    mermaid_timeline: "Mermaid 时间线",
    mermaid_quadrant: "Mermaid 象限图",
    mermaid_requirement: "Mermaid 需求图",
    mermaid_c4: "Mermaid C4 架构图",

    update_available_title: "发现新版本",
    update_downloading_title: "正在下载更新",
    update_ready_title: "更新已就绪",
    update_failed_title: "更新失败",
    update_now: "立即更新",
    update_later: "稍后",
    update_cancel: "取消",
    update_hide: "后台下载",
    update_restart_now: "立即重启",
    update_restarting: "正在重启…",
    update_retry: "重试",
    update_open_release: "打开发布页",
    update_unsaved_warning: "当前有未保存的文档，建议先保存后再重启。",

    changelog_dismiss: "知道了",
    changelog_view_release: "查看发布页",
    changelog_empty: "暂无更新说明。",

    unsaved_confirm_title: "是否保存更改？",
    unsaved_save: "保存",
    unsaved_discard: "不保存",
    unsaved_cancel: "取消",

    recovery_prompt_title: "恢复未保存的草稿",
    recovery_keep_recovered: "保留恢复的草稿",
    recovery_apply_recovered: "应用恢复的修改",
    recovery_keep_disk: "保留磁盘版本",
    recovery_discard_drafts: "丢弃草稿",
    recovery_close: "关闭",
    recovery_status_conflict: "冲突",
    recovery_status_recovered: "已恢复",
    recovery_confirm_discard_drafts: "永久删除草稿",
    recovery_confirm_discard_conflicts: "永久删除冲突草稿",
    recovery_confirm_discard_drafts_warning: "确定要永久删除这些未保存草稿吗？此操作无法撤销。",
    recovery_confirm_discard_conflicts_warning: "确定要永久删除冲突文件的恢复草稿并保留磁盘版本吗？此操作无法撤销。",
    recovery_prompt_draft_list_label: "已恢复的草稿列表",

    find_placeholder: "查找",
    replace_placeholder: "替换",
    toggle_replace: "展开/收起替换",
    match_case: "区分大小写",
    whole_word: "全字匹配",
    use_regex: "使用正则表达式",
    previous_match: "上一个",
    next_match: "下一个",
    close_find: "关闭查找",
    replace_action: "替换",
    replace_all_action: "全部",
    replace_all_tooltip: "全部替换",
    reload_confirm_title: "放弃更改并重新加载？",
    reload_confirm_action: "重新加载",

    save_conflict_title: "磁盘文件已发生更改",
    save_conflict_overwrite: "覆盖磁盘文件",
    save_conflict_reload: "从磁盘重新加载",
    save_conflict_save_as: "另存为…",
    save_conflict_diff_unified: "合并视图",
    save_conflict_diff_side_by_side: "并排对比",
    save_conflict_diff_disk: "磁盘版本",
    save_conflict_diff_memory: "当前编辑",
    save_conflict_diff_truncated: "文件较大，仅展示部分差异",
    save_conflict_diff_non_utf8: "磁盘文件包含非 UTF-8 内容，无法显示文本差异预览。",
    save_conflict_diff_unreadable: "无法读取磁盘文件内容以生成差异预览。",
    save_conflict_diff_identical: "磁盘版本与当前编辑内容无文本行差异。",
    save_conflict_diff_label: "文件差异预览",
    external_change_notice: "该文件已在外部被修改，保存前请选择如何处理。",
    external_change_review_action: "查看差异",
    reload_skipped_notice: "重新加载未应用，因为加载期间发生了本地编辑或模式切换。",
    reload_retry_action: "重试重新加载",

    shortcuts: "快捷键",
    shortcuts_group_search: "查找与刷新",
    shortcuts_group_file: "文件与标签页",
    shortcuts_group_view: "视图与应用",
    shortcut_quick_switcher: "快速切换文件",
    shortcut_command_palette: "命令面板",
    shortcut_find: "查找",
    shortcut_find_in_folder: "在文件夹中查找",
    shortcut_replace: "替换",
    shortcut_reload: "刷新文档",
    shortcut_find_next: "下一个匹配",
    shortcut_find_prev: "上一个匹配",
    shortcut_save: "保存",
    shortcut_save_as: "另存为",
    shortcut_toggle_mode: "切换预览 / 源码",
    shortcut_toggle_split: "切换分屏视图",
    open_to_side: "在侧边分屏打开",
    swap_split_panes: "交换分屏窗格",
    focus_other_pane: "切换焦点窗格",
    close_secondary_pane: "关闭侧边窗格",
    close_pane: "关闭窗格",
    primary_pane: "主窗格",
    secondary_pane: "侧边窗格",
    focus_empty_pane: "聚焦此空窗格",
    focused_pane_badge: "当前焦点",
    shortcut_toggle_sidebar: "切换侧边栏",
    shortcut_toggle_outline: "切换大纲",
    shortcut_toggle_focus_mode: "切换专注模式",
    shortcut_toggle_typewriter_mode: "切换打字机模式",
    shortcut_toggle_fold: "折叠 / 展开当前区块",
    shortcut_fold_all: "全部折叠",
    shortcut_unfold_all: "全部展开",
    fold_section: "折叠区块",
    unfold_section: "展开区块",
    shortcut_zoom_in: "放大",
    shortcut_zoom_out: "缩小",
    shortcut_zoom_reset: "重置缩放",
    shortcut_press_keys: "按下快捷键…",
    shortcut_unset: "未设置",
    shortcut_clear: "清除",
    shortcut_reset: "重置",
    shortcut_reset_all: "恢复默认",
    shortcut_conflict_replace: "替换",
    shortcut_conflict_swap: "交换",

    palette_files_mode: "文件",
    palette_commands_mode: "命令",
    palette_files_placeholder: "搜索文件，或输入 > 运行命令…",
    palette_commands_placeholder: "输入命令名称…",
    palette_open_badge: "已打开",
    palette_recent_badge: "最近",
    palette_folder_badge: "文件夹",
    palette_active_badge: "当前",
    palette_group_appearance: "外观",
    palette_cmd_follow_system_theme: "主题：跟随系统",
    palette_cmd_language_en: "语言：English",
    palette_cmd_language_zh: "语言：简体中文",
    palette_no_files: "没有匹配的文件",
    palette_no_commands: "没有匹配的命令",
    palette_indexing: "正在索引文件夹…",
    palette_hint_tab: "Tab 切换焦点 · > 命令",
    palette_hint_nav: "↑↓ 选择 · Enter 打开 · Esc 关闭",
};

pub static EN: Strings = Strings {
    untitled_doc: "Untitled.md",
    new_tab: "New Tab",
    new_tab_action: "New Tab",
    close_tab: "Close Tab",
    close_other_tabs: "Close Other Tabs",
    close_left_tabs: "Close Tabs to the Left",
    close_right_tabs: "Close Tabs to the Right",
    move_tab_left: "Move Tab Left",
    move_tab_right: "Move Tab Right",
    move_tab_new_window: "Move Tab to New Window",
    tab_context_menu: "Active Tab Actions",
    tab_busy: "Working",
    tab_attention: "Unsaved changes",
    tab_unread: "Unread",
    tab_failed: "Failed",
    tab_saved: "Saved",

    settings: "Settings",
    close_settings: "Close Settings",
    preview: "Preview",
    source: "Source",
    split: "Split",
    outline: "Outline",
    files: "Files",
    search: "Search",
    search_in_folder_placeholder: "Search in folder…",
    search_prompt: "Type to search Markdown files in this folder",
    search_scanning: "Searching…",
    search_no_results: "No results found",
    search_clear: "Clear search",
    backlinks: "Backlinks",
    no_backlinks: "No backlinks",
    backlinks_loading: "Indexing links…",
    backlinks_open_folder_hint: "Open a note in a folder to see backlinks",
    tags: "Tags",
    no_tags: "No tags",
    tags_loading: "Indexing tags…",
    tags_open_folder_hint: "Open a folder to browse tags",
    refresh_tags: "Refresh Tags",
    tags_sort_by_name: "Sort by name (A–Z)",
    tags_sort_by_count: "Sort by count (high–low)",
    filter_tag_in_search: "Filter tag in search",
    no_matching_notes: "No matching notes",
    wikilink_autocomplete_label: "Wiki-link note suggestions",
    slash_menu_label: "Slash commands",
    code_lang_list_label: "Code languages",
    format_toolbar_label: "Text formatting",
    block_menu_label: "Block actions",
    search_results_label: "Search results",
    release_notes_label: "Release notes",
    open_folder: "Open Folder",
    open_folder_title: "Open Folder",
    new_file_in_folder: "New Markdown File",
    new_subfolder_in_folder: "New Subfolder",
    file_tree_context_menu: "File actions menu",
    ctx_new_file: "New File",
    ctx_new_subfolder: "New Subfolder",
    ctx_rename: "Rename",
    ctx_duplicate: "Duplicate",
    ctx_copy_path: "Copy Path",
    ctx_reveal_in_file_manager: if cfg!(target_os = "macos") {
        "Reveal in Finder"
    } else if cfg!(target_os = "windows") {
        "Reveal in File Explorer"
    } else {
        "Reveal in File Manager"
    },
    ctx_move_to_trash: if cfg!(target_os = "macos") {
        "Move to Trash"
    } else if cfg!(target_os = "windows") {
        "Move to Recycle Bin"
    } else {
        "Move to Trash"
    },
    file_delete_confirm_title: if cfg!(target_os = "windows") {
        "Move to Recycle Bin?"
    } else {
        "Move to Trash?"
    },
    file_delete_permanent_title: "Delete permanently?",
    file_delete_move_to_trash: if cfg!(target_os = "windows") {
        "Move to Recycle Bin"
    } else {
        "Move to Trash"
    },
    file_delete_permanently: "Delete Permanently",
    inline_new_file_label: "New file name",
    inline_new_folder_label: "New folder name",
    inline_rename_label: "Rename item",
    refresh_folder: "Refresh Folder",
    refresh_backlinks: "Refresh Backlinks",
    show_all_files: "Show All & Hidden Files",
    no_folder_open: "No folder open",
    empty_folder: "Folder is empty",
    filtered_empty_folder: "No Markdown files in this folder",
    retry_folder: "Retry",
    loading_folder: "Loading…",
    symlink_loop_skipped: "Symlink loop skipped",
    outline_minimap: "Document outline",
    no_headings: "No headings",
    outline_no_document: "No document open",
    resize_outline: "Resize outline",
    resize_split: "Resize split panes",
    split_ratio_presets: "Split ratio presets",
    split_paused_tooltip: "Split View paused below 560 px — resumes automatically when wider",
    split_paused_notice: "Split View paused below 560 px. Showing Source until there is more room.",
    dual_pane_paused_notice: "Dual-pane split paused below 560 px. Showing focused pane until there is more room.",
    split_paused_close_sidebar: "Close sidebar",
    narrow_sidebar: "Narrow sidebar",
    widen_sidebar: "Widen sidebar",
    copy: "Copy",
    copied: "Copied",
    collapse: "Collapse",
    edit: "Edit",
    done: "Done",
    edit_code_block: "Edit code block",

    type_content: "Type content",
    block_placeholder: "Type something, or / for commands…",
    mark_complete: "Mark complete",
    mark_incomplete: "Mark incomplete",
    insert_block_below: "Insert block below",
    block_actions_and_drag: "Block actions & reorder",
    block_drag_help: "Drag to reorder / Click for menu",
    markdown_source: "Markdown Source",
    markdown_placeholder: "Type Markdown…",

    drop_to_open: "Drop to open",
    drop_to_open_or_insert: "Drop files to open or images to insert",
    drop_image_open_doc_first: "Open a document before dropping images",
    drop_mixed_images_skipped: "Opened documents; dropped images were not inserted. Open a document first to embed images.",
    open_file: "Open File",
    opening_file: "Opening document…",
    saving_file: "Saving…",
    reloading_file: "Reloading…",
    new_document: "New Document",
    starter_templates: "Starter Templates",
    new_from_template: "New from Template",
    recent_files: "Recent Files",
    recent_folders: "Recent Folders",
    clear_recent: "Clear",
    clear_recent_files: "Clear Recent Files",
    clear_recent_folders: "Clear Recent Folders",
    switch_folder: "Switch Folder",
    open_another_folder: "Open Folder…",
    open_markdown_title: "Open Markdown",
    save_markdown_title: "Save Markdown",
    export_html_title: "Export HTML",
    export_pdf_title: "Export PDF",
    export_html: "Export HTML",
    export_pdf: "Export PDF",
    print_document: "Print",
    copy_as_html: "Copy as HTML",
    copy_as_markdown: "Copy as Markdown",
    copied_as_html: "Copied HTML to clipboard",
    copied_as_markdown: "Copied Markdown to clipboard",
    exporting_html: "Exporting HTML…",
    exporting_pdf: "Exporting PDF…",
    printing_document: "Preparing print…",
    export_open_file: "Open",
    export_reveal_folder: "Reveal Folder",
    open_print_html: "Open Print HTML",
    open_in_browser: "Open in Browser",
    dismiss_notice: "Dismiss notice",
    all_files_filter: "All Files",

    appearance: "Appearance",
    general: "General",
    default_md_editor: "Default .md Editor",
    set_default_md_editor: "Set as Default",
    setting_default_md_editor: "Setting...",
    default_md_editor_checking: "Checking...",
    default_md_editor_active: "Default",
    default_md_editor_unsupported: "Unavailable",
    default_md_editor_opened_settings: "Opened system Default Apps settings. Select mdx there.",
    auto_save: "Auto Save",
    auto_save_description: "Automatically saves modified files at the chosen interval. Untitled drafts are skipped.",
    auto_save_interval: "Auto Save Interval",
    restore_session: "Restore Session on Startup",
    restore_session_description: "Reopens your previous tabs on normal startup. Crash recovery stays active even when turned off.",
    auto_pair: "Auto-Pair Brackets & Symbols",
    spellcheck: "Spellcheck",
    spellcheck_description: "Highlight misspelled prose in Preview and Source modes while skipping code, math, and URLs.",
    spellcheck_language: "Dictionary Language",
    spellcheck_custom_dictionary: "Custom Dictionary",
    spellcheck_custom_word_placeholder: "Add custom word…",
    spellcheck_add_word: "Add",
    spellcheck_remove_word: "Remove word",
    spellcheck_custom_empty: "No custom words added yet.",
    spellcheck_context_menu: "Spelling Suggestions",
    spellcheck_loading_suggestions: "Checking suggestions…",
    spellcheck_no_suggestions: "No suggestions",
    spellcheck_add_to_dictionary: "Add to dictionary",
    spellcheck_ignore_in_document: "Ignore in document",
    auto_update_links: "Auto-Update Internal Links on Rename",
    auto_update_links_description: "Automatically update incoming wikilinks and relative Markdown links when renaming notes or folders.",
    link_rewrite_in_progress: "Updating links…",
    link_rewrite_undo: "Undo",
    link_rewrite_undoing: "Undoing link updates…",
    attachment_folder: "Attachment Folder",
    attachment_folder_description: "Choose where pasted and copied images are saved.",
    attachment_mode_same_folder: "Same Folder",
    attachment_mode_subfolder: "Subfolder",
    attachment_mode_custom_folder: "Custom Folder",
    attachment_subfolder: "Subfolder Path",
    attachment_subfolder_hint: "Supports ${filename} (for example, assets or ${filename}.assets).",
    attachment_custom_folder: "Custom Folder",
    attachment_custom_folder_choose: "Choose Folder…",
    attachment_custom_folder_none: "Not set (falls back to note folder)",
    attachment_custom_folder_dialog_title: "Choose Attachment Folder",
    copy_dropped_images: "Copy Dropped Images",
    copy_dropped_images_description: "Copy dragged-and-dropped local images into the attachment folder instead of linking in place.",
    toggle_on: "On",
    toggle_off: "Off",
    language: "Language",
    lang_zh: "简体中文",
    lang_en: "English",
    theme: "Theme",
    follow_system: "System",
    theme_light: "Light",
    theme_dark: "Dark",
    theme_sepia: "Sepia",
    theme_nord: "Nord",
    theme_solarized_light: "Solarized Light",
    theme_solarized_dark: "Solarized Dark",
    markdown_preview_sample: "Markdown Preview",
    markdown_preview_body: "Clear typography for reading.",
    export_css: "Export Custom CSS",
    export_css_choose: "Choose…",
    export_css_clear: "Clear",
    export_css_none: "None (using built-in theme)",
    export_css_dialog_title: "Choose Custom Export CSS",
    text_size: "Text Size",
    prose_width: "Prose Width",
    prose_width_narrow: "Narrow",
    prose_width_standard: "Standard",
    prose_width_wide: "Wide",
    prose_width_full: "Full",
    line_height: "Line Height",
    line_height_decrease: "Decrease Line Height",
    line_height_increase: "Increase Line Height",
    line_height_reset: "Reset Line Height",
    focus_mode: "Focus Mode",
    typewriter_mode: "Typewriter Mode",
    focus_mode_chip: "Focus",
    typewriter_mode_chip: "Typewriter",
    focus_mode_exit_tooltip: "Exit Focus Mode",
    typewriter_mode_exit_tooltip: "Exit Typewriter Mode",
    code_font: "Code Font",
    base_font: "Base Font",
    font_default: "Default",
    font_monospace: "Monospace",
    loading_system_fonts: "Loading system fonts…",
    search_fonts: "Search fonts…",
    no_fonts_found: "No fonts found",

    no_matching_commands: "No matching commands",
    move_up: "Move Up",
    move_down: "Move Down",
    copy_markdown: "Copy Markdown",
    duplicate_block: "Duplicate",
    delete: "Delete",

    slash_heading1: "Heading 1",
    slash_heading2: "Heading 2",
    slash_heading3: "Heading 3",
    slash_paragraph: "Paragraph",
    slash_bullet_list: "Bullet List",
    slash_ordered_list: "Ordered List",
    slash_task_list: "To-do List",
    slash_quote: "Quote",
    slash_alert_note: "Note Alert",
    slash_alert_tip: "Tip Alert",
    slash_alert_important: "Important Alert",
    slash_alert_warning: "Warning Alert",
    slash_alert_caution: "Caution Alert",
    alert_note: "Note",
    alert_tip: "Tip",
    alert_important: "Important",
    alert_warning: "Warning",
    alert_caution: "Caution",
    slash_code_block: "Code Block",
    slash_mermaid: "Mermaid Diagram",
    slash_table: "Table",
    slash_rule: "Divider",
    slash_toc: "Table of Contents",
    slash_math_block: "Math Block",
    slash_frontmatter: "YAML Frontmatter",
    frontmatter_title: "YAML Frontmatter",
    frontmatter_placeholder: "title: Untitled\ndate: 2026-01-01",
    math_block_title: "LaTeX Math",
    math_placeholder: "Click to edit LaTeX equation…",
    math_error_title: "Unable to render LaTeX equation",
    math_error_hint: "Click to edit the equation and fix the syntax.",
    mermaid_placeholder: "Click to edit Mermaid diagram…",
    mermaid_error_title: "Unable to render Mermaid diagram",
    mermaid_error_hint: "Click to edit the diagram source and fix the syntax.",
    footnote_backref: "Jump back to reference",
    footnote_jump_def: "Jump to footnote definition",
    expand: "Expand",

    convert_paragraph: "Text",
    convert_task: "To-do",
    convert_quote: "Quote",

    change_block_type: "Change block type",
    turn_into: "Turn into",
    bold: "Bold",
    italic: "Italic",
    strike: "Strikethrough",
    inline_code: "Inline Code",
    link: "Link",
    link_url: "Link URL",
    open_link: "Open",
    apply: "Apply",
    remove: "Remove",
    paste_image_target_gone: "Clipboard image paste did not complete because the target tab or block no longer exists",
    image_generic: "Image",
    image_loading: "Loading image…",
    image_load_failed: "Unable to load image",
    image_retry: "Retry",
    image_error_hint: "Click the card to edit the image URL, or click Retry to reload.",
    image_alt_label: "Alt text",
    image_alt_placeholder: "Image description (alt)…",
    image_url_label: "Image URL",
    image_url_placeholder: "Local path or HTTPS URL…",
    image_edit_done: "Done",

    align_default: "Default",
    align_left: "Left",
    align_center: "Center",
    align_right: "Right",
    add_row: "+ Row",
    add_col: "+ Col",
    del_row: "Del Row",
    del_col: "Del Col",
    table_exit_hint: "Esc to exit",
    table_a11y_description: "Press Escape to exit table, Alt+F10 for table toolbar",
    table_toolbar: "Table actions",
    export_table_region_label: "Scrollable table",
    export_code_region_label: "Code block",
    export_math_region_label: "Math equation",
    export_skip_to_content: "Skip to content",
    source_editor_exit_hint: "Esc to exit",
    source_editor_a11y_description: "Press Escape to exit source editor",

    change_code_language: "Change code language",
    search_language: "Search languages",
    search_language_placeholder: "Search languages…",
    code_lang_plaintext: "Plaintext",

    heading4: "Heading 4",
    heading5: "Heading 5",
    heading6: "Heading 6",
    heading_generic: "Heading",
    task_item: "Task",
    dismiss_error: "Dismiss error",
    error_retry: "Retry",
    error_save_as: "Save As",
    error_open_another_file: "Open Another File",
    error_show_details: "Details",
    error_hide_details: "Hide Details",
    error_copy_details: "Copy Details",
    config_retry: "Retry",
    dismiss_config_alert: "Dismiss settings alert",

    state_expanded: "expanded",
    state_collapsed: "collapsed",

    mermaid_flowchart: "Mermaid flowchart",
    mermaid_sequence: "Mermaid sequence diagram",
    mermaid_class: "Mermaid class diagram",
    mermaid_state: "Mermaid state diagram",
    mermaid_er: "Mermaid entity relationship diagram",
    mermaid_gantt: "Mermaid Gantt chart",
    mermaid_pie: "Mermaid pie chart",
    mermaid_journey: "Mermaid user journey diagram",
    mermaid_git_graph: "Mermaid Git graph",
    mermaid_mindmap: "Mermaid mind map",
    mermaid_timeline: "Mermaid timeline",
    mermaid_quadrant: "Mermaid quadrant chart",
    mermaid_requirement: "Mermaid requirement diagram",
    mermaid_c4: "Mermaid C4 diagram",

    update_available_title: "Update Available",
    update_downloading_title: "Downloading Update",
    update_ready_title: "Update Ready",
    update_failed_title: "Update Failed",
    update_now: "Update Now",
    update_later: "Later",
    update_cancel: "Cancel",
    update_hide: "Hide",
    update_restart_now: "Restart Now",
    update_restarting: "Restarting…",
    update_retry: "Retry",
    update_open_release: "Open Release",
    update_unsaved_warning: "You have unsaved documents. Save them before restarting.",

    changelog_dismiss: "Got it",
    changelog_view_release: "View on GitHub",
    changelog_empty: "No release notes.",

    unsaved_confirm_title: "Save changes?",
    unsaved_save: "Save",
    unsaved_discard: "Don't Save",
    unsaved_cancel: "Cancel",

    recovery_prompt_title: "Recover Unsaved Drafts",
    recovery_keep_recovered: "Keep Recovered",
    recovery_apply_recovered: "Apply Recovered Edits",
    recovery_keep_disk: "Keep Disk Version",
    recovery_discard_drafts: "Discard Drafts",
    recovery_close: "Close",
    recovery_status_conflict: "Conflict",
    recovery_status_recovered: "Recovered",
    recovery_confirm_discard_drafts: "Delete Drafts Permanently",
    recovery_confirm_discard_conflicts: "Delete Conflicted Drafts",
    recovery_confirm_discard_drafts_warning: "Permanently delete these unsaved drafts? This cannot be undone.",
    recovery_confirm_discard_conflicts_warning: "Permanently delete the conflicted recovery drafts and keep the disk versions? This cannot be undone.",
    recovery_prompt_draft_list_label: "Recovered drafts",

    find_placeholder: "Find",
    replace_placeholder: "Replace",
    toggle_replace: "Toggle Replace",
    match_case: "Match Case",
    whole_word: "Whole Word",
    use_regex: "Use Regular Expression",
    previous_match: "Previous Match",
    next_match: "Next Match",
    close_find: "Close Find",
    replace_action: "Replace",
    replace_all_action: "All",
    replace_all_tooltip: "Replace All",
    reload_confirm_title: "Discard changes and reload?",
    reload_confirm_action: "Reload",

    save_conflict_title: "File changed on disk",
    save_conflict_overwrite: "Overwrite",
    save_conflict_reload: "Reload from disk",
    save_conflict_save_as: "Save As…",
    save_conflict_diff_unified: "Unified",
    save_conflict_diff_side_by_side: "Side by side",
    save_conflict_diff_disk: "On disk",
    save_conflict_diff_memory: "In editor",
    save_conflict_diff_truncated: "Preview truncated for large file",
    save_conflict_diff_non_utf8: "Disk file is not valid UTF-8; text diff preview is unavailable.",
    save_conflict_diff_unreadable: "Unable to read disk file for diff preview.",
    save_conflict_diff_identical: "No line differences between disk and editor content.",
    save_conflict_diff_label: "File differences",
    external_change_notice: "This file changed on disk outside mdx.",
    external_change_review_action: "Review changes",
    reload_skipped_notice: "Reload was skipped because local edits or a mode switch occurred.",
    reload_retry_action: "Retry reload",

    shortcuts: "Shortcuts",
    shortcuts_group_search: "Search & Refresh",
    shortcuts_group_file: "File & Tabs",
    shortcuts_group_view: "View & App",
    shortcut_quick_switcher: "Quick Switcher",
    shortcut_command_palette: "Command Palette",
    shortcut_find: "Find",
    shortcut_find_in_folder: "Find in Folder",
    shortcut_replace: "Replace",
    shortcut_reload: "Reload from Disk",
    shortcut_find_next: "Find Next",
    shortcut_find_prev: "Find Previous",
    shortcut_save: "Save",
    shortcut_save_as: "Save As",
    shortcut_toggle_mode: "Toggle Preview / Source",
    shortcut_toggle_split: "Toggle Split View",
    open_to_side: "Open to the Side",
    swap_split_panes: "Swap Split Panes",
    focus_other_pane: "Focus Other Pane",
    close_secondary_pane: "Close Side Pane",
    close_pane: "Close Pane",
    primary_pane: "Primary pane",
    secondary_pane: "Secondary pane",
    focus_empty_pane: "Focus empty pane",
    focused_pane_badge: "Focused",
    shortcut_toggle_sidebar: "Toggle Sidebar",
    shortcut_toggle_outline: "Toggle Outline",
    shortcut_toggle_focus_mode: "Toggle Focus Mode",
    shortcut_toggle_typewriter_mode: "Toggle Typewriter Mode",
    shortcut_toggle_fold: "Toggle Fold",
    shortcut_fold_all: "Fold All",
    shortcut_unfold_all: "Unfold All",
    fold_section: "Fold section",
    unfold_section: "Unfold section",
    shortcut_zoom_in: "Zoom In",
    shortcut_zoom_out: "Zoom Out",
    shortcut_zoom_reset: "Reset Zoom",
    shortcut_press_keys: "Press keys…",
    shortcut_unset: "Not set",
    shortcut_clear: "Clear",
    shortcut_reset: "Reset",
    shortcut_reset_all: "Reset All",
    shortcut_conflict_replace: "Replace",
    shortcut_conflict_swap: "Swap",

    palette_files_mode: "Files",
    palette_commands_mode: "Commands",
    palette_files_placeholder: "Search files, or type > for commands…",
    palette_commands_placeholder: "Type a command…",
    palette_open_badge: "Open",
    palette_recent_badge: "Recent",
    palette_folder_badge: "Folder",
    palette_active_badge: "Active",
    palette_group_appearance: "Appearance",
    palette_cmd_follow_system_theme: "Theme: Follow System",
    palette_cmd_language_en: "Language: English",
    palette_cmd_language_zh: "Language: Chinese (简体中文)",
    palette_no_files: "No matching files",
    palette_no_commands: "No matching commands",
    palette_indexing: "Indexing folder…",
    palette_hint_tab: "Tab focus · > commands",
    palette_hint_nav: "↑↓ select · Enter open · Esc close",
};

pub fn palette_truncated_notice(lang: Language, max_files: usize) -> String {
    match lang {
        Language::Zh => format!("文件夹文件过多，仅索引前 {max_files} 个文件"),
        Language::En => format!("Folder index capped at {max_files} files"),
    }
}

pub fn folded_blocks_label(lang: Language, count: usize) -> String {
    match lang {
        Language::Zh => format!("展开已折叠的 {count} 个区块"),
        Language::En => {
            if count == 1 {
                "Expand 1 folded block".to_owned()
            } else {
                format!("Expand {count} folded blocks")
            }
        }
    }
}

pub fn palette_theme_command_label(lang: Language, preset: ThemePreset) -> String {
    let t = strings(lang);
    match lang {
        Language::Zh => format!("{}：{}", t.theme, theme_preset_name(lang, preset)),
        Language::En => format!("{}: {}", t.theme, theme_preset_name(lang, preset)),
    }
}

pub fn palette_prose_width_command_label(lang: Language, width: ProseWidth) -> String {
    let t = strings(lang);
    match lang {
        Language::Zh => format!("{}：{}", t.prose_width, width.label(lang)),
        Language::En => format!("{}: {}", t.prose_width, width.label(lang)),
    }
}

pub fn palette_result_count(
    lang: Language,
    mode: crate::palette::CommandPaletteMode,
    count: usize,
) -> String {
    match (lang, mode) {
        (Language::Zh, crate::palette::CommandPaletteMode::Files) => format!("{count} 个文件"),
        (Language::Zh, crate::palette::CommandPaletteMode::Commands) => format!("{count} 个命令"),
        (Language::En, crate::palette::CommandPaletteMode::Files) => {
            if count == 1 {
                "1 file".to_owned()
            } else {
                format!("{count} files")
            }
        }
        (Language::En, crate::palette::CommandPaletteMode::Commands) => {
            if count == 1 {
                "1 command".to_owned()
            } else {
                format!("{count} commands")
            }
        }
    }
}

pub fn wikilink_result_count(lang: Language, count: usize) -> String {
    match lang {
        Language::Zh => format!("{count} 篇匹配笔记"),
        Language::En => {
            if count == 1 {
                "1 matching note".to_owned()
            } else {
                format!("{count} matching notes")
            }
        }
    }
}

pub fn slash_result_count(lang: Language, count: usize) -> String {
    match lang {
        Language::Zh => format!("{count} 个匹配命令"),
        Language::En => {
            if count == 1 {
                "1 matching command".to_owned()
            } else {
                format!("{count} matching commands")
            }
        }
    }
}

pub(crate) fn link_target_error_message(
    lang: Language,
    err: &crate::document::LinkTargetError,
) -> String {
    use crate::document::LinkTargetError;
    match (lang, err) {
        (Language::Zh, LinkTargetError::Empty) => "请输入链接地址。".to_owned(),
        (Language::En, LinkTargetError::Empty) => "Enter a link URL.".to_owned(),
        (Language::Zh, LinkTargetError::InvalidCharacters) => "链接包含无效的控制字符。".to_owned(),
        (Language::En, LinkTargetError::InvalidCharacters) => {
            "Link contains invalid control characters.".to_owned()
        }
        (Language::Zh, LinkTargetError::UnsupportedScheme(scheme)) => {
            format!("不支持“{scheme}:”协议；仅支持 http(s)、mailto 或相对 .md 文件。")
        }
        (Language::En, LinkTargetError::UnsupportedScheme(scheme)) => {
            format!("Unsupported “{scheme}:” scheme; use http(s), mailto, or a relative .md file.")
        }
        (Language::Zh, LinkTargetError::MissingScheme) => {
            "缺少协议前缀，请添加 https://（或 http://）。".to_owned()
        }
        (Language::En, LinkTargetError::MissingScheme) => {
            "Add https:// (or http://) before the web address to open it.".to_owned()
        }
        (Language::Zh, LinkTargetError::RelativeRequiresSavedDocument) => {
            "请先保存当前文档，再打开相对 Markdown 文件链接。".to_owned()
        }
        (Language::En, LinkTargetError::RelativeRequiresSavedDocument) => {
            "Save this document first to open relative Markdown links.".to_owned()
        }
        (Language::Zh, LinkTargetError::MissingRelativeMarkdown(path)) => {
            format!("找不到相对 Markdown 文件“{path}”。")
        }
        (Language::En, LinkTargetError::MissingRelativeMarkdown(path)) => {
            format!("Relative Markdown file “{path}” was not found.")
        }
        (Language::Zh, LinkTargetError::UnsupportedTarget) => {
            "无法打开此目标；仅支持 http(s)、mailto 或相对 .md/.markdown 文件。".to_owned()
        }
        (Language::En, LinkTargetError::UnsupportedTarget) => {
            "Cannot open this target; use http(s), mailto, or a relative .md/.markdown file."
                .to_owned()
        }
    }
}

pub(crate) fn link_open_failed_notice(
    lang: Language,
    url: &str,
    err: &crate::document::LinkTargetError,
) -> String {
    let reason = link_target_error_message(lang, err);
    if url.is_empty() {
        match lang {
            Language::Zh => format!("无法打开链接：{reason}"),
            Language::En => format!("Could not open link: {reason}"),
        }
    } else {
        match lang {
            Language::Zh => format!("无法打开链接“{url}”：{reason}"),
            Language::En => format!("Could not open link “{url}”: {reason}"),
        }
    }
}

pub const fn strings(lang: Language) -> &'static Strings {
    match lang {
        Language::Zh => &ZH,
        Language::En => &EN,
    }
}

pub fn workspace_search_summary(
    lang: Language,
    matches: usize,
    files: usize,
    scanning: bool,
) -> String {
    match lang {
        Language::Zh => {
            if scanning {
                format!("{matches} 个结果，{files} 个文件（搜索中…）")
            } else {
                format!("{matches} 个结果，{files} 个文件")
            }
        }
        Language::En => {
            let match_word = if matches == 1 { "result" } else { "results" };
            let file_word = if files == 1 { "file" } else { "files" };
            if scanning {
                format!("{matches} {match_word} in {files} {file_word} (searching…)")
            } else {
                format!("{matches} {match_word} in {files} {file_word}")
            }
        }
    }
}

pub fn workspace_search_truncated_notice(lang: Language, limit: usize) -> String {
    match lang {
        Language::Zh => format!("结果已达上限，仅显示前 {limit} 条匹配"),
        Language::En => format!("Showing first {limit} matches (limit reached)"),
    }
}

pub fn expand_lines(lang: Language, lines: usize) -> String {
    match lang {
        Language::Zh => format!("展开 {lines} 行"),
        Language::En => format!("Expand {lines} lines"),
    }
}

pub fn jump_to_heading(lang: Language, heading: &str) -> String {
    match lang {
        Language::Zh => format!("跳转到 {heading}"),
        Language::En => format!("Jump to {heading}"),
    }
}

pub fn split_ratio_value_text(lang: Language, source_pct: u32) -> String {
    let source = source_pct.min(100);
    let preview = 100 - source;
    match lang {
        Language::Zh => format!("源码 {source}%，预览 {preview}%"),
        Language::En => format!("{source}% source, {preview}% preview"),
    }
}

pub fn outline_width_value_text(lang: Language, px: u32) -> String {
    match lang {
        Language::Zh => format!("{px} 像素"),
        Language::En => format!("{px} px"),
    }
}

pub fn split_ratio_preset_label(lang: Language, source_pct: u32) -> String {
    let source = source_pct.min(100);
    let preview = 100 - source;
    match lang {
        Language::Zh => format!("分屏 {source}% / {preview}%"),
        Language::En => format!("Split {source}% / {preview}%"),
    }
}

pub fn footnote_backref_label(lang: Language, label: &str) -> String {
    let base = strings(lang).footnote_backref;
    format!("{base} {label}")
}

pub fn footnote_ref_label(lang: Language, label: &str) -> String {
    match lang {
        Language::Zh => format!("脚注 {label}"),
        Language::En => format!("Footnote {label}"),
    }
}

pub fn footnote_missing_def_tooltip(lang: Language, label: &str) -> String {
    match lang {
        Language::Zh => format!("缺少脚注定义 [^{label}]"),
        Language::En => format!("Missing footnote definition [^{label}]"),
    }
}

pub fn footnote_unreferenced_label(lang: Language, label: &str) -> String {
    match lang {
        Language::Zh => format!("正文中未引用脚注 [^{label}]"),
        Language::En => format!("Footnote [^{label}] has no inline reference"),
    }
}

pub fn footnote_def_not_found_notice(lang: Language, label: &str) -> String {
    match lang {
        Language::Zh => format!("未找到脚注 [^{label}] 的定义。"),
        Language::En => format!("Footnote definition [^{label}] was not found."),
    }
}

pub fn attachment_subfolder_sanitized(lang: Language, sanitized: &str) -> String {
    match lang {
        Language::Zh => format!("子文件夹路径无效，已重置为「{sanitized}」。"),
        Language::En => format!("Invalid subfolder path; reset to \"{sanitized}\"."),
    }
}

pub fn tags_scan_complete(lang: Language, unique_tags: usize) -> String {
    match lang {
        Language::Zh => {
            if unique_tags == 0 {
                "标签已更新，未找到标签".to_owned()
            } else {
                format!("标签已更新，共 {unique_tags} 个标签")
            }
        }
        Language::En => match unique_tags {
            0 => "Tags updated: no tags found".to_owned(),
            1 => "Tags updated: 1 tag".to_owned(),
            n => format!("Tags updated: {n} tags"),
        },
    }
}

pub fn footnote_ref_not_found_notice(lang: Language, label: &str) -> String {
    match lang {
        Language::Zh => format!("正文中未找到脚注 [^{label}] 的引用。"),
        Language::En => format!("No inline reference to footnote [^{label}] was found."),
    }
}

pub fn table_label(lang: Language, rows: usize, cols: usize) -> String {
    match lang {
        Language::Zh => format!("表格，{rows}行{cols}列"),
        Language::En => format!("Table, {rows} rows, {cols} columns"),
    }
}
pub fn table_cell_label(
    lang: Language,
    row: usize,
    col: usize,
    is_header: bool,
    column_header: Option<&str>,
) -> String {
    let header_text = column_header.map(str::trim).filter(|s| !s.is_empty());
    if is_header {
        match (lang, header_text) {
            (Language::Zh, Some(header)) => format!("列标题，第{col}列：{header}"),
            (Language::Zh, None) => format!("列标题，第{col}列"),
            (Language::En, Some(header)) => format!("Column header, column {col}: {header}"),
            (Language::En, None) => format!("Column header, column {col}"),
        }
    } else {
        match (lang, header_text) {
            (Language::Zh, Some(header)) => format!("第{row}行，{header}（第{col}列）"),
            (Language::Zh, None) => format!("表格第{row}行第{col}列"),
            (Language::En, Some(header)) => format!("Row {row}, {header}, column {col}"),
            (Language::En, None) => format!("Table row {row}, column {col}"),
        }
    }
}

pub fn table_column_header(lang: Language, col: usize) -> String {
    match lang {
        Language::Zh => format!("列 {col}"),
        Language::En => format!("Column {col}"),
    }
}

fn display_file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

pub fn app_error_message(lang: Language, error: &AppError) -> String {
    match error {
        AppError::ReadFile {
            path,
            kind,
            is_reload,
            ..
        } => {
            let name = display_file_name(path);
            match (lang, kind, *is_reload) {
                (Language::Zh, ErrorKind::NotFound, true) => {
                    format!("无法重新加载“{name}”，文件可能已被移动或删除。")
                }
                (Language::Zh, ErrorKind::NotFound, false) => {
                    format!("找不到“{name}”，文件可能已被移动或删除。")
                }
                (Language::En, ErrorKind::NotFound, true) => {
                    format!("Could not reload \"{name}\". The file may have been moved or deleted.")
                }
                (Language::En, ErrorKind::NotFound, false) => {
                    format!("Could not find \"{name}\". The file may have been moved or deleted.")
                }
                (Language::Zh, ErrorKind::PermissionDenied, _) => {
                    format!("没有权限读取“{name}”。")
                }
                (Language::En, ErrorKind::PermissionDenied, _) => {
                    format!("Permission denied while reading \"{name}\".")
                }
                (Language::Zh, ErrorKind::InvalidData, _) => {
                    format!("“{name}”不是有效的 UTF-8 文本文件，无法打开。")
                }
                (Language::En, ErrorKind::InvalidData, _) => {
                    format!("\"{name}\" is not a valid UTF-8 text file and could not be opened.")
                }
                (Language::Zh, ErrorKind::IsADirectory, _) => {
                    format!("“{name}”是文件夹，请选择具体的 Markdown 文件。")
                }
                (Language::En, ErrorKind::IsADirectory, _) => {
                    format!("\"{name}\" is a folder. Choose a Markdown file to open.")
                }
                (Language::Zh, _, true) => {
                    format!("无法从磁盘重新加载“{name}”。")
                }
                (Language::Zh, _, false) => {
                    format!("无法读取“{name}”。")
                }
                (Language::En, _, true) => {
                    format!("Could not reload \"{name}\" from disk.")
                }
                (Language::En, _, false) => {
                    format!("Could not read \"{name}\".")
                }
            }
        }
        AppError::SaveFile { path, kind, .. } => {
            let name = display_file_name(path);
            match (lang, kind) {
                (Language::Zh, ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem) => {
                    format!("无法保存“{name}”，当前位置为只读或没有写入权限。")
                }
                (Language::En, ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem) => {
                    format!(
                        "Could not save \"{name}\". The location is read-only or permission was denied."
                    )
                }
                (Language::Zh, ErrorKind::NotFound) => {
                    format!("无法保存“{name}”，目标文件夹不存在。")
                }
                (Language::En, ErrorKind::NotFound) => {
                    format!("Could not save \"{name}\". The target folder no longer exists.")
                }
                (Language::Zh, ErrorKind::StorageFull | ErrorKind::WriteZero) => {
                    format!("无法保存“{name}”，磁盘空间不足。")
                }
                (Language::En, ErrorKind::StorageFull | ErrorKind::WriteZero) => {
                    format!("Could not save \"{name}\". Not enough disk space.")
                }
                (Language::Zh, ErrorKind::IsADirectory) => {
                    format!("无法保存“{name}”，目标路径是一个文件夹。")
                }
                (Language::En, ErrorKind::IsADirectory) => {
                    format!("Could not save \"{name}\". The destination is a folder.")
                }
                (Language::Zh, _) => {
                    format!("无法保存“{name}”，请重试或另存到其他位置。")
                }
                (Language::En, _) => {
                    format!("Could not save \"{name}\". Try again or save to another location.")
                }
            }
        }
        AppError::OpenDialog { .. } => match lang {
            Language::Zh => "无法打开文件对话框。".to_owned(),
            Language::En => "Could not open the file dialog.".to_owned(),
        },
        AppError::SaveDialog { .. } => match lang {
            Language::Zh => "无法打开保存对话框。".to_owned(),
            Language::En => "Could not open the save dialog.".to_owned(),
        },
        AppError::SaveClipboardImage { kind, .. } => match (lang, kind) {
            (Language::Zh, ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem) => {
                "无法保存剪贴板图片，文档所在文件夹没有写入权限。".to_owned()
            }
            (Language::En, ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem) => {
                "Could not save the clipboard image. The document folder is not writable."
                    .to_owned()
            }
            (Language::Zh, ErrorKind::StorageFull | ErrorKind::WriteZero) => {
                "无法保存剪贴板图片，磁盘空间不足。".to_owned()
            }
            (Language::En, ErrorKind::StorageFull | ErrorKind::WriteZero) => {
                "Could not save the clipboard image. Not enough disk space.".to_owned()
            }
            (Language::Zh, _) => "无法保存剪贴板图片，请确认文档所在文件夹可写。".to_owned(),
            (Language::En, _) => {
                "Could not save the clipboard image. Check that the document folder is writable."
                    .to_owned()
            }
        },
        AppError::CreateFile { kind, .. } => match (lang, kind) {
            (Language::Zh, ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem) => {
                "无法新建文件，当前文件夹为只读或没有写入权限。".to_owned()
            }
            (Language::En, ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem) => {
                "Could not create a new file. The folder is read-only or permission was denied."
                    .to_owned()
            }
            (Language::Zh, ErrorKind::NotFound) => "无法新建文件，目标文件夹不存在。".to_owned(),
            (Language::En, ErrorKind::NotFound) => {
                "Could not create a new file. The target folder no longer exists.".to_owned()
            }
            (Language::Zh, ErrorKind::StorageFull | ErrorKind::WriteZero) => {
                "无法新建文件，磁盘空间不足。".to_owned()
            }
            (Language::En, ErrorKind::StorageFull | ErrorKind::WriteZero) => {
                "Could not create a new file. Not enough disk space.".to_owned()
            }
            (Language::Zh, _) => "无法在当前文件夹新建文件，请重试。".to_owned(),
            (Language::En, _) => {
                "Could not create a new file in this folder. Please try again.".to_owned()
            }
        },
        AppError::OpenFolder { path, kind, .. } => {
            let name = display_file_name(path);
            match (lang, kind) {
                (Language::Zh, ErrorKind::NotFound) => {
                    format!("找不到文件夹“{name}”，它可能已被移动或删除，已从最近列表中移除。")
                }
                (Language::En, ErrorKind::NotFound) => {
                    format!(
                        "Could not find folder \"{name}\". It may have been moved or deleted, and was removed from recent folders."
                    )
                }
                (Language::Zh, ErrorKind::PermissionDenied) => {
                    format!("没有权限读取文件夹“{name}”，已从最近列表中移除。")
                }
                (Language::En, ErrorKind::PermissionDenied) => {
                    format!(
                        "Permission denied while opening folder \"{name}\". It was removed from recent folders."
                    )
                }
                (Language::Zh, _) => {
                    format!("无法打开文件夹“{name}”，已从最近列表中移除。")
                }
                (Language::En, _) => {
                    format!("Could not open folder \"{name}\". It was removed from recent folders.")
                }
            }
        }
        AppError::DropImageRequiresOpenDoc => strings(lang).drop_image_open_doc_first.to_owned(),
        AppError::DropMixedImagesSkipped => strings(lang).drop_mixed_images_skipped.to_owned(),
        AppError::PasteImageTargetGone { .. } => strings(lang).paste_image_target_gone.to_owned(),
        AppError::ExportDocument {
            path,
            error,
            fallback_html_path,
            ..
        } => {
            let base = error.localized_message(lang, path);
            match fallback_html_path {
                Some(fallback_path) => {
                    let fb_name = display_file_name(fallback_path);
                    match lang {
                        Language::Zh => {
                            format!(
                                "{base}。已生成可打印 HTML（{fb_name}），可重试导出 PDF 或打开可打印 HTML。"
                            )
                        }
                        Language::En => {
                            format!(
                                "{base}. Saved print-ready HTML ({fb_name}) — retry PDF export or open the print-ready HTML."
                            )
                        }
                    }
                }
                None => base,
            }
        }
        AppError::AutoSaveConflict { path, .. } => {
            error_auto_save_conflict(lang, &display_file_name(path))
        }
        AppError::FileTreeOp { op, path, kind, .. } => {
            let name = display_file_name(path);
            use crate::folder_tree::FileTreeOpKind;
            match (lang, op, kind) {
                (Language::Zh, FileTreeOpKind::CreateFile, ErrorKind::AlreadyExists) => {
                    format!("无法创建「{name}」，同名文件或文件夹已存在。")
                }
                (Language::En, FileTreeOpKind::CreateFile, ErrorKind::AlreadyExists) => {
                    format!("Could not create \"{name}\": an item with that name already exists.")
                }
                (Language::Zh, FileTreeOpKind::CreateFile, _) => {
                    format!("无法创建文件「{name}」。")
                }
                (Language::En, FileTreeOpKind::CreateFile, _) => {
                    format!("Could not create file \"{name}\".")
                }
                (Language::Zh, FileTreeOpKind::CreateFolder, ErrorKind::AlreadyExists) => {
                    format!("无法创建文件夹「{name}」，同名项目已存在。")
                }
                (Language::En, FileTreeOpKind::CreateFolder, ErrorKind::AlreadyExists) => {
                    format!(
                        "Could not create folder \"{name}\": an item with that name already exists."
                    )
                }
                (Language::Zh, FileTreeOpKind::CreateFolder, _) => {
                    format!("无法创建文件夹「{name}」。")
                }
                (Language::En, FileTreeOpKind::CreateFolder, _) => {
                    format!("Could not create folder \"{name}\".")
                }
                (Language::Zh, FileTreeOpKind::Rename, ErrorKind::AlreadyExists) => {
                    format!("无法重命名「{name}」，目标名称已存在。")
                }
                (Language::En, FileTreeOpKind::Rename, ErrorKind::AlreadyExists) => {
                    format!("Could not rename \"{name}\": target name already exists.")
                }
                (Language::Zh, FileTreeOpKind::Rename, _) => {
                    format!("无法重命名「{name}」。")
                }
                (Language::En, FileTreeOpKind::Rename, _) => {
                    format!("Could not rename \"{name}\".")
                }
                (Language::Zh, FileTreeOpKind::Duplicate, _) => {
                    format!("无法创建「{name}」的副本。")
                }
                (Language::En, FileTreeOpKind::Duplicate, _) => {
                    format!("Could not duplicate \"{name}\".")
                }
                (Language::Zh, FileTreeOpKind::Trash, _) => {
                    format!("无法将「{name}」移至回收站。")
                }
                (Language::En, FileTreeOpKind::Trash, _) => {
                    format!("Could not move \"{name}\" to Trash.")
                }
                (Language::Zh, FileTreeOpKind::PermanentDelete, _) => {
                    format!("无法永久删除「{name}」。")
                }
                (Language::En, FileTreeOpKind::PermanentDelete, _) => {
                    format!("Could not permanently delete \"{name}\".")
                }
                (Language::Zh, FileTreeOpKind::Reveal, _) => {
                    format!("无法在系统文件管理器中显示「{name}」。")
                }
                (Language::En, FileTreeOpKind::Reveal, _) => {
                    format!("Could not reveal \"{name}\" in the file manager.")
                }
            }
        }
    }
}

pub(crate) fn file_name_validation_message(
    lang: Language,
    err: crate::folder_tree::FileNameValidationError,
) -> &'static str {
    use crate::folder_tree::FileNameValidationError;
    match (lang, err) {
        (Language::Zh, FileNameValidationError::Empty) => "名称不能为空。",
        (Language::En, FileNameValidationError::Empty) => "Name cannot be empty.",
        (Language::Zh, FileNameValidationError::PathSeparator) => {
            "名称不能包含路径分隔符（/ 或 \\）。"
        }
        (Language::En, FileNameValidationError::PathSeparator) => {
            "Name cannot contain path separators (/ or \\)."
        }
        (Language::Zh, FileNameValidationError::DotSegment) => "名称不能为 . 或 ..。",
        (Language::En, FileNameValidationError::DotSegment) => "Name cannot be . or ..",
        (Language::Zh, FileNameValidationError::IllegalChar) => {
            "名称包含不受支持的字符（< > : \" | ? * 或控制字符）。"
        }
        (Language::En, FileNameValidationError::IllegalChar) => {
            "Name contains unsupported characters (< > : \" | ? * or control characters)."
        }
        (Language::Zh, FileNameValidationError::ReservedName) => "该名称为系统保留名称。",
        (Language::En, FileNameValidationError::ReservedName) => {
            "This name is reserved by the operating system."
        }
        (Language::Zh, FileNameValidationError::TrailingDotOrSpace) => "名称不能以句点或空格结尾。",
        (Language::En, FileNameValidationError::TrailingDotOrSpace) => {
            "Name cannot end with a dot or space."
        }
        (Language::Zh, FileNameValidationError::AlreadyExists) => "当前目录已存在同名项目。",
        (Language::En, FileNameValidationError::AlreadyExists) => {
            "An item with that name already exists in this folder."
        }
        (Language::Zh, FileNameValidationError::OutsideRoot) => "操作超出当前打开的文件夹范围。",
        (Language::En, FileNameValidationError::OutsideRoot) => {
            "Operation cannot escape the opened folder root."
        }
    }
}

pub(crate) fn file_delete_confirm_description(
    lang: Language,
    name: &str,
    is_dir: bool,
    permanent_fallback: bool,
    dirty_tab_names: &[String],
    fallback_reason: Option<&str>,
) -> String {
    let mut base = match (lang, is_dir, permanent_fallback) {
        (Language::Zh, true, false) => {
            format!("确定要将文件夹「{name}」及其所有内容移至回收站吗？")
        }
        (Language::En, true, false) => {
            format!("Move folder \"{name}\" and all of its contents to Trash?")
        }
        (Language::Zh, false, false) => format!("确定要将文件「{name}」移至回收站吗？"),
        (Language::En, false, false) => format!("Move file \"{name}\" to Trash?"),
        (Language::Zh, true, true) => {
            format!(
                "系统回收站不可用。确定要永久删除文件夹「{name}」及其所有内容吗？此操作无法撤销。"
            )
        }
        (Language::En, true, true) => {
            format!(
                "System Trash is unavailable. Permanently delete folder \"{name}\" and all of its contents? This cannot be undone."
            )
        }
        (Language::Zh, false, true) => {
            format!("系统回收站不可用。确定要永久删除文件「{name}」吗？此操作无法撤销。")
        }
        (Language::En, false, true) => {
            format!(
                "System Trash is unavailable. Permanently delete file \"{name}\"? This cannot be undone."
            )
        }
    };
    if let Some(reason) = fallback_reason.filter(|r| !r.trim().is_empty()) {
        match lang {
            Language::Zh => base.push_str(&format!("\n原因：{reason}")),
            Language::En => base.push_str(&format!("\nReason: {reason}")),
        }
    }
    if !dirty_tab_names.is_empty() {
        let joined = dirty_tab_names.join(", ");
        match lang {
            Language::Zh => base.push_str(&format!(
                "\n注意：以下已打开标签页包含未保存更改，删除后将保留为未命名副本：{joined}"
            )),
            Language::En => base.push_str(&format!(
                "\nWarning: Unsaved open tabs will be kept as untitled copies after deletion: {joined}"
            )),
        }
    }
    base
}

pub fn error_read_folder(lang: Language, err: &str) -> String {
    match lang {
        Language::Zh => format!("无法读取文件夹：{err}"),
        Language::En => format!("Unable to read folder: {err}"),
    }
}

pub fn folder_row_label(lang: Language, name: &str, expanded: bool) -> String {
    let t = strings(lang);
    let state = if expanded {
        t.state_expanded
    } else {
        t.state_collapsed
    };
    match lang {
        Language::Zh => format!("文件夹 {name}（{state}）"),
        Language::En => format!("Folder {name} ({state})"),
    }
}

pub fn file_row_label(lang: Language, name: &str) -> String {
    match lang {
        Language::Zh => format!("打开文件 {name}"),
        Language::En => format!("Open file {name}"),
    }
}

pub fn default_editor_error_message(lang: Language, error: &DefaultEditorError) -> String {
    match (lang, error) {
        (Language::Zh, DefaultEditorError::ResolveExecutable { .. }) => {
            "无法设为默认编辑器：找不到当前程序路径。".to_owned()
        }
        (Language::En, DefaultEditorError::ResolveExecutable { .. }) => {
            "Could not set as default editor: unable to locate the current app executable."
                .to_owned()
        }
        (Language::Zh, DefaultEditorError::InvalidExecutablePath { .. }) => {
            "无法设为默认编辑器：程序路径包含不受支持的字符。".to_owned()
        }
        (Language::En, DefaultEditorError::InvalidExecutablePath { .. }) => {
            "Could not set as default editor: the app path contains unsupported characters."
                .to_owned()
        }
        (Language::Zh, DefaultEditorError::DesktopDirectoryUnavailable) => {
            "无法设为默认编辑器：找不到系统的桌面应用目录。".to_owned()
        }
        (Language::En, DefaultEditorError::DesktopDirectoryUnavailable) => {
            "Could not set as default editor: the system applications folder is unavailable."
                .to_owned()
        }
        (
            Language::Zh,
            DefaultEditorError::WriteDesktopEntry {
                kind: ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem,
                ..
            },
        ) => "无法设为默认编辑器：没有权限写入桌面应用配置。".to_owned(),
        (
            Language::En,
            DefaultEditorError::WriteDesktopEntry {
                kind: ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem,
                ..
            },
        ) => "Could not set as default editor: permission denied while writing the desktop entry."
            .to_owned(),
        (Language::Zh, DefaultEditorError::WriteDesktopEntry { .. }) => {
            "无法设为默认编辑器：写入桌面应用配置失败。".to_owned()
        }
        (Language::En, DefaultEditorError::WriteDesktopEntry { .. }) => {
            "Could not set as default editor: failed to write the desktop entry.".to_owned()
        }
        (Language::Zh, DefaultEditorError::CommandFailed { .. }) => {
            "无法设为默认编辑器：系统文件关联工具执行失败。".to_owned()
        }
        (Language::En, DefaultEditorError::CommandFailed { .. }) => {
            "Could not set as default editor: the system file association tool failed.".to_owned()
        }
        (Language::Zh, DefaultEditorError::RegistryWrite { .. }) => {
            "无法设为默认编辑器：写入系统文件关联注册表失败。".to_owned()
        }
        (Language::En, DefaultEditorError::RegistryWrite { .. }) => {
            "Could not set as default editor: failed to register file associations in Windows."
                .to_owned()
        }
        (Language::Zh, DefaultEditorError::OpenSystemSettings { .. }) => {
            "无法打开系统“默认应用”设置，请手动在系统设置中更改。".to_owned()
        }
        (Language::En, DefaultEditorError::OpenSystemSettings { .. }) => {
            "Could not open Windows Default Apps settings. Please update it in System Settings."
                .to_owned()
        }
        (Language::Zh, DefaultEditorError::LaunchServices { .. }) => {
            "无法设为默认编辑器：系统未能更新 Markdown 文件关联。".to_owned()
        }
        (Language::En, DefaultEditorError::LaunchServices { .. }) => {
            "Could not set as default editor: macOS could not update Markdown file associations."
                .to_owned()
        }
    }
}

pub fn error_export_write_file(lang: Language, name: &str) -> String {
    match lang {
        Language::Zh => format!("无法导出 {name}"),
        Language::En => format!("Failed to export {name}"),
    }
}

pub fn error_export_browser_launch(lang: Language) -> String {
    match lang {
        Language::Zh => "无法启动浏览器以生成 PDF".to_owned(),
        Language::En => "Failed to launch browser for PDF export".to_owned(),
    }
}

pub fn error_export_browser_failed(lang: Language) -> String {
    match lang {
        Language::Zh => "PDF 导出失败（浏览器退出异常）".to_owned(),
        Language::En => "PDF export failed (browser exited with error)".to_owned(),
    }
}

pub fn error_export_browser_timeout(lang: Language) -> String {
    match lang {
        Language::Zh => "PDF 导出超时：浏览器进程未在限定时间内完成".to_owned(),
        Language::En => "PDF export timed out waiting for the browser process".to_owned(),
    }
}

pub fn error_export_empty_output(lang: Language, name: &str) -> String {
    match lang {
        Language::Zh => format!("PDF 导出失败：未能生成有效的 {name}"),
        Language::En => format!("PDF export failed: did not produce a valid {name}"),
    }
}

pub fn theme_preset_name(lang: Language, preset: ThemePreset) -> &'static str {
    let t = strings(lang);
    match preset {
        ThemePreset::Light => t.theme_light,
        ThemePreset::Dark => t.theme_dark,
        ThemePreset::Sepia => t.theme_sepia,
        ThemePreset::Nord => t.theme_nord,
        ThemePreset::SolarizedLight => t.theme_solarized_light,
        ThemePreset::SolarizedDark => t.theme_solarized_dark,
    }
}

pub fn export_css_fallback_notice(lang: Language, fallback: &ExportCssFallback) -> String {
    let file_label = |path: &Path| {
        path.file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| path.display().to_string())
    };
    match (lang, fallback) {
        (Language::Zh, ExportCssFallback::Missing { path }) => format!(
            "未找到自定义 CSS（{}），已回退至内置主题样式。",
            file_label(path)
        ),
        (Language::En, ExportCssFallback::Missing { path }) => format!(
            "Custom CSS ({}) was not found; fell back to the built-in theme.",
            file_label(path)
        ),
        (Language::Zh, ExportCssFallback::TooLarge { path, max_bytes }) => format!(
            "自定义 CSS（{}）超过 {} KiB 上限，已回退至内置主题样式。",
            file_label(path),
            max_bytes / 1024
        ),
        (Language::En, ExportCssFallback::TooLarge { path, max_bytes }) => format!(
            "Custom CSS ({}) exceeds the {} KiB limit; fell back to the built-in theme.",
            file_label(path),
            max_bytes / 1024
        ),
        (Language::Zh, ExportCssFallback::Unreadable { path, error }) => format!(
            "无法读取自定义 CSS（{}：{error}），已回退至内置主题样式。",
            file_label(path)
        ),
        (Language::En, ExportCssFallback::Unreadable { path, error }) => format!(
            "Could not read custom CSS ({}: {error}); fell back to the built-in theme.",
            file_label(path)
        ),
    }
}

pub(crate) fn export_in_progress_message(
    lang: Language,
    format: crate::export::ExportFormat,
    name: &str,
) -> String {
    match (lang, format) {
        (Language::Zh, crate::export::ExportFormat::Html) => format!("正在导出 HTML 至 {name}…"),
        (Language::Zh, crate::export::ExportFormat::Pdf) => format!("正在导出 PDF 至 {name}…"),
        (Language::En, crate::export::ExportFormat::Html) => format!("Exporting HTML to {name}…"),
        (Language::En, crate::export::ExportFormat::Pdf) => format!("Exporting PDF to {name}…"),
    }
}

pub(crate) fn print_in_progress_message(lang: Language, name: &str) -> String {
    match lang {
        Language::Zh => format!("正在准备打印视图（{name}）…"),
        Language::En => format!("Preparing print view ({name})…"),
    }
}

pub fn export_succeeded_message(lang: Language, name: &str) -> String {
    match lang {
        Language::Zh => format!("已导出至 {name}"),
        Language::En => format!("Exported to {name}"),
    }
}

pub fn export_pdf_fallback_message(lang: Language, name: &str) -> String {
    match lang {
        Language::Zh => format!(
            "未检测到 Chrome、Edge 或 Chromium，已生成可打印 HTML（{name}）。可在系统浏览器中打开并打印为 PDF。"
        ),
        Language::En => format!(
            "No Chrome, Edge, or Chromium browser found. Generated print-ready HTML ({name}) — open it in your browser to save as PDF."
        ),
    }
}

pub fn print_ready_message(lang: Language, name: &str) -> String {
    match lang {
        Language::Zh => {
            format!("已在浏览器中打开打印视图（{name}）。如未自动打开，可点击“在浏览器中打开”。")
        }
        Language::En => format!(
            "Opened print view ({name}) in your browser. Click \"Open in Browser\" if it did not open automatically."
        ),
    }
}

pub fn update_error_message(lang: Language, error: &UpdateError) -> String {
    match (lang, error) {
        (Language::Zh, UpdateError::Cancelled) => "已取消更新。".to_owned(),
        (Language::En, UpdateError::Cancelled) => "The update was cancelled.".to_owned(),
        (Language::Zh, UpdateError::Network { .. }) => {
            "下载更新失败，请检查网络连接后重试。".to_owned()
        }
        (Language::En, UpdateError::Network { .. }) => {
            "Could not download the update. Check your internet connection and try again."
                .to_owned()
        }
        (Language::Zh, UpdateError::InvalidUrl { .. }) => {
            "更新地址无效或不受信任，已中止本次更新。".to_owned()
        }
        (Language::En, UpdateError::InvalidUrl { .. }) => {
            "The update download URL is invalid or untrusted, so the update was stopped.".to_owned()
        }
        (Language::Zh, UpdateError::ChecksumMismatch { .. }) => {
            "更新包完整性校验失败，请重试或前往发布页手动下载。".to_owned()
        }
        (Language::En, UpdateError::ChecksumMismatch { .. }) => {
            "The update failed integrity verification. Retry or download it from the release page."
                .to_owned()
        }
        (Language::Zh, UpdateError::ArchiveInvalid { .. }) => {
            "更新安装包损坏或格式不受支持，请重试或手动下载。".to_owned()
        }
        (Language::En, UpdateError::ArchiveInvalid { .. }) => {
            "The update package is corrupted or unsupported. Retry or download it manually."
                .to_owned()
        }
        (Language::Zh, UpdateError::StagingFailed { .. }) => {
            "无法准备临时更新目录，请检查磁盘空间和文件夹权限。".to_owned()
        }
        (Language::En, UpdateError::StagingFailed { .. }) => {
            "Could not prepare the temporary update folder. Check disk space and permissions."
                .to_owned()
        }
        (Language::Zh, UpdateError::ResolveExecutable) => {
            "无法定位当前程序文件，无法自动应用更新。".to_owned()
        }
        (Language::En, UpdateError::ResolveExecutable) => {
            "Could not locate the current app executable to apply the update.".to_owned()
        }
        (Language::Zh, UpdateError::InstallFailed { .. }) => {
            "应用更新失败，请确认程序目录可写且磁盘空间充足。".to_owned()
        }
        (Language::En, UpdateError::InstallFailed { .. }) => {
            "Could not install the update. Check that the app folder is writable and has free space."
                .to_owned()
        }
        (Language::Zh, UpdateError::RestartFailed { .. }) => {
            "更新重启流程失败，请重试或手动重启应用。".to_owned()
        }
        (Language::En, UpdateError::RestartFailed { .. }) => {
            "Could not restart to finish the update. Please retry or restart the app manually."
                .to_owned()
        }
        (Language::Zh, UpdateError::Other { .. }) => {
            "更新过程中发生错误，请重试或前往发布页下载。".to_owned()
        }
        (Language::En, UpdateError::Other { .. }) => {
            "An error occurred while updating. Retry or download from the release page.".to_owned()
        }
    }
}

pub fn error_save_config(lang: Language) -> String {
    match lang {
        Language::Zh => "无法保存设置".to_owned(),
        Language::En => "Failed to save settings".to_owned(),
    }
}

pub fn warning_corrupt_config(lang: Language, backup_path: Option<&Path>) -> String {
    match (lang, backup_path) {
        (Language::Zh, Some(path)) => {
            format!("配置文件已损坏，已备份至 {} 并加载默认设置", path.display())
        }
        (Language::Zh, None) => "配置文件已损坏，已加载默认设置".to_owned(),
        (Language::En, Some(path)) => format!(
            "Settings file was corrupted; backed up to {} and loaded defaults",
            path.display()
        ),
        (Language::En, None) => "Settings file was corrupted; loaded defaults".to_owned(),
    }
}

pub fn warning_unreadable_config(lang: Language, backup_path: Option<&Path>) -> String {
    match (lang, backup_path) {
        (Language::Zh, Some(path)) => format!(
            "无法读取配置文件，已备份至 {} 并加载默认设置",
            path.display()
        ),
        (Language::Zh, None) => "无法读取配置文件，已加载默认设置".to_owned(),
        (Language::En, Some(path)) => format!(
            "Settings file could not be read; backed up to {} and loaded defaults",
            path.display()
        ),
        (Language::En, None) => "Settings file could not be read; loaded defaults".to_owned(),
    }
}

pub fn update_available_tooltip(lang: Language, version: &str) -> String {
    match lang {
        Language::Zh => format!("有新版本 v{version}"),
        Language::En => format!("Update available: v{version}"),
    }
}

pub fn update_downloading_tooltip(lang: Language, pct: u32) -> String {
    match lang {
        Language::Zh => format!("正在更新 {pct}%"),
        Language::En => format!("Updating {pct}%"),
    }
}

pub fn update_ready_tooltip(lang: Language, version: &str) -> String {
    match lang {
        Language::Zh => format!("v{version} 已就绪，点击重启"),
        Language::En => format!("v{version} ready — click to restart"),
    }
}

pub fn update_restart_prompt(lang: Language, version: &str) -> String {
    match lang {
        Language::Zh => format!("v{version} 已下载完成，是否立即重启以应用更新？"),
        Language::En => format!("v{version} is ready. Restart now to apply the update?"),
    }
}

pub fn update_restarting_tooltip(lang: Language, version: &str) -> String {
    match lang {
        Language::Zh => format!("正在重启以应用 v{version}…"),
        Language::En => format!("Restarting to apply v{version}…"),
    }
}

pub fn update_restarting_prompt(lang: Language, version: &str) -> String {
    match lang {
        Language::Zh => format!("正在应用 v{version} 并重启，请稍候…"),
        Language::En => format!("Applying v{version} and restarting…"),
    }
}

pub fn changelog_updated_title(lang: Language, version: &str) -> String {
    match lang {
        Language::Zh => format!("已更新至 v{version}"),
        Language::En => format!("Updated to v{version}"),
    }
}

pub fn unsaved_confirm_description(lang: Language, names: &[String]) -> String {
    match (lang, names) {
        (Language::Zh, [single]) => format!("“{single}”有未保存的更改。如果关闭，更改将会丢失。"),
        (Language::En, [single]) => {
            format!(
                "Do you want to save the changes made to \"{single}\"? Your changes will be lost if you don't save them."
            )
        }
        (Language::Zh, many) => format!(
            "有 {} 个文档包含未保存的更改（{}）。如果关闭，这些更改将会丢失。",
            many.len(),
            many.join("、")
        ),
        (Language::En, many) => format!(
            "Save changes to {} documents ({}) before closing? Your changes will be lost if you don't save them.",
            many.len(),
            many.join(", ")
        ),
    }
}

pub fn reload_confirm_description(lang: Language, name: &str) -> String {
    match lang {
        Language::Zh => format!("“{name}”有未保存的更改。从磁盘重新加载将会丢失这些更改。"),
        Language::En => {
            format!("\"{name}\" has unsaved changes. Reloading from disk will discard them.")
        }
    }
}

pub fn save_conflict_description(lang: Language, name: &str) -> String {
    match lang {
        Language::Zh => format!(
            "“{name}”在磁盘上已被其他程序修改。直接覆盖会丢失磁盘上的最新更改，请选择覆盖、从磁盘重新加载或另存为新文件。"
        ),
        Language::En => format!(
            "\"{name}\" has been modified on disk by another program. Overwriting will replace those changes. Choose to overwrite, reload from disk, or save to a different file."
        ),
    }
}

pub fn save_conflict_diff_skipped_lines(lang: Language, count: usize) -> String {
    match lang {
        Language::Zh => format!("··· 省略 {count} 行未更改内容 ···"),
        Language::En => format!("··· {count} unchanged lines ···"),
    }
}

pub fn detached_duplicate_notice(lang: Language, name: &str) -> String {
    match lang {
        Language::Zh => format!(
            "另一个标签页已另存为“{name}”。为保护未保存的更改，当前标签页已转为未命名副本。"
        ),
        Language::En => format!(
            "Another tab saved over \"{name}\". This tab was detached as an unsaved copy to keep your edits."
        ),
    }
}

pub fn shortcut_instructions(lang: Language) -> &'static str {
    shortcut_instructions_on(lang, KeyPlatform::current())
}

pub fn shortcut_instructions_on(lang: Language, platform: KeyPlatform) -> &'static str {
    match (lang, platform == KeyPlatform::Mac) {
        (Language::Zh, true) => {
            "快捷键需包含 Cmd、Ctrl 或 Option 修饰键，或使用 F1–F24；录制时按 Backspace / Delete 清除，按 Esc 或 Tab 取消。"
        }
        (Language::Zh, false) => {
            "快捷键需包含 Ctrl 或 Alt 修饰键，或使用 F1–F24；录制时按 Backspace / Delete 清除，按 Esc 或 Tab 取消。"
        }
        (Language::En, true) => {
            "Shortcuts require Cmd, Ctrl, or Option with a key, or F1–F24. Press Backspace or Delete to clear, or Escape or Tab to cancel."
        }
        (Language::En, false) => {
            "Shortcuts require Ctrl or Alt with a key, or F1–F24. Press Backspace or Delete to clear, or Escape or Tab to cancel."
        }
    }
}

pub fn shortcut_conflict_message(lang: Language, other_label: &str) -> String {
    match lang {
        Language::Zh => format!("该快捷键已被「{other_label}」占用"),
        Language::En => format!("Already assigned to {other_label}"),
    }
}

pub fn shortcut_invalid_key_message(lang: Language, action_label: &str) -> String {
    shortcut_invalid_key_message_on(lang, action_label, KeyPlatform::current())
}

pub fn shortcut_invalid_key_message_on(
    lang: Language,
    action_label: &str,
    platform: KeyPlatform,
) -> String {
    match (lang, platform == KeyPlatform::Mac) {
        (Language::Zh, true) => {
            format!(
                "「{action_label}」的快捷键无效：请配合 Cmd、Ctrl 或 Option 按下按键，或使用 F1–F24"
            )
        }
        (Language::Zh, false) => {
            format!("「{action_label}」的快捷键无效：请配合 Ctrl 或 Alt 按下按键，或使用 F1–F24")
        }
        (Language::En, true) => {
            format!(
                "Invalid shortcut for {action_label}: use Cmd, Ctrl, or Option with a key, or F1–F24"
            )
        }
        (Language::En, false) => {
            format!("Invalid shortcut for {action_label}: use Ctrl or Alt with a key, or F1–F24")
        }
    }
}

pub fn shortcut_clear_label(lang: Language, action_label: &str) -> String {
    match lang {
        Language::Zh => format!("清除「{action_label}」快捷键"),
        Language::En => format!("Clear shortcut for {action_label}"),
    }
}

pub fn shortcut_reset_label(lang: Language, action_label: &str) -> String {
    let t = strings(lang);
    match lang {
        Language::Zh => format!("{}「{action_label}」快捷键", t.shortcut_reset),
        Language::En => format!("{} shortcut for {action_label}", t.shortcut_reset),
    }
}

pub fn save_unsaved_label(lang: Language) -> String {
    let t = strings(lang);
    match lang {
        Language::Zh => format!("{}（{}）", t.shortcut_save, t.tab_attention),
        Language::En => format!("{} ({})", t.shortcut_save, t.tab_attention),
    }
}

pub fn nested_list_level_label(lang: Language, base: &str, level: u8) -> String {
    let depth = u32::from(level) + 1;
    match lang {
        Language::Zh => format!("{base}，第 {depth} 级"),
        Language::En => format!("{base}, level {depth}"),
    }
}

pub fn code_block_card_label(lang: Language, language: Option<&str>, is_mermaid: bool) -> String {
    let t = strings(lang);
    if is_mermaid {
        return match lang {
            Language::Zh => format!("{}{}", t.edit, t.slash_mermaid),
            Language::En => format!("{} {}", t.edit, t.slash_mermaid),
        };
    }
    match language.map(str::trim).filter(|l| !l.is_empty()) {
        Some(code_lang) => match lang {
            Language::Zh => format!("{} {code_lang} {}", t.edit, t.slash_code_block),
            Language::En => format!("{} {code_lang} {}", t.edit, t.slash_code_block),
        },
        None => t.edit_code_block.to_owned(),
    }
}

pub fn image_card_label(lang: Language, alt: &str, url: &str) -> String {
    let t = strings(lang);
    let trimmed_alt = alt.trim();
    let trimmed_url = url.trim();
    let descriptor = if !trimmed_alt.is_empty() {
        Some(trimmed_alt)
    } else if !trimmed_url.is_empty() {
        Some(trimmed_url)
    } else {
        None
    };
    match descriptor {
        Some(desc) => match lang {
            Language::Zh => format!("{}{}：{desc}", t.edit, t.image_generic),
            Language::En => format!("{} {}: {desc}", t.edit, t.image_generic),
        },
        None => match lang {
            Language::Zh => format!("{}{}", t.edit, t.image_generic),
            Language::En => format!("{} {}", t.edit, t.image_generic),
        },
    }
}

pub(crate) fn image_load_error_message(lang: Language, err: &ImageLoadError) -> String {
    match (lang, err) {
        (Language::Zh, ImageLoadError::EmptySource) => "图片地址为空。".to_owned(),
        (Language::En, ImageLoadError::EmptySource) => "Image source URL is empty.".to_owned(),
        (Language::Zh, ImageLoadError::HttpsRequired) => "远程图片仅支持 HTTPS 链接。".to_owned(),
        (Language::En, ImageLoadError::HttpsRequired) => {
            "Only HTTPS remote images are allowed.".to_owned()
        }
        (Language::Zh, ImageLoadError::UnsupportedScheme(scheme)) => {
            format!("不支持的图片链接协议：{scheme}")
        }
        (Language::En, ImageLoadError::UnsupportedScheme(scheme)) => {
            format!("Unsupported image URL scheme: {scheme}")
        }
        (Language::Zh, ImageLoadError::CredentialsInUrl) => {
            "远程图片链接不能包含用户名或密码。".to_owned()
        }
        (Language::En, ImageLoadError::CredentialsInUrl) => {
            "Remote image URL must not contain credentials.".to_owned()
        }
        (Language::Zh, ImageLoadError::InvalidUrl(_)) => "图片链接格式无效。".to_owned(),
        (Language::En, ImageLoadError::InvalidUrl(_)) => "Invalid image URL.".to_owned(),
        (Language::Zh, ImageLoadError::BlockedHost(_)) => {
            "出于安全限制，已阻止访问非公网图片地址。".to_owned()
        }
        (Language::En, ImageLoadError::BlockedHost(_)) => {
            "Blocked non-public remote image host for security.".to_owned()
        }
        (Language::Zh, ImageLoadError::LocalNotFound) => {
            "找不到本地图片文件，请检查路径是否正确。".to_owned()
        }
        (Language::En, ImageLoadError::LocalNotFound) => {
            "Local image file not found. Check the file path.".to_owned()
        }
        (Language::Zh, ImageLoadError::LocalPermissionDenied) => {
            "没有权限读取该本地图片文件。".to_owned()
        }
        (Language::En, ImageLoadError::LocalPermissionDenied) => {
            "Permission denied while reading the local image file.".to_owned()
        }
        (Language::Zh, ImageLoadError::LocalNotAFile) => "指定的图片路径不是文件。".to_owned(),
        (Language::En, ImageLoadError::LocalNotAFile) => {
            "The specified image path is not a file.".to_owned()
        }
        (Language::Zh, ImageLoadError::LocalIo(_)) => "无法读取本地图片文件。".to_owned(),
        (Language::En, ImageLoadError::LocalIo(_)) => {
            "Could not read the local image file.".to_owned()
        }
        (Language::Zh, ImageLoadError::FileTooLarge { max_mb }) => {
            format!("图片大小超出上限（最大 {max_mb} MB）。")
        }
        (Language::En, ImageLoadError::FileTooLarge { max_mb }) => {
            format!("Image exceeds the maximum size limit ({max_mb} MB).")
        }
        (Language::Zh, ImageLoadError::TooManyRedirects { max_redirects }) => {
            format!("加载远程图片时重定向次数过多（最多 {max_redirects} 次）。")
        }
        (Language::En, ImageLoadError::TooManyRedirects { max_redirects }) => {
            format!("Too many redirects while loading remote image (max {max_redirects}).")
        }
        (Language::Zh, ImageLoadError::HttpStatus(code)) => {
            format!("远程图片请求失败（HTTP {code}）。")
        }
        (Language::En, ImageLoadError::HttpStatus(code)) => {
            format!("Remote image request failed (HTTP {code}).")
        }
        (Language::Zh, ImageLoadError::TimedOut) => {
            "加载远程图片超时，请检查网络后重试。".to_owned()
        }
        (Language::En, ImageLoadError::TimedOut) => {
            "Timed out loading remote image. Check your connection and retry.".to_owned()
        }
        (Language::Zh, ImageLoadError::Network(_)) => "网络请求失败，无法下载远程图片。".to_owned(),
        (Language::En, ImageLoadError::Network(_)) => {
            "Network error while fetching remote image.".to_owned()
        }
        (Language::Zh, ImageLoadError::DecodeFailed(_)) => {
            "图片格式不受支持或文件已损坏。".to_owned()
        }
        (Language::En, ImageLoadError::DecodeFailed(_)) => {
            "Unsupported or corrupted image format.".to_owned()
        }
    }
}

pub(crate) fn math_error_summary(lang: Language, offset_1based: usize) -> String {
    match lang {
        Language::Zh => format!(
            "{}（第 {offset_1based} 个字符）",
            strings(lang).math_error_title
        ),
        Language::En => format!(
            "{} at position {offset_1based}",
            strings(lang).math_error_title
        ),
    }
}

pub(crate) fn inline_math_error_description(
    lang: Language,
    offset_1based: usize,
    detail: &str,
) -> String {
    let summary = math_error_summary(lang, offset_1based);
    let hint = strings(lang).math_error_hint;
    if detail.trim().is_empty() {
        format!("{summary}. {hint}")
    } else {
        match lang {
            Language::Zh => format!("{summary}：{detail}。{hint}"),
            Language::En => format!("{summary}: {detail}. {hint}"),
        }
    }
}

pub fn shortcut_conflict_replace_label(lang: Language, owner_label: &str) -> String {
    match lang {
        Language::Zh => format!("替换「{owner_label}」的快捷键"),
        Language::En => format!("Replace shortcut assigned to {owner_label}"),
    }
}

pub fn shortcut_conflict_swap_label(lang: Language, owner_label: &str) -> String {
    match lang {
        Language::Zh => format!("与「{owner_label}」交换快捷键"),
        Language::En => format!("Swap shortcut with {owner_label}"),
    }
}

pub fn shortcut_recording_label(lang: Language, action_label: &str) -> String {
    match lang {
        Language::Zh => format!("{action_label}：正在录制快捷键，按 Esc 或 Tab 取消"),
        Language::En => {
            format!("{action_label}: recording shortcut, press Escape or Tab to cancel")
        }
    }
}

pub fn find_match_status(lang: Language, current: usize, total: usize) -> String {
    match (lang, total) {
        (Language::Zh, 0) => "无匹配项".to_owned(),
        (Language::Zh, _) => format!("第 {current} 项，共 {total} 项匹配"),
        (Language::En, 0) => "No matches".to_owned(),
        (Language::En, 1) => format!("{current} of 1 match"),
        (Language::En, _) => format!("{current} of {total} matches"),
    }
}

pub fn find_replace_feedback(lang: Language, count: usize) -> String {
    match (lang, count) {
        (Language::Zh, n) => format!("已替换 {n} 项"),
        (Language::En, 1) => "Replaced 1 match".to_owned(),
        (Language::En, n) => format!("Replaced {n} matches"),
    }
}

pub(crate) fn find_regex_error(lang: Language, error: &crate::find_replace::RegexError) -> String {
    use crate::find_replace::RegexErrorKind;
    let detail: &str = match (&error.kind, lang) {
        (RegexErrorKind::CompiledTooBig, Language::Zh) => "表达式过大",
        (RegexErrorKind::CompiledTooBig, Language::En) => "pattern is too large",
        (RegexErrorKind::UnclosedGroup, Language::Zh) => "未闭合的分组",
        (RegexErrorKind::UnclosedGroup, Language::En) => "unclosed group",
        (RegexErrorKind::UnopenedGroup, Language::Zh) => "多余的右括号",
        (RegexErrorKind::UnopenedGroup, Language::En) => "unmatched closing parenthesis",
        (RegexErrorKind::UnclosedClass, Language::Zh) => "未闭合的字符类",
        (RegexErrorKind::UnclosedClass, Language::En) => "unclosed character class",
        (RegexErrorKind::InvalidEscape, Language::Zh) => "无效的转义序列",
        (RegexErrorKind::InvalidEscape, Language::En) => "invalid escape sequence",
        (RegexErrorKind::InvalidRepetition, Language::Zh) => "无效的重复量词",
        (RegexErrorKind::InvalidRepetition, Language::En) => "invalid repetition quantifier",
        (RegexErrorKind::UnsupportedFeature, Language::Zh) => "不支持的正则语法",
        (RegexErrorKind::UnsupportedFeature, Language::En) => "unsupported regex feature",
        (RegexErrorKind::Syntax(msg), Language::Zh) => {
            if msg.is_empty() {
                "语法无效"
            } else {
                msg.as_str()
            }
        }
        (RegexErrorKind::Syntax(msg), Language::En) => {
            if msg.is_empty() {
                "invalid syntax"
            } else {
                msg.as_str()
            }
        }
    };
    match (lang, error.column) {
        (Language::Zh, Some(col)) => format!("正则表达式错误：{detail}（第 {col} 列）"),
        (Language::Zh, None) => format!("正则表达式错误：{detail}"),
        (Language::En, Some(col)) => format!("Regex error: {detail} (col {col})"),
        (Language::En, None) => format!("Regex error: {detail}"),
    }
}

pub fn heading_level_label(lang: Language, level: u8) -> &'static str {
    let t = strings(lang);
    match level {
        1 => t.slash_heading1,
        2 => t.slash_heading2,
        3 => t.slash_heading3,
        4 => t.heading4,
        5 => t.heading5,
        6 => t.heading6,
        _ => t.heading_generic,
    }
}

pub fn nested_block_heading(lang: Language, container: &str, heading: &str) -> String {
    match lang {
        Language::Zh => format!("{container}，{heading}"),
        Language::En => format!("{container}, {heading}"),
    }
}

pub fn code_lang_trigger_label(lang: Language, display_name: &str, open: bool) -> String {
    let t = strings(lang);
    let state = if open {
        t.state_expanded
    } else {
        t.state_collapsed
    };
    match lang {
        Language::Zh => format!("{display_name}，{}（{state}）", t.change_code_language),
        Language::En => format!("{display_name}, {} ({state})", t.change_code_language),
    }
}

pub fn shortcut_binding_label(lang: Language, action_label: &str, keycaps: &[String]) -> String {
    let t = strings(lang);
    let binding = if keycaps.is_empty() {
        t.shortcut_unset.to_owned()
    } else {
        keycaps.join(" + ")
    };
    match lang {
        Language::Zh => format!("{action_label}：{binding}"),
        Language::En => format!("{action_label}: {binding}"),
    }
}

pub fn recent_file_label(lang: Language, name: &str, parent: Option<&str>) -> String {
    match parent.filter(|dir| !dir.is_empty()) {
        Some(dir) => match lang {
            Language::Zh => format!("{name}（{dir}）"),
            Language::En => format!("{name}, {dir}"),
        },
        None => name.to_owned(),
    }
}

pub fn recent_folder_label(lang: Language, name: &str, parent: Option<&str>) -> String {
    match parent.filter(|dir| !dir.is_empty()) {
        Some(dir) => match lang {
            Language::Zh => format!("{name}（{dir}）"),
            Language::En => format!("{name} ({dir})"),
        },
        None => name.to_owned(),
    }
}

pub fn remove_recent_file_label(lang: Language, name: &str) -> String {
    match lang {
        Language::Zh => format!("从最近打开中移除 {name}"),
        Language::En => format!("Remove {name} from Recent Files"),
    }
}

pub fn remove_recent_folder_label(lang: Language, name: &str) -> String {
    match lang {
        Language::Zh => format!("从最近文件夹中移除 {name}"),
        Language::En => format!("Remove {name} from Recent Folders"),
    }
}

pub fn starter_template_label(lang: Language, title: &str, description: &str) -> String {
    match lang {
        Language::Zh => format!("{title}：{description}"),
        Language::En => format!("{title}: {description}"),
    }
}

pub fn task_checkbox_label(lang: Language, task_text: &str) -> String {
    let t = strings(lang);
    let trimmed = task_text.trim();
    if trimmed.is_empty() {
        return t.task_item.to_owned();
    }
    let snippet: String = trimmed.chars().take(80).collect();
    match lang {
        Language::Zh => format!("{}：{snippet}", t.task_item),
        Language::En => format!("{}: {snippet}", t.task_item),
    }
}

pub fn update_progress_label(lang: Language, pct: u32, size_label: &str) -> String {
    match lang {
        Language::Zh => format!("正在下载更新：{pct}%（{size_label}）"),
        Language::En => format!("Downloading update: {pct}% ({size_label})"),
    }
}

pub fn mermaid_diagram_label(lang: Language, diagram_kind: &str, title: Option<&str>) -> String {
    match title.map(str::trim).filter(|t| !t.is_empty()) {
        Some(title) => match lang {
            Language::Zh => format!("{diagram_kind}：{title}"),
            Language::En => format!("{diagram_kind}: {title}"),
        },
        None => diagram_kind.to_owned(),
    }
}

pub fn tab_words(lang: Language) -> TabWords {
    let t = strings(lang);
    TabWords {
        close: t.close_tab,
        busy: t.tab_busy,
        attention: t.tab_attention,
        unread: t.tab_unread,
        failed: t.tab_failed,
        saved: t.tab_saved,
    }
}

pub fn auto_save_interval_label(lang: Language, secs: u64) -> String {
    if secs < 60 {
        match lang {
            Language::Zh => format!("{secs} 秒"),
            Language::En => format!("{secs}s"),
        }
    } else if secs.is_multiple_of(60) {
        let mins = secs / 60;
        match lang {
            Language::Zh => format!("{mins} 分钟"),
            Language::En => format!("{mins} min"),
        }
    } else {
        match lang {
            Language::Zh => format!("{secs} 秒"),
            Language::En => format!("{secs}s"),
        }
    }
}

pub fn error_auto_save_conflict(lang: Language, file: &str) -> String {
    match lang {
        Language::Zh => {
            format!("自动保存已暂停：{file} 在磁盘上已被外部修改，您的草稿已保留在恢复日志中。")
        }
        Language::En => format!(
            "Auto-save paused: {file} changed on disk externally. Your edits are preserved in crash recovery."
        ),
    }
}

pub fn recovery_prompt_description(
    lang: Language,
    untitled_count: usize,
    clean_file_count: usize,
    conflict_names: &[String],
) -> String {
    if !conflict_names.is_empty() {
        let joined = conflict_names.join(match lang {
            Language::Zh => "、",
            Language::En => ", ",
        });
        let clean_total = untitled_count + clean_file_count;
        if clean_total > 0 {
            return match lang {
                Language::Zh => {
                    let clean_summary = match (untitled_count, clean_file_count) {
                        (u, f) if u > 0 && f > 0 => {
                            format!("{u} 份未命名草稿和 {f} 份文件草稿")
                        }
                        (u, 0) => format!("{u} 份未命名草稿"),
                        (_, f) => format!("{f} 份文件草稿"),
                    };
                    format!(
                        "检测到上次异常退出留下的未保存草稿。已自动恢复 {clean_summary}，另外以下文件在磁盘上已被外部修改：{joined}。是否将恢复的修改应用到编辑器中？"
                    )
                }
                Language::En => {
                    let untitled_part = match untitled_count {
                        0 => None,
                        1 => Some("1 untitled draft".to_owned()),
                        u => Some(format!("{u} untitled drafts")),
                    };
                    let file_part = match clean_file_count {
                        0 => None,
                        1 => Some("1 file draft".to_owned()),
                        f => Some(format!("{f} file drafts")),
                    };
                    let clean_summary = match (untitled_part, file_part) {
                        (Some(u), Some(f)) => format!("{u} and {f}"),
                        (Some(u), None) => u,
                        (None, Some(f)) => f,
                        (None, None) => unreachable!(),
                    };
                    format!(
                        "Unsaved drafts were found after an unexpected exit. {clean_summary} recovered automatically, and these files changed on disk externally: {joined}. Apply the recovered edits over the disk versions?"
                    )
                }
            };
        }
        return match lang {
            Language::Zh => format!(
                "检测到上次异常退出留下的未保存草稿。以下文件在磁盘上已被外部修改：{joined}。是否将恢复的修改应用到编辑器中？"
            ),
            Language::En => format!(
                "Unsaved drafts were found after an unexpected exit. These files changed on disk externally: {joined}. Apply the recovered edits over the disk versions?"
            ),
        };
    }
    let total = untitled_count + clean_file_count;
    match lang {
        Language::Zh => format!(
            "检测到上次异常退出，已恢复 {total} 份未保存草稿。您可以保留这些草稿继续编辑，或丢弃草稿。"
        ),
        Language::En => {
            if total == 1 {
                "Recovered 1 unsaved draft after an unexpected exit. Keep it to continue editing, or discard it.".to_owned()
            } else {
                format!(
                    "Recovered {total} unsaved drafts after an unexpected exit. Keep them to continue editing, or discard them."
                )
            }
        }
    }
}

pub fn word_count_pill_label(lang: Language, words: usize) -> String {
    match lang {
        Language::Zh => format!("{words} 字"),
        Language::En => {
            if words == 1 {
                "1 word".to_owned()
            } else {
                format!("{words} words")
            }
        }
    }
}

pub fn word_count_details(
    lang: Language,
    words: usize,
    chars: usize,
    reading_minutes: usize,
) -> String {
    match lang {
        Language::Zh => format!("{words} 字 · {chars} 字符 · 预计阅读 {reading_minutes} 分钟"),
        Language::En => {
            let word_unit = if words == 1 { "word" } else { "words" };
            let char_unit = if chars == 1 { "char" } else { "chars" };
            format!("{words} {word_unit} · {chars} {char_unit} · {reading_minutes} min read")
        }
    }
}

pub fn link_rewrite_completed_message(
    lang: Language,
    links_updated: usize,
    files_updated: usize,
    files_skipped: usize,
) -> String {
    match lang {
        Language::Zh => {
            if files_skipped > 0 {
                format!(
                    "已更新 {files_updated} 个文件中的 {links_updated} 处链接（跳过 {files_skipped} 个文件）"
                )
            } else {
                format!("已更新 {files_updated} 个文件中的 {links_updated} 处链接")
            }
        }
        Language::En => {
            let link_unit = if links_updated == 1 { "link" } else { "links" };
            let file_unit = if files_updated == 1 { "file" } else { "files" };
            if files_skipped > 0 {
                format!(
                    "Updated {links_updated} {link_unit} in {files_updated} {file_unit} ({files_skipped} skipped)"
                )
            } else {
                format!("Updated {links_updated} {link_unit} in {files_updated} {file_unit}")
            }
        }
    }
}

pub fn link_rewrite_undone_message(
    lang: Language,
    restored_files: usize,
    skipped_files: usize,
) -> String {
    match lang {
        Language::Zh => {
            if skipped_files > 0 {
                format!(
                    "已撤销 {restored_files} 个文件的链接更新（跳过 {skipped_files} 个已修改文件）"
                )
            } else {
                format!("已撤销 {restored_files} 个文件的链接更新")
            }
        }
        Language::En => {
            let file_unit = if restored_files == 1 { "file" } else { "files" };
            if skipped_files > 0 {
                format!(
                    "Restored links in {restored_files} {file_unit} ({skipped_files} modified skipped)"
                )
            } else {
                format!("Restored links in {restored_files} {file_unit}")
            }
        }
    }
}

pub fn join_a11y_description(lang: Language, base: &str, extra: &str) -> String {
    let base = base.trim();
    let extra = extra.trim();
    if base.is_empty() {
        return extra.to_owned();
    }
    if extra.is_empty() {
        return base.to_owned();
    }
    match lang {
        Language::Zh => {
            if base.ends_with('。') || base.ends_with('；') {
                format!("{base}{extra}")
            } else {
                format!("{base}。{extra}")
            }
        }
        Language::En => {
            if base.ends_with('.') || base.ends_with(';') {
                format!("{base} {extra}")
            } else {
                format!("{base}. {extra}")
            }
        }
    }
}

pub fn spellcheck_misspelling_summary(
    lang: Language,
    total: usize,
    preview_words: &[&str],
    remainder: usize,
) -> String {
    match lang {
        Language::Zh => {
            let joined = preview_words.join("、");
            if remainder > 0 {
                format!("{total} 处疑似拼写错误：{joined}，另有 {remainder} 处")
            } else {
                format!("{total} 处疑似拼写错误：{joined}")
            }
        }
        Language::En => {
            let joined = preview_words.join(", ");
            let unit = if total == 1 {
                "possible misspelling"
            } else {
                "possible misspellings"
            };
            if remainder > 0 {
                format!("{total} {unit}: {joined}, and {remainder} more")
            } else {
                format!("{total} {unit}: {joined}")
            }
        }
    }
}

pub fn spellcheck_suggestions_ready_status(lang: Language, word: &str, count: usize) -> String {
    match lang {
        Language::Zh => format!("已为“{word}”找到 {count} 个拼写建议"),
        Language::En => {
            let unit = if count == 1 {
                "suggestion"
            } else {
                "suggestions"
            };
            format!("{count} spelling {unit} for \"{word}\"")
        }
    }
}

pub fn spellcheck_no_suggestions_status(lang: Language, word: &str) -> String {
    match lang {
        Language::Zh => format!("未找到“{word}”的拼写建议"),
        Language::En => format!("No spelling suggestions for \"{word}\""),
    }
}

pub fn spellcheck_replaced_status(lang: Language, original: &str, replacement: &str) -> String {
    match lang {
        Language::Zh => format!("已将“{original}”替换为“{replacement}”"),
        Language::En => format!("Replaced \"{original}\" with \"{replacement}\""),
    }
}

pub fn spellcheck_added_to_dictionary_status(lang: Language, word: &str) -> String {
    match lang {
        Language::Zh => format!("已将“{word}”添加到自定义词典"),
        Language::En => format!("Added \"{word}\" to custom dictionary"),
    }
}

pub fn spellcheck_removed_from_dictionary_status(lang: Language, word: &str) -> String {
    match lang {
        Language::Zh => format!("已从自定义词典移除“{word}”"),
        Language::En => format!("Removed \"{word}\" from custom dictionary"),
    }
}

pub fn spellcheck_ignored_in_document_status(lang: Language, word: &str) -> String {
    match lang {
        Language::Zh => format!("已在本文档中忽略“{word}”"),
        Language::En => format!("Ignored \"{word}\" in this document"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_instructions_and_invalid_messages_are_tailored_to_platform() {
        let mac_en = shortcut_instructions_on(Language::En, KeyPlatform::Mac);
        assert!(mac_en.contains("Cmd"));
        assert!(mac_en.contains("Option"));
        assert!(mac_en.contains("Backspace"));

        let win_en = shortcut_instructions_on(Language::En, KeyPlatform::Windows);
        assert!(win_en.contains("Ctrl or Alt"));
        assert!(!win_en.contains("Cmd"));
        assert!(!win_en.contains("Option"));

        let linux_en = shortcut_instructions_on(Language::En, KeyPlatform::Linux);
        assert_eq!(linux_en, win_en);

        let mac_zh = shortcut_instructions_on(Language::Zh, KeyPlatform::Mac);
        assert!(mac_zh.contains("Cmd"));
        assert!(mac_zh.contains("Option"));
        assert!(mac_zh.contains("Backspace"));

        let win_zh = shortcut_instructions_on(Language::Zh, KeyPlatform::Windows);
        assert!(win_zh.contains("Ctrl 或 Alt"));
        assert!(!win_zh.contains("Cmd"));
        assert!(!win_zh.contains("Option"));

        let inv_mac_en = shortcut_invalid_key_message_on(Language::En, "Find", KeyPlatform::Mac);
        assert!(inv_mac_en.contains("Cmd, Ctrl, or Option"));

        let inv_win_en =
            shortcut_invalid_key_message_on(Language::En, "Find", KeyPlatform::Windows);
        assert!(inv_win_en.contains("Ctrl or Alt"));
        assert!(!inv_win_en.contains("Cmd"));

        let inv_mac_zh = shortcut_invalid_key_message_on(Language::Zh, "查找", KeyPlatform::Mac);
        assert!(inv_mac_zh.contains("Cmd、Ctrl 或 Option"));

        let inv_linux_zh =
            shortcut_invalid_key_message_on(Language::Zh, "查找", KeyPlatform::Linux);
        assert!(inv_linux_zh.contains("Ctrl 或 Alt"));
        assert!(!inv_linux_zh.contains("Cmd"));
    }
}
