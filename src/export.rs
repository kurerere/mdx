use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use pulldown_cmark::{
    CodeBlockKind, CowStr, Event, HeadingLevel, LinkType, Parser, Tag, TagEnd, html,
};

use crate::app::{State, file_name};
use crate::doc_store::FingerprintSnapshot;
use crate::i18n::{
    Language, error_export_browser_failed, error_export_browser_launch,
    error_export_browser_timeout, error_export_empty_output, error_export_write_file, strings,
};
use crate::math::render_tex_to_mathml;
use crate::mermaid::{is_mermaid_language, mermaid_diagram_alt, mermaid_style};
use crate::rich_md::{AlertKind, markdown_options};
use crate::selection::sanitize_html_link_href;
use crate::settings::{DEFAULT_BASE_FONT, DEFAULT_CODE_FONT, ProseWidth, ThemePreset};
use crate::ui::kit_with_preset;
use crate::worker::{SingleThreadWorker, WorkerPolicy};

const PDF_RENDER_TIMEOUT: Duration = Duration::from_secs(30);
const PDF_POLL_INTERVAL: Duration = Duration::from_millis(25);
pub(crate) const MAX_EXPORT_CSS_BYTES: u64 = 1024 * 1024;
const EXPORT_HTML_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; base-uri 'none'; form-action 'none'";
const PRINT_HTML_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data:; font-src data:; base-uri 'none'; form-action 'none'";
const MAX_INLINE_IMAGE_BYTES: u64 = 16 * 1024 * 1024;
const PDF_PROFILE_PREFERENCES: &[u8] =
    br#"{"profile":{"default_content_setting_values":{"javascript":2}}}"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ExportFormat {
    Html,
    Pdf,
}

impl ExportFormat {
    pub(crate) const fn extension(self) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Pdf => "pdf",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum ExportJobKind {
    Export(ExportFormat),
    Print,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExportNoticeKind {
    InProgress,
    Completed,
    PdfFallback,
    PrintReady,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExportNotice {
    pub(crate) message: String,
    pub(crate) open_path: Option<PathBuf>,
    pub(crate) kind: ExportNoticeKind,
}

impl ExportNotice {
    pub(crate) fn in_progress(message: String) -> Self {
        Self {
            message,
            open_path: None,
            kind: ExportNoticeKind::InProgress,
        }
    }

    pub(crate) fn completed(message: String, open_path: Option<PathBuf>) -> Self {
        Self {
            message,
            open_path,
            kind: ExportNoticeKind::Completed,
        }
    }

    pub(crate) fn pdf_fallback(message: String, html_path: PathBuf) -> Self {
        Self {
            message,
            open_path: Some(html_path),
            kind: ExportNoticeKind::PdfFallback,
        }
    }

    pub(crate) fn print_ready(message: String, html_path: PathBuf) -> Self {
        Self {
            message,
            open_path: Some(html_path),
            kind: ExportNoticeKind::PrintReady,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportCssFallback {
    Missing { path: PathBuf },
    TooLarge { path: PathBuf, max_bytes: u64 },
    Unreadable { path: PathBuf, error: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HtmlExportOptions {
    pub(crate) title: String,
    pub(crate) dark: bool,
    pub(crate) preset: ThemePreset,
    pub(crate) lang: Language,
    pub(crate) prose_width: ProseWidth,
    pub(crate) base_font: String,
    pub(crate) code_font: String,
    pub(crate) include_outline: bool,
    pub(crate) custom_css: Option<String>,
    pub(crate) custom_css_path: Option<PathBuf>,
    pub(crate) auto_print: bool,
    pub(crate) base_dir: Option<PathBuf>,
}

fn sanitize_css_font_family(font: &str) -> String {
    font.chars()
        .filter(|&ch| {
            !matches!(
                ch,
                '<' | '>' | ';' | '{' | '}' | '\\' | '"' | '\'' | '\n' | '\r'
            ) && !ch.is_control()
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

impl HtmlExportOptions {
    pub(crate) fn new(
        title: impl Into<String>,
        dark: bool,
        lang: Language,
        base_font: Option<&str>,
        code_font: Option<&str>,
    ) -> Self {
        let preset = if dark {
            ThemePreset::Dark
        } else {
            ThemePreset::Light
        };
        Self {
            title: title.into(),
            dark,
            preset,
            lang,
            prose_width: ProseWidth::Standard,
            base_font: base_font
                .map(sanitize_css_font_family)
                .filter(|s| !s.is_empty())
                .map(|f| format!("\"{f}\", {DEFAULT_BASE_FONT}"))
                .unwrap_or_else(|| DEFAULT_BASE_FONT.to_owned()),
            code_font: code_font
                .map(sanitize_css_font_family)
                .filter(|s| !s.is_empty())
                .map(|f| format!("\"{f}\", {DEFAULT_CODE_FONT}"))
                .unwrap_or_else(|| DEFAULT_CODE_FONT.to_owned()),
            include_outline: true,
            custom_css: None,
            custom_css_path: None,
            auto_print: false,
            base_dir: None,
        }
    }

    pub(crate) fn with_preset(mut self, preset: ThemePreset) -> Self {
        self.preset = preset;
        self.dark = preset.is_dark();
        self
    }

    pub(crate) fn with_prose_width(mut self, prose_width: ProseWidth) -> Self {
        self.prose_width = prose_width;
        self
    }

    pub(crate) fn with_custom_css_path(mut self, path: Option<PathBuf>) -> Self {
        self.custom_css_path = path;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_custom_css(mut self, css: impl Into<String>) -> Self {
        self.custom_css = Some(css.into());
        self
    }
}

pub(crate) fn sanitize_custom_export_css(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let bytes = css.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == 0 {
            idx += 1;
            continue;
        }
        if idx + 7 <= bytes.len()
            && bytes[idx] == b'<'
            && bytes[idx + 1] == b'/'
            && bytes[idx + 2..idx + 7].eq_ignore_ascii_case(b"style")
        {
            out.push_str("<\\/");
            idx += 2;
            continue;
        }
        let ch = css[idx..].chars().next().expect("valid utf-8 boundary");
        out.push(ch);
        idx += ch.len_utf8();
    }
    out
}

pub(crate) fn load_custom_export_css(path: &Path) -> (Option<String>, Option<ExportCssFallback>) {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return (
                None,
                Some(ExportCssFallback::Missing {
                    path: path.to_path_buf(),
                }),
            );
        }
        Err(err) => {
            return (
                None,
                Some(ExportCssFallback::Unreadable {
                    path: path.to_path_buf(),
                    error: err.to_string(),
                }),
            );
        }
    };
    if !meta.is_file() {
        return (
            None,
            Some(ExportCssFallback::Unreadable {
                path: path.to_path_buf(),
                error: "not a regular file".to_owned(),
            }),
        );
    }
    if meta.len() > MAX_EXPORT_CSS_BYTES {
        return (
            None,
            Some(ExportCssFallback::TooLarge {
                path: path.to_path_buf(),
                max_bytes: MAX_EXPORT_CSS_BYTES,
            }),
        );
    }

    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return (
                None,
                Some(ExportCssFallback::Missing {
                    path: path.to_path_buf(),
                }),
            );
        }
        Err(err) => {
            return (
                None,
                Some(ExportCssFallback::Unreadable {
                    path: path.to_path_buf(),
                    error: err.to_string(),
                }),
            );
        }
    };

    let mut buf = Vec::new();
    if let Err(err) = file.take(MAX_EXPORT_CSS_BYTES + 1).read_to_end(&mut buf) {
        return (
            None,
            Some(ExportCssFallback::Unreadable {
                path: path.to_path_buf(),
                error: err.to_string(),
            }),
        );
    }
    if buf.len() as u64 > MAX_EXPORT_CSS_BYTES {
        return (
            None,
            Some(ExportCssFallback::TooLarge {
                path: path.to_path_buf(),
                max_bytes: MAX_EXPORT_CSS_BYTES,
            }),
        );
    }
    match String::from_utf8(buf) {
        Ok(raw) => (Some(sanitize_custom_export_css(&raw)), None),
        Err(err) => (
            None,
            Some(ExportCssFallback::Unreadable {
                path: path.to_path_buf(),
                error: err.to_string(),
            }),
        ),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OutlineHeading {
    pub(crate) level: u8,
    pub(crate) id: String,
    pub(crate) text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RenderedHtml {
    pub(crate) html: String,
    pub(crate) headings: Vec<OutlineHeading>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportError {
    Io(String),
    BrowserLaunch(String),
    BrowserFailed { code: Option<i32>, stderr: String },
    BrowserTimeout,
    EmptyOutput,
}

impl ExportError {
    pub(crate) fn localized_message(&self, lang: Language, path: &Path) -> String {
        let name = file_name(path);
        match self {
            Self::Io(_) => error_export_write_file(lang, &name),
            Self::BrowserLaunch(_) => error_export_browser_launch(lang),
            Self::BrowserFailed { .. } => error_export_browser_failed(lang),
            Self::BrowserTimeout => error_export_browser_timeout(lang),
            Self::EmptyOutput => error_export_empty_output(lang, &name),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExportOutcome {
    Exported {
        path: PathBuf,
        format: ExportFormat,
    },
    PdfFallbackReady {
        html_path: PathBuf,
    },
    PrintReady {
        html_path: PathBuf,
    },
    Failed {
        error: ExportError,
        fallback_html_path: Option<PathBuf>,
    },
}

static PRINT_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn temp_print_html_path(doc_title: &str) -> PathBuf {
    let trimmed = doc_title.trim();
    let stem = Path::new(trimmed)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("document");
    let sanitized: String = stem
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let safe_stem = sanitized.trim_matches('-');
    let safe_stem = if safe_stem.is_empty() {
        "document"
    } else {
        safe_stem
    };
    let pid = std::process::id();
    let seq = PRINT_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("mdx-print-{safe_stem}-{pid}-{seq}.print.html"))
}

pub(crate) fn render_markdown_to_html_fragment_with_lang(markdown: &str, lang: Language) -> String {
    let events: Vec<Event<'_>> = Parser::new_ext(markdown, markdown_options()).collect();
    let sanitized_events = sanitize_export_events(events, ImageUrlPolicy::HtmlFragment);
    let accessible_events = enhance_export_accessibility(
        sanitized_events,
        lang,
        ThemePreset::Light,
        ProseWidth::Standard,
    );
    let mut out = String::new();
    html::push_html(&mut out, accessible_events.into_iter());
    out
}

#[cfg(test)]
pub(crate) fn render_markdown_to_html_fragment(markdown: &str) -> String {
    render_markdown_to_html_fragment_with_lang(markdown, Language::En)
}

pub(crate) fn default_export_file_name(doc_title: &str, format: ExportFormat) -> String {
    let trimmed = doc_title.trim();
    let stem = Path::new(trimmed)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("document");
    format!("{stem}.{}", format.extension())
}

pub(crate) fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

pub(crate) fn slugify_heading(text: &str) -> String {
    let mut slug = String::with_capacity(text.len());
    let mut prev_dash = false;
    for ch in text.trim().chars() {
        if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                slug.push(lower);
            }
            prev_dash = false;
        } else if (ch.is_whitespace() || ch == '-' || ch == '_' || ch == '/')
            && !prev_dash
            && !slug.is_empty()
        {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "section".to_owned()
    } else {
        slug
    }
}

fn heading_level_num(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

struct ActiveHeading<'a> {
    level: HeadingLevel,
    classes: Vec<CowStr<'a>>,
    attrs: Vec<(CowStr<'a>, Option<CowStr<'a>>)>,
    inner_events: Vec<Event<'a>>,
    plain_text: String,
}

struct ActiveTocParagraph<'a> {
    start: usize,
    events: Vec<Event<'a>>,
    plain_text: String,
    is_plain: bool,
}

enum ExportSegment<'a> {
    Events(Vec<Event<'a>>),
    Toc,
}

pub(crate) fn render_markdown_to_html_document(
    markdown: &str,
    options: &HtmlExportOptions,
) -> RenderedHtml {
    let parser = Parser::new_ext(markdown, markdown_options()).into_offset_iter();
    let mut segments: Vec<ExportSegment<'_>> = Vec::new();
    let mut processed_events: Vec<Event<'_>> = Vec::new();
    let mut headings: Vec<OutlineHeading> = Vec::new();
    let mut slug_counts: HashMap<String, usize> = HashMap::new();

    let mut active_heading: Option<ActiveHeading<'_>> = None;
    let mut active_toc_para: Option<ActiveTocParagraph<'_>> = None;
    let mut container_depth = 0usize;

    for (event, range) in parser {
        if let Some(mut active) = active_heading.take() {
            match event {
                Event::End(TagEnd::Heading(end_level)) if end_level == active.level => {
                    let base_slug = slugify_heading(&active.plain_text);
                    let count = slug_counts.entry(base_slug.clone()).or_insert(0);
                    let unique_id = if *count == 0 {
                        base_slug
                    } else {
                        format!("{base_slug}-{}", *count)
                    };
                    *count += 1;

                    let heading_text = active.plain_text.trim().to_owned();
                    headings.push(OutlineHeading {
                        level: heading_level_num(active.level),
                        id: unique_id.clone(),
                        text: heading_text,
                    });

                    processed_events.push(Event::Start(Tag::Heading {
                        level: active.level,
                        id: Some(CowStr::from(unique_id)),
                        classes: active.classes,
                        attrs: active.attrs,
                    }));
                    processed_events.extend(active.inner_events);
                    processed_events.push(Event::End(TagEnd::Heading(end_level)));
                }
                other => {
                    match &other {
                        Event::Text(t)
                        | Event::Code(t)
                        | Event::InlineMath(t)
                        | Event::DisplayMath(t) => active.plain_text.push_str(t),
                        Event::SoftBreak | Event::HardBreak => active.plain_text.push(' '),
                        _ => {}
                    }
                    active.inner_events.push(other);
                    active_heading = Some(active);
                }
            }
            continue;
        }

        if let Some(mut para) = active_toc_para.take() {
            match event {
                Event::End(TagEnd::Paragraph) => {
                    let is_toc = para.is_plain
                        && para.plain_text.trim().eq_ignore_ascii_case("[TOC]")
                        && markdown
                            .get(para.start..range.end)
                            .is_some_and(|raw| raw.trim().eq_ignore_ascii_case("[TOC]"));
                    if is_toc {
                        if !processed_events.is_empty() {
                            segments
                                .push(ExportSegment::Events(std::mem::take(&mut processed_events)));
                        }
                        segments.push(ExportSegment::Toc);
                    } else {
                        processed_events.push(Event::Start(Tag::Paragraph));
                        processed_events.extend(para.events);
                        processed_events.push(Event::End(TagEnd::Paragraph));
                    }
                }
                other => {
                    match &other {
                        Event::Text(t)
                            if para.is_plain && para.plain_text.len() + t.len() <= 64 =>
                        {
                            para.plain_text.push_str(t);
                        }
                        _ => {
                            para.is_plain = false;
                        }
                    }
                    para.events.push(other);
                    active_toc_para = Some(para);
                }
            }
            continue;
        }

        match event {
            Event::Start(Tag::Heading {
                level,
                classes,
                attrs,
                ..
            }) => {
                active_heading = Some(ActiveHeading {
                    level,
                    classes,
                    attrs,
                    inner_events: Vec::new(),
                    plain_text: String::new(),
                });
            }
            Event::Start(Tag::Paragraph) if container_depth == 0 => {
                active_toc_para = Some(ActiveTocParagraph {
                    start: range.start,
                    events: Vec::new(),
                    plain_text: String::new(),
                    is_plain: true,
                });
            }
            Event::Start(Tag::BlockQuote(_) | Tag::List(_)) => {
                container_depth += 1;
                processed_events.push(event);
            }
            Event::End(TagEnd::BlockQuote(_) | TagEnd::List(_)) => {
                container_depth = container_depth.saturating_sub(1);
                processed_events.push(event);
            }
            other => {
                processed_events.push(other);
            }
        }
    }

    // Flush any unclosed heading or paragraph defensively.
    if let Some(active) = active_heading {
        processed_events.push(Event::Start(Tag::Heading {
            level: active.level,
            id: None,
            classes: active.classes,
            attrs: active.attrs,
        }));
        processed_events.extend(active.inner_events);
    }
    if let Some(para) = active_toc_para {
        processed_events.push(Event::Start(Tag::Paragraph));
        processed_events.extend(para.events);
    }
    if !processed_events.is_empty() {
        segments.push(ExportSegment::Events(processed_events));
    }

    let inline_toc_html = render_inline_toc_nav(&headings, options.lang);
    let image_policy = ImageUrlPolicy::StandaloneExport {
        base_dir: options.base_dir.as_deref(),
    };
    let mut body_html = String::new();
    for segment in segments {
        match segment {
            ExportSegment::Events(events) => {
                let sanitized_events = sanitize_export_events(events, image_policy);
                let accessible_events = enhance_export_accessibility(
                    sanitized_events,
                    options.lang,
                    options.preset,
                    options.prose_width,
                );
                html::push_html(&mut body_html, accessible_events.into_iter());
            }
            ExportSegment::Toc => {
                body_html.push_str(&inline_toc_html);
            }
        }
    }

    let (skip_link_html, outline_html) = if options.include_outline && !headings.is_empty() {
        let skip_label = escape_html(strings(options.lang).export_skip_to_content);
        (
            format!("    <a class=\"mdx-skip-link\" href=\"#mdx-content\">{skip_label}</a>\n"),
            render_outline_nav(&headings, options.lang),
        )
    } else {
        (String::new(), String::new())
    };

    let html_lang = match options.lang {
        Language::Zh => "zh-CN",
        Language::En => "en",
    };
    let escaped_title = escape_html(&options.title);
    let css = build_export_css(options);
    let csp = if options.auto_print {
        PRINT_HTML_CSP
    } else {
        EXPORT_HTML_CSP
    };
    let print_script = if options.auto_print {
        "  <script>window.addEventListener('load', function () { window.print(); });</script>\n"
    } else {
        ""
    };

    let full_html = format!(
        concat!(
            "<!DOCTYPE html>\n",
            "<html lang=\"{lang}\" data-theme=\"{theme}\">\n",
            "<head>\n",
            "  <meta charset=\"utf-8\">\n",
            "  <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n",
            "  <meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\">\n",
            "  <title>{title}</title>\n",
            "  <style>\n{css}\n  </style>\n",
            "</head>\n",
            "<body>\n",
            "  <div class=\"mdx-document\">\n",
            "{skip_link}",
            "{outline}",
            "    <main id=\"mdx-content\" class=\"mdx-prose\">\n",
            "      <article>\n",
            "{body}",
            "      </article>\n",
            "    </main>\n",
            "  </div>\n",
            "{print_script}",
            "</body>\n",
            "</html>\n",
        ),
        lang = html_lang,
        theme = options.preset.slug(),
        csp = csp,
        title = escaped_title,
        css = css,
        skip_link = skip_link_html,
        outline = outline_html,
        body = body_html,
        print_script = print_script,
    );

    RenderedHtml {
        html: full_html,
        headings,
    }
}

fn has_url_scheme(url: &str) -> bool {
    if url.starts_with("//") {
        return true;
    }
    let Some(colon_idx) = url.find(':') else {
        return false;
    };
    if colon_idx == 0 {
        return false;
    }
    let scheme = &url[..colon_idx];
    let mut bytes = scheme.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

pub(crate) fn is_safe_raster_data_image_uri(url: &str) -> bool {
    let Some(rest) = url.get(..5).filter(|p| p.eq_ignore_ascii_case("data:")) else {
        return false;
    };
    let _ = rest;
    let body = &url[5..];
    let Some((meta, _payload)) = body.split_once(',') else {
        return false;
    };
    let meta_lower = meta.trim().to_ascii_lowercase();
    let Some(mime) = meta_lower.strip_suffix(";base64") else {
        return false;
    };
    matches!(
        mime.trim(),
        "image/png"
            | "image/jpeg"
            | "image/jpg"
            | "image/gif"
            | "image/webp"
            | "image/bmp"
            | "image/avif"
            | "image/x-icon"
            | "image/vnd.microsoft.icon"
    )
}

fn image_mime_for_extension(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "avif" => Some("image/avif"),
        "ico" => Some("image/x-icon"),
        _ => None,
    }
}

fn percent_decode_relative_path(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            let decoded = ((hi << 4) | lo) as u8;
            if decoded == 0 {
                return None;
            }
            out.push(decoded);
            i += 3;
        } else {
            if bytes[i] == 0 {
                return None;
            }
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn inline_validated_local_image(raw_url: &str, base_dir: &Path) -> Option<String> {
    let trimmed = raw_url.trim();
    let path_part = trimmed.split(['?', '#']).next().unwrap_or_default().trim();
    if path_part.is_empty() {
        return None;
    }
    let decoded = percent_decode_relative_path(path_part)?;
    if decoded.starts_with('/') || decoded.starts_with('\\') {
        return None;
    }
    let rel = Path::new(&decoded);
    if rel.is_absolute() {
        return None;
    }
    for component in rel.components() {
        match component {
            std::path::Component::CurDir | std::path::Component::Normal(_) => {}
            std::path::Component::ParentDir
            | std::path::Component::RootDir
            | std::path::Component::Prefix(_) => return None,
        }
    }

    let canonical_base = std::fs::canonicalize(base_dir).ok()?;
    let candidate = canonical_base.join(rel);
    let canonical_candidate = std::fs::canonicalize(&candidate).ok()?;
    if !canonical_candidate.starts_with(&canonical_base) {
        return None;
    }

    let meta = std::fs::metadata(&canonical_candidate).ok()?;
    if !meta.is_file() || meta.len() > MAX_INLINE_IMAGE_BYTES {
        return None;
    }
    let mime = image_mime_for_extension(&canonical_candidate)?;
    let bytes = std::fs::read(&canonical_candidate).ok()?;
    Some(format!("data:{mime};base64,{}", encode_base64(&bytes)))
}

#[derive(Clone, Copy)]
enum ImageUrlPolicy<'a> {
    StandaloneExport { base_dir: Option<&'a Path> },
    HtmlFragment,
}

fn is_http_or_https_url(url: &str) -> bool {
    if let Some(prefix) = url.get(..7)
        && prefix.eq_ignore_ascii_case("http://")
    {
        return url.len() > 7;
    }
    if let Some(prefix) = url.get(..8)
        && prefix.eq_ignore_ascii_case("https://")
    {
        return url.len() > 8;
    }
    false
}

fn sanitize_image_dest_url(raw_url: &str, policy: ImageUrlPolicy<'_>) -> Option<String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    if is_safe_raster_data_image_uri(trimmed) {
        return Some(trimmed.to_owned());
    }
    match policy {
        ImageUrlPolicy::StandaloneExport { base_dir } => {
            if has_url_scheme(trimmed) {
                return None;
            }
            base_dir.and_then(|dir| inline_validated_local_image(trimmed, dir))
        }
        ImageUrlPolicy::HtmlFragment => {
            if is_http_or_https_url(trimmed) {
                Some(trimmed.to_owned())
            } else {
                None
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinkEndAction {
    CloseLink,
    CloseWikiSpan,
    Drop,
}

fn sanitize_export_events<'a>(
    events: Vec<Event<'a>>,
    image_policy: ImageUrlPolicy<'_>,
) -> Vec<Event<'a>> {
    let mut out = Vec::with_capacity(events.len());
    let mut link_stack: Vec<LinkEndAction> = Vec::new();
    let mut image_allowed_stack: Vec<bool> = Vec::new();

    for event in events {
        match event {
            Event::Html(raw) | Event::InlineHtml(raw) => {
                out.push(Event::Text(raw));
            }
            Event::Start(Tag::Link {
                link_type: LinkType::WikiLink { .. },
                dest_url,
                title,
                id,
            }) => {
                let (target, heading) = crate::wikilink::split_target_and_heading(&dest_url);
                if target.is_empty()
                    && let Some(heading) = heading
                {
                    let href = format!("#{}", slugify_heading(heading));
                    link_stack.push(LinkEndAction::CloseLink);
                    out.push(Event::Start(Tag::Link {
                        link_type: LinkType::Inline,
                        dest_url: CowStr::from(href),
                        title,
                        id,
                    }));
                } else {
                    let target_attr = escape_html(dest_url.trim());
                    link_stack.push(LinkEndAction::CloseWikiSpan);
                    out.push(Event::InlineHtml(CowStr::from(format!(
                        "<span class=\"mdx-wikilink\" data-wikilink-target=\"{target_attr}\">"
                    ))));
                }
            }
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                if let Some(safe_url) = sanitize_html_link_href(&dest_url) {
                    link_stack.push(LinkEndAction::CloseLink);
                    out.push(Event::Start(Tag::Link {
                        link_type,
                        dest_url: CowStr::from(safe_url.to_owned()),
                        title,
                        id,
                    }));
                } else {
                    link_stack.push(LinkEndAction::Drop);
                }
            }
            Event::End(TagEnd::Link) => match link_stack.pop().unwrap_or(LinkEndAction::Drop) {
                LinkEndAction::CloseLink => out.push(Event::End(TagEnd::Link)),
                LinkEndAction::CloseWikiSpan => {
                    out.push(Event::InlineHtml(CowStr::from("</span>")));
                }
                LinkEndAction::Drop => {}
            },
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                if let Some(safe_url) = sanitize_image_dest_url(&dest_url, image_policy) {
                    image_allowed_stack.push(true);
                    out.push(Event::Start(Tag::Image {
                        link_type,
                        dest_url: CowStr::from(safe_url),
                        title,
                        id,
                    }));
                } else {
                    image_allowed_stack.push(false);
                }
            }
            Event::End(TagEnd::Image) => {
                if image_allowed_stack.pop().unwrap_or(false) {
                    out.push(Event::End(TagEnd::Image));
                }
            }
            other => out.push(other),
        }
    }

    out
}

fn task_item_plain_text(remaining_events: &[Event<'_>]) -> String {
    let mut raw = String::new();
    for event in remaining_events {
        match event {
            Event::Start(Tag::List(_) | Tag::CodeBlock(_)) | Event::End(TagEnd::Item) => break,
            Event::Text(t) | Event::Code(t) | Event::InlineMath(t) | Event::DisplayMath(t) => {
                raw.push_str(t);
            }
            Event::SoftBreak | Event::HardBreak | Event::End(TagEnd::Paragraph) => raw.push(' '),
            _ => {}
        }
    }
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn decode_basic_xml_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        if let Some(semi) = after.find(';') {
            let entity = &after[1..semi];
            let decoded = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" | "#39" | "#x27" | "#X27" => Some('\''),
                _ => {
                    if let Some(hex) = entity
                        .strip_prefix("#x")
                        .or_else(|| entity.strip_prefix("#X"))
                    {
                        u32::from_str_radix(hex, 16)
                            .ok()
                            .and_then(char::from_u32)
                            .filter(|&c| c != '\0')
                    } else if let Some(dec) = entity.strip_prefix('#') {
                        dec.parse::<u32>()
                            .ok()
                            .and_then(char::from_u32)
                            .filter(|&c| c != '\0')
                    } else {
                        None
                    }
                }
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &after[1..];
    }
    out.push_str(rest);
    out
}

fn is_valid_svg_number(val: &str) -> bool {
    let trimmed = val.trim();
    !trimmed.is_empty() && trimmed.parse::<f32>().is_ok_and(|n| n.is_finite())
}

fn is_valid_svg_viewbox(val: &str) -> bool {
    let parts: Vec<&str> = val
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .collect();
    parts.len() == 4 && parts.iter().all(|p| is_valid_svg_number(p))
}

fn is_valid_svg_color(val: &str) -> bool {
    let trimmed = val.trim();
    if trimmed == "none" || trimmed == "currentColor" {
        return true;
    }
    if let Some(hex) = trimmed.strip_prefix('#') {
        return matches!(hex.len(), 3 | 6) && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    false
}

fn is_valid_svg_path_d(val: &str) -> bool {
    !val.trim().is_empty()
        && val.bytes().all(|b| {
            b.is_ascii_digit()
                || b.is_ascii_whitespace()
                || matches!(
                    b,
                    b'M' | b'm'
                        | b'L'
                        | b'l'
                        | b'H'
                        | b'h'
                        | b'V'
                        | b'v'
                        | b'C'
                        | b'c'
                        | b'S'
                        | b's'
                        | b'Q'
                        | b'q'
                        | b'T'
                        | b't'
                        | b'A'
                        | b'a'
                        | b'Z'
                        | b'z'
                        | b'.'
                        | b','
                        | b'-'
                        | b'+'
                )
        })
}

fn is_valid_svg_transform(val: &str) -> bool {
    let mut rest = val.trim();
    if rest.is_empty() {
        return false;
    }
    while !rest.is_empty() {
        let Some(open) = rest.find('(') else {
            return false;
        };
        let fn_name = rest[..open].trim();
        if !matches!(fn_name, "translate" | "scale") {
            return false;
        }
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find(')') else {
            return false;
        };
        let args = &after_open[..close];
        let nums: Vec<&str> = args
            .split(|c: char| c.is_ascii_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .collect();
        if nums.is_empty() || nums.len() > 2 || !nums.iter().all(|n| is_valid_svg_number(n)) {
            return false;
        }
        rest = after_open[close + 1..].trim();
    }
    true
}

fn is_valid_svg_font_family(val: &str) -> bool {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed
        .as_bytes()
        .windows(3)
        .any(|w| w.eq_ignore_ascii_case(b"url"))
    {
        return false;
    }
    trimmed.chars().all(|c| {
        !c.is_control() && !matches!(c, ';' | '<' | '>' | '"' | '\\' | '(' | ')' | '{' | '}')
    })
}

fn is_valid_svg_aria_label(val: &str) -> bool {
    !val.is_empty() && val.chars().all(|c| !c.is_control())
}

fn is_valid_svg_id_token(token: &str) -> bool {
    let mut chars = token.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':' | '.'))
}

fn is_valid_svg_id_list(val: &str) -> bool {
    let mut tokens = val.split_ascii_whitespace();
    tokens.next().is_some_and(is_valid_svg_id_token) && tokens.all(is_valid_svg_id_token)
}

fn validate_svg_attr(tag: &str, name: &str, raw_value: &str) -> Option<String> {
    let decoded = decode_basic_xml_entities(raw_value);
    let value = decoded.trim();
    if value.is_empty()
        || name.len() >= 2 && name[..2].eq_ignore_ascii_case("on")
        || value
            .as_bytes()
            .windows(11)
            .any(|w| w.eq_ignore_ascii_case(b"javascript:"))
        || value
            .as_bytes()
            .windows(4)
            .any(|w| w.eq_ignore_ascii_case(b"url("))
    {
        return None;
    }

    let valid = match (tag, name) {
        ("svg", "xmlns") => value == "http://www.w3.org/2000/svg",
        ("svg", "width" | "height") => is_valid_svg_number(value),
        ("svg", "viewBox") => is_valid_svg_viewbox(value),
        ("svg", "role") => matches!(value, "img" | "graphics-document"),
        ("svg", "aria-label") => is_valid_svg_aria_label(value),
        ("svg", "aria-labelledby") => is_valid_svg_id_list(value),
        ("g", "transform") => is_valid_svg_transform(value),
        ("path", "d") => is_valid_svg_path_d(value),
        ("path" | "rect", "fill" | "stroke") => is_valid_svg_color(value),
        ("path" | "rect", "fill-opacity" | "stroke-opacity" | "stroke-width") => {
            is_valid_svg_number(value)
        }
        ("path", "stroke-linecap") => matches!(value, "butt" | "round" | "square"),
        ("path", "stroke-linejoin") => matches!(value, "miter" | "round" | "bevel"),
        ("rect", "x" | "y" | "width" | "height" | "rx" | "ry") => is_valid_svg_number(value),
        ("text", "fill") => is_valid_svg_color(value),
        ("text", "fill-opacity") => is_valid_svg_number(value),
        ("text" | "tspan", "x" | "y" | "font-size" | "font-weight") => is_valid_svg_number(value),
        ("text" | "tspan", "font-family") => is_valid_svg_font_family(value),
        ("text" | "tspan", "font-style") => matches!(value, "normal" | "italic" | "oblique"),
        ("text", "text-anchor") => matches!(value, "start" | "middle" | "end"),
        _ => false,
    };

    if valid { Some(value.to_owned()) } else { None }
}

fn parse_svg_tag_attributes(mut input: &str) -> Vec<(&str, &str)> {
    let mut attrs = Vec::new();
    loop {
        input = input.trim_start();
        if input.is_empty() {
            break;
        }
        let name_end = input
            .find(|c: char| c.is_ascii_whitespace() || c == '=')
            .unwrap_or(input.len());
        let name = &input[..name_end];
        input = input[name_end..].trim_start();
        if !input.starts_with('=') {
            // Skip malformed or boolean attribute without a quoted value.
            continue;
        }
        input = input[1..].trim_start();
        let Some(quote) = input.chars().next().filter(|&c| c == '"' || c == '\'') else {
            break;
        };
        let rest = &input[1..];
        let Some(val_end) = rest.find(quote) else {
            break;
        };
        let value = &rest[..val_end];
        if !name.is_empty() {
            attrs.push((name, value));
        }
        input = &rest[val_end + 1..];
    }
    attrs
}

pub(crate) fn sanitize_mermaid_svg(svg: &str) -> Option<String> {
    const ALLOWED_TAGS: &[&str] = &["svg", "g", "path", "rect", "text", "tspan", "title", "desc"];

    let mut out = String::with_capacity(svg.len());
    let mut open_stack: Vec<&'static str> = Vec::new();
    let mut skip_stack: Vec<String> = Vec::new();
    let mut saw_root_svg = false;
    let mut closed_root_svg = false;

    let bytes = svg.as_bytes();
    let mut cursor = 0;
    while cursor < bytes.len() {
        let Some(rel_lt) = svg[cursor..].find('<') else {
            if skip_stack.is_empty() && !open_stack.is_empty() {
                let text_chunk = &svg[cursor..];
                if !text_chunk.is_empty() {
                    out.push_str(&escape_html(&decode_basic_xml_entities(text_chunk)));
                }
            }
            break;
        };

        if rel_lt > 0 && skip_stack.is_empty() && !open_stack.is_empty() {
            let text_chunk = &svg[cursor..cursor + rel_lt];
            if matches!(
                open_stack.last().copied(),
                Some("text" | "tspan" | "title" | "desc")
            ) {
                out.push_str(&escape_html(&decode_basic_xml_entities(text_chunk)));
            } else if text_chunk.chars().all(char::is_whitespace) {
                out.push_str(text_chunk);
            }
        }

        let tag_start = cursor + rel_lt;
        let rest = &svg[tag_start..];

        // Strip XML comments, CDATA, DOCTYPE, and processing instructions.
        if rest.starts_with("<!--") {
            let end = rest.find("-->")?;
            cursor = tag_start + end + 3;
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            let end = rest.find("]]>")?;
            cursor = tag_start + end + 3;
            continue;
        }
        if rest.starts_with("<?") {
            let end = rest.find("?>")?;
            cursor = tag_start + end + 2;
            continue;
        }
        if rest.starts_with("<!") {
            let end = rest.find('>')?;
            cursor = tag_start + end + 1;
            continue;
        }

        let rel_gt = rest.find('>')?;
        let tag_body = rest[1..rel_gt].trim();
        cursor = tag_start + rel_gt + 1;

        if let Some(close_name_raw) = tag_body.strip_prefix('/') {
            let close_name = close_name_raw.trim();
            if !skip_stack.is_empty() {
                if let Some(pos) = skip_stack
                    .iter()
                    .rposition(|n| n.eq_ignore_ascii_case(close_name))
                {
                    skip_stack.truncate(pos);
                }
                continue;
            }
            let expected = open_stack.pop()?;
            if !expected.eq_ignore_ascii_case(close_name) {
                return None;
            }
            out.push_str("</");
            out.push_str(expected);
            out.push('>');
            if expected == "svg" && open_stack.is_empty() {
                closed_root_svg = true;
                break;
            }
            continue;
        }

        let (inner_body, self_closing) = match tag_body.strip_suffix('/') {
            Some(stripped) => (stripped.trim_end(), true),
            None => (tag_body, false),
        };
        let name_end = inner_body
            .find(char::is_whitespace)
            .unwrap_or(inner_body.len());
        let raw_name = &inner_body[..name_end];
        let raw_attrs = &inner_body[name_end..];

        if !skip_stack.is_empty() {
            if !self_closing && !raw_name.is_empty() {
                skip_stack.push(raw_name.to_owned());
            }
            continue;
        }

        if matches!(open_stack.last().copied(), Some("title" | "desc")) {
            // Keep <title> and <desc> strictly text-only by rejecting nested tags.
            if !self_closing && !raw_name.is_empty() {
                skip_stack.push(raw_name.to_owned());
            }
            continue;
        }

        let Some(&canonical_tag) = ALLOWED_TAGS
            .iter()
            .find(|&&allowed| allowed.eq_ignore_ascii_case(raw_name))
        else {
            if !self_closing && !raw_name.is_empty() {
                skip_stack.push(raw_name.to_owned());
            }
            continue;
        };

        if !saw_root_svg {
            if canonical_tag != "svg" || self_closing {
                return None;
            }
            saw_root_svg = true;
        } else if canonical_tag == "svg" {
            // Disallow nested <svg> elements.
            if !self_closing {
                skip_stack.push(raw_name.to_owned());
            }
            continue;
        }

        out.push('<');
        out.push_str(canonical_tag);
        let mut has_xmlns = false;
        for (attr_name, attr_val) in parse_svg_tag_attributes(raw_attrs) {
            if let Some(clean_val) = validate_svg_attr(canonical_tag, attr_name, attr_val) {
                if canonical_tag == "svg" && attr_name == "xmlns" {
                    has_xmlns = true;
                }
                out.push(' ');
                out.push_str(attr_name);
                out.push_str("=\"");
                out.push_str(&escape_html(&clean_val));
                out.push('"');
            }
        }
        if canonical_tag == "svg" && !has_xmlns {
            out.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
        }
        if self_closing {
            out.push_str("/>");
        } else {
            out.push('>');
            open_stack.push(canonical_tag);
        }
    }

    if saw_root_svg && closed_root_svg && open_stack.is_empty() {
        Some(out)
    } else {
        None
    }
}

fn render_mermaid_svg_for_export(
    body: &str,
    preset: ThemePreset,
    prose_width: ProseWidth,
) -> Option<String> {
    let kit = kit_with_preset(preset, 1.0);
    let max_width = (prose_width.max_width().unwrap_or(960.0) - 32.0).max(240.0);
    let style = mermaid_style(&kit, max_width);
    let raw_svg = rune_kit::mermaid::try_svg_bare(body, &style).ok()?;
    sanitize_mermaid_svg(&raw_svg)
}

fn inject_mermaid_svg_a11y(svg: &str, alt: &str) -> String {
    let Some(open_end) = svg.find('>') else {
        return svg.to_owned();
    };
    let open_tag = &svg[..open_end];
    let rest = &svg[open_end + 1..];
    let open_attrs = open_tag.strip_prefix("<svg").unwrap_or("");
    let has_role = parse_svg_tag_attributes(open_attrs)
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("role"));
    let has_title = rest.contains("<title>") || rest.contains("<title ");

    let mut out = String::with_capacity(svg.len() + alt.len() + 32);
    out.push_str(open_tag);
    if !has_role {
        out.push_str(" role=\"img\"");
    }
    out.push('>');
    if !has_title {
        out.push_str("<title>");
        out.push_str(&escape_html(alt));
        out.push_str("</title>");
    }
    out.push_str(rest);
    out
}

fn render_mermaid_code_block_html(
    lang_tag: &str,
    source: &str,
    lang: Language,
    preset: ThemePreset,
    prose_width: ProseWidth,
) -> String {
    if let Some(safe_svg) = render_mermaid_svg_for_export(source, preset, prose_width) {
        let raw_alt = mermaid_diagram_alt(lang, source);
        let alt = escape_html(&raw_alt);
        let accessible_svg = inject_mermaid_svg_a11y(&safe_svg, &raw_alt);
        format!(
            "<figure class=\"mdx-mermaid\" tabindex=\"0\" role=\"region\" aria-label=\"{alt}\">\n{accessible_svg}\n</figure>\n"
        )
    } else {
        let code_region_label = escape_html(strings(lang).export_code_region_label);
        let escaped_lang = escape_html(lang_tag);
        format!(
            "<pre tabindex=\"0\" role=\"region\" aria-label=\"{code_region_label}: {escaped_lang}\" class=\"mdx-mermaid-fallback\"><code class=\"language-{escaped_lang}\">{}</code></pre>\n",
            escape_html(source)
        )
    }
}

fn render_inline_math_html(tex: &str) -> String {
    let trimmed = tex.trim();
    if !trimmed.is_empty()
        && let Ok(mathml) = render_tex_to_mathml(trimmed, false)
    {
        return format!("<span class=\"mdx-math-inline\">{mathml}</span>");
    }
    format!(
        "<code class=\"mdx-math-fallback\">{}</code>",
        escape_html(tex)
    )
}

fn render_display_math_html(tex: &str, standalone_block: bool, lang: Language) -> String {
    let trimmed = tex.trim();
    if !trimmed.is_empty()
        && let Ok(mathml) = render_tex_to_mathml(trimmed, true)
    {
        let math_label = escape_html(strings(lang).export_math_region_label);
        return if standalone_block {
            format!(
                "<div class=\"mdx-math-block\" tabindex=\"0\" role=\"region\" aria-label=\"{math_label}\">{mathml}</div>\n"
            )
        } else {
            format!(
                "<span class=\"mdx-math-block\" tabindex=\"0\" role=\"region\" aria-label=\"{math_label}\">{mathml}</span>"
            )
        };
    }
    if standalone_block {
        let code_region_label = escape_html(strings(lang).export_code_region_label);
        format!(
            "<pre tabindex=\"0\" role=\"region\" aria-label=\"{code_region_label}: math\" class=\"mdx-math-fallback\"><code class=\"language-math\">{}</code></pre>\n",
            escape_html(tex)
        )
    } else {
        format!(
            "<code class=\"mdx-math-fallback\">{}</code>",
            escape_html(tex)
        )
    }
}

fn alert_svg_body(alert: AlertKind) -> &'static str {
    match alert {
        AlertKind::Note => {
            r#"<circle cx="8" cy="8" r="6.25" stroke="currentColor" stroke-width="1.5"/><path d="M8 7.2V11.2" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/><circle cx="8" cy="4.9" r="0.9" fill="currentColor"/>"#
        }
        AlertKind::Tip => {
            r#"<path d="M8 1.9a4.35 4.35 0 0 0-2.6 7.84c.42.32.7.8.75 1.33l.05.43h3.6l.05-.43c.05-.53.33-1.01.75-1.33A4.35 4.35 0 0 0 8 1.9Z" stroke="currentColor" stroke-width="1.45" stroke-linejoin="round"/><path d="M6.4 13.7h3.2" stroke="currentColor" stroke-width="1.45" stroke-linecap="round"/>"#
        }
        AlertKind::Important => {
            r#"<path d="M2.25 3.75A1.5 1.5 0 0 1 3.75 2.25h8.5a1.5 1.5 0 0 1 1.5 1.5v6.5a1.5 1.5 0 0 1-1.5 1.5H6.5L3.5 14v-2.25h.25a1.5 1.5 0 0 1-1.5-1.5v-6.5Z" stroke="currentColor" stroke-width="1.45" stroke-linejoin="round"/><path d="M8 4.8v2.9" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/><circle cx="8" cy="9.7" r="0.85" fill="currentColor"/>"#
        }
        AlertKind::Warning => {
            r#"<path d="M7.14 2.75a1 1 0 0 1 1.72 0l5.26 9.15a1 1 0 0 1-.86 1.5H2.74a1 1 0 0 1-.86-1.5l5.26-9.15Z" stroke="currentColor" stroke-width="1.45" stroke-linejoin="round"/><path d="M8 6.1v3.2" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/><circle cx="8" cy="11.35" r="0.85" fill="currentColor"/>"#
        }
        AlertKind::Caution => {
            r#"<path d="M5.4 2.1h5.2l3.3 3.3v5.2l-3.3 3.3H5.4l-3.3-3.3V5.4l3.3-3.3Z" stroke="currentColor" stroke-width="1.45" stroke-linejoin="round"/><path d="M8 5.2v3.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/><circle cx="8" cy="10.9" r="0.85" fill="currentColor"/>"#
        }
    }
}

fn enhance_export_accessibility<'a>(
    events: Vec<Event<'a>>,
    lang: Language,
    preset: ThemePreset,
    prose_width: ProseWidth,
) -> Vec<Event<'a>> {
    let fallback_task_label = strings(lang).task_item;
    let mut labels: Vec<Option<String>> = vec![None; events.len()];
    for (idx, event) in events.iter().enumerate() {
        if matches!(event, Event::TaskListMarker(_)) {
            let text = task_item_plain_text(&events[idx + 1..]);
            let label = if text.is_empty() {
                fallback_task_label.to_owned()
            } else {
                text
            };
            labels[idx] = Some(label);
        }
    }

    let mut out = Vec::with_capacity(events.len());
    let mut blockquote_is_alert: Vec<bool> = Vec::new();
    let mut active_mermaid: Option<(String, String)> = None;
    let mut iter = events.into_iter().enumerate().peekable();

    while let Some((idx, event)) = iter.next() {
        if let Some((lang_tag, mut source)) = active_mermaid.take() {
            match event {
                Event::Text(chunk) | Event::Code(chunk) => {
                    source.push_str(&chunk);
                    active_mermaid = Some((lang_tag, source));
                }
                Event::SoftBreak | Event::HardBreak => {
                    source.push('\n');
                    active_mermaid = Some((lang_tag, source));
                }
                Event::End(TagEnd::CodeBlock) => {
                    let rendered = render_mermaid_code_block_html(
                        &lang_tag,
                        &source,
                        lang,
                        preset,
                        prose_width,
                    );
                    out.push(Event::Html(CowStr::from(rendered)));
                }
                other => {
                    active_mermaid = Some((lang_tag, source));
                    let _ = other;
                }
            }
            continue;
        }

        if matches!(event, Event::Start(Tag::Paragraph)) {
            let is_standalone_display_math =
                matches!(iter.peek(), Some((_, Event::DisplayMath(_))));
            if is_standalone_display_math {
                let (_, math_ev) = iter.next().expect("peeked DisplayMath");
                if matches!(iter.peek(), Some((_, Event::End(TagEnd::Paragraph)))) {
                    let _ = iter.next();
                    if let Event::DisplayMath(tex) = math_ev {
                        let rendered = render_display_math_html(&tex, true, lang);
                        out.push(Event::Html(CowStr::from(rendered)));
                    }
                    continue;
                }
                out.push(event);
                if let Event::DisplayMath(tex) = math_ev {
                    let rendered = render_display_math_html(&tex, false, lang);
                    out.push(Event::InlineHtml(CowStr::from(rendered)));
                }
                continue;
            }
        }

        match event {
            Event::TaskListMarker(checked) => {
                let label = labels[idx].as_deref().unwrap_or(fallback_task_label);
                let escaped_label = escape_html(label);
                let input_html = if checked {
                    format!(
                        "<input disabled=\"\" type=\"checkbox\" checked=\"\" aria-label=\"{escaped_label}\"/>"
                    )
                } else {
                    format!(
                        "<input disabled=\"\" type=\"checkbox\" aria-label=\"{escaped_label}\"/>"
                    )
                };
                out.push(Event::InlineHtml(CowStr::from(input_html)));
            }
            Event::InlineMath(tex) => {
                let rendered = render_inline_math_html(&tex);
                out.push(Event::InlineHtml(CowStr::from(rendered)));
            }
            Event::DisplayMath(tex) => {
                let rendered = render_display_math_html(&tex, false, lang);
                out.push(Event::InlineHtml(CowStr::from(rendered)));
            }
            Event::Start(Tag::BlockQuote(Some(bq_kind))) => {
                blockquote_is_alert.push(true);
                let alert = AlertKind::from_cmark(bq_kind);
                let slug = alert.css_slug();
                let title = escape_html(alert.label(lang));
                let svg = alert_svg_body(alert);
                let open_html = format!(
                    "<div class=\"mdx-alert mdx-alert-{slug}\" role=\"note\">\n<p class=\"mdx-alert-title\"><svg class=\"mdx-alert-icon\" viewBox=\"0 0 16 16\" width=\"16\" height=\"16\" fill=\"none\" aria-hidden=\"true\">{svg}</svg><span>{title}</span></p>\n"
                );
                out.push(Event::Html(CowStr::from(open_html)));
            }
            Event::Start(Tag::BlockQuote(None)) => {
                blockquote_is_alert.push(false);
                out.push(Event::Start(Tag::BlockQuote(None)));
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                if blockquote_is_alert.pop() == Some(true) {
                    out.push(Event::Html(CowStr::from("</div>\n")));
                } else {
                    out.push(Event::End(TagEnd::BlockQuote(None)));
                }
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                let code_region_label = escape_html(strings(lang).export_code_region_label);
                match kind {
                    CodeBlockKind::Fenced(info) => {
                        let code_lang = info
                            .trim()
                            .split([' ', '\t', ','])
                            .next()
                            .unwrap_or_default();
                        if is_mermaid_language(Some(code_lang)) {
                            active_mermaid = Some((code_lang.to_owned(), String::new()));
                        } else if code_lang.is_empty() {
                            out.push(Event::Html(CowStr::from(format!(
                                "<pre tabindex=\"0\" role=\"region\" aria-label=\"{code_region_label}\"><code>"
                            ))));
                        } else {
                            let escaped_lang = escape_html(code_lang);
                            out.push(Event::Html(CowStr::from(format!(
                                "<pre tabindex=\"0\" role=\"region\" aria-label=\"{code_region_label}: {escaped_lang}\"><code class=\"language-{escaped_lang}\">"
                            ))));
                        }
                    }
                    CodeBlockKind::Indented => {
                        out.push(Event::Html(CowStr::from(format!(
                            "<pre tabindex=\"0\" role=\"region\" aria-label=\"{code_region_label}\"><code>"
                        ))));
                    }
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                out.push(Event::Html(CowStr::from("</code></pre>\n")));
            }
            Event::Start(Tag::Table(alignments)) => {
                let table_label = escape_html(strings(lang).export_table_region_label);
                out.push(Event::Html(CowStr::from(format!(
                    "<div class=\"mdx-table-wrap\" tabindex=\"0\" role=\"region\" aria-label=\"{table_label}\">\n"
                ))));
                out.push(Event::Start(Tag::Table(alignments)));
            }
            Event::End(TagEnd::Table) => {
                out.push(Event::End(TagEnd::Table));
                out.push(Event::Html(CowStr::from("</div>\n")));
            }
            other => out.push(other),
        }
    }
    if let Some((lang_tag, source)) = active_mermaid {
        let rendered =
            render_mermaid_code_block_html(&lang_tag, &source, lang, preset, prose_width);
        out.push(Event::Html(CowStr::from(rendered)));
    }
    out
}

fn render_outline_nav(headings: &[OutlineHeading], lang: Language) -> String {
    let t = strings(lang);
    let mut out = String::new();
    out.push_str(&format!(
        "    <nav class=\"mdx-outline\" aria-label=\"{}\">\n",
        escape_html(t.outline_minimap)
    ));
    out.push_str(&format!(
        "      <h2 class=\"mdx-outline-title\">{}</h2>\n",
        escape_html(t.outline)
    ));
    out.push_str("      <ul>\n");
    for h in headings {
        let level = h.level.clamp(1, 6);
        out.push_str(&format!(
            "        <li class=\"mdx-outline-l{level}\"><a href=\"#{id}\">{text}</a></li>\n",
            id = escape_html(&h.id),
            text = escape_html(&h.text),
        ));
    }
    out.push_str("      </ul>\n");
    out.push_str("    </nav>\n");
    out
}

fn render_inline_toc_nav(headings: &[OutlineHeading], lang: Language) -> String {
    if headings.is_empty() {
        return String::new();
    }
    let t = strings(lang);
    let mut out = String::new();
    out.push_str(&format!(
        "<nav class=\"toc\" aria-label=\"{}\">\n",
        escape_html(t.slash_toc)
    ));
    out.push_str("  <ul>\n");
    for h in headings {
        let level = h.level.clamp(1, 6);
        out.push_str(&format!(
            "    <li class=\"toc-l{level}\"><a href=\"#{id}\">{text}</a></li>\n",
            id = escape_html(&h.id),
            text = escape_html(&h.text),
        ));
    }
    out.push_str("  </ul>\n");
    out.push_str("</nav>\n");
    out
}

fn build_export_css(options: &HtmlExportOptions) -> String {
    let prose_max_width_css = match options.prose_width.max_width() {
        Some(w) => format!("{}px", w as u32),
        None => "none".to_owned(),
    };
    let tokens = options.preset.export_tokens();
    let (bg, surface, fg, fg_muted, border, soft_fill, code_bg, inline_code_bg, link, quote_border) = (
        tokens.bg,
        tokens.surface,
        tokens.fg,
        tokens.fg_muted,
        tokens.border,
        tokens.soft_fill,
        tokens.code_bg,
        tokens.inline_code_bg,
        tokens.link,
        tokens.quote_border,
    );

    let note = options.preset.alert_tokens(AlertKind::Note);
    let tip = options.preset.alert_tokens(AlertKind::Tip);
    let important = options.preset.alert_tokens(AlertKind::Important);
    let warning = options.preset.alert_tokens(AlertKind::Warning);
    let caution = options.preset.alert_tokens(AlertKind::Caution);
    let (
        alert_note_accent,
        alert_note_fg,
        alert_note_bg,
        alert_tip_accent,
        alert_tip_fg,
        alert_tip_bg,
        alert_important_accent,
        alert_important_fg,
        alert_important_bg,
        alert_warning_accent,
        alert_warning_fg,
        alert_warning_bg,
        alert_caution_accent,
        alert_caution_fg,
        alert_caution_bg,
    ) = (
        note.accent_hex,
        note.fg_hex,
        note.bg_css,
        tip.accent_hex,
        tip.fg_hex,
        tip.bg_css,
        important.accent_hex,
        important.fg_hex,
        important.bg_css,
        warning.accent_hex,
        warning.fg_hex,
        warning.bg_css,
        caution.accent_hex,
        caution.fg_hex,
        caution.bg_css,
    );

    let mut css = format!(
        r#"    :root {{
      color-scheme: {scheme};
      --mdx-bg: {bg};
      --mdx-surface: {surface};
      --mdx-fg: {fg};
      --mdx-fg-muted: {fg_muted};
      --mdx-border: {border};
      --mdx-soft-fill: {soft_fill};
      --mdx-code-bg: {code_bg};
      --mdx-inline-code-bg: {inline_code_bg};
      --mdx-link: {link};
      --mdx-quote-border: {quote_border};
      --mdx-alert-note-accent: {alert_note_accent};
      --mdx-alert-note-fg: {alert_note_fg};
      --mdx-alert-note-bg: {alert_note_bg};
      --mdx-alert-tip-accent: {alert_tip_accent};
      --mdx-alert-tip-fg: {alert_tip_fg};
      --mdx-alert-tip-bg: {alert_tip_bg};
      --mdx-alert-important-accent: {alert_important_accent};
      --mdx-alert-important-fg: {alert_important_fg};
      --mdx-alert-important-bg: {alert_important_bg};
      --mdx-alert-warning-accent: {alert_warning_accent};
      --mdx-alert-warning-fg: {alert_warning_fg};
      --mdx-alert-warning-bg: {alert_warning_bg};
      --mdx-alert-caution-accent: {alert_caution_accent};
      --mdx-alert-caution-fg: {alert_caution_fg};
      --mdx-alert-caution-bg: {alert_caution_bg};
      --mdx-font-sans: {base_font};
      --mdx-font-mono: {code_font};
    }}
    * {{
      box-sizing: border-box;
    }}
    html, body {{
      margin: 0;
      padding: 0;
      background: var(--mdx-bg);
      color: var(--mdx-fg);
      font-family: var(--mdx-font-sans);
      font-size: 100%;
      line-height: 1.7;
      -webkit-font-smoothing: antialiased;
    }}
    .mdx-document {{
      max-width: {prose_max_width_css};
      margin: 0 auto;
      padding: 48px 24px 72px;
    }}
    .mdx-skip-link {{
      position: absolute;
      width: 1px;
      height: 1px;
      padding: 0;
      margin: -1px;
      overflow: hidden;
      clip: rect(0, 0, 0, 0);
      white-space: nowrap;
      border: 0;
    }}
    .mdx-skip-link:focus-visible {{
      position: fixed;
      top: 12px;
      left: 12px;
      z-index: 100;
      width: auto;
      height: auto;
      margin: 0;
      overflow: visible;
      clip: auto;
      white-space: normal;
      padding: 8px 14px;
      background: var(--mdx-surface);
      color: var(--mdx-fg);
      border: 1px solid var(--mdx-border);
      border-radius: 6px;
      text-decoration: none;
      font-size: 0.875rem;
      font-weight: 600;
      outline: 2px solid var(--mdx-link);
      outline-offset: 2px;
    }}
    .mdx-outline {{
      margin: 0 0 28px;
      padding: 14px 18px;
      background: var(--mdx-surface);
      border: 1px solid var(--mdx-border);
      border-radius: 10px;
    }}
    .mdx-outline-title {{
      font-size: 0.75rem;
      font-weight: 600;
      letter-spacing: 0.04em;
      text-transform: uppercase;
      color: var(--mdx-fg-muted);
      margin: 0 0 8px;
    }}
    .mdx-outline ul {{
      list-style: none;
      margin: 0;
      padding: 0;
    }}
    .mdx-outline li {{
      margin: 3px 0;
      font-size: 0.875rem;
      line-height: 1.45;
    }}
    .mdx-outline li.mdx-outline-l2 {{ padding-left: 14px; }}
    .mdx-outline li.mdx-outline-l3 {{ padding-left: 28px; }}
    .mdx-outline li.mdx-outline-l4 {{ padding-left: 42px; }}
    .mdx-outline li.mdx-outline-l5 {{ padding-left: 56px; }}
    .mdx-outline li.mdx-outline-l6 {{ padding-left: 70px; }}
    .mdx-outline a {{
      display: block;
      min-height: 24px;
      padding: 3px 0;
      color: var(--mdx-fg);
      text-decoration: none;
    }}
    .mdx-outline a:hover {{
      color: var(--mdx-link);
      text-decoration: underline;
    }}
    .mdx-outline a:focus-visible {{
      outline: 2px solid var(--mdx-link);
      outline-offset: 2px;
      border-radius: 4px;
    }}
    .mdx-prose .toc {{
      margin: 16px 0;
      padding: 14px 18px;
      background: var(--mdx-surface);
      border: 1px solid var(--mdx-border);
      border-radius: 10px;
    }}
    .mdx-prose .toc ul {{
      list-style: none;
      margin: 0;
      padding: 0;
    }}
    .mdx-prose .toc li {{
      margin: 3px 0;
      font-size: 0.875rem;
      line-height: 1.45;
    }}
    .mdx-prose .toc li.toc-l2 {{ padding-left: 14px; }}
    .mdx-prose .toc li.toc-l3 {{ padding-left: 28px; }}
    .mdx-prose .toc li.toc-l4 {{ padding-left: 42px; }}
    .mdx-prose .toc li.toc-l5 {{ padding-left: 56px; }}
    .mdx-prose .toc li.toc-l6 {{ padding-left: 70px; }}
    .mdx-prose .toc a {{
      color: var(--mdx-fg);
      text-decoration: none;
    }}
    .mdx-prose .toc a:hover {{
      color: var(--mdx-link);
      text-decoration: underline;
    }}
    .mdx-prose h1, .mdx-prose h2, .mdx-prose h3,
    .mdx-prose h4, .mdx-prose h5, .mdx-prose h6 {{
      font-weight: 650;
      line-height: 1.3;
      color: var(--mdx-fg);
      scroll-margin-top: 20px;
    }}
    .mdx-prose h1 {{ font-size: 2rem; margin: 12px 0 16px; }}
    .mdx-prose h2 {{
      font-size: 1.5rem;
      margin: 30px 0 12px;
      padding-bottom: 6px;
      border-bottom: 1px solid var(--mdx-border);
    }}
    .mdx-prose h3 {{ font-size: 1.25rem; margin: 24px 0 10px; }}
    .mdx-prose h4 {{ font-size: 1.05rem; margin: 20px 0 8px; }}
    .mdx-prose h5, .mdx-prose h6 {{ font-size: 0.95rem; margin: 16px 0 8px; color: var(--mdx-fg-muted); }}
    .mdx-prose p {{
      margin: 0 0 14px;
    }}
    .mdx-prose a {{
      color: var(--mdx-link);
      text-decoration: underline;
      text-underline-offset: 2px;
    }}
    .mdx-prose ul, .mdx-prose ol {{
      margin: 4px 0 14px;
      padding-left: 24px;
    }}
    .mdx-prose li {{
      margin: 4px 0;
    }}
    .mdx-prose li input[type="checkbox"] {{
      margin-right: 8px;
      vertical-align: middle;
    }}
    .mdx-prose blockquote {{
      margin: 12px 0 18px;
      padding: 4px 16px;
      border-left: 3px solid var(--mdx-quote-border);
      color: var(--mdx-fg-muted);
    }}
    .mdx-prose blockquote > :last-child {{
      margin-bottom: 0;
    }}
    .mdx-prose .mdx-alert {{
      margin: 14px 0 18px;
      padding: 12px 16px;
      border-left: 3.5px solid var(--mdx-alert-accent, var(--mdx-quote-border));
      border-radius: 6px;
      background: var(--mdx-alert-bg, var(--mdx-soft-fill));
      color: var(--mdx-fg);
      -webkit-print-color-adjust: exact;
      print-color-adjust: exact;
    }}
    .mdx-prose .mdx-alert > :last-child {{
      margin-bottom: 0;
    }}
    .mdx-prose .mdx-alert-title {{
      display: flex;
      align-items: center;
      gap: 7px;
      margin: 0 0 6px;
      font-size: 0.92rem;
      font-weight: 600;
      line-height: 1.4;
      color: var(--mdx-alert-fg, var(--mdx-fg));
    }}
    .mdx-prose .mdx-alert-icon {{
      flex-shrink: 0;
      display: inline-block;
      vertical-align: middle;
    }}
    .mdx-prose .mdx-alert-note {{
      --mdx-alert-accent: var(--mdx-alert-note-accent);
      --mdx-alert-fg: var(--mdx-alert-note-fg);
      --mdx-alert-bg: var(--mdx-alert-note-bg);
    }}
    .mdx-prose .mdx-alert-tip {{
      --mdx-alert-accent: var(--mdx-alert-tip-accent);
      --mdx-alert-fg: var(--mdx-alert-tip-fg);
      --mdx-alert-bg: var(--mdx-alert-tip-bg);
    }}
    .mdx-prose .mdx-alert-important {{
      --mdx-alert-accent: var(--mdx-alert-important-accent);
      --mdx-alert-fg: var(--mdx-alert-important-fg);
      --mdx-alert-bg: var(--mdx-alert-important-bg);
    }}
    .mdx-prose .mdx-alert-warning {{
      --mdx-alert-accent: var(--mdx-alert-warning-accent);
      --mdx-alert-fg: var(--mdx-alert-warning-fg);
      --mdx-alert-bg: var(--mdx-alert-warning-bg);
    }}
    .mdx-prose .mdx-alert-caution {{
      --mdx-alert-accent: var(--mdx-alert-caution-accent);
      --mdx-alert-fg: var(--mdx-alert-caution-fg);
      --mdx-alert-bg: var(--mdx-alert-caution-bg);
    }}
    .mdx-prose code {{
      font-family: var(--mdx-font-mono);
      font-size: 0.875em;
      background: var(--mdx-inline-code-bg);
      padding: 2px 5px;
      border-radius: 5px;
    }}
    .mdx-prose pre {{
      margin: 12px 0 22px;
      padding: 14px 16px;
      background: var(--mdx-code-bg);
      border: 1px solid var(--mdx-border);
      border-radius: 8px;
      overflow-x: auto;
      line-height: 1.55;
    }}
    .mdx-prose pre:focus-visible {{
      outline: 2px solid var(--mdx-link);
      outline-offset: 2px;
    }}
    .mdx-prose pre code {{
      background: transparent;
      padding: 0;
      border-radius: 0;
      font-size: 0.875rem;
    }}
    .mdx-prose .mdx-table-wrap {{
      margin: 14px 0 20px;
      overflow-x: auto;
    }}
    .mdx-prose .mdx-table-wrap:focus-visible {{
      outline: 2px solid var(--mdx-link);
      outline-offset: 2px;
    }}
    .mdx-prose table {{
      width: 100%;
      border-collapse: collapse;
      margin: 14px 0 20px;
      border: 1px solid var(--mdx-border);
      font-size: 0.95rem;
    }}
    .mdx-prose .mdx-table-wrap > table {{
      margin: 0;
    }}
    .mdx-prose thead {{
      background: var(--mdx-soft-fill);
    }}
    .mdx-prose th, .mdx-prose td {{
      padding: 8px 12px;
      border: 1px solid var(--mdx-border);
      text-align: left;
      vertical-align: top;
    }}
    .mdx-prose th {{
      font-weight: 600;
    }}
    .mdx-prose hr {{
      border: none;
      border-top: 1px solid var(--mdx-border);
      margin: 24px 0;
    }}
    .mdx-prose img {{
      max-width: 100%;
      height: auto;
      border-radius: 6px;
    }}
    .mdx-prose del {{
      color: var(--mdx-fg-muted);
    }}
    .mdx-prose .mdx-wikilink {{
      display: inline;
      padding: 1px 6px;
      border-radius: 5px;
      background: var(--mdx-soft-fill);
      border: 1px solid var(--mdx-border);
      color: var(--mdx-fg);
      font-size: 0.94em;
    }}
    .mdx-prose .mdx-mermaid {{
      margin: 16px 0 22px;
      padding: 16px;
      background: var(--mdx-surface);
      border: 1px solid var(--mdx-border);
      border-radius: 8px;
      overflow-x: auto;
      text-align: center;
    }}
    .mdx-prose .mdx-mermaid:focus-visible {{
      outline: 2px solid var(--mdx-link);
      outline-offset: 2px;
    }}
    .mdx-prose .mdx-mermaid svg {{
      display: block;
      max-width: 100%;
      height: auto;
      margin: 0 auto;
    }}
    .mdx-prose .mdx-math-block {{
      display: block;
      margin: 14px 0 18px;
      padding: 6px 0;
      overflow-x: auto;
      text-align: center;
    }}
    .mdx-prose .mdx-math-block:focus-visible {{
      outline: 2px solid var(--mdx-link);
      outline-offset: 2px;
    }}
    .mdx-prose .mdx-math-inline {{
      display: inline;
    }}
    .mdx-prose .mdx-math-fallback {{
      font-family: var(--mdx-font-mono);
    }}
    .mdx-prose math {{
      font-size: 1.04em;
    }}
    .mdx-prose .mdx-math-rm {{
      font-style: normal;
      font-weight: 400;
    }}
    .mdx-prose .mdx-math-bold {{
      font-weight: 700;
    }}
    .mdx-prose .mdx-math-italic {{
      font-style: italic;
    }}
    .mdx-prose .mdx-math-mono {{
      font-family: var(--mdx-font-mono);
    }}
    @page {{
      margin: 18mm 16mm;
    }}
    @media print {{
      html, body {{
        -webkit-print-color-adjust: exact;
        print-color-adjust: exact;
        background: var(--mdx-bg);
        color: var(--mdx-fg);
      }}
      .mdx-document {{
        max-width: none;
        padding: 0;
      }}
      .mdx-skip-link {{
        display: none;
      }}
      .mdx-outline, .mdx-prose .toc {{
        break-inside: avoid;
        page-break-inside: avoid;
      }}
      .mdx-prose h1, .mdx-prose h2, .mdx-prose h3,
      .mdx-prose h4, .mdx-prose h5, .mdx-prose h6 {{
        break-after: avoid;
        page-break-after: avoid;
      }}
      .mdx-prose pre, .mdx-prose blockquote, .mdx-prose .mdx-alert, .mdx-prose table,
      .mdx-prose figure, .mdx-prose img, .mdx-prose .mdx-mermaid, .mdx-prose .mdx-math-block {{
        break-inside: avoid;
        page-break-inside: avoid;
      }}
      .mdx-prose .mdx-mermaid {{
        overflow: visible;
        -webkit-print-color-adjust: exact;
        print-color-adjust: exact;
      }}
      .mdx-prose .mdx-mermaid svg {{
        max-width: 100%;
        height: auto;
      }}
      .mdx-prose .mdx-math-block {{
        overflow: visible;
      }}
      .mdx-prose .mdx-alert {{
        -webkit-print-color-adjust: exact;
        print-color-adjust: exact;
      }}
      .mdx-prose thead {{
        display: table-header-group;
      }}
      .mdx-prose tr {{
        break-inside: avoid;
        page-break-inside: avoid;
      }}
      .mdx-prose pre {{
        white-space: pre-wrap;
        word-break: break-word;
      }}
      .mdx-prose .mdx-table-wrap {{
        overflow: visible;
      }}
    }}"#,
        scheme = if options.preset.is_dark() {
            "dark"
        } else {
            "light"
        },
        bg = bg,
        surface = surface,
        fg = fg,
        fg_muted = fg_muted,
        border = border,
        soft_fill = soft_fill,
        code_bg = code_bg,
        inline_code_bg = inline_code_bg,
        link = link,
        quote_border = quote_border,
        alert_note_accent = alert_note_accent,
        alert_note_fg = alert_note_fg,
        alert_note_bg = alert_note_bg,
        alert_tip_accent = alert_tip_accent,
        alert_tip_fg = alert_tip_fg,
        alert_tip_bg = alert_tip_bg,
        alert_important_accent = alert_important_accent,
        alert_important_fg = alert_important_fg,
        alert_important_bg = alert_important_bg,
        alert_warning_accent = alert_warning_accent,
        alert_warning_fg = alert_warning_fg,
        alert_warning_bg = alert_warning_bg,
        alert_caution_accent = alert_caution_accent,
        alert_caution_fg = alert_caution_fg,
        alert_caution_bg = alert_caution_bg,
        base_font = options.base_font,
        code_font = options.code_font,
        prose_max_width_css = prose_max_width_css,
    );
    if let Some(custom_css) = options.custom_css.as_deref()
        && !custom_css.trim().is_empty()
    {
        css.push_str("\n\n    /* Custom export CSS */\n");
        css.push_str(&sanitize_custom_export_css(custom_css));
    }
    css
}

fn encode_file_uri_from_str(raw: &str) -> String {
    let normalized = raw.strip_prefix(r"\\?\").unwrap_or(raw).replace('\\', "/");

    let mut out = String::from("file://");
    if !normalized.starts_with('/') {
        out.push('/');
    }
    for byte in normalized.bytes() {
        let keep =
            byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~' | b':');
        if keep {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub(crate) fn file_path_to_uri(path: &Path) -> String {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    encode_file_uri_from_str(&abs.to_string_lossy())
}

pub(crate) fn build_pdf_browser_args(
    html_path: &Path,
    pdf_path: &Path,
    user_data_dir: &Path,
) -> Vec<OsString> {
    let mut user_data_arg = OsString::from("--user-data-dir=");
    user_data_arg.push(user_data_dir.as_os_str());
    let mut print_arg = OsString::from("--print-to-pdf=");
    print_arg.push(pdf_path.as_os_str());
    vec![
        OsString::from("--headless"),
        OsString::from("--disable-gpu"),
        OsString::from("--no-pdf-header-footer"),
        OsString::from("--disable-extensions"),
        OsString::from("--disable-background-networking"),
        OsString::from("--no-first-run"),
        OsString::from("--no-default-browser-check"),
        OsString::from("--proxy-server=http://127.0.0.1:0"),
        OsString::from("--proxy-bypass-list=<-loopback>"),
        user_data_arg,
        print_arg,
        OsString::from(file_path_to_uri(html_path)),
    ]
}

fn find_in_path(binary_name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(binary_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub(crate) fn discover_headless_browser() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let candidates = [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        ];
        for path in candidates {
            let p = PathBuf::from(path);
            if p.is_file() {
                return Some(p);
            }
        }
        for bin in ["google-chrome", "chromium", "microsoft-edge"] {
            if let Some(found) = find_in_path(bin) {
                return Some(found);
            }
        }
        None
    }

    #[cfg(target_os = "windows")]
    {
        let env_roots = [
            std::env::var_os("PROGRAMFILES"),
            std::env::var_os("PROGRAMFILES(X86)"),
            std::env::var_os("LOCALAPPDATA"),
        ];
        let rel_paths = [
            r"Google\Chrome\Application\chrome.exe",
            r"Microsoft\Edge\Application\msedge.exe",
            r"Chromium\Application\chrome.exe",
            r"BraveSoftware\Brave-Browser\Application\brave.exe",
        ];
        for root in env_roots.into_iter().flatten() {
            let base = PathBuf::from(root);
            for rel in rel_paths {
                let candidate = base.join(rel);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        for bin in ["chrome.exe", "msedge.exe", "chromium.exe"] {
            if let Some(found) = find_in_path(bin) {
                return Some(found);
            }
        }
        None
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        for bin in [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
            "microsoft-edge",
            "microsoft-edge-stable",
        ] {
            if let Some(found) = find_in_path(bin) {
                return Some(found);
            }
        }
        let absolute_candidates = [
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/snap/bin/chromium",
            "/usr/bin/microsoft-edge",
        ];
        for path in absolute_candidates {
            let p = PathBuf::from(path);
            if p.is_file() {
                return Some(p);
            }
        }
        None
    }
}

fn write_atomic_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut tmp = tempfile::Builder::new()
        .prefix(".mdx-export-")
        .suffix(".tmp")
        .tempfile_in(parent)?;
    tmp.as_file_mut().write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

pub(crate) fn fallback_print_html_path(pdf_path: &Path) -> PathBuf {
    let stem = pdf_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("document");
    let file_name = format!("{stem}.print.html");
    match pdf_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(parent) => parent.join(file_name),
        None => PathBuf::from(file_name),
    }
}

pub(crate) fn reveal_folder_path(path: &Path) -> PathBuf {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub(crate) fn should_write_pdf_fallback(err: &ExportError) -> bool {
    matches!(
        err,
        ExportError::BrowserLaunch(_)
            | ExportError::BrowserFailed { .. }
            | ExportError::BrowserTimeout
            | ExportError::EmptyOutput
    )
}

fn write_print_html_fallback(pdf_path: &Path, html_content: &str) -> Result<PathBuf, ExportError> {
    let fallback_path = fallback_print_html_path(pdf_path);
    match write_atomic_bytes(&fallback_path, html_content.as_bytes()) {
        Ok(()) => Ok(fallback_path),
        Err(_) => {
            let temp_fallback = std::env::temp_dir().join(
                fallback_path
                    .file_name()
                    .unwrap_or_else(|| std::ffi::OsStr::new("document.print.html")),
            );
            write_atomic_bytes(&temp_fallback, html_content.as_bytes())
                .map(|()| temp_fallback)
                .map_err(|e| ExportError::Io(e.to_string()))
        }
    }
}

fn execute_pdf_export_with_timeout(
    path: &Path,
    html_content: &str,
    browser: Option<PathBuf>,
    timeout: Duration,
) -> ExportOutcome {
    match browser {
        Some(browser_path) => {
            match render_pdf_with_browser(&browser_path, html_content, path, timeout) {
                Ok(()) => ExportOutcome::Exported {
                    path: path.to_path_buf(),
                    format: ExportFormat::Pdf,
                },
                Err(err) => {
                    let fallback_html_path = if should_write_pdf_fallback(&err) {
                        write_print_html_fallback(path, html_content).ok()
                    } else {
                        None
                    };
                    ExportOutcome::Failed {
                        error: err,
                        fallback_html_path,
                    }
                }
            }
        }
        None => match write_print_html_fallback(path, html_content) {
            Ok(html_path) => ExportOutcome::PdfFallbackReady { html_path },
            Err(error) => ExportOutcome::Failed {
                error,
                fallback_html_path: None,
            },
        },
    }
}

pub(crate) fn render_pdf_with_browser(
    browser: &Path,
    html_content: &str,
    pdf_path: &Path,
    timeout: Duration,
) -> Result<(), ExportError> {
    let mut html_tmp = tempfile::Builder::new()
        .prefix("mdx-export-")
        .suffix(".html")
        .tempfile()
        .map_err(|e| ExportError::Io(e.to_string()))?;
    html_tmp
        .as_file_mut()
        .write_all(html_content.as_bytes())
        .map_err(|e| ExportError::Io(e.to_string()))?;
    html_tmp
        .as_file_mut()
        .flush()
        .map_err(|e| ExportError::Io(e.to_string()))?;
    let html_tmp_path = html_tmp.into_temp_path();

    let parent = pdf_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let pdf_tmp = tempfile::Builder::new()
        .prefix(".mdx-pdf-")
        .suffix(".pdf")
        .tempfile_in(parent)
        .map_err(|e| ExportError::Io(e.to_string()))?;
    let pdf_tmp_path = pdf_tmp.into_temp_path();
    let pdf_tmp_buf = pdf_tmp_path.to_path_buf();
    let pdf_tmp_abs = if pdf_tmp_buf.is_absolute() {
        pdf_tmp_buf.clone()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&pdf_tmp_buf))
            .unwrap_or_else(|_| pdf_tmp_buf.clone())
    };

    let user_data_dir = tempfile::Builder::new()
        .prefix("mdx-pdf-profile-")
        .tempdir()
        .map_err(|e| ExportError::Io(e.to_string()))?;
    // Disable JavaScript via Chromium profile content settings instead of
    // `--blink-settings=scriptEnabled=false`, which breaks `--print-to-pdf`
    // in modern Chromium headless mode.
    let default_profile_dir = user_data_dir.path().join("Default");
    std::fs::create_dir_all(&default_profile_dir).map_err(|e| ExportError::Io(e.to_string()))?;
    std::fs::write(
        default_profile_dir.join("Preferences"),
        PDF_PROFILE_PREFERENCES,
    )
    .map_err(|e| ExportError::Io(e.to_string()))?;

    let args = build_pdf_browser_args(html_tmp_path.as_ref(), &pdf_tmp_abs, user_data_dir.path());
    let mut child = Command::new(browser)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| ExportError::BrowserLaunch(e.to_string()))?;

    let stderr_reader = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = io::Read::read_to_end(&mut pipe, &mut buf);
            buf
        })
    });

    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stderr_bytes = stderr_reader
                    .and_then(|handle| handle.join().ok())
                    .unwrap_or_default();
                if !status.success() {
                    let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_owned();
                    return Err(ExportError::BrowserFailed {
                        code: status.code(),
                        stderr,
                    });
                }
                break;
            }
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(handle) = stderr_reader {
                        let _ = handle.join();
                    }
                    return Err(ExportError::BrowserTimeout);
                }
                std::thread::sleep(PDF_POLL_INTERVAL);
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(handle) = stderr_reader {
                    let _ = handle.join();
                }
                return Err(ExportError::Io(e.to_string()));
            }
        }
    }

    let meta = std::fs::metadata(&pdf_tmp_buf).map_err(|_| ExportError::EmptyOutput)?;
    if meta.len() == 0 {
        return Err(ExportError::EmptyOutput);
    }
    pdf_tmp_path
        .persist(pdf_path)
        .map_err(|e| ExportError::Io(e.error.to_string()))?;
    Ok(())
}

pub(crate) struct ExportJob {
    pub(crate) tab_id: u64,
    pub(crate) window_key: String,
    pub(crate) kind: ExportJobKind,
    pub(crate) path: PathBuf,
    pub(crate) snapshot: Arc<FingerprintSnapshot>,
    pub(crate) options: HtmlExportOptions,
    pub(crate) wake_handle: Option<rune::AppHandle<State>>,
    #[cfg(test)]
    pub(crate) browser_override: Option<Option<PathBuf>>,
}

pub(crate) struct ExportResult {
    pub(crate) tab_id: u64,
    pub(crate) window_key: String,
    pub(crate) kind: ExportJobKind,
    pub(crate) path: PathBuf,
    pub(crate) outcome: ExportOutcome,
    pub(crate) css_fallback: Option<ExportCssFallback>,
}

pub(crate) struct ExportPolicy;

impl WorkerPolicy for ExportPolicy {
    type Queue = VecDeque<ExportJob>;
    type Job = ExportJob;
    type EnqueueOutput = ();
    type Result = ExportResult;
    type Wake = Option<rune::AppHandle<State>>;

    const THREAD_NAME: &'static str = "mdx-export";
    const CLEAR_PENDING_ON_DROP: bool = false;
    const WAKE_ON_FALLBACK: bool = true;

    fn enqueue(queue: &mut Self::Queue, job: Self::Job) {
        queue.push_back(job);
    }

    fn execute(job: Self::Job) -> Option<(Self::Result, Self::Wake)> {
        Some(execute_export_job(job))
    }

    fn wake(wake: Self::Wake) {
        if let Some(handle) = wake {
            handle.update_if(|s, tx| s.apply_completed_exports(tx));
        }
    }
}

pub(crate) type ExportWorker = SingleThreadWorker<ExportPolicy>;

fn execute_export_job(job: ExportJob) -> (ExportResult, Option<rune::AppHandle<State>>) {
    let ExportJob {
        tab_id,
        window_key,
        kind,
        path,
        snapshot,
        mut options,
        wake_handle,
        #[cfg(test)]
        browser_override,
    } = job;

    let mut css_fallback = None;
    if options.custom_css.is_none()
        && let Some(css_path) = options.custom_css_path.as_deref()
    {
        let (loaded, fallback) = load_custom_export_css(css_path);
        options.custom_css = loaded;
        css_fallback = fallback;
    }

    let outcome = (|| -> ExportOutcome {
        let markdown_bytes = match snapshot.write_io(Vec::new()) {
            Ok((buf, _)) => buf,
            Err(e) => {
                return ExportOutcome::Failed {
                    error: ExportError::Io(e.to_string()),
                    fallback_html_path: None,
                };
            }
        };
        let markdown = String::from_utf8_lossy(&markdown_bytes);
        let rendered = render_markdown_to_html_document(&markdown, &options);

        match kind {
            ExportJobKind::Print => match write_atomic_bytes(&path, rendered.html.as_bytes()) {
                Ok(()) => ExportOutcome::PrintReady {
                    html_path: path.clone(),
                },
                Err(e) => ExportOutcome::Failed {
                    error: ExportError::Io(e.to_string()),
                    fallback_html_path: None,
                },
            },
            ExportJobKind::Export(ExportFormat::Html) => {
                match write_atomic_bytes(&path, rendered.html.as_bytes()) {
                    Ok(()) => ExportOutcome::Exported {
                        path: path.clone(),
                        format: ExportFormat::Html,
                    },
                    Err(e) => ExportOutcome::Failed {
                        error: ExportError::Io(e.to_string()),
                        fallback_html_path: None,
                    },
                }
            }
            ExportJobKind::Export(ExportFormat::Pdf) => {
                #[cfg(test)]
                let browser = match browser_override {
                    Some(overridden) => overridden,
                    None => discover_headless_browser(),
                };
                #[cfg(not(test))]
                let browser = discover_headless_browser();

                execute_pdf_export_with_timeout(&path, &rendered.html, browser, PDF_RENDER_TIMEOUT)
            }
        }
    })();

    (
        ExportResult {
            tab_id,
            window_key,
            kind,
            path,
            outcome,
            css_fallback,
        },
        wake_handle,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_escaping_escapes_special_characters() {
        assert_eq!(
            escape_html(r#"A & B <script>"alert('x')"</script>"#),
            "A &amp; B &lt;script&gt;&quot;alert(&#39;x&#39;)&quot;&lt;/script&gt;"
        );
    }

    #[test]
    fn heading_anchor_generation_is_deterministic_and_deduplicated() {
        let md =
            "# Intro\n\n## Intro\n\n### Intro\n\n## C++ / Rust & Go\n\n## 中文 标题\n\n## !!!\n";
        let opts = HtmlExportOptions::new("Doc <Title> & More", false, Language::En, None, None);
        let rendered = render_markdown_to_html_document(md, &opts);

        let ids: Vec<&str> = rendered.headings.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "intro",
                "intro-1",
                "intro-2",
                "c-rust-go",
                "中文-标题",
                "section"
            ]
        );

        assert!(
            rendered
                .html
                .contains("<title>Doc &lt;Title&gt; &amp; More</title>")
        );
        assert!(rendered.html.contains("<h1 id=\"intro\">Intro</h1>"));
        assert!(rendered.html.contains("<h2 id=\"intro-1\">Intro</h2>"));
        assert!(rendered.html.contains("<h3 id=\"intro-2\">Intro</h3>"));
        assert!(rendered.html.contains("<nav class=\"mdx-outline\""));
        assert!(rendered.html.contains("href=\"#intro-1\""));
        assert!(rendered.html.contains("href=\"#c-rust-go\""));
    }

    #[test]
    fn outline_can_be_omitted_via_options() {
        let md = "# Title\n\nParagraph.\n";
        let mut opts = HtmlExportOptions::new("Title", false, Language::En, None, None);
        opts.include_outline = false;
        let rendered = render_markdown_to_html_document(md, &opts);
        assert!(!rendered.html.contains("<nav class=\"mdx-outline\""));
        assert!(rendered.html.contains("<h1 id=\"title\">Title</h1>"));
    }

    #[test]
    fn gfm_tables_strikethrough_tasklists_and_code_blocks_render_offline() {
        let md = concat!(
            "# Report\n\n",
            "~~deprecated~~ text.\n\n",
            "- [x] Done item\n",
            "- [ ] Todo item\n\n",
            "| Feature | Status |\n",
            "| --- | ---: |\n",
            "| HTML | Ready |\n",
            "| PDF | Ready |\n\n",
            "```rust\nfn main() { println!(\"hi\"); }\n```\n",
        );

        for dark in [false, true] {
            let opts = HtmlExportOptions::new("Report", dark, Language::En, None, None);
            let rendered = render_markdown_to_html_document(md, &opts);

            assert!(rendered.html.starts_with("<!DOCTYPE html>\n"));
            assert!(rendered.html.contains(if dark {
                "data-theme=\"dark\""
            } else {
                "data-theme=\"light\""
            }));
            assert!(rendered.html.contains("max-width: 760px;"));
            assert!(rendered.html.contains("@media print"));
            assert!(rendered.html.contains("print-color-adjust: exact;"));
            assert!(rendered.html.contains("<del>deprecated</del>"));
            assert!(rendered.html.contains("type=\"checkbox\""));
            assert!(rendered.html.contains("checked=\"\""));
            assert!(rendered.html.contains("<table>"));
            assert!(rendered.html.contains("<thead>"));
            assert!(rendered.html.contains("<th>Feature</th>"));
            assert!(rendered.html.contains("<td>HTML</td>"));
            assert!(rendered.html.contains(
                "<pre tabindex=\"0\" role=\"region\" aria-label=\"Code block: rust\"><code class=\"language-rust\">"
            ));
            // Must be completely offline with no external stylesheet or font URLs.
            assert!(!rendered.html.contains("http://"));
            assert!(!rendered.html.contains("https://"));
        }
    }

    #[test]
    fn strikethrough_uses_muted_color_instead_of_opacity() {
        let md = "> ~~Deprecated quote~~\n\n~~Deprecated prose~~\n";
        for dark in [false, true] {
            let opts = HtmlExportOptions::new("Contrast", dark, Language::En, None, None);
            let rendered = render_markdown_to_html_document(md, &opts);

            assert!(
                rendered
                    .html
                    .contains(".mdx-prose del {\n      color: var(--mdx-fg-muted);\n    }")
            );
            assert!(!rendered.html.contains("opacity: 0.72"));
            assert!(rendered.html.contains("<del>Deprecated quote</del>"));
        }
    }

    #[test]
    fn task_list_checkboxes_have_accessible_escaped_labels_and_nested_isolation() {
        let md = concat!(
            "- [x] Ship \"v2\" & a < b > c\n",
            "- [ ] Parent task\n",
            "  - [x] Nested child task\n",
            "- [ ] \n\n",
            "- [ ] Loose item with `code`\n\n",
            "- [x] Second loose item\n",
        );
        let opts = HtmlExportOptions::new("Tasks", false, Language::En, None, None);
        let rendered = render_markdown_to_html_document(md, &opts);

        assert!(rendered.html.contains(
            "<input disabled=\"\" type=\"checkbox\" checked=\"\" aria-label=\"Ship &quot;v2&quot; &amp; a &lt; b &gt; c\"/>"
        ));
        assert!(
            rendered
                .html
                .contains("<input disabled=\"\" type=\"checkbox\" aria-label=\"Parent task\"/>")
        );
        assert!(rendered.html.contains(
            "<input disabled=\"\" type=\"checkbox\" checked=\"\" aria-label=\"Nested child task\"/>"
        ));
        assert!(rendered.html.contains(&format!(
            "<input disabled=\"\" type=\"checkbox\" aria-label=\"{}\"/>",
            strings(Language::En).task_item
        )));
        assert!(rendered.html.contains(
            "<input disabled=\"\" type=\"checkbox\" aria-label=\"Loose item with code\"/>"
        ));
        assert!(rendered.html.contains(
            "<input disabled=\"\" type=\"checkbox\" checked=\"\" aria-label=\"Second loose item\"/>"
        ));
        assert!(
            rendered
                .html
                .contains(".mdx-prose li input[type=\"checkbox\"] {")
        );
        assert!(
            !rendered
                .html
                .contains(".mdx-prose li > input[type=\"checkbox\"]")
        );
    }

    #[test]
    fn empty_task_list_checkbox_uses_localized_chinese_fallback_label() {
        let md = "- [ ] \n- [x] \n";
        let opts = HtmlExportOptions::new("待办", false, Language::Zh, None, None);
        let rendered = render_markdown_to_html_document(md, &opts);
        let zh_label = strings(Language::Zh).task_item;

        assert!(rendered.html.contains(&format!(
            "<input disabled=\"\" type=\"checkbox\" aria-label=\"{zh_label}\"/>"
        )));
        assert!(rendered.html.contains(&format!(
            "<input disabled=\"\" type=\"checkbox\" checked=\"\" aria-label=\"{zh_label}\"/>"
        )));
        assert!(!rendered.html.contains("Task item"));
    }

    #[test]
    fn code_blocks_are_keyboard_focusable_and_escape_html_content() {
        let md = concat!(
            "```rust\nlet html = \"<pre>raw</pre>\";\n```\n\n",
            "```\nplain fenced\n```\n\n",
            "    indented <pre>block</pre>\n",
        );
        let opts = HtmlExportOptions::new("Code", false, Language::En, None, None);
        let rendered = render_markdown_to_html_document(md, &opts);

        assert!(rendered.html.contains(
            "<pre tabindex=\"0\" role=\"region\" aria-label=\"Code block: rust\"><code class=\"language-rust\">let html = \"&lt;pre&gt;raw&lt;/pre&gt;\";\n</code></pre>"
        ));
        assert!(rendered.html.contains(
            "<pre tabindex=\"0\" role=\"region\" aria-label=\"Code block\"><code>plain fenced\n</code></pre>"
        ));
        assert!(rendered.html.contains(
            "<pre tabindex=\"0\" role=\"region\" aria-label=\"Code block\"><code>indented &lt;pre&gt;block&lt;/pre&gt;\n</code></pre>"
        ));
        assert!(rendered.html.contains(
            ".mdx-prose pre:focus-visible {\n      outline: 2px solid var(--mdx-link);\n      outline-offset: 2px;\n    }"
        ));
    }

    #[test]
    fn code_blocks_localize_region_labels_and_escape_language_attribute() {
        let md = concat!(
            "```rust\"onclick=\"alert(1)\nlet x = 1;\n```\n\n",
            "```\nplain\n```\n",
        );

        let en = render_markdown_to_html_document(
            md,
            &HtmlExportOptions::new("Code EN", false, Language::En, None, None),
        );
        assert!(en.html.contains(
            "<pre tabindex=\"0\" role=\"region\" aria-label=\"Code block: rust&quot;onclick=&quot;alert(1)\"><code class=\"language-rust&quot;onclick=&quot;alert(1)\">"
        ));
        assert!(
            en.html
                .contains("<pre tabindex=\"0\" role=\"region\" aria-label=\"Code block\"><code>plain\n</code></pre>")
        );

        let zh = render_markdown_to_html_document(
            md,
            &HtmlExportOptions::new("Code ZH", false, Language::Zh, None, None),
        );
        let zh_label = strings(Language::Zh).export_code_region_label;
        assert!(zh.html.contains(&format!(
            "<pre tabindex=\"0\" role=\"region\" aria-label=\"{zh_label}: rust&quot;onclick=&quot;alert(1)\">"
        )));
        assert!(zh.html.contains(&format!(
            "<pre tabindex=\"0\" role=\"region\" aria-label=\"{zh_label}\"><code>plain\n</code></pre>"
        )));
    }

    #[test]
    fn exported_html_separates_outline_nav_from_main_with_conditional_skip_link() {
        let md = "# Intro\n\n## Details\n\nBody paragraph.\n";

        let en = render_markdown_to_html_document(
            md,
            &HtmlExportOptions::new("Doc", false, Language::En, None, None),
        );
        assert!(en.html.contains("<div class=\"mdx-document\">"));
        assert!(!en.html.contains("<main class=\"mdx-document\">"));
        let skip_idx = en
            .html
            .find("<a class=\"mdx-skip-link\" href=\"#mdx-content\">Skip to content</a>")
            .expect("skip link present when outline is rendered");
        let nav_idx = en
            .html
            .find("<nav class=\"mdx-outline\"")
            .expect("outline nav present");
        let nav_end_idx = en.html.find("</nav>").expect("outline nav closed");
        let main_idx = en
            .html
            .find("<main id=\"mdx-content\" class=\"mdx-prose\">")
            .expect("main landmark present");
        let article_idx = en.html.find("<article>").expect("article present");
        assert!(skip_idx < nav_idx);
        assert!(nav_end_idx < main_idx);
        assert!(main_idx < article_idx);
        assert!(en.html.contains(".mdx-skip-link:focus-visible {"));
        assert!(
            en.html
                .contains(".mdx-skip-link {\n        display: none;\n      }")
        );

        let zh = render_markdown_to_html_document(
            md,
            &HtmlExportOptions::new("文档", false, Language::Zh, None, None),
        );
        let zh_skip = strings(Language::Zh).export_skip_to_content;
        assert!(zh.html.contains(&format!(
            "<a class=\"mdx-skip-link\" href=\"#mdx-content\">{zh_skip}</a>"
        )));

        let mut no_outline_opts = HtmlExportOptions::new("Doc", false, Language::En, None, None);
        no_outline_opts.include_outline = false;
        let without_outline = render_markdown_to_html_document(md, &no_outline_opts);
        assert!(!without_outline.html.contains("<a class=\"mdx-skip-link\""));
        assert!(
            without_outline
                .html
                .contains("<main id=\"mdx-content\" class=\"mdx-prose\">")
        );

        let no_headings = render_markdown_to_html_document(
            "Plain paragraph without headings.\n",
            &HtmlExportOptions::new("Plain", false, Language::En, None, None),
        );
        assert!(!no_headings.html.contains("<a class=\"mdx-skip-link\""));
        assert!(
            no_headings
                .html
                .contains("<main id=\"mdx-content\" class=\"mdx-prose\">")
        );
    }

    #[test]
    fn outline_links_meet_24px_minimum_target_size_and_focus_style() {
        let md = "# Heading One\n\n## Heading Two\n";
        let rendered = render_markdown_to_html_document(
            md,
            &HtmlExportOptions::new("Targets", false, Language::En, None, None),
        );

        assert!(rendered.html.contains(concat!(
            "    .mdx-outline a {\n",
            "      display: block;\n",
            "      min-height: 24px;\n",
            "      padding: 3px 0;\n",
            "      color: var(--mdx-fg);\n",
            "      text-decoration: none;\n",
            "    }"
        )));
        assert!(rendered.html.contains(concat!(
            "    .mdx-outline a:focus-visible {\n",
            "      outline: 2px solid var(--mdx-link);\n",
            "      outline-offset: 2px;\n",
            "      border-radius: 4px;\n",
            "    }"
        )));
    }

    #[test]
    fn outline_title_uses_semantic_h2_heading_with_reset_top_margin() {
        let md = "# Section One\n\nBody.\n";
        let opts = HtmlExportOptions::new("Outline", false, Language::En, None, None);
        let rendered = render_markdown_to_html_document(md, &opts);

        assert!(
            rendered
                .html
                .contains("<h2 class=\"mdx-outline-title\">Outline</h2>")
        );
        assert!(!rendered.html.contains("<div class=\"mdx-outline-title\">"));
        assert!(rendered.html.contains("margin: 0 0 8px;"));
    }

    #[test]
    fn exported_html_uses_relative_font_sizes_and_focusable_table_wrappers() {
        let md = "# Report\n\n| Col A | Col B | Col C |\n| --- | --- | --- |\n| 1 | 2 | 3 |\n";
        let en_opts = HtmlExportOptions::new("Report", false, Language::En, None, None);
        let en = render_markdown_to_html_document(md, &en_opts);

        assert!(en.html.contains("font-size: 100%;"));
        assert!(en.html.contains("font-size: 0.75rem;"));
        assert!(en.html.contains("font-size: 0.875rem;"));
        assert!(!en.html.contains("font-size: 16px;"));
        assert!(!en.html.contains("font-size: 12px;"));
        assert!(!en.html.contains("font-size: 14px;"));

        assert!(en.html.contains(
            "<div class=\"mdx-table-wrap\" tabindex=\"0\" role=\"region\" aria-label=\"Scrollable table\">\n<table>"
        ));
        assert!(en.html.contains("</table>\n</div>"));
        assert!(en.html.contains(
            ".mdx-prose .mdx-table-wrap {\n      margin: 14px 0 20px;\n      overflow-x: auto;\n    }"
        ));
        assert!(en.html.contains(
            ".mdx-prose .mdx-table-wrap:focus-visible {\n      outline: 2px solid var(--mdx-link);\n      outline-offset: 2px;\n    }"
        ));
        assert!(
            en.html
                .contains(".mdx-prose .mdx-table-wrap {\n        overflow: visible;\n      }")
        );

        let zh_opts = HtmlExportOptions::new("报告", false, Language::Zh, None, None);
        let zh = render_markdown_to_html_document(md, &zh_opts);
        assert!(zh.html.contains(
            "<div class=\"mdx-table-wrap\" tabindex=\"0\" role=\"region\" aria-label=\"可滚动表格\">\n<table>"
        ));
    }

    #[test]
    fn default_export_file_name_replaces_markdown_extension() {
        assert_eq!(
            default_export_file_name("README.md", ExportFormat::Html),
            "README.html"
        );
        assert_eq!(
            default_export_file_name("notes.markdown", ExportFormat::Pdf),
            "notes.pdf"
        );
        assert_eq!(
            default_export_file_name("未命名.md", ExportFormat::Pdf),
            "未命名.pdf"
        );
    }

    #[test]
    fn pdf_browser_args_and_file_uri_handle_special_characters_without_shell() {
        #[cfg(windows)]
        let (
            html_path,
            pdf_path,
            profile_dir,
            expected_profile_arg,
            expected_print_arg,
            expected_uri,
        ) = (
            Path::new(r"C:\tmp\my doc #1\report (final).html"),
            Path::new(r"C:\tmp\out dir\my report; rm -rf.pdf"),
            Path::new(r"C:\tmp\mdx profile dir"),
            r"--user-data-dir=C:\tmp\mdx profile dir",
            r"--print-to-pdf=C:\tmp\out dir\my report; rm -rf.pdf",
            "file:///C:/tmp/my%20doc%20%231/report%20%28final%29.html",
        );
        #[cfg(not(windows))]
        let (
            html_path,
            pdf_path,
            profile_dir,
            expected_profile_arg,
            expected_print_arg,
            expected_uri,
        ) = (
            Path::new("/tmp/my doc #1/report (final).html"),
            Path::new("/tmp/out dir/my report; rm -rf.pdf"),
            Path::new("/tmp/mdx profile dir"),
            "--user-data-dir=/tmp/mdx profile dir",
            "--print-to-pdf=/tmp/out dir/my report; rm -rf.pdf",
            "file:///tmp/my%20doc%20%231/report%20%28final%29.html",
        );

        let args = build_pdf_browser_args(html_path, pdf_path, profile_dir);

        assert_eq!(
            args,
            vec![
                OsString::from("--headless"),
                OsString::from("--disable-gpu"),
                OsString::from("--no-pdf-header-footer"),
                OsString::from("--disable-extensions"),
                OsString::from("--disable-background-networking"),
                OsString::from("--no-first-run"),
                OsString::from("--no-default-browser-check"),
                OsString::from("--proxy-server=http://127.0.0.1:0"),
                OsString::from("--proxy-bypass-list=<-loopback>"),
                OsString::from(expected_profile_arg),
                OsString::from(expected_print_arg),
                OsString::from(expected_uri),
            ]
        );
    }

    #[test]
    fn export_html_includes_restrictive_csp_and_strips_raw_html_and_remote_images() {
        let md = concat!(
            "# Hardened Export\n\n",
            "<script>fetch('http://127.0.0.1:9999/block-script')</script>\n\n",
            "Inline <script>window.pwned = true;</script> paragraph.\n\n",
            "<img src=\"http://127.0.0.1:9999/raw-img\" onerror=\"alert(1)\">\n\n",
            "<iframe src=\"file:///etc/passwd\"></iframe>\n\n",
            "<link rel=\"stylesheet\" href=\"https://evil.example/a.css\">\n\n",
            "![remote](http://127.0.0.1:9999/md-img.png)\n\n",
            "![https](https://evil.example/md-img.png)\n\n",
            "![proto](//evil.example/md-img.png)\n\n",
            "![localfile](file:///etc/passwd)\n\n",
            "![dataimg](data:image/png;base64,iVBORw0KGgo=)\n\n",
            "[bad](javascript:alert(1)) and [good](https://example.com) and [anchor](#hardened-export)\n",
        );
        let opts = HtmlExportOptions::new("Hardened", false, Language::En, None, None);
        let rendered = render_markdown_to_html_document(md, &opts);

        assert!(rendered.html.contains(
            "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; base-uri 'none'; form-action 'none'\">"
        ));
        assert!(!rendered.html.contains("<script"));
        assert!(!rendered.html.contains("<iframe"));
        assert!(!rendered.html.contains("<link"));
        assert!(!rendered.html.contains("<img src=\"http://"));
        assert!(!rendered.html.contains("<img src=\"file://"));
        assert!(rendered.html.contains("&lt;script&gt;"));
        assert!(rendered.html.contains("&lt;iframe "));
        assert!(!rendered.html.contains("md-img.png"));
        assert!(rendered.html.contains("<p>localfile</p>"));
        assert!(!rendered.html.contains("javascript:alert"));
        assert!(
            rendered
                .html
                .contains("<img src=\"data:image/png;base64,iVBORw0KGgo=\" alt=\"dataimg\" />")
        );
        assert!(
            rendered
                .html
                .contains("<a href=\"https://example.com\">good</a>")
        );
        assert!(
            rendered
                .html
                .contains("<a href=\"#hardened-export\">anchor</a>")
        );
    }

    #[test]
    fn export_html_strips_protocol_relative_and_unc_links() {
        let md = concat!(
            "[proto](//example.invalid/mdx-marker)\n\n",
            r"[unc](\\\\example.invalid\\mdx-marker)",
            "\n\n",
            r"[slashback](/\example.invalid/mdx-marker)",
            "\n\n",
            r"[backslash](\\/example.invalid/mdx-marker)",
            "\n\n",
            r"[singleback](\example.invalid/mdx-marker)",
            "\n\n",
            "[root](/docs/guide) and [rel](./page.md) and [ok](https://example.com)\n",
        );
        let opts = HtmlExportOptions::new("Verify", false, Language::En, None, None);
        let rendered = render_markdown_to_html_document(md, &opts);

        assert!(!rendered.html.contains("example.invalid"));
        assert!(rendered.html.contains("<p>proto</p>"));
        assert!(rendered.html.contains("<p>unc</p>"));
        assert!(rendered.html.contains("<p>slashback</p>"));
        assert!(rendered.html.contains("<p>backslash</p>"));
        assert!(rendered.html.contains("<p>singleback</p>"));
        assert!(rendered.html.contains("<a href=\"/docs/guide\">root</a>"));
        assert!(rendered.html.contains("<a href=\"./page.md\">rel</a>"));
        assert!(
            rendered
                .html
                .contains("<a href=\"https://example.com\">ok</a>")
        );
    }

    #[test]
    fn export_html_inlines_only_validated_local_images_within_base_dir() {
        let root = tempfile::tempdir().expect("tempdir");
        let docs = root.path().join("docs");
        let sub = docs.join("sub");
        std::fs::create_dir_all(&sub).expect("create sub");

        let tiny_png = b"\x89PNG\r\n\x1a\nfake";
        std::fs::write(docs.join("pic.png"), tiny_png).expect("write pic.png");
        std::fs::write(sub.join("photo name.png"), tiny_png).expect("write photo name.png");
        std::fs::write(root.path().join("secret.png"), tiny_png).expect("write secret.png");

        #[cfg(unix)]
        std::os::unix::fs::symlink(root.path().join("secret.png"), docs.join("escape.png"))
            .expect("create escaping symlink");

        let md = concat!(
            "![ok](pic.png)\n\n",
            "![space](sub/photo%20name.png)\n\n",
            "![parent](../secret.png)\n\n",
            "![encoded](%2e%2e/secret.png)\n\n",
            "![symlink](escape.png)\n\n",
            "![abs](/etc/passwd)\n",
        );
        let mut opts = HtmlExportOptions::new("Images", false, Language::En, None, None);
        opts.base_dir = Some(docs.clone());
        let rendered = render_markdown_to_html_document(md, &opts);

        let expected_data_uri = format!("data:image/png;base64,{}", encode_base64(tiny_png));
        assert!(
            rendered
                .html
                .contains(&format!("<img src=\"{expected_data_uri}\" alt=\"ok\" />"))
        );
        assert!(rendered.html.contains(&format!(
            "<img src=\"{expected_data_uri}\" alt=\"space\" />"
        )));
        assert!(!rendered.html.contains("alt=\"parent\""));
        assert!(!rendered.html.contains("alt=\"encoded\""));
        assert!(!rendered.html.contains("alt=\"symlink\""));
        assert!(!rendered.html.contains("alt=\"abs\""));
    }

    #[cfg(unix)]
    #[test]
    fn render_pdf_with_browser_cleans_up_temp_user_data_dir_on_success_and_timeout() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let recorded_profile = dir.path().join("profile-path.txt");
        let recorded_prefs = dir.path().join("prefs-copy.json");

        // 1. Success path: verify Preferences has javascript disabled and temp profile is cleaned up.
        let ok_script = dir.path().join("ok-browser.sh");
        std::fs::write(
            &ok_script,
            format!(
                concat!(
                    "#!/bin/sh\n",
                    "for arg in \"$@\"; do\n",
                    "  case \"$arg\" in\n",
                    "    --print-to-pdf=*) out=\"${{arg#--print-to-pdf=}}\" ;;\n",
                    "    --user-data-dir=*) profile=\"${{arg#--user-data-dir=}}\" ;;\n",
                    "  esac\n",
                    "done\n",
                    "printf '%s' \"$profile\" > \"{}\"\n",
                    "cp \"$profile/Default/Preferences\" \"{}\"\n",
                    "printf '%%PDF-1.4\\n' > \"$out\"\n",
                ),
                recorded_profile.display(),
                recorded_prefs.display(),
            ),
        )
        .unwrap();
        let mut perms = std::fs::metadata(&ok_script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&ok_script, perms).unwrap();

        let pdf_out = dir.path().join("ok.pdf");
        render_pdf_with_browser(
            &ok_script,
            "<!DOCTYPE html><html><body>ok</body></html>",
            &pdf_out,
            Duration::from_secs(5),
        )
        .expect("fake browser should succeed");

        let profile_path = PathBuf::from(std::fs::read_to_string(&recorded_profile).unwrap());
        assert!(
            !profile_path.exists(),
            "temporary user-data-dir must be cleaned up after success"
        );
        let prefs = std::fs::read_to_string(&recorded_prefs).unwrap();
        assert!(prefs.contains("\"javascript\":2"));

        // 2. Timeout path: verify temp profile is cleaned up when browser times out.
        let slow_script = dir.path().join("slow-browser.sh");
        std::fs::write(
            &slow_script,
            format!(
                concat!(
                    "#!/bin/sh\n",
                    "for arg in \"$@\"; do\n",
                    "  case \"$arg\" in\n",
                    "    --user-data-dir=*) profile=\"${{arg#--user-data-dir=}}\" ;;\n",
                    "  esac\n",
                    "done\n",
                    "printf '%s' \"$profile\" > \"{}\"\n",
                    "sleep 10\n",
                ),
                recorded_profile.display(),
            ),
        )
        .unwrap();
        let mut perms = std::fs::metadata(&slow_script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&slow_script, perms).unwrap();

        let timeout_pdf = dir.path().join("timeout.pdf");
        let err = render_pdf_with_browser(
            &slow_script,
            "<!DOCTYPE html><html><body>slow</body></html>",
            &timeout_pdf,
            Duration::from_millis(150),
        )
        .expect_err("slow browser should time out");
        assert_eq!(err, ExportError::BrowserTimeout);

        let timeout_profile_path =
            PathBuf::from(std::fs::read_to_string(&recorded_profile).unwrap());
        assert!(
            !timeout_profile_path.exists(),
            "temporary user-data-dir must be cleaned up after timeout"
        );
    }

    #[test]
    fn pdf_export_blocks_loopback_ssrf_and_scripts_in_headless_browser() {
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let Some(browser) = discover_headless_browser() else {
            return;
        };

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback listener");
        let port = listener.local_addr().unwrap().port();
        listener
            .set_nonblocking(true)
            .expect("set listener nonblocking");

        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let hits_bg = Arc::clone(&hits);
        let stop_bg = Arc::clone(&stop);
        let server_thread = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        hits_bg.fetch_add(1, Ordering::SeqCst);
                        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let dir = tempfile::tempdir().expect("tempdir");

        // 1. Full Markdown -> HTML -> PDF pipeline with SSRF image & script payload.
        let markdown = format!(
            "# PDF Export Verification\n\n![marker](http://127.0.0.1:{port}/mdx-pdf-ssrf-marker)\n\n<script>fetch('http://127.0.0.1:{port}/mdx-pdf-js-marker');</script>\n"
        );
        let opts = HtmlExportOptions::new("SSRF Test", false, Language::En, None, None);
        let rendered = render_markdown_to_html_document(&markdown, &opts);
        let pdf_out = dir.path().join("out.pdf");
        render_pdf_with_browser(&browser, &rendered.html, &pdf_out, Duration::from_secs(30))
            .expect("hardened PDF export should succeed");
        let bytes = std::fs::read(&pdf_out).expect("read rendered pdf");
        assert!(bytes.starts_with(b"%PDF-"), "expected valid PDF header");

        // 2. Direct browser-level defense-in-depth with unsanitized raw HTML (no CSP).
        let raw_html = format!(
            "<!DOCTYPE html><html><head><title>Raw</title></head><body><h1>Raw</h1><img src=\"http://127.0.0.1:{port}/raw-img-ssrf\"><script>fetch('http://127.0.0.1:{port}/raw-js-ssrf');</script></body></html>"
        );
        let raw_pdf_out = dir.path().join("raw.pdf");
        render_pdf_with_browser(&browser, &raw_html, &raw_pdf_out, Duration::from_secs(30))
            .expect("browser-hardened raw HTML PDF export should succeed");
        let raw_bytes = std::fs::read(&raw_pdf_out).expect("read raw pdf");
        assert!(
            raw_bytes.starts_with(b"%PDF-"),
            "expected valid PDF header for raw HTML"
        );

        stop.store(true, Ordering::Relaxed);
        let _ = server_thread.join();

        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "headless browser must not issue any outbound or loopback HTTP requests during PDF export"
        );
    }

    #[test]
    fn encode_file_uri_from_str_handles_unix_and_windows_paths() {
        assert_eq!(
            encode_file_uri_from_str("/tmp/my doc #1/report (final).html"),
            "file:///tmp/my%20doc%20%231/report%20%28final%29.html"
        );
        assert_eq!(
            encode_file_uri_from_str(r"C:\Users\me\my doc #1\report (final).html"),
            "file:///C:/Users/me/my%20doc%20%231/report%20%28final%29.html"
        );
        assert_eq!(
            encode_file_uri_from_str(r"\\?\C:\Users\me\my doc #1\report (final).html"),
            "file:///C:/Users/me/my%20doc%20%231/report%20%28final%29.html"
        );
    }

    #[cfg(unix)]
    #[test]
    fn render_pdf_with_browser_does_not_deadlock_on_large_stderr() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("mdx-pdf-stderr-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let script = dir.join("fake-browser.sh");
        std::fs::write(
            &script,
            concat!(
                "#!/bin/sh\n",
                "for arg in \"$@\"; do\n",
                "  case \"$arg\" in\n",
                "    --print-to-pdf=*) out=\"${arg#--print-to-pdf=}\" ;;\n",
                "  esac\n",
                "done\n",
                "i=0\n",
                "while [ $i -lt 2000 ]; do\n",
                "  echo \"verbose headless browser warning line 0123456789abcdef0123456789abcdef\" >&2\n",
                "  i=$((i + 1))\n",
                "done\n",
                "printf '%%PDF-1.4\\n' > \"$out\"\n",
            ),
        )
        .unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let pdf_out = dir.join("out.pdf");
        render_pdf_with_browser(
            &script,
            "<!DOCTYPE html><html><body>hi</body></html>",
            &pdf_out,
            Duration::from_secs(5),
        )
        .expect("large stderr output must not deadlock PDF rendering");
        let bytes = std::fs::read(&pdf_out).unwrap();
        assert!(bytes.starts_with(b"%PDF-"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fallback_print_html_path_targets_sibling_file() {
        let pdf_path = Path::new("/tmp/docs/guide.pdf");
        assert_eq!(
            fallback_print_html_path(pdf_path),
            PathBuf::from("/tmp/docs/guide.print.html")
        );
    }

    #[test]
    fn html_export_renders_all_gfm_alerts_in_light_and_dark_themes() {
        let md = concat!(
            "> [!NOTE]\n> Note details.\n\n",
            "> [!TIP]\n> Tip details.\n\n",
            "> [!IMPORTANT]\n> Important details.\n\n",
            "> [!WARNING]\n> Warning details.\n\n",
            "> [!CAUTION]\n> Caution details.\n\n",
            "> Ordinary blockquote.\n",
        );

        for (dark, lang) in [
            (false, Language::En),
            (true, Language::En),
            (false, Language::Zh),
            (true, Language::Zh),
        ] {
            let options = HtmlExportOptions {
                title: "Alerts Test".to_owned(),
                dark,
                preset: if dark {
                    ThemePreset::Dark
                } else {
                    ThemePreset::Light
                },
                lang,
                prose_width: ProseWidth::Standard,
                base_font: DEFAULT_BASE_FONT.to_owned(),
                code_font: DEFAULT_CODE_FONT.to_owned(),
                include_outline: false,
                base_dir: None,
                auto_print: false,
                custom_css: None,
                custom_css_path: None,
            };
            let rendered = render_markdown_to_html_document(md, &options);
            let html = &rendered.html;

            for alert in [
                AlertKind::Note,
                AlertKind::Tip,
                AlertKind::Important,
                AlertKind::Warning,
                AlertKind::Caution,
            ] {
                let expected_div = format!(
                    "<div class=\"mdx-alert mdx-alert-{}\" role=\"note\">",
                    alert.css_slug()
                );
                assert!(
                    html.contains(&expected_div),
                    "missing {expected_div} for dark={dark} lang={lang:?}"
                );
                let expected_title = format!("<span>{}</span>", alert.label(lang));
                assert!(
                    html.contains(&expected_title),
                    "missing localized title {expected_title} for dark={dark} lang={lang:?}"
                );
            }

            assert!(html.contains("<svg class=\"mdx-alert-icon\""));
            assert!(html.contains("<blockquote>\n<p>Ordinary blockquote.</p>\n</blockquote>"));
            assert!(html.contains("print-color-adjust: exact"));
            assert!(html.contains(".mdx-prose .mdx-alert"));
        }
    }

    #[test]
    fn raw_html_blocks_comments_and_inline_html_are_escaped_while_trusted_html_remains() {
        let md = concat!(
            "# Security Check <script>alert(1)</script>\n\n",
            "<!-- MARKER_RAW_HTML_COMMENT -->\n",
            "<div data-marker=\"inert-raw-html-block\">hello</div>\n\n",
            "Inline <span data-marker=\"inert-inline-html\">text</span>.\n\n",
            "- [x] Trusted checkbox\n\n",
            "```rust\nlet x = 1;\n```\n",
        );
        let opts = HtmlExportOptions::new("VerifyHtml", false, Language::En, None, None);
        let rendered = render_markdown_to_html_document(md, &opts);

        assert!(!rendered.html.contains("<script>"));
        assert!(!rendered.html.contains("<!-- MARKER_RAW_HTML_COMMENT -->"));
        assert!(
            !rendered
                .html
                .contains("<div data-marker=\"inert-raw-html-block\">")
        );
        assert!(
            !rendered
                .html
                .contains("<span data-marker=\"inert-inline-html\">")
        );
        assert!(rendered.html.contains("&lt;script&gt;"));
        assert!(
            rendered
                .html
                .contains("&lt;!-- MARKER_RAW_HTML_COMMENT --&gt;")
        );
        assert!(
            rendered
                .html
                .contains("&lt;div data-marker=\"inert-raw-html-block\"&gt;hello&lt;/div&gt;")
        );
        assert!(
            rendered
                .html
                .contains("&lt;span data-marker=\"inert-inline-html\"&gt;text&lt;/span&gt;")
        );
        // Trusted accessibility HTML emitted by enhance_export_accessibility must still render.
        assert!(rendered.html.contains(
            "<input disabled=\"\" type=\"checkbox\" checked=\"\" aria-label=\"Trusted checkbox\"/>"
        ));
        assert!(rendered.html.contains(
            "<pre tabindex=\"0\" role=\"region\" aria-label=\"Code block: rust\"><code class=\"language-rust\">"
        ));
    }

    #[test]
    fn export_url_allowlist_blocks_unsafe_schemes_and_preserves_safe_urls() {
        let md = concat!(
            "[js-link](javascript:void(0))\n\n",
            "[upper-js](JaVaScRiPt:alert(1))\n\n",
            "[data-link](data:text/html,<script>alert(1)</script>)\n\n",
            "[file-link](file:///etc/hosts)\n\n",
            "![data-img](data:text/plain;base64,SGVsbG8=)\n\n",
            "![file-img](file:///etc/passwd)\n\n",
            "[https-link](https://example.com/docs)\n\n",
            "[http-link](http://example.com/page)\n\n",
            "[mail-link](mailto:user@example.com)\n\n",
            "[rel-link](./guide.md)\n\n",
            "[frag-link](#section-1)\n\n",
            "![safe-img](https://example.com/logo.png)\n\n",
            "![rel-img](./diagram.png)\n",
        );
        let opts = HtmlExportOptions::new("VerifyUrls", false, Language::En, None, None);
        let rendered = render_markdown_to_html_document(md, &opts);

        assert!(!rendered.html.contains("javascript:"));
        assert!(!rendered.html.contains("JaVaScRiPt:"));
        assert!(!rendered.html.contains("data:text/"));
        assert!(!rendered.html.contains("file:///"));
        // Link text and image alt text remain as harmless plain text.
        assert!(rendered.html.contains("<p>js-link</p>"));
        assert!(rendered.html.contains("<p>upper-js</p>"));
        assert!(rendered.html.contains("<p>file-link</p>"));
        assert!(rendered.html.contains("<p>data-img</p>"));
        assert!(rendered.html.contains("<p>file-img</p>"));

        // Safe URL schemes and relative/fragment links are preserved.
        assert!(
            rendered
                .html
                .contains("<a href=\"https://example.com/docs\">https-link</a>")
        );
        assert!(
            rendered
                .html
                .contains("<a href=\"http://example.com/page\">http-link</a>")
        );
        assert!(
            rendered
                .html
                .contains("<a href=\"mailto:user@example.com\">mail-link</a>")
        );
        assert!(
            rendered
                .html
                .contains("<a href=\"./guide.md\">rel-link</a>")
        );
        assert!(
            rendered
                .html
                .contains("<a href=\"#section-1\">frag-link</a>")
        );
        // Remote and unscoped relative images are omitted (alt text preserved) to prevent SSRF
        // and cross-directory local file loads.
        assert!(!rendered.html.contains("https://example.com/logo.png"));
        assert!(!rendered.html.contains("./diagram.png"));
        assert!(rendered.html.contains("<p>safe-img</p>"));
        assert!(rendered.html.contains("<p>rel-img</p>"));
    }

    #[test]
    fn export_options_sanitize_css_font_family_metacharacters() {
        let opts = HtmlExportOptions::new(
            "Fonts",
            false,
            Language::En,
            Some("Inter</style><script>alert(1)</script>;}\n'\"\\"),
            Some("JetBrains Mono\"; } body { display: none; }\r\n<style>"),
        );

        for font in [&opts.base_font, &opts.code_font] {
            assert!(!font.contains('<'));
            assert!(!font.contains('>'));
            assert!(!font.contains(';'));
            assert!(!font.contains('{'));
            assert!(!font.contains('}'));
            assert!(!font.contains('\\'));
            assert!(!font.contains('\n'));
            assert!(!font.contains('\r'));
            assert!(!font.contains('\''));
        }

        let rendered = render_markdown_to_html_document("# Hello\n", &opts);
        assert!(!rendered.html.contains("<script>"));
        // Only the document's single closing </style> tag should exist.
        assert_eq!(rendered.html.matches("</style>").count(), 1);

        // Font strings consisting only of stripped characters fall back to defaults.
        let fallback_opts = HtmlExportOptions::new(
            "Fallback",
            false,
            Language::En,
            Some("  <>\"';{}\\\n\r  "),
            Some(";;;"),
        );
        assert_eq!(fallback_opts.base_font, DEFAULT_BASE_FONT);
        assert_eq!(fallback_opts.code_font, DEFAULT_CODE_FONT);
    }

    #[test]
    fn exported_html_includes_restrictive_csp_meta_tag() {
        let opts = HtmlExportOptions::new("CSP", false, Language::En, None, None);
        let rendered = render_markdown_to_html_document("# CSP Check\n", &opts);

        assert!(rendered.html.contains(
            "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; base-uri 'none'; form-action 'none'\">"
        ));
    }

    #[test]
    fn export_security_verification_check() {
        let md = concat!(
            "# Export Security Check\n\n",
            "BENIGN_BODY_MARKER\n\n",
            "<!-- MARKER_RAW_HTML_COMMENT -->\n",
            "<div data-marker=\"inert-raw-html-block\">hello</div>\n\n",
            "Inline <span data-marker=\"inert-inline-html\">text</span>.\n\n",
            "[inert-js-link](javascript:void(0))\n\n",
            "![inert-data-img](data:text/plain;base64,SGVsbG8=)\n\n",
            "[inert-file-link](file:///etc/hosts)\n",
        );
        let opts = HtmlExportOptions::new("VerifyExport", false, Language::En, None, None);
        let rendered = render_markdown_to_html_document(md, &opts);

        assert!(rendered.html.contains("BENIGN_BODY_MARKER"));
        assert!(!rendered.html.contains("<!-- MARKER_RAW_HTML_COMMENT -->"));
        assert!(
            !rendered
                .html
                .contains("<div data-marker=\"inert-raw-html-block\">")
        );
        assert!(
            !rendered
                .html
                .contains("<span data-marker=\"inert-inline-html\">")
        );
        assert!(!rendered.html.contains("href=\"javascript:"));
        assert!(!rendered.html.contains("src=\"data:"));
        assert!(!rendered.html.contains("href=\"file://"));
        assert!(
            rendered
                .html
                .contains("http-equiv=\"Content-Security-Policy\"")
        );
    }

    #[test]
    fn render_markdown_to_html_fragment_sanitizes_raw_html_and_disallowed_urls() {
        let md = concat!(
            "# Heading\n\n",
            "Paragraph with **bold** and `code`.\n\n",
            "<!-- MARKER_RAW_HTML_COMMENT -->\n",
            "<div data-mdx-marker=\"raw-html-block\">block</div>\n\n",
            "Inline <span data-mdx-marker=\"raw-inline-html\">text</span> and <script>alert(1)</script>.\n\n",
            "[bad-js](javascript:alert(1))\n\n",
            "[bad-scheme](invalid-scheme:mdx-marker)\n\n",
            "[bad-file](file:///etc/passwd)\n\n",
            "![bad-img](data:text/html,mdx-marker)\n\n",
            "![bad-svg](data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=)\n\n",
            "![bad-js-img](javascript:alert(1))\n\n",
            "![bad-file-img](file:///etc/hosts)\n\n",
            "![bad-proto-rel](//evil.example/a.png)\n\n",
            "![bad-rel-img](./local.png)\n\n",
            "[good-https](https://example.com/docs)\n\n",
            "[good-http](http://example.com/page)\n\n",
            "[good-mail](mailto:user@example.com)\n\n",
            "![good-https-img](https://example.com/logo.png)\n\n",
            "![good-data-img](data:image/png;base64,iVBORw0KGgo=)\n",
        );

        let html = render_markdown_to_html_fragment(md);

        // Benign Markdown formatting is preserved.
        assert!(html.contains("<h1>Heading</h1>"));
        assert!(
            html.contains("<p>Paragraph with <strong>bold</strong> and <code>code</code>.</p>")
        );

        // Raw HTML comments, block tags, inline tags, and scripts are escaped.
        assert!(!html.contains("<!-- MARKER_RAW_HTML_COMMENT -->"));
        assert!(!html.contains("<div data-mdx-marker=\"raw-html-block\">"));
        assert!(!html.contains("<span data-mdx-marker=\"raw-inline-html\">"));
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;!-- MARKER_RAW_HTML_COMMENT --&gt;"));
        assert!(html.contains("&lt;div data-mdx-marker=\"raw-html-block\"&gt;"));
        assert!(html.contains("&lt;span data-mdx-marker=\"raw-inline-html\"&gt;"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));

        // Disallowed link and image URLs are stripped while preserving inner/alt text.
        assert!(!html.contains("href=\"javascript:"));
        assert!(!html.contains("href=\"invalid-scheme:mdx-marker\""));
        assert!(!html.contains("href=\"file://"));
        assert!(!html.contains("src=\"data:text/html,mdx-marker\""));
        assert!(!html.contains("src=\"data:image/svg+xml"));
        assert!(!html.contains("src=\"javascript:"));
        assert!(!html.contains("src=\"file://"));
        assert!(!html.contains("src=\"//evil.example/a.png\""));
        assert!(!html.contains("src=\"./local.png\""));
        assert!(html.contains("<p>bad-js</p>"));
        assert!(html.contains("<p>bad-scheme</p>"));
        assert!(html.contains("<p>bad-file</p>"));
        assert!(html.contains("<p>bad-img</p>"));
        assert!(html.contains("<p>bad-svg</p>"));
        assert!(html.contains("<p>bad-js-img</p>"));
        assert!(html.contains("<p>bad-file-img</p>"));
        assert!(html.contains("<p>bad-proto-rel</p>"));
        assert!(html.contains("<p>bad-rel-img</p>"));

        // Safe links and safe remote/raster-data images are preserved.
        assert!(html.contains("<a href=\"https://example.com/docs\">good-https</a>"));
        assert!(html.contains("<a href=\"http://example.com/page\">good-http</a>"));
        assert!(html.contains("<a href=\"mailto:user@example.com\">good-mail</a>"));
        assert!(html.contains("<img src=\"https://example.com/logo.png\" alt=\"good-https-img\""));
        assert!(
            html.contains("<img src=\"data:image/png;base64,iVBORw0KGgo=\" alt=\"good-data-img\"")
        );
    }

    #[test]
    fn gfm_alerts_respect_html_escaping_and_url_allowlist() {
        let md = concat!(
            "> [!WARNING]\n",
            "> <script>alert(1)</script> Inline <span data-x=\"1\">raw</span>.\n",
            "> [bad-js](javascript:alert(1)) [bad-file](file:///etc/passwd) ![bad-img](data:text/html,hi)\n",
            "> [good-link](https://example.com/safe)\n",
        );
        let opts = HtmlExportOptions::new("AlertSecurity", false, Language::En, None, None);
        let rendered = render_markdown_to_html_document(md, &opts);

        assert!(
            rendered
                .html
                .contains("<div class=\"mdx-alert mdx-alert-warning\" role=\"note\">")
        );
        assert!(rendered.html.contains("<span>Warning</span>"));
        assert!(!rendered.html.contains("<script>"));
        assert!(!rendered.html.contains("<span data-x=\"1\">"));
        assert!(
            rendered
                .html
                .contains("&lt;script&gt;alert(1)&lt;/script&gt;")
        );
        assert!(
            rendered
                .html
                .contains("&lt;span data-x=\"1\"&gt;raw&lt;/span&gt;")
        );
        assert!(!rendered.html.contains("javascript:"));
        assert!(!rendered.html.contains("file:///"));
        assert!(!rendered.html.contains("data:text/html"));
        assert!(rendered.html.contains("bad-js"));
        assert!(rendered.html.contains("bad-file"));
        assert!(rendered.html.contains("bad-img"));
        assert!(
            rendered
                .html
                .contains("<a href=\"https://example.com/safe\">good-link</a>")
        );
    }

    #[test]
    fn export_uses_preset_tokens_and_data_theme_slug() {
        for preset in [
            ThemePreset::Light,
            ThemePreset::Dark,
            ThemePreset::Sepia,
            ThemePreset::Nord,
            ThemePreset::SolarizedLight,
            ThemePreset::SolarizedDark,
        ] {
            let opts = HtmlExportOptions::new("Themed", preset.is_dark(), Language::En, None, None)
                .with_preset(preset);
            let rendered = render_markdown_to_html_document("# Hello\n", &opts);
            let tokens = preset.export_tokens();
            assert!(
                rendered
                    .html
                    .contains(&format!("data-theme=\"{}\"", preset.slug()))
            );
            assert!(rendered.html.contains(&format!("--mdx-bg: {};", tokens.bg)));
            assert!(rendered.html.contains(&format!("--mdx-fg: {};", tokens.fg)));
            assert!(
                rendered
                    .html
                    .contains(&format!("--mdx-link: {};", tokens.link))
            );
        }
    }

    #[test]
    fn custom_export_css_appends_after_base_rules_and_escapes_closing_style_tags() {
        let custom = ":root { --mdx-bg: #112233; }\n/* </style><script>alert(1)</script> </STYLE> </Style > */";
        let opts = HtmlExportOptions::new("Custom", false, Language::En, None, None)
            .with_preset(ThemePreset::Sepia)
            .with_custom_css(custom);
        let rendered = render_markdown_to_html_document("# Brand\n", &opts);

        let base_pos = rendered
            .html
            .find("--mdx-bg: #f6f0e4;")
            .expect("base preset token present");
        let custom_pos = rendered
            .html
            .find("--mdx-bg: #112233;")
            .expect("custom css override appended");
        assert!(
            custom_pos > base_pos,
            "custom CSS must appear after built-in preset rules"
        );
        // Only the single legitimate closing </style> tag should exist in the document.
        assert_eq!(
            rendered
                .html
                .to_ascii_lowercase()
                .matches("</style")
                .count(),
            1
        );
        assert!(
            rendered
                .html
                .contains("<\\/style><script>alert(1)</script>")
        );
    }

    #[test]
    fn load_custom_export_css_handles_valid_missing_oversized_and_unreadable_files() {
        let dir = tempfile::tempdir().expect("tempdir");

        let valid_path = dir.path().join("brand.css");
        std::fs::write(&valid_path, "body { font-size: 18px; } </STYLE>").expect("write css");
        let (loaded, fallback) = load_custom_export_css(&valid_path);
        assert!(fallback.is_none());
        let css = loaded.expect("valid css loaded");
        assert!(css.contains("font-size: 18px;"));
        assert!(!css.to_ascii_lowercase().contains("</style"));

        let missing_path = dir.path().join("missing.css");
        let (loaded, fallback) = load_custom_export_css(&missing_path);
        assert!(loaded.is_none());
        assert_eq!(
            fallback,
            Some(ExportCssFallback::Missing { path: missing_path })
        );

        let oversized_path = dir.path().join("huge.css");
        std::fs::write(
            &oversized_path,
            vec![b'a'; (MAX_EXPORT_CSS_BYTES + 1) as usize],
        )
        .expect("write oversized css");
        let (loaded, fallback) = load_custom_export_css(&oversized_path);
        assert!(loaded.is_none());
        assert_eq!(
            fallback,
            Some(ExportCssFallback::TooLarge {
                path: oversized_path,
                max_bytes: MAX_EXPORT_CSS_BYTES,
            })
        );

        let dir_path = dir.path().join("dir.css");
        std::fs::create_dir_all(&dir_path).expect("create dir");
        let (loaded, fallback) = load_custom_export_css(&dir_path);
        assert!(loaded.is_none());
        assert!(matches!(
            fallback,
            Some(ExportCssFallback::Unreadable { path, .. }) if path == dir_path
        ));
    }

    #[test]
    fn reveal_folder_path_returns_parent_or_dot() {
        let nested = Path::new("/tmp/exports/report.pdf");
        assert_eq!(reveal_folder_path(nested), PathBuf::from("/tmp/exports"));
        assert_eq!(
            reveal_folder_path(Path::new("report.pdf")),
            PathBuf::from(".")
        );
    }

    #[test]
    fn pdf_browser_failures_write_print_ready_html_fallback() {
        assert!(should_write_pdf_fallback(&ExportError::BrowserLaunch(
            "missing".to_owned()
        )));
        assert!(should_write_pdf_fallback(&ExportError::BrowserFailed {
            code: Some(1),
            stderr: "boom".to_owned(),
        }));
        assert!(should_write_pdf_fallback(&ExportError::BrowserTimeout));
        assert!(should_write_pdf_fallback(&ExportError::EmptyOutput));
        assert!(!should_write_pdf_fallback(&ExportError::Io(
            "disk full".to_owned()
        )));

        let dir = tempfile::tempdir().expect("tempdir");
        let html = "<!DOCTYPE html><html><body><h1>Fallback Test</h1></body></html>";

        // Missing browser binary -> BrowserLaunch + print-ready HTML fallback.
        let launch_pdf = dir.path().join("launch.pdf");
        let outcome = execute_pdf_export_with_timeout(
            &launch_pdf,
            html,
            Some(dir.path().join("nonexistent-chrome-bin")),
            Duration::from_secs(1),
        );
        match outcome {
            ExportOutcome::Failed {
                error: ExportError::BrowserLaunch(_),
                fallback_html_path: Some(fb),
            } => {
                assert!(fb.is_file());
                assert_eq!(std::fs::read_to_string(&fb).unwrap(), html);
            }
            other => panic!("expected BrowserLaunch with fallback HTML, got {other:?}"),
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let write_script = |name: &str, body: &str| -> PathBuf {
                let p = dir.path().join(name);
                std::fs::write(&p, body).unwrap();
                let mut perms = std::fs::metadata(&p).unwrap().permissions();
                perms.set_mode(0o755);
                std::fs::set_permissions(&p, perms).unwrap();
                p
            };

            let fail_script =
                write_script("fail.sh", "#!/bin/sh\necho 'render crash' >&2\nexit 1\n");
            let fail_pdf = dir.path().join("fail.pdf");
            match execute_pdf_export_with_timeout(
                &fail_pdf,
                html,
                Some(fail_script),
                Duration::from_secs(2),
            ) {
                ExportOutcome::Failed {
                    error:
                        ExportError::BrowserFailed {
                            code: Some(1),
                            stderr,
                        },
                    fallback_html_path: Some(fb),
                } => {
                    assert!(stderr.contains("render crash"));
                    assert!(fb.is_file());
                }
                other => panic!("expected BrowserFailed with fallback HTML, got {other:?}"),
            }

            let empty_script = write_script("empty.sh", "#!/bin/sh\nexit 0\n");
            let empty_pdf = dir.path().join("empty.pdf");
            match execute_pdf_export_with_timeout(
                &empty_pdf,
                html,
                Some(empty_script),
                Duration::from_secs(2),
            ) {
                ExportOutcome::Failed {
                    error: ExportError::EmptyOutput,
                    fallback_html_path: Some(fb),
                } => {
                    assert!(fb.is_file());
                }
                other => panic!("expected EmptyOutput with fallback HTML, got {other:?}"),
            }

            let slow_script = write_script("slow.sh", "#!/bin/sh\nsleep 5\n");
            let slow_pdf = dir.path().join("slow.pdf");
            match execute_pdf_export_with_timeout(
                &slow_pdf,
                html,
                Some(slow_script),
                Duration::from_millis(60),
            ) {
                ExportOutcome::Failed {
                    error: ExportError::BrowserTimeout,
                    fallback_html_path: Some(fb),
                } => {
                    assert!(fb.is_file());
                }
                other => panic!("expected BrowserTimeout with fallback HTML, got {other:?}"),
            }
        }
    }

    #[test]
    fn build_export_css_honors_all_prose_width_presets() {
        let default_opts = HtmlExportOptions::new("Default", false, Language::En, None, None);
        assert_eq!(default_opts.prose_width, ProseWidth::Standard);
        let default_css = build_export_css(&default_opts);
        assert!(
            default_css.contains(".mdx-document {\n      max-width: 760px;"),
            "default export options must emit 760px max-width"
        );

        let cases = [
            (ProseWidth::Narrow, "max-width: 640px;"),
            (ProseWidth::Standard, "max-width: 760px;"),
            (ProseWidth::Wide, "max-width: 960px;"),
            (ProseWidth::Full, "max-width: none;"),
        ];
        for (preset, expected_rule) in cases {
            let opts = HtmlExportOptions::new("Width", false, Language::En, None, None)
                .with_prose_width(preset);
            let css = build_export_css(&opts);
            let expected_block = format!(".mdx-document {{\n      {expected_rule}");
            assert!(
                css.contains(&expected_block),
                "preset {preset:?} expected `{expected_block}` in export CSS"
            );
            assert!(
                css.contains(
                    "@media print {\n      html, body {\n        -webkit-print-color-adjust: exact;\n        print-color-adjust: exact;\n        background: var(--mdx-bg);\n        color: var(--mdx-fg);\n      }\n      .mdx-document {\n        max-width: none;\n        padding: 0;\n      }"
                ),
                "preset {preset:?} must keep @media print max-width: none intact"
            );
        }
    }

    #[test]
    fn render_markdown_to_html_document_renders_mathml_mermaid_svg_and_wikilinks() {
        let md = concat!(
            "# Architecture Overview\n\n",
            "Inline energy $E = mc^2$ and jump to [[#Architecture Overview]] or [[#Architecture Overview|Overview]].\n\n",
            "See also [[Design Notes]] and [[Design Notes|the design doc]].\n\n",
            "$$\\frac{a + b}{c} = \\sqrt{x_1^2 + y_1^2}$$\n\n",
            "```mermaid\n",
            "flowchart LR\n",
            "    A[Input] --> B[Output]\n",
            "```\n\n",
            "<script>alert('xss')</script>\n",
        );
        let opts = HtmlExportOptions::new("Tech Spec", false, Language::En, None, None);
        let rendered = render_markdown_to_html_document(md, &opts);
        let html = &rendered.html;

        // Strict offline CSP preserved.
        assert!(html.contains(EXPORT_HTML_CSP));
        assert!(!html.contains("<script>alert('xss')</script>"));
        assert!(html.contains("&lt;script&gt;alert('xss')&lt;/script&gt;"));

        // Inline and display math serialized as MathML.
        assert!(html.contains("<span class=\"mdx-math-inline\"><math>"));
        assert!(html.contains(
            "<div class=\"mdx-math-block\" tabindex=\"0\" role=\"region\" aria-label=\"Math equation\"><math display=\"block\">"
        ));
        assert!(html.contains("<mfrac>"));
        assert!(html.contains("<msqrt>"));
        assert!(html.contains("<msubsup>"));

        // Mermaid flowchart rendered as inline SVG inside an accessible figure.
        assert!(html.contains(
            "<figure class=\"mdx-mermaid\" tabindex=\"0\" role=\"region\" aria-label=\""
        ));
        assert!(html.contains("<svg xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(html.contains("role=\"img\"><title>Mermaid flowchart</title>"));
        assert!(html.contains("</svg>"));

        // Same-document wikilinks resolve to heading anchors; cross-note wikilinks render as spans.
        assert!(html.contains("<a href=\"#architecture-overview\">#Architecture Overview</a>"));
        assert!(html.contains("<a href=\"#architecture-overview\">Overview</a>"));
        assert!(html.contains(
            "<span class=\"mdx-wikilink\" data-wikilink-target=\"Design Notes\">Design Notes</span>"
        ));
        assert!(
            html.contains("<span class=\"mdx-wikilink\" data-wikilink-target=\"Design Notes\">the design doc</span>")
        );
        assert!(!html.contains("href=\"Design Notes\""));
    }

    #[test]
    fn invalid_math_and_malformed_mermaid_fall_back_cleanly_and_escape_markup() {
        let md = concat!(
            "Broken inline $^2$ end.\n\n",
            "$$\\begin{pmatrix} a & b$$\n\n",
            "```mermaid\n",
            "not-a-valid-mermaid-diagram <script>evil()</script>\n",
            "```\n",
        );
        let opts = HtmlExportOptions::new("Fallback", false, Language::En, None, None);
        let html = render_markdown_to_html_document(md, &opts).html;

        assert!(html.contains("<code class=\"mdx-math-fallback\">^2</code>"));
        assert!(html.contains(
            "<pre tabindex=\"0\" role=\"region\" aria-label=\"Code block: math\" class=\"mdx-math-fallback\"><code class=\"language-math\">"
        ));
        assert!(html.contains(
            "<pre tabindex=\"0\" role=\"region\" aria-label=\"Code block: mermaid\" class=\"mdx-mermaid-fallback\"><code class=\"language-mermaid\">"
        ));
        assert!(!html.contains("<figure class=\"mdx-mermaid\""));
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;script&gt;"));

        let xss_math = render_inline_math_html("x + } <script>alert(1)</script>");
        assert!(xss_math.contains("<code class=\"mdx-math-fallback\">"));
        assert!(!xss_math.contains("<script>"));
        assert!(xss_math.contains("&lt;script&gt;"));
    }

    #[test]
    fn render_markdown_to_html_fragment_renders_mathml_and_wikilinks() {
        let frag = render_markdown_to_html_fragment(
            "Area $A = \\pi r^2$, see [[#Summary|Summary]] and [[Other Note]].",
        );
        assert!(frag.contains("<span class=\"mdx-math-inline\"><math>"));
        assert!(frag.contains("<msup>"));
        assert!(frag.contains("<a href=\"#summary\">Summary</a>"));
        assert!(frag.contains(
            "<span class=\"mdx-wikilink\" data-wikilink-target=\"Other Note\">Other Note</span>"
        ));
        assert!(!frag.contains("href=\"Other Note\""));
    }

    #[test]
    fn html_fragment_enhances_gfm_alerts_for_copy_as_html() {
        let md = "> [!NOTE]\n> First line.\n>\n> Second line.\n";
        let en = render_markdown_to_html_fragment(md);
        assert!(en.contains("<div class=\"mdx-alert mdx-alert-note\" role=\"note\">"));
        assert!(en.contains("class=\"mdx-alert-title\""));
        assert!(en.contains("class=\"mdx-alert-icon\""));
        assert!(en.contains("<span>Note</span></p>"));
        assert!(en.contains("<p>First line.</p>"));
        assert!(en.contains("<p>Second line.</p>"));
        assert!(!en.contains("[!NOTE]"));

        let zh = render_markdown_to_html_fragment_with_lang(md, Language::Zh);
        assert!(zh.contains("<div class=\"mdx-alert mdx-alert-note\" role=\"note\">"));
        assert!(zh.contains("<span>注意</span></p>"));
    }

    #[test]
    fn html_export_substitutes_inline_toc_with_nav_and_preserves_literal_references() {
        let md = concat!(
            "[TOC]\n\n",
            "# First Section\n\n",
            "## Nested Topic\n\n",
            "Inline [TOC] stays text.\n\n",
            "`[TOC]`\n\n",
            "```md\n[TOC]\n```\n\n",
            "[toc]\n",
        );
        let mut opts = HtmlExportOptions::new("TOC Export", false, Language::En, None, None);
        opts.include_outline = false;
        let rendered = render_markdown_to_html_document(md, &opts);
        assert_eq!(
            rendered.html.matches("<nav class=\"toc\"").count(),
            2,
            "both standalone [TOC] and [toc] paragraphs should render <nav class=\"toc\">"
        );
        assert!(
            rendered
                .html
                .contains("<nav class=\"toc\" aria-label=\"Table of Contents\">")
        );
        assert!(
            rendered
                .html
                .contains("<li class=\"toc-l1\"><a href=\"#first-section\">First Section</a></li>")
        );
        assert!(
            rendered
                .html
                .contains("<li class=\"toc-l2\"><a href=\"#nested-topic\">Nested Topic</a></li>")
        );
        assert!(rendered.html.contains("<p>Inline [TOC] stays text.</p>"));
        assert!(rendered.html.contains("<code>[TOC]</code>"));
        assert!(rendered.html.contains(".mdx-prose .toc {"));
        assert!(!rendered.html.contains("<p>[TOC]</p>"));
        assert!(!rendered.html.contains("<p>[toc]</p>"));
    }

    #[test]
    fn html_export_omits_inline_toc_cleanly_when_document_has_no_headings() {
        let md = "[TOC]\n\nJust a paragraph without headings.\n";
        let mut opts = HtmlExportOptions::new("No Headings", false, Language::En, None, None);
        opts.include_outline = false;
        let rendered = render_markdown_to_html_document(md, &opts);
        assert!(!rendered.html.contains("<nav class=\"toc\""));
        assert!(!rendered.html.contains("<p>[TOC]</p>"));
        assert!(
            rendered
                .html
                .contains("<p>Just a paragraph without headings.</p>")
        );
    }

    #[test]
    fn export_renders_mermaid_and_mmd_blocks_as_sanitized_inline_svg_figures() {
        let md = concat!(
            "# Architecture\n\n",
            "```mermaid\n",
            "flowchart LR\n",
            "  A[Client] --> B[API]\n",
            "```\n\n",
            "```mmd\n",
            "sequenceDiagram\n",
            "  Alice->>Bob: Hello\n",
            "```\n",
        );

        for preset in [ThemePreset::Light, ThemePreset::Dark, ThemePreset::Nord] {
            let opts =
                HtmlExportOptions::new("Diagrams", preset.is_dark(), Language::En, None, None)
                    .with_preset(preset);
            let rendered = render_markdown_to_html_document(md, &opts);

            assert!(
                rendered.html.contains(EXPORT_HTML_CSP),
                "EXPORT_HTML_CSP must remain unchanged"
            );
            assert!(
                rendered
                    .html
                    .contains("<figure class=\"mdx-mermaid\" tabindex=\"0\" role=\"region\"")
            );
            assert!(rendered.html.contains("aria-label=\"Mermaid flowchart\""));
            assert!(
                rendered
                    .html
                    .contains("aria-label=\"Mermaid sequence diagram\"")
            );
            assert!(
                rendered
                    .html
                    .contains("<svg xmlns=\"http://www.w3.org/2000/svg\"")
            );
            assert!(
                rendered.html.contains(">Client</text>")
                    || rendered.html.contains(">Client</tspan>")
            );
            assert!(
                rendered.html.contains(">Alice</text>") || rendered.html.contains(">Alice</tspan>")
            );
            assert!(!rendered.html.contains("<code class=\"language-mermaid\">"));
            assert!(!rendered.html.contains("<code class=\"language-mmd\">"));
            assert!(!rendered.html.contains("<script"));
            assert!(rendered.html.contains(".mdx-prose .mdx-mermaid svg {"));
        }
    }

    #[test]
    fn export_falls_back_gracefully_for_malformed_mermaid_and_math() {
        let md = concat!(
            "# Fallbacks\n\n",
            "```mermaid\n",
            "unsupportedDiagram\n",
            "  <script>alert(1)</script>\n",
            "```\n\n",
            "Valid diagram:\n\n",
            "```mermaid\n",
            "flowchart LR\n",
            "  A[Start] --> B[End]\n",
            "```\n\n",
            "Broken inline $\\frac{1}$ and valid $E = mc^2$.\n\n",
            "$$\\begin{matrix} a$$\n",
        );
        let opts = HtmlExportOptions::new("Fallbacks", false, Language::En, None, None);
        let rendered = render_markdown_to_html_document(md, &opts);

        assert!(rendered.html.contains(
            "<pre tabindex=\"0\" role=\"region\" aria-label=\"Code block: mermaid\" class=\"mdx-mermaid-fallback\"><code class=\"language-mermaid\">unsupportedDiagram\n  &lt;script&gt;alert(1)&lt;/script&gt;\n</code></pre>"
        ));
        assert!(
            rendered
                .html
                .contains("<figure class=\"mdx-mermaid\" tabindex=\"0\" role=\"region\"")
        );
        assert!(
            rendered
                .html
                .contains("<code class=\"mdx-math-fallback\">\\frac{1}</code>")
        );
        assert!(
            rendered
                .html
                .contains("<span class=\"mdx-math-inline\"><math>")
        );
        assert!(rendered.html.contains(
            "<pre tabindex=\"0\" role=\"region\" aria-label=\"Code block: math\" class=\"mdx-math-fallback\"><code class=\"language-math\">\\begin{matrix} a</code></pre>"
        ));
        assert!(!rendered.html.contains("<script>"));
    }

    #[test]
    fn sanitize_mermaid_svg_strips_scripts_event_handlers_and_external_urls() {
        let malicious = concat!(
            "<!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"http://evil.example/dtd\">",
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"120\" height=\"60\" viewBox=\"0 0 120 60\" onload=\"alert(1)\">",
            "<script>alert('xss')</script>",
            "<style>body{background:url(https://evil.example/a.png)}</style>",
            "<foreignObject><div><img src=\"x\" onerror=\"alert(1)\"/></div></foreignObject>",
            "<a href=\"javascript:alert(1)\"><text x=\"1\" y=\"1\">bad</text></a>",
            "<image href=\"https://evil.example/p.png\" width=\"10\" height=\"10\"/>",
            "<g transform=\"translate(4 6) scale(1.5)\" onclick=\"evil()\">",
            "<path d=\"M0 0 L10 10 Z\" fill=\"#112233\" stroke=\"url(https://evil.example)\" stroke-width=\"1.5\"/>",
            "<text x=\"10\" y=\"20\" fill=\"#ffffff\" font-family=\"Inter, sans-serif\" font-size=\"12\" onmouseover=\"alert(2)\">Safe &amp; &lt;b&gt;Label&lt;/b&gt;</text>",
            "</g>",
            "</svg>",
        );

        let cleaned = sanitize_mermaid_svg(malicious).expect("valid root svg should sanitize");
        assert!(cleaned.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(cleaned.ends_with("</svg>"));
        assert!(!cleaned.contains("<script"));
        assert!(!cleaned.contains("<style"));
        assert!(!cleaned.contains("<foreignObject"));
        assert!(!cleaned.contains("<image"));
        assert!(!cleaned.contains("onload"));
        assert!(!cleaned.contains("onclick"));
        assert!(!cleaned.contains("onmouseover"));
        assert!(!cleaned.contains("javascript:"));
        assert!(!cleaned.contains("evil.example"));
        assert!(cleaned.contains("transform=\"translate(4 6) scale(1.5)\""));
        assert!(cleaned.contains("d=\"M0 0 L10 10 Z\""));
        assert!(cleaned.contains("fill=\"#112233\""));
        assert!(cleaned.contains("Safe &amp; &lt;b&gt;Label&lt;/b&gt;"));

        assert!(sanitize_mermaid_svg("<div>not svg</div>").is_none());
        assert!(sanitize_mermaid_svg("<svg><g></svg>").is_none());
    }

    #[test]
    fn export_renders_inline_and_display_math_as_native_mathml_safely() {
        let md = concat!(
            "# Equation $E = mc^2$\n\n",
            "Inline $\\alpha + \\beta = \\frac{1}{2}$ and text $\\text{<script>alert(1)</script>}$.\n\n",
            "$$\n\\sum_{i=1}^{n} i^2 = \\frac{n(n+1)(2n+1)}{6}\n$$\n",
        );
        let opts = HtmlExportOptions::new("Math", false, Language::En, None, None);
        let rendered = render_markdown_to_html_document(md, &opts);

        assert!(rendered.html.contains(EXPORT_HTML_CSP));
        assert!(
            rendered
                .html
                .contains("<span class=\"mdx-math-inline\"><math>")
        );
        assert!(rendered.html.contains(
            "<div class=\"mdx-math-block\" tabindex=\"0\" role=\"region\" aria-label=\"Math equation\"><math display=\"block\">"
        ));
        assert!(rendered.html.contains("<mfrac>"));
        assert!(rendered.html.contains("<munderover>"));
        assert!(
            rendered
                .html
                .contains("&lt;script&gt;alert(1)&lt;/script&gt;")
        );
        assert!(!rendered.html.contains("<script>"));
        assert_eq!(rendered.headings[0].text, "Equation E = mc^2");
    }

    #[test]
    fn pdf_export_renders_mermaid_and_mathml_with_javascript_disabled() {
        let Some(browser) = discover_headless_browser() else {
            return;
        };

        let md = concat!(
            "# Technical Spec\n\n",
            "Inline math: $E = mc^2$ and $\\sqrt{x^2 + y^2}$.\n\n",
            "$$\n\\int_{0}^{\\infty} e^{-x^2} \\, dx = \\frac{\\sqrt{\\pi}}{2}\n$$\n\n",
            "```mermaid\n",
            "flowchart LR\n",
            "  A[Input] --> B[Renderer]\n",
            "  B --> C[PDF]\n",
            "```\n",
        );
        let opts = HtmlExportOptions::new("Spec", false, Language::En, None, None);
        let rendered = render_markdown_to_html_document(md, &opts);

        let dir = tempfile::tempdir().expect("tempdir");
        let pdf_path = dir.path().join("spec.pdf");
        render_pdf_with_browser(&browser, &rendered.html, &pdf_path, PDF_RENDER_TIMEOUT)
            .expect("headless Chromium should render Mermaid SVG + MathML PDF");

        let bytes = std::fs::read(&pdf_path).expect("read generated PDF");
        assert!(bytes.starts_with(b"%PDF-"), "output should be a valid PDF");
        assert!(bytes.len() > 2048, "PDF should contain rendered content");
    }

    #[test]
    fn sanitize_mermaid_svg_preserves_accessible_tags_and_attrs_while_rejecting_unsafe_values() {
        let valid_svg = concat!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100\" height=\"50\" ",
            "role=\"img\" aria-label=\"Flow &amp; Overview\" aria-labelledby=\"diag_title diag-desc\">",
            "<title onclick=\"evil()\" id=\"bad\">System &lt;Flow&gt;<span>ignored</span></title>",
            "<desc style=\"color:red\">Shows <script>alert(1)</script>steps</desc>",
            "<rect x=\"0\" y=\"0\" width=\"10\" height=\"10\" fill=\"#112233\"/>",
            "</svg>",
        );
        let cleaned = sanitize_mermaid_svg(valid_svg).expect("accessible svg should sanitize");
        assert!(cleaned.contains("role=\"img\""));
        assert!(cleaned.contains("aria-label=\"Flow &amp; Overview\""));
        assert!(cleaned.contains("aria-labelledby=\"diag_title diag-desc\""));
        assert!(cleaned.contains("<title>System &lt;Flow&gt;</title>"));
        assert!(cleaned.contains("<desc>Shows steps</desc>"));
        assert!(!cleaned.contains("onclick"));
        assert!(!cleaned.contains("id=\"bad\""));
        assert!(!cleaned.contains("style="));
        assert!(!cleaned.contains("<span"));
        assert!(!cleaned.contains("<script"));

        let graphics_doc = concat!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" role=\"graphics-document\">",
            "<title>Diagram</title>",
            "</svg>",
        );
        let cleaned_doc = sanitize_mermaid_svg(graphics_doc).expect("graphics-document role");
        assert!(cleaned_doc.contains("role=\"graphics-document\""));

        let invalid_attrs = concat!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" ",
            "role=\"button\" aria-label=\"javascript:alert(1)\" aria-labelledby=\"1bad id!bad\">",
            "<title>Keep title text</title>",
            "</svg>",
        );
        let cleaned_invalid =
            sanitize_mermaid_svg(invalid_attrs).expect("svg with invalid a11y attrs");
        assert!(!cleaned_invalid.contains("role="));
        assert!(!cleaned_invalid.contains("aria-label="));
        assert!(!cleaned_invalid.contains("aria-labelledby="));
        assert!(cleaned_invalid.contains("<title>Keep title text</title>"));
    }

    #[test]
    fn inject_mermaid_svg_a11y_escapes_title_and_avoids_duplicate_injection() {
        let base = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\"><g/></svg>";
        let injected = inject_mermaid_svg_a11y(base, "Flow <A> & B");
        assert_eq!(
            injected,
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" role=\"img\"><title>Flow &lt;A&gt; &amp; B</title><g/></svg>"
        );

        let existing = "<svg xmlns=\"http://www.w3.org/2000/svg\" role=\"graphics-document\"><title>Existing</title><g/></svg>";
        let preserved = inject_mermaid_svg_a11y(existing, "Fallback");
        assert_eq!(preserved, existing);
    }

    #[test]
    fn export_mermaid_math_and_fallbacks_have_wcag_semantics_and_focus_styles_in_en_and_zh() {
        let md = concat!(
            "```mermaid\n",
            "flowchart LR\n",
            "  A[Start] --> B[Done]\n",
            "```\n\n",
            "```mmd\n",
            "invalidDiagramSyntax\n",
            "```\n\n",
            "$$E = mc^2$$\n\n",
            "Inline display $$x + y$$ in text.\n\n",
            "$$\\begin{matrix} broken$$\n\n",
            "Broken inline $^2$ math.\n",
        );

        for lang in [Language::En, Language::Zh] {
            let t = strings(lang);
            let expected_mermaid_alt =
                mermaid_diagram_alt(lang, "flowchart LR\n  A[Start] --> B[Done]\n");
            let opts = HtmlExportOptions::new("A11y Export", false, lang, None, None);
            let html = render_markdown_to_html_document(md, &opts).html;

            // Scrollable Mermaid figure + inline SVG accessible name.
            assert!(html.contains(&format!(
                "<figure class=\"mdx-mermaid\" tabindex=\"0\" role=\"region\" aria-label=\"{expected_mermaid_alt}\">"
            )));
            assert!(html.contains(&format!(
                "role=\"img\"><title>{expected_mermaid_alt}</title>"
            )));

            // Scrollable display MathML containers (standalone div and inline-paragraph span).
            assert!(html.contains(&format!(
                "<div class=\"mdx-math-block\" tabindex=\"0\" role=\"region\" aria-label=\"{}\"><math display=\"block\">",
                t.export_math_region_label
            )));
            assert!(html.contains(&format!(
                "<span class=\"mdx-math-block\" tabindex=\"0\" role=\"region\" aria-label=\"{}\"><math display=\"block\">",
                t.export_math_region_label
            )));

            // Fallback <pre> blocks labeled consistently with standard code blocks.
            assert!(html.contains(&format!(
                "<pre tabindex=\"0\" role=\"region\" aria-label=\"{}: mmd\" class=\"mdx-mermaid-fallback\"><code class=\"language-mmd\">",
                t.export_code_region_label
            )));
            assert!(html.contains(&format!(
                "<pre tabindex=\"0\" role=\"region\" aria-label=\"{}: math\" class=\"mdx-math-fallback\"><code class=\"language-math\">",
                t.export_code_region_label
            )));

            // Inline math fallback remains non-focusable.
            assert!(html.contains("<code class=\"mdx-math-fallback\">^2</code>"));
            assert!(!html.contains("<code tabindex=\"0\" class=\"mdx-math-fallback\""));

            // Visible focus indicators for Mermaid and display math containers.
            assert!(html.contains(
                ".mdx-prose .mdx-mermaid:focus-visible {\n      outline: 2px solid var(--mdx-link);\n      outline-offset: 2px;\n    }"
            ));
            assert!(html.contains(
                ".mdx-prose .mdx-math-block:focus-visible {\n      outline: 2px solid var(--mdx-link);\n      outline-offset: 2px;\n    }"
            ));
        }
    }
}
