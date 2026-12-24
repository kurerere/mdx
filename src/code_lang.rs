use rune::{Align, El, Key, ScrollSpec, Side, TextEdit, Tx, col, icon, row, text, text_input};
use rune_kit::{Kit, ScrollBar};

use crate::app::OverlayKind;
use crate::i18n::{Language, strings};
use crate::rich_md::EditorBlock;
use crate::{DocumentMode, State};

#[derive(Clone, Copy)]
pub(crate) struct CodeLangOption {
    pub id: &'static str,
    pub label: &'static str,
    pub aliases: &'static [&'static str],
}

pub(crate) const CODE_LANGUAGES: &[CodeLangOption] = &[
    CodeLangOption {
        id: "",
        label: "Plaintext",
        aliases: &["plain", "plaintext", "text", "txt"],
    },
    CodeLangOption {
        id: "rust",
        label: "Rust",
        aliases: &["rs"],
    },
    CodeLangOption {
        id: "go",
        label: "Go",
        aliases: &["golang"],
    },
    CodeLangOption {
        id: "c",
        label: "C",
        aliases: &["h"],
    },
    CodeLangOption {
        id: "cpp",
        label: "C++",
        aliases: &["c++", "cc", "cxx", "hh", "hpp", "hxx"],
    },
    CodeLangOption {
        id: "python",
        label: "Python",
        aliases: &["py"],
    },
    CodeLangOption {
        id: "javascript",
        label: "JavaScript",
        aliases: &["js", "cjs", "mjs"],
    },
    CodeLangOption {
        id: "typescript",
        label: "TypeScript",
        aliases: &["ts", "cts", "mts"],
    },
    CodeLangOption {
        id: "bash",
        label: "Bash",
        aliases: &["sh", "shell", "shellscript", "shellsession", "zsh"],
    },
    CodeLangOption {
        id: "json",
        label: "JSON",
        aliases: &["jsonc"],
    },
    CodeLangOption {
        id: "yaml",
        label: "YAML",
        aliases: &["yml"],
    },
    CodeLangOption {
        id: "toml",
        label: "TOML",
        aliases: &[],
    },
    CodeLangOption {
        id: "sql",
        label: "SQL",
        aliases: &[],
    },
    CodeLangOption {
        id: "html",
        label: "HTML",
        aliases: &["htm"],
    },
    CodeLangOption {
        id: "css",
        label: "CSS",
        aliases: &[],
    },
    CodeLangOption {
        id: "markdown",
        label: "Markdown",
        aliases: &["md"],
    },
    CodeLangOption {
        id: "mermaid",
        label: "Mermaid",
        aliases: &["mmd", "diagram"],
    },
    CodeLangOption {
        id: "dockerfile",
        label: "Dockerfile",
        aliases: &["docker", "containerfile"],
    },
    CodeLangOption {
        id: "makefile",
        label: "Makefile",
        aliases: &["make", "mk"],
    },
    CodeLangOption {
        id: "java",
        label: "Java",
        aliases: &[],
    },
    CodeLangOption {
        id: "kotlin",
        label: "Kotlin",
        aliases: &["kt", "kts"],
    },
    CodeLangOption {
        id: "swift",
        label: "Swift",
        aliases: &[],
    },
    CodeLangOption {
        id: "csharp",
        label: "C#",
        aliases: &["c#", "cs"],
    },
    CodeLangOption {
        id: "php",
        label: "PHP",
        aliases: &[],
    },
    CodeLangOption {
        id: "ruby",
        label: "Ruby",
        aliases: &["rb"],
    },
    CodeLangOption {
        id: "lua",
        label: "Lua",
        aliases: &[],
    },
    CodeLangOption {
        id: "powershell",
        label: "PowerShell",
        aliases: &["ps", "ps1", "psd1", "psm1", "pwsh"],
    },
    CodeLangOption {
        id: "diff",
        label: "Diff",
        aliases: &["patch", "git-commit", "git-rebase"],
    },
    CodeLangOption {
        id: "xml",
        label: "XML",
        aliases: &["svg", "xsd"],
    },
    CodeLangOption {
        id: "proto",
        label: "Protocol Buffers",
        aliases: &["protobuf"],
    },
    CodeLangOption {
        id: "zig",
        label: "Zig",
        aliases: &["zon"],
    },
    CodeLangOption {
        id: "graphql",
        label: "GraphQL",
        aliases: &["gql"],
    },
    CodeLangOption {
        id: "nix",
        label: "Nix",
        aliases: &[],
    },
    CodeLangOption {
        id: "cmake",
        label: "CMake",
        aliases: &[],
    },
    CodeLangOption {
        id: "asm",
        label: "Assembly",
        aliases: &["assembly", "s"],
    },
    CodeLangOption {
        id: "tsx",
        label: "TSX",
        aliases: &[],
    },
    CodeLangOption {
        id: "jsx",
        label: "JSX",
        aliases: &[],
    },
    CodeLangOption {
        id: "vue",
        label: "Vue",
        aliases: &[],
    },
    CodeLangOption {
        id: "svelte",
        label: "Svelte",
        aliases: &[],
    },
    CodeLangOption {
        id: "scss",
        label: "SCSS",
        aliases: &[],
    },
    CodeLangOption {
        id: "less",
        label: "Less",
        aliases: &[],
    },
    CodeLangOption {
        id: "sass",
        label: "Sass",
        aliases: &[],
    },
    CodeLangOption {
        id: "dart",
        label: "Dart",
        aliases: &[],
    },
    CodeLangOption {
        id: "elixir",
        label: "Elixir",
        aliases: &["ex", "exs"],
    },
    CodeLangOption {
        id: "haskell",
        label: "Haskell",
        aliases: &["hs"],
    },
    CodeLangOption {
        id: "scala",
        label: "Scala",
        aliases: &["sbt", "sc"],
    },
    CodeLangOption {
        id: "perl",
        label: "Perl",
        aliases: &["pl", "pm"],
    },
    CodeLangOption {
        id: "r",
        label: "R",
        aliases: &["rscript"],
    },
    CodeLangOption {
        id: "matlab",
        label: "MATLAB",
        aliases: &["octave"],
    },
    CodeLangOption {
        id: "latex",
        label: "LaTeX",
        aliases: &["tex"],
    },
    CodeLangOption {
        id: "terraform",
        label: "Terraform",
        aliases: &["hcl", "tf", "tfvars"],
    },
    CodeLangOption {
        id: "wgsl",
        label: "WGSL",
        aliases: &[],
    },
    CodeLangOption {
        id: "glsl",
        label: "GLSL",
        aliases: &["comp", "frag", "geom", "vert"],
    },
    CodeLangOption {
        id: "hlsl",
        label: "HLSL",
        aliases: &[],
    },
    CodeLangOption {
        id: "cuda",
        label: "CUDA",
        aliases: &["cu", "cuh"],
    },
    CodeLangOption {
        id: "wasm",
        label: "WebAssembly",
        aliases: &["wat"],
    },
    CodeLangOption {
        id: "clojure",
        label: "Clojure",
        aliases: &["clj", "cljc", "cljs", "edn"],
    },
    CodeLangOption {
        id: "erlang",
        label: "Erlang",
        aliases: &["erl", "hrl"],
    },
    CodeLangOption {
        id: "ocaml",
        label: "OCaml",
        aliases: &["ml", "mli"],
    },
    CodeLangOption {
        id: "fsharp",
        label: "F#",
        aliases: &["f#", "fs", "fsi", "fsx"],
    },
    CodeLangOption {
        id: "nim",
        label: "Nim",
        aliases: &[],
    },
    CodeLangOption {
        id: "gleam",
        label: "Gleam",
        aliases: &[],
    },
    CodeLangOption {
        id: "solidity",
        label: "Solidity",
        aliases: &["sol"],
    },
    CodeLangOption {
        id: "astro",
        label: "Astro",
        aliases: &[],
    },
    CodeLangOption {
        id: "bat",
        label: "Batch",
        aliases: &["batch", "batchfile", "cmd", "dos"],
    },
    CodeLangOption {
        id: "mdx",
        label: "MDX",
        aliases: &[],
    },
    CodeLangOption {
        id: "json5",
        label: "JSON5",
        aliases: &[],
    },
    CodeLangOption {
        id: "jsonl",
        label: "JSONL",
        aliases: &[],
    },
    CodeLangOption {
        id: "groovy",
        label: "Groovy",
        aliases: &["gradle", "gsh", "gvy", "gy"],
    },
    CodeLangOption {
        id: "julia",
        label: "Julia",
        aliases: &["jl"],
    },
    CodeLangOption {
        id: "lisp",
        label: "Lisp",
        aliases: &["cl", "el", "elisp", "emacs-lisp", "lsp", "scheme", "scm"],
    },
    CodeLangOption {
        id: "objective-c",
        label: "Objective-C",
        aliases: &["m", "mm", "objc", "objcpp", "objective-cpp", "objectivec"],
    },
    CodeLangOption {
        id: "pascal",
        label: "Pascal",
        aliases: &[
            "delphi",
            "dpk",
            "dpr",
            "lpr",
            "object-pascal",
            "objectpascal",
            "pas",
            "pp",
        ],
    },
    CodeLangOption {
        id: "fortran",
        label: "Fortran",
        aliases: &["f03", "f08", "f90", "f95", "fortran-free-form"],
    },
    CodeLangOption {
        id: "fortran-fixed-form",
        label: "Fortran (Fixed)",
        aliases: &["f", "f77", "for"],
    },
    CodeLangOption {
        id: "elm",
        label: "Elm",
        aliases: &[],
    },
    CodeLangOption {
        id: "gdscript",
        label: "GDScript",
        aliases: &["gd"],
    },
    CodeLangOption {
        id: "gdresource",
        label: "Godot Resource",
        aliases: &["godot-resource", "tres", "tscn"],
    },
    CodeLangOption {
        id: "gdshader",
        label: "GDShader",
        aliases: &["gdshaderinc", "godot-shader"],
    },
    CodeLangOption {
        id: "c3",
        label: "C3",
        aliases: &[],
    },
    CodeLangOption {
        id: "angular-html",
        label: "Angular HTML",
        aliases: &[],
    },
    CodeLangOption {
        id: "angular-ts",
        label: "Angular TypeScript",
        aliases: &[],
    },
    CodeLangOption {
        id: "tsrx",
        label: "TSRX",
        aliases: &[],
    },
];

fn normalize_token(raw: Option<&str>) -> Option<String> {
    raw.and_then(|s| s.split_whitespace().next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
}

fn find_option(token: &str) -> Option<&'static CodeLangOption> {
    CODE_LANGUAGES.iter().find(|opt| {
        opt.id.eq_ignore_ascii_case(token)
            || opt.label.eq_ignore_ascii_case(token)
            || opt.aliases.iter().any(|a| a.eq_ignore_ascii_case(token))
    })
}

pub(crate) fn canonical_language_id(language: Option<&str>) -> String {
    let Some(token) = normalize_token(language) else {
        return String::new();
    };
    if let Some(opt) = find_option(&token) {
        opt.id.to_owned()
    } else {
        token
    }
}

pub(crate) fn option_display_label(opt: &CodeLangOption, lang: Language) -> &'static str {
    if opt.id.is_empty() {
        strings(lang).code_lang_plaintext
    } else {
        opt.label
    }
}

pub(crate) fn code_language_display(language: Option<&str>, lang: Language) -> String {
    let Some(token) = language
        .and_then(|s| s.split_whitespace().next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return strings(lang).code_lang_plaintext.to_owned();
    };
    let lower = token.to_ascii_lowercase();
    if let Some(opt) = find_option(&lower) {
        option_display_label(opt, lang).to_owned()
    } else if token == strings(Language::Zh).code_lang_plaintext {
        strings(lang).code_lang_plaintext.to_owned()
    } else {
        token.to_owned()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CodeLangChoice {
    pub id: String,
    pub label: String,
    pub custom: bool,
}

fn match_rank(opt: &CodeLangOption, needle: &str, lang: Language) -> Option<u8> {
    let localized_label = option_display_label(opt, lang);
    let lower_localized = localized_label.to_ascii_lowercase();
    if opt.id.eq_ignore_ascii_case(needle)
        || opt.label.eq_ignore_ascii_case(needle)
        || lower_localized == needle
        || opt.aliases.iter().any(|a| a.eq_ignore_ascii_case(needle))
    {
        return Some(0);
    }
    let lower_label = opt.label.to_ascii_lowercase();
    if opt.id.starts_with(needle)
        || lower_label.starts_with(needle)
        || lower_localized.starts_with(needle)
        || opt
            .aliases
            .iter()
            .any(|a| a.to_ascii_lowercase().starts_with(needle))
    {
        return Some(1);
    }
    if opt.id.contains(needle)
        || lower_label.contains(needle)
        || lower_localized.contains(needle)
        || opt
            .aliases
            .iter()
            .any(|a| a.to_ascii_lowercase().contains(needle))
    {
        return Some(2);
    }
    None
}

pub(crate) fn filter_code_languages(query: &str, lang: Language) -> Vec<CodeLangChoice> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return CODE_LANGUAGES
            .iter()
            .map(|opt| CodeLangChoice {
                id: opt.id.to_owned(),
                label: option_display_label(opt, lang).to_owned(),
                custom: false,
            })
            .collect();
    }

    let needle = trimmed.to_ascii_lowercase();
    let mut ranked: Vec<(u8, usize, CodeLangChoice)> = CODE_LANGUAGES
        .iter()
        .enumerate()
        .filter_map(|(idx, opt)| {
            match_rank(opt, &needle, lang).map(|rank| {
                (
                    rank,
                    idx,
                    CodeLangChoice {
                        id: opt.id.to_owned(),
                        label: option_display_label(opt, lang).to_owned(),
                        custom: false,
                    },
                )
            })
        })
        .collect();
    ranked.sort_by_key(|(rank, idx, _)| (*rank, *idx));

    let mut results: Vec<CodeLangChoice> = ranked.into_iter().map(|(_, _, c)| c).collect();

    if let Some(custom_token) = normalize_token(Some(trimmed)) {
        let exact_builtin = CODE_LANGUAGES.iter().any(|opt| {
            opt.id.eq_ignore_ascii_case(&custom_token)
                || opt.label.eq_ignore_ascii_case(&custom_token)
                || option_display_label(opt, lang).eq_ignore_ascii_case(&custom_token)
                || opt
                    .aliases
                    .iter()
                    .any(|a| a.eq_ignore_ascii_case(&custom_token))
        });
        if !exact_builtin {
            results.push(CodeLangChoice {
                id: custom_token.clone(),
                label: custom_token,
                custom: true,
            });
        }
    }

    results
}

#[derive(Clone, Debug)]
pub(crate) struct CodeLangPickerState {
    pub block_id: u64,
    pub query: TextEdit,
    pub selected: usize,
}

impl CodeLangPickerState {
    pub(crate) fn new(block_id: u64) -> Self {
        let mut query = TextEdit::new("");
        query.focused = true;
        Self {
            block_id,
            query,
            selected: 0,
        }
    }
}

fn option_key(choice: &CodeLangChoice) -> String {
    if choice.custom {
        "code-lang-opt-custom".to_owned()
    } else if choice.id.is_empty() {
        "code-lang-opt-plain".to_owned()
    } else {
        format!("code-lang-opt-{}", choice.id)
    }
}

pub(crate) fn restore_code_lang_picker_focus(s: &mut State, block_id: u64, tx: &mut Tx) {
    let active_matches = s
        .active_document()
        .is_some_and(|doc| doc.active_code_block == Some(block_id));
    if active_matches {
        s.clear_overlay_focus(OverlayKind::CodeLangPicker);
        s.focus_validated_target(format!("code-editor-{block_id}/input"), false, tx);
    } else {
        let fallback = format!("code-lang-{block_id}");
        s.restore_overlay_focus(OverlayKind::CodeLangPicker, Some(&fallback), tx);
    }
}

fn apply_code_language(s: &mut State, block_id: u64, lang_id: &str, tx: &mut Tx) {
    if let Some(doc) = s.active_document_mut() {
        doc.set_code_block_language(block_id, lang_id);
        doc.code_lang_picker = None;
    }
    restore_code_lang_picker_focus(s, block_id, tx);
}

pub(crate) fn code_lang_trigger(
    block_id: u64,
    language: Option<&str>,
    open: bool,
    lang: Language,
    k: &Kit,
) -> El {
    let c = &k.c;
    let label = code_language_display(language, lang);
    let accessible_label = crate::i18n::code_lang_trigger_label(lang, &label, open);
    let hover_bg = k.alpha(c.text_base, if k.dark { 0.09 } else { 0.06 });
    let active_bg = k.alpha(c.text_base, if k.dark { 0.14 } else { 0.09 });
    let mut trigger = row()
        .key(format!("code-lang-{block_id}"))
        .min_h(k.text_size(24.0).round())
        .px(7.0)
        .py(2.0)
        .gap(4.0)
        .center_y()
        .radius(5.0)
        .hover(hover_bg)
        .press(c.pressed)
        .child(
            text(label)
                .font(k.ty.small)
                .color(if open { c.text_base } else { c.text_muted })
                .max_w(160.0)
                .truncate()
                .a11y_hidden(),
        )
        .child(
            text("▾")
                .font(crate::ui::scaled_text_style(k, 10.0, 500.0, 12.0))
                .color(c.text_faint)
                .a11y_hidden(),
        );
    if open {
        trigger = trigger.fill(active_bg);
    }
    crate::ui::accessible_disclosure_button(
        crate::ui::accessible_button(
            trigger,
            accessible_label,
            true,
            k,
            move |s: &mut State, tx: &mut Tx| {
                let mut closed = false;
                let mut opened_focus = None;
                if let Some(doc) = s.active_document_mut() {
                    if doc
                        .code_lang_picker
                        .as_ref()
                        .is_some_and(|p| p.block_id == block_id)
                    {
                        doc.code_lang_picker = None;
                        closed = true;
                    } else {
                        opened_focus = Some(doc.open_code_lang_picker(block_id));
                    }
                }
                if let Some(focus_key) = opened_focus {
                    s.push_overlay_focus(
                        OverlayKind::CodeLangPicker,
                        format!("code-lang-{block_id}"),
                        true,
                    );
                    tx.focus(focus_key, false);
                } else if closed {
                    restore_code_lang_picker_focus(s, block_id, tx);
                }
            },
        ),
        open,
        Some("code-lang-picker"),
    )
}

pub(crate) fn code_lang_picker_overlay(s: &State, k: &Kit, overlays: &mut Vec<El>) {
    let Some(doc) = s.active_document() else {
        return;
    };
    if doc.mode != DocumentMode::Preview {
        return;
    }
    let Some(picker) = &doc.code_lang_picker else {
        return;
    };
    let block_id = picker.block_id;
    let Some(Some(current_lang)) = doc
        .blocks
        .with_block_by_id(block_id, doc.focused_block, |b| match b {
            EditorBlock::Code { language, .. } => Some(language.clone()),
            _ => None,
        })
    else {
        return;
    };

    let current_id = canonical_language_id(current_lang.as_deref());
    let choices = filter_code_languages(&picker.query.text, s.appearance.language);
    let selected = if choices.is_empty() {
        0
    } else {
        picker.selected.min(choices.len() - 1)
    };

    let t = strings(s.appearance.language);
    let c = &k.c;
    let surface = crate::ui::surface::surface_tokens(k);
    let hairline = crate::ui::control_border(k);
    let active_bg = k.alpha(c.text_base, if k.dark { 0.11 } else { 0.06 });
    let search_bg = k.alpha(c.text_base, if k.dark { 0.08 } else { 0.04 });

    let active_option_key = choices.get(selected).map(option_key);
    let search = crate::ui::scaled_row_height(
        crate::ui::accessible_combobox_input(
            text_input(&picker.query, k.ty.ui_compact)
                .single_line()
                .key("code-lang-search")
                .w_full(),
            t.search_language,
            true,
            Some("code-lang-list"),
            active_option_key.as_deref(),
        ),
        k,
        28.0,
        3.0,
    )
    .px(8.0)
    .radius(6.0)
    .fill(search_bg)
    .border(
        1.0,
        crate::ui::focus_border_color(picker.query.focused, hairline, k),
    )
    .color(c.text_base)
    .caret(c.text_base, k.selection())
    .placeholder(t.search_language_placeholder, c.text_faint)
    .on_edit(|s: &mut State| {
        &mut s
            .active_document_mut()
            .expect("code language picker requires open document")
            .code_lang_picker
            .as_mut()
            .expect("code language picker missing")
            .query
    })
    .on_focus_change(|s: &mut State, focused, _| {
        if let Some(doc) = s.active_document_mut()
            && let Some(picker) = &mut doc.code_lang_picker
        {
            picker.query.focused = focused;
        }
    })
    .on_input_change(|s: &mut State, _| {
        if let Some(doc) = s.active_document_mut()
            && let Some(picker) = &mut doc.code_lang_picker
        {
            picker.selected = 0;
        }
    })
    .on_input_key(move |s: &mut State, ev, tx| {
        let choices = s
            .active_document()
            .and_then(|d| d.code_lang_picker.as_ref())
            .map(|p| filter_code_languages(&p.query.text, s.appearance.language))
            .unwrap_or_default();
        let count = choices.len();
        match ev.key {
            Key::Down => {
                if count > 0
                    && let Some(doc) = s.active_document_mut()
                    && let Some(picker) = &mut doc.code_lang_picker
                {
                    picker.selected = (picker.selected + 1) % count;
                    let key = option_key(&choices[picker.selected]);
                    tx.scroll_into_view_in("code-lang-list", key);
                }
                true
            }
            Key::Up => {
                if count > 0
                    && let Some(doc) = s.active_document_mut()
                    && let Some(picker) = &mut doc.code_lang_picker
                {
                    picker.selected = if picker.selected == 0 {
                        count - 1
                    } else {
                        picker.selected - 1
                    };
                    let key = option_key(&choices[picker.selected]);
                    tx.scroll_into_view_in("code-lang-list", key);
                }
                true
            }
            Key::Escape => {
                s.dismiss_code_lang_picker(tx);
                true
            }
            _ => false,
        }
    })
    .on_submit(move |s: &mut State, tx| {
        let picked = s
            .active_document()
            .and_then(|d| d.code_lang_picker.as_ref())
            .and_then(|p| {
                let list = filter_code_languages(&p.query.text, s.appearance.language);
                if list.is_empty() {
                    None
                } else {
                    Some(list[p.selected.min(list.len() - 1)].id.clone())
                }
            });
        if let Some(lang_id) = picked {
            apply_code_language(s, block_id, &lang_id, tx);
        }
    });

    let mut list = col().w_full().gap(2.0);
    for (idx, choice) in choices.iter().enumerate() {
        let is_selected = idx == selected;
        let is_current = !choice.custom && choice.id == current_id;
        let lang_id = choice.id.clone();
        let row_key = option_key(choice);
        let mut item = crate::ui::scaled_row_height(row().key(row_key).w_full(), k, 28.0, 3.0)
            .px(8.0)
            .center_y()
            .justify_between()
            .radius(6.0)
            .hover(c.hover)
            .press(c.pressed)
            .child(
                text(choice.label.clone())
                    .font(k.ty.ui_compact)
                    .color(if is_current || is_selected {
                        c.text_base
                    } else {
                        c.text_muted
                    })
                    .truncate()
                    .a11y_hidden(),
            );
        if is_selected {
            item = item.fill(active_bg);
        }
        if is_current {
            item = item.child(icon(k.glyph.check, 12.0).color(c.text_accent).a11y_hidden());
        }
        let item = crate::ui::accessible_listbox_option(
            item,
            choice.label.clone(),
            is_selected,
            true,
            k,
            move |s: &mut State, tx: &mut Tx| {
                apply_code_language(s, block_id, &lang_id, tx);
            },
        );
        list = list.child(item);
    }

    let scroll_list = crate::ui::accessible_listbox(
        col()
            .key("code-lang-list")
            .w_full()
            .max_h(240.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(list),
        t.code_lang_list_label,
    )
    .scroll_bar(k);

    let menu = col()
        .key("code-lang-picker")
        .w(crate::ui::scaled_width(k, 220.0))
        .padding(6.0)
        .gap(6.0)
        .radius(10.0)
        .fill(surface.card)
        .child(search)
        .child(scroll_list);

    let anchored = crate::ui::surface::apply_floating_shadows(menu, surface)
        .anchored_fit(
            format!("code-lang-{block_id}"),
            Side::Bottom,
            Align::Start,
            4.0,
        )
        .modal_tx(true, |s: &mut State, tx: &mut Tx| {
            s.dismiss_code_lang_picker(tx);
        });
    overlays.push(anchored);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_id_and_display_normalize_aliases_and_plaintext() {
        assert_eq!(canonical_language_id(None), "");
        assert_eq!(canonical_language_id(Some("  ")), "");
        assert_eq!(canonical_language_id(Some("text")), "");
        assert_eq!(canonical_language_id(Some("PlainText")), "");
        assert_eq!(canonical_language_id(Some("rs")), "rust");
        assert_eq!(canonical_language_id(Some("Golang")), "go");
        assert_eq!(canonical_language_id(Some("ts")), "typescript");
        assert_eq!(canonical_language_id(Some("py")), "python");
        assert_eq!(canonical_language_id(Some("mermaid")), "mermaid");

        assert_eq!(code_language_display(None, Language::En), "Plaintext");
        assert_eq!(
            code_language_display(Some("text"), Language::En),
            "Plaintext"
        );
        assert_eq!(code_language_display(None, Language::Zh), "纯文本");
        assert_eq!(code_language_display(Some("text"), Language::Zh), "纯文本");
        assert_eq!(code_language_display(Some("rs"), Language::En), "Rust");
        assert_eq!(code_language_display(Some("c++"), Language::En), "C++");
        assert_eq!(code_language_display(Some("bash"), Language::En), "Bash");
        assert_eq!(
            code_language_display(Some("mermaid"), Language::En),
            "Mermaid"
        );
        assert_eq!(code_language_display(Some("mmd"), Language::En), "Mermaid");
        assert_eq!(code_language_display(Some("cobol"), Language::En), "cobol");
    }

    #[test]
    fn filter_code_languages_ranks_prefix_matches_and_appends_custom_token() {
        let go_matches = filter_code_languages("go", Language::En);
        assert_eq!(go_matches[0].id, "go");
        assert!(!go_matches[0].custom);

        let rs_matches = filter_code_languages("rs", Language::En);
        assert!(rs_matches.iter().any(|c| c.id == "rust" && !c.custom));
        assert!(!rs_matches.iter().any(|c| c.custom));

        let mermaid_matches = filter_code_languages("mmd", Language::En);
        assert_eq!(mermaid_matches[0].id, "mermaid");
        assert!(!mermaid_matches[0].custom);

        let zh_plain = filter_code_languages("纯文本", Language::Zh);
        assert_eq!(zh_plain[0].id, "");
        assert_eq!(zh_plain[0].label, "纯文本");
        assert!(!zh_plain[0].custom);

        let custom_matches = filter_code_languages("cobol", Language::En);
        assert_eq!(
            custom_matches,
            vec![CodeLangChoice {
                id: "cobol".to_owned(),
                label: "cobol".to_owned(),
                custom: true,
            }]
        );
    }
}
