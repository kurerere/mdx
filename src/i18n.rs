use std::fmt::Display;
use std::path::Path;

use serde::{Deserialize, Serialize};

use rune::KeyPlatform;
use rune_kit::shell::TabWords;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    Zh,
    En,
}

impl Language {
    pub const fn index(self) -> usize {
        match self {
            Self::Zh => 0,
            Self::En => 1,
        }
    }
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
    pub outline: &'static str,
    pub files: &'static str,
    pub open_folder: &'static str,
    pub open_folder_title: &'static str,
    pub new_file_in_folder: &'static str,
    pub refresh_folder: &'static str,
    pub show_all_files: &'static str,
    pub show_markdown_only: &'static str,
    pub no_folder_open: &'static str,
    pub empty_folder: &'static str,
    pub loading_folder: &'static str,
    pub symlink_loop_skipped: &'static str,
    pub outline_minimap: &'static str,
    pub no_headings: &'static str,
    pub resize_outline: &'static str,
    pub outline_narrower: &'static str,
    pub outline_wider: &'static str,
    pub outline_reset_width: &'static str,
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
    pub open_file: &'static str,
    pub new_document: &'static str,
    pub recent_files: &'static str,
    pub open_markdown_title: &'static str,
    pub save_markdown_title: &'static str,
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
    pub auto_save_interval: &'static str,
    pub restore_session: &'static str,
    pub toggle_on: &'static str,
    pub toggle_off: &'static str,
    pub language: &'static str,
    pub lang_zh: &'static str,
    pub lang_en: &'static str,
    pub theme: &'static str,
    pub follow_system: &'static str,
    pub theme_light: &'static str,
    pub theme_dark: &'static str,
    pub markdown_preview_sample: &'static str,
    pub text_size: &'static str,
    pub code_font: &'static str,
    pub base_font: &'static str,
    pub font_default: &'static str,
    pub font_monospace: &'static str,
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
    pub slash_code_block: &'static str,
    pub slash_mermaid: &'static str,
    pub slash_table: &'static str,
    pub slash_rule: &'static str,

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
    pub apply: &'static str,
    pub remove: &'static str,
    pub paste_image_save_first: &'static str,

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

    pub change_code_language: &'static str,
    pub search_language: &'static str,
    pub search_language_placeholder: &'static str,

    pub heading4: &'static str,
    pub heading5: &'static str,
    pub heading6: &'static str,
    pub heading_generic: &'static str,
    pub task_item: &'static str,
    pub dismiss_error: &'static str,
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

    pub find_placeholder: &'static str,
    pub replace_placeholder: &'static str,
    pub toggle_replace: &'static str,
    pub match_case: &'static str,
    pub whole_word: &'static str,
    pub previous_match: &'static str,
    pub next_match: &'static str,
    pub close_find: &'static str,
    pub replace_action: &'static str,
    pub replace_all_action: &'static str,
    pub replace_all_tooltip: &'static str,
    pub reload_confirm_title: &'static str,
    pub reload_confirm_action: &'static str,

    pub shortcuts: &'static str,
    pub shortcuts_group_search: &'static str,
    pub shortcuts_group_file: &'static str,
    pub shortcuts_group_view: &'static str,
    pub shortcut_find: &'static str,
    pub shortcut_replace: &'static str,
    pub shortcut_reload: &'static str,
    pub shortcut_find_next: &'static str,
    pub shortcut_find_prev: &'static str,
    pub shortcut_save: &'static str,
    pub shortcut_save_as: &'static str,
    pub shortcut_toggle_mode: &'static str,
    pub shortcut_toggle_sidebar: &'static str,
    pub shortcut_toggle_outline: &'static str,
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
    tab_context_menu: "标签页操作",
    tab_busy: "处理中",
    tab_attention: "有未保存修改",
    tab_unread: "未读",
    tab_failed: "错误",
    tab_saved: "已保存",

    settings: "设置",
    close_settings: "关闭设置",
    preview: "预览",
    source: "源码",
    outline: "大纲",
    files: "文件",
    open_folder: "打开文件夹",
    open_folder_title: "打开文件夹",
    new_file_in_folder: "新建 Markdown 文件",
    refresh_folder: "刷新文件夹",
    show_all_files: "显示全部与隐藏文件",
    show_markdown_only: "仅显示 Markdown 文件",
    no_folder_open: "未打开文件夹",
    empty_folder: "文件夹为空",
    loading_folder: "正在读取…",
    symlink_loop_skipped: "已跳过循环符号链接",
    outline_minimap: "文档大纲",
    no_headings: "暂无标题",
    resize_outline: "调整大纲宽度",
    outline_narrower: "收窄大纲",
    outline_wider: "加宽大纲",
    outline_reset_width: "重置大纲宽度",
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
    open_file: "打开文件",
    new_document: "新建文档",
    recent_files: "最近打开",
    open_markdown_title: "打开 Markdown",
    save_markdown_title: "保存 Markdown",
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
    auto_save_interval: "自动保存间隔",
    restore_session: "启动时恢复上次标签页",
    toggle_on: "已开启",
    toggle_off: "已关闭",
    language: "语言",
    lang_zh: "简体中文",
    lang_en: "English",
    theme: "主题",
    follow_system: "跟随系统",
    theme_light: "浅色",
    theme_dark: "深色",
    markdown_preview_sample: "Markdown 预览",
    text_size: "字体大小",
    code_font: "代码字体",
    base_font: "基础字体",
    font_default: "默认",
    font_monospace: "等宽",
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
    slash_code_block: "代码块",
    slash_mermaid: "Mermaid 图表",
    slash_table: "表格",
    slash_rule: "分割线",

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
    apply: "应用",
    remove: "移除",
    paste_image_save_first: "请先保存文档后再粘贴剪贴板图片",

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

    change_code_language: "切换代码语言",
    search_language: "搜索语言",
    search_language_placeholder: "搜索语言…",

    heading4: "四级标题",
    heading5: "五级标题",
    heading6: "六级标题",
    heading_generic: "标题",
    task_item: "待办事项",
    dismiss_error: "关闭错误提示",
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

    find_placeholder: "查找",
    replace_placeholder: "替换",
    toggle_replace: "展开/收起替换",
    match_case: "区分大小写",
    whole_word: "全字匹配",
    previous_match: "上一个",
    next_match: "下一个",
    close_find: "关闭查找",
    replace_action: "替换",
    replace_all_action: "全部",
    replace_all_tooltip: "全部替换",
    reload_confirm_title: "放弃更改并重新加载？",
    reload_confirm_action: "重新加载",

    shortcuts: "快捷键",
    shortcuts_group_search: "查找与刷新",
    shortcuts_group_file: "文件与标签页",
    shortcuts_group_view: "视图与应用",
    shortcut_find: "查找",
    shortcut_replace: "替换",
    shortcut_reload: "刷新文档",
    shortcut_find_next: "下一个匹配",
    shortcut_find_prev: "上一个匹配",
    shortcut_save: "保存",
    shortcut_save_as: "另存为",
    shortcut_toggle_mode: "切换预览 / 源码",
    shortcut_toggle_sidebar: "切换侧边栏",
    shortcut_toggle_outline: "切换大纲",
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
    tab_context_menu: "Tab Actions",
    tab_busy: "Working",
    tab_attention: "Unsaved changes",
    tab_unread: "Unread",
    tab_failed: "Failed",
    tab_saved: "Saved",

    settings: "Settings",
    close_settings: "Close Settings",
    preview: "Preview",
    source: "Source",
    outline: "Outline",
    files: "Files",
    open_folder: "Open Folder",
    open_folder_title: "Open Folder",
    new_file_in_folder: "New Markdown File",
    refresh_folder: "Refresh Folder",
    show_all_files: "Show All & Hidden Files",
    show_markdown_only: "Show Markdown Files Only",
    no_folder_open: "No folder open",
    empty_folder: "Folder is empty",
    loading_folder: "Loading…",
    symlink_loop_skipped: "Symlink loop skipped",
    outline_minimap: "Document outline",
    no_headings: "No headings",
    resize_outline: "Resize outline",
    outline_narrower: "Narrower outline",
    outline_wider: "Wider outline",
    outline_reset_width: "Reset outline width",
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
    open_file: "Open File",
    new_document: "New Document",
    recent_files: "Recent Files",
    open_markdown_title: "Open Markdown",
    save_markdown_title: "Save Markdown",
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
    auto_save_interval: "Auto Save Interval",
    restore_session: "Restore Session on Startup",
    toggle_on: "On",
    toggle_off: "Off",
    language: "Language",
    lang_zh: "简体中文",
    lang_en: "English",
    theme: "Theme",
    follow_system: "System",
    theme_light: "Light",
    theme_dark: "Dark",
    markdown_preview_sample: "Markdown Preview",
    text_size: "Text Size",
    code_font: "Code Font",
    base_font: "Base Font",
    font_default: "Default",
    font_monospace: "Monospace",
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
    slash_code_block: "Code Block",
    slash_mermaid: "Mermaid Diagram",
    slash_table: "Table",
    slash_rule: "Divider",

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
    apply: "Apply",
    remove: "Remove",
    paste_image_save_first: "Save the document before pasting clipboard images",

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

    change_code_language: "Change code language",
    search_language: "Search languages",
    search_language_placeholder: "Search languages…",

    heading4: "Heading 4",
    heading5: "Heading 5",
    heading6: "Heading 6",
    heading_generic: "Heading",
    task_item: "Task",
    dismiss_error: "Dismiss error",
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

    find_placeholder: "Find",
    replace_placeholder: "Replace",
    toggle_replace: "Toggle Replace",
    match_case: "Match Case",
    whole_word: "Whole Word",
    previous_match: "Previous Match",
    next_match: "Next Match",
    close_find: "Close Find",
    replace_action: "Replace",
    replace_all_action: "All",
    replace_all_tooltip: "Replace All",
    reload_confirm_title: "Discard changes and reload?",
    reload_confirm_action: "Reload",

    shortcuts: "Shortcuts",
    shortcuts_group_search: "Search & Refresh",
    shortcuts_group_file: "File & Tabs",
    shortcuts_group_view: "View & App",
    shortcut_find: "Find",
    shortcut_replace: "Replace",
    shortcut_reload: "Reload from Disk",
    shortcut_find_next: "Find Next",
    shortcut_find_prev: "Find Previous",
    shortcut_save: "Save",
    shortcut_save_as: "Save As",
    shortcut_toggle_mode: "Toggle Preview / Source",
    shortcut_toggle_sidebar: "Toggle Sidebar",
    shortcut_toggle_outline: "Toggle Outline",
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
};

pub const fn strings(lang: Language) -> &'static Strings {
    match lang {
        Language::Zh => &ZH,
        Language::En => &EN,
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

pub fn error_read_file(lang: Language, name: &str, err: &dyn Display) -> String {
    match lang {
        Language::Zh => format!("无法读取 {name}：{err}"),
        Language::En => format!("Failed to read {name}: {err}"),
    }
}

pub fn error_create_file(lang: Language, err: &dyn Display) -> String {
    match lang {
        Language::Zh => format!("无法新建文件：{err}"),
        Language::En => format!("Failed to create file: {err}"),
    }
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

pub fn error_save_file(lang: Language, name: &str, err: &dyn Display) -> String {
    match lang {
        Language::Zh => format!("无法保存 {name}：{err}"),
        Language::En => format!("Failed to save {name}: {err}"),
    }
}

pub fn error_open_dialog(lang: Language, err: &dyn Display) -> String {
    match lang {
        Language::Zh => format!("无法打开文件对话框：{err}"),
        Language::En => format!("Failed to open file dialog: {err}"),
    }
}

pub fn error_save_dialog(lang: Language, err: &dyn Display) -> String {
    match lang {
        Language::Zh => format!("无法打开保存对话框：{err}"),
        Language::En => format!("Failed to open save dialog: {err}"),
    }
}

pub fn error_save_clipboard_image(lang: Language, err: &dyn Display) -> String {
    match lang {
        Language::Zh => format!("无法保存剪贴板图片：{err}"),
        Language::En => format!("Failed to save clipboard image: {err}"),
    }
}

pub fn error_set_default_editor(lang: Language, err: &str) -> String {
    match lang {
        Language::Zh => format!("无法设为默认编辑器：{err}"),
        Language::En => format!("Failed to set default editor: {err}"),
    }
}

pub fn error_save_config(lang: Language, err: &str) -> String {
    match lang {
        Language::Zh => format!("无法保存设置：{err}"),
        Language::En => format!("Failed to save settings: {err}"),
    }
}

pub fn warning_corrupt_config(lang: Language, backup_path: Option<&Path>, err: &str) -> String {
    match (lang, backup_path) {
        (Language::Zh, Some(path)) => format!(
            "配置文件已损坏，已备份至 {} 并加载默认设置（{err}）",
            path.display()
        ),
        (Language::Zh, None) => format!("配置文件已损坏，已加载默认设置（{err}）"),
        (Language::En, Some(path)) => format!(
            "Settings file was corrupted; backed up to {} and loaded defaults ({err})",
            path.display()
        ),
        (Language::En, None) => format!("Settings file was corrupted; loaded defaults ({err})"),
    }
}

pub fn warning_unreadable_config(lang: Language, backup_path: Option<&Path>, err: &str) -> String {
    match (lang, backup_path) {
        (Language::Zh, Some(path)) => format!(
            "无法读取配置文件，已备份至 {} 并加载默认设置（{err}）",
            path.display()
        ),
        (Language::Zh, None) => format!("无法读取配置文件，已加载默认设置（{err}）"),
        (Language::En, Some(path)) => format!(
            "Settings file could not be read; backed up to {} and loaded defaults ({err})",
            path.display()
        ),
        (Language::En, None) => {
            format!("Settings file could not be read; loaded defaults ({err})")
        }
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
