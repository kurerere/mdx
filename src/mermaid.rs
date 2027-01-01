use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, MutexGuard};
#[cfg(test)]
use std::time::Duration;

use rune::{
    Align, Color, El, LineCap, ScrollSpec, Shape, Span, TextStyle, canvas, col, el, memo, row, text,
};
use rune_kit::{Kit, MarkdownStyle, ScrollBar};

use crate::app::State;
use crate::i18n::{Language, mermaid_diagram_label, strings};
use crate::table::subtle_scrollbar_style;
use crate::worker::{SingleThreadWorker, WorkerPolicy, WorkerQueue};

pub(crate) const DEFAULT_MERMAID_TEMPLATE: &str = "flowchart LR\n    A[Start] --> B[End]";
pub(crate) const MERMAID_WIDTH_MIN: f32 = 240.0;
pub(crate) const MERMAID_WIDTH_MAX: f32 = 758.0;
const MERMAID_CACHE_MAX_ENTRIES: usize = 128;
const MERMAID_BLOCK_CACHE_MAX_ENTRIES: usize = 256;

pub(crate) fn quantize_mermaid_width(max_width: f32) -> f32 {
    crate::ui::quantize_width_bucket(max_width, MERMAID_WIDTH_MIN, MERMAID_WIDTH_MAX)
}

pub(crate) fn is_mermaid_language(language: Option<&str>) -> bool {
    language.is_some_and(|lang| {
        lang.eq_ignore_ascii_case("mermaid") || lang.eq_ignore_ascii_case("mmd")
    })
}

pub(crate) fn mermaid_diagram_alt(lang: Language, body: &str) -> String {
    let t = strings(lang);
    let mut diagram_kind: Option<&'static str> = None;
    let mut title: Option<String> = None;
    let mut in_frontmatter = false;

    for (idx, raw_line) in body.lines().enumerate() {
        let line = raw_line.trim();
        if idx == 0 && line == "---" {
            in_frontmatter = true;
            continue;
        }
        if in_frontmatter {
            if line == "---" {
                in_frontmatter = false;
                continue;
            }
            if title.is_none()
                && let Some(rest) = line.strip_prefix("title:")
            {
                let trimmed = rest.trim().trim_matches('"').trim_matches('\'');
                if !trimmed.is_empty() {
                    title = Some(trimmed.to_owned());
                }
            }
            continue;
        }
        if line.is_empty() || line.starts_with("%%") {
            continue;
        }
        if diagram_kind.is_none() {
            let first_word = line
                .split(|c: char| c.is_whitespace() || c == '{' || c == ':')
                .next()
                .unwrap_or("");
            let lower = first_word.to_ascii_lowercase();
            diagram_kind = Some(match lower.as_str() {
                "flowchart" | "graph" => t.mermaid_flowchart,
                "sequencediagram" => t.mermaid_sequence,
                "classdiagram" | "classdiagram-v2" => t.mermaid_class,
                "statediagram" | "statediagram-v2" => t.mermaid_state,
                "erdiagram" => t.mermaid_er,
                "gantt" => t.mermaid_gantt,
                "pie" => {
                    if title.is_none()
                        && let Some(pos) = line.to_ascii_lowercase().find("title ")
                    {
                        let candidate = line[pos + 6..].trim().trim_matches('"');
                        if !candidate.is_empty() {
                            title = Some(candidate.to_owned());
                        }
                    }
                    t.mermaid_pie
                }
                "journey" => t.mermaid_journey,
                "gitgraph" => t.mermaid_git_graph,
                "mindmap" => t.mermaid_mindmap,
                "timeline" => t.mermaid_timeline,
                "quadrantchart" => t.mermaid_quadrant,
                "requirementdiagram" => t.mermaid_requirement,
                "c4context" | "c4container" | "c4component" | "c4dynamic" | "c4deployment" => {
                    t.mermaid_c4
                }
                _ => t.slash_mermaid,
            });
            continue;
        }
        if title.is_none() {
            let lower_line = line.to_ascii_lowercase();
            if let Some(rest) = lower_line
                .strip_prefix("title ")
                .map(|_| line[6..].trim())
                .or_else(|| lower_line.strip_prefix("title:").map(|_| line[6..].trim()))
                .or_else(|| {
                    lower_line
                        .strip_prefix("accTitle:")
                        .or_else(|| lower_line.strip_prefix("acctitle:"))
                        .map(|_| line[9..].trim())
                })
            {
                let candidate = rest.trim_matches('"').trim_matches('\'');
                if !candidate.is_empty() {
                    title = Some(candidate.to_owned());
                    break;
                }
            }
        }
    }

    mermaid_diagram_label(
        lang,
        diagram_kind.unwrap_or(t.slash_mermaid),
        title.as_deref(),
    )
}

pub(crate) fn mermaid_node_border(k: &Kit) -> rune::Color {
    use crate::settings::ThemePreset;
    let alpha = match ThemePreset::from_kit(k) {
        ThemePreset::Light => 0.20,
        ThemePreset::Dark => 0.24,
        ThemePreset::Sepia => 0.22,
        ThemePreset::Nord => 0.26,
        ThemePreset::SolarizedLight => 0.22,
        ThemePreset::SolarizedDark => 0.26,
    };
    k.alpha(k.c.text_base, alpha)
}

pub(crate) fn mermaid_line_color(k: &Kit) -> rune::Color {
    use crate::settings::ThemePreset;
    let alpha = match ThemePreset::from_kit(k) {
        ThemePreset::Light => 0.34,
        ThemePreset::Dark => 0.38,
        ThemePreset::Sepia => 0.36,
        ThemePreset::Nord => 0.40,
        ThemePreset::SolarizedLight => 0.38,
        ThemePreset::SolarizedDark => 0.42,
    };
    k.alpha(k.c.text_base, alpha)
}

pub(crate) fn mermaid_style(k: &Kit, max_width: f32) -> MarkdownStyle {
    let c = &k.c;
    let hairline = k.alpha(c.text_base, if k.dark { 0.16 } else { 0.12 });
    let node_fill = if k.dark { c.layer_02 } else { c.bg_base };
    let node_border = mermaid_node_border(k);
    let line = mermaid_line_color(k);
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

thread_local! {
    static MERMAID_ERROR_STATE: RefCell<HashMap<String, u64>> = RefCell::new(HashMap::new());
}

#[cfg(test)]
pub(crate) fn render_mermaid_drawing(
    block_id: u64,
    body: &str,
    max_width: f32,
    lang: Language,
    k: &Kit,
) -> Result<El, String> {
    let avail = quantize_mermaid_width(max_width);
    let inner_max_w = (avail - 32.0).max(200.0);
    let style = mermaid_style(k, inner_max_w);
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
            let alt = mermaid_diagram_alt(lang, body);
            Ok(crate::ui::accessible_image(
                body_el.key(format!("mermaid-diagram-{block_id}")),
                alt,
            ))
        }
        Err(err) => Err(err.to_string()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct MermaidCacheKey {
    content_hash: u64,
    body: Arc<str>,
    quantized_w_bits: u32,
    preset: crate::settings::ThemePreset,
    text_scale_bits: u32,
    style_hash: u64,
}

impl MermaidCacheKey {
    pub(crate) fn new(body: &str, quantized_w: f32, k: &Kit, style: &MarkdownStyle) -> Self {
        let mut content_hasher = DefaultHasher::new();
        body.hash(&mut content_hasher);
        let content_hash = content_hasher.finish();

        let mut style_hasher = DefaultHasher::new();
        style.hash(&mut style_hasher);
        let style_hash = style_hasher.finish();

        Self {
            content_hash,
            body: Arc::from(body),
            quantized_w_bits: quantized_w.to_bits(),
            preset: crate::settings::ThemePreset::from_kit(k),
            text_scale_bits: k.text_scale().to_bits(),
            style_hash,
        }
    }
}

#[derive(Clone, Debug)]
struct MermaidLabelRun {
    start: usize,
    end: usize,
    mono_size: f32,
}

#[derive(Clone, Debug)]
struct MermaidDiagramLabel {
    text: String,
    at: [f32; 2],
    width: f32,
    font: TextStyle,
    color: Color,
    align: Align,
    scale: f32,
    mono_runs: Vec<MermaidLabelRun>,
}

#[derive(Clone)]
pub(crate) struct MermaidVectorDiagram {
    size: [f32; 2],
    shape: Shape,
    labels: Vec<MermaidDiagramLabel>,
}

#[derive(Clone)]
pub(crate) enum MermaidRenderOutcome {
    Ready(Arc<MermaidVectorDiagram>),
    Error(Arc<str>),
}

pub(crate) enum MermaidLookup {
    Ready(MermaidRenderOutcome),
    Stale(MermaidRenderOutcome),
    Loading,
}

pub(crate) struct MermaidRenderJob {
    block_id: u64,
    key: MermaidCacheKey,
    style: MarkdownStyle,
    base_font: TextStyle,
    wake_handle: Option<rune::AppHandle<State>>,
}

pub(crate) struct MermaidRenderResult {
    block_id: u64,
    key: MermaidCacheKey,
    outcome: MermaidRenderOutcome,
}

// Compile-time verification that worker boundary types are Send + 'static.
const _: fn() = || {
    fn assert_send_static<T: Send + 'static>() {}
    assert_send_static::<MarkdownStyle>();
    assert_send_static::<MermaidVectorDiagram>();
    assert_send_static::<MermaidRenderOutcome>();
    assert_send_static::<MermaidRenderJob>();
    assert_send_static::<MermaidRenderResult>();
};

#[derive(Default)]
pub(crate) struct MermaidJobQueue {
    order: VecDeque<u64>,
    by_block: HashMap<u64, MermaidRenderJob>,
}

impl WorkerQueue<MermaidRenderJob> for MermaidJobQueue {
    fn pop_next(&mut self) -> Option<MermaidRenderJob> {
        while let Some(block_id) = self.order.pop_front() {
            if let Some(job) = self.by_block.remove(&block_id) {
                return Some(job);
            }
        }
        None
    }

    fn is_empty(&self) -> bool {
        self.by_block.is_empty()
    }

    fn clear_pending(&mut self) {
        self.order.clear();
        self.by_block.clear();
    }
}

pub(crate) struct MermaidWorkerPolicy;

impl WorkerPolicy for MermaidWorkerPolicy {
    type Queue = MermaidJobQueue;
    type Job = MermaidRenderJob;
    type EnqueueOutput = ();
    type Result = MermaidRenderResult;
    type Wake = Option<rune::AppHandle<State>>;

    const THREAD_NAME: &'static str = "mdx-mermaid";
    const CLEAR_PENDING_ON_DROP: bool = true;

    fn enqueue(queue: &mut Self::Queue, job: Self::Job) {
        let block_id = job.block_id;
        let is_new = !queue.by_block.contains_key(&block_id);
        queue.by_block.insert(block_id, job);
        if is_new {
            queue.order.push_back(block_id);
        }
    }

    fn execute(job: Self::Job) -> Option<(Self::Result, Self::Wake)> {
        let outcome = execute_mermaid_layout(&job.key.body, &job.style, job.base_font);
        Some((
            MermaidRenderResult {
                block_id: job.block_id,
                key: job.key,
                outcome,
            },
            job.wake_handle,
        ))
    }

    fn wake(wake: Self::Wake) {
        if let Some(handle) = wake {
            handle.update_if(|s, _tx| s.apply_completed_mermaid_renders());
        }
    }
}

struct CachedMermaidEntry {
    outcome: MermaidRenderOutcome,
    last_used: u64,
}

struct LastBlockEntry {
    outcome: MermaidRenderOutcome,
    last_used: u64,
}

struct MermaidCacheState {
    entries: HashMap<MermaidCacheKey, CachedMermaidEntry>,
    last_by_block: HashMap<u64, LastBlockEntry>,
    revisions: HashMap<u64, u64>,
    in_flight: HashMap<u64, MermaidCacheKey>,
    clock: u64,
    max_entries: usize,
}

impl MermaidCacheState {
    fn new(max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            last_by_block: HashMap::new(),
            revisions: HashMap::new(),
            in_flight: HashMap::new(),
            clock: 0,
            max_entries: max_entries.max(1),
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    fn record_last_for_block(&mut self, block_id: u64, outcome: MermaidRenderOutcome) {
        let tick = self.next_tick();
        if !self.last_by_block.contains_key(&block_id)
            && self.last_by_block.len() >= MERMAID_BLOCK_CACHE_MAX_ENTRIES
            && let Some(oldest_id) = self
                .last_by_block
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(&id, _)| id)
        {
            self.last_by_block.remove(&oldest_id);
        }
        self.last_by_block.insert(
            block_id,
            LastBlockEntry {
                outcome,
                last_used: tick,
            },
        );
    }

    fn insert_cached(&mut self, key: MermaidCacheKey, outcome: MermaidRenderOutcome) {
        let tick = self.next_tick();
        if !self.entries.contains_key(&key) {
            while self.entries.len() >= self.max_entries {
                let Some(oldest_key) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, entry)| entry.last_used)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                self.entries.remove(&oldest_key);
            }
        }
        self.entries.insert(
            key,
            CachedMermaidEntry {
                outcome,
                last_used: tick,
            },
        );
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) struct MermaidWorker {
    worker: Mutex<SingleThreadWorker<MermaidWorkerPolicy>>,
    cache: Mutex<MermaidCacheState>,
}

impl Default for MermaidWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl MermaidWorker {
    pub(crate) fn new() -> Self {
        Self::with_capacity(MERMAID_CACHE_MAX_ENTRIES)
    }

    pub(crate) fn with_capacity(max_entries: usize) -> Self {
        Self {
            worker: Mutex::new(SingleThreadWorker::new()),
            cache: Mutex::new(MermaidCacheState::new(max_entries)),
        }
    }

    pub(crate) fn revision_for(&self, block_id: u64) -> u64 {
        lock(&self.cache)
            .revisions
            .get(&block_id)
            .copied()
            .unwrap_or(0)
    }

    pub(crate) fn get_or_request(
        &self,
        block_id: u64,
        body: &str,
        quantized_w: f32,
        k: &Kit,
        wake_handle: Option<rune::AppHandle<State>>,
    ) -> MermaidLookup {
        let inner_max_w = (quantized_w - 32.0).max(200.0);
        let style = mermaid_style(k, inner_max_w).diagram_max_width(inner_max_w);
        let key = MermaidCacheKey::new(body, quantized_w, k, &style);

        let (needs_enqueue, stale) = {
            let mut cache = lock(&self.cache);
            let tick = cache.next_tick();
            if let Some(entry) = cache.entries.get_mut(&key) {
                entry.last_used = tick;
                let outcome = entry.outcome.clone();
                cache.in_flight.remove(&block_id);
                cache.record_last_for_block(block_id, outcome.clone());
                return MermaidLookup::Ready(outcome);
            }
            let stale = cache.last_by_block.get_mut(&block_id).map(|entry| {
                entry.last_used = tick;
                entry.outcome.clone()
            });
            let already_requested = cache
                .in_flight
                .get(&block_id)
                .is_some_and(|pending_key| pending_key == &key);
            if !already_requested {
                cache.in_flight.insert(block_id, key.clone());
            }
            (!already_requested, stale)
        };

        if needs_enqueue {
            let job = MermaidRenderJob {
                block_id,
                key: key.clone(),
                style,
                base_font: k.ty.body,
                wake_handle,
            };
            let fallback_results = {
                let mut worker = lock(&self.worker);
                worker.enqueue(job);
                if worker.has_worker() {
                    Vec::new()
                } else {
                    // Synchronous fallback ran when OS thread creation failed.
                    worker.drain_completed()
                }
            };
            if !fallback_results.is_empty() {
                let mut ready_outcome = None;
                let mut cache = lock(&self.cache);
                for res in fallback_results {
                    if res.block_id == block_id && res.key == key {
                        ready_outcome = Some(res.outcome.clone());
                    }
                    apply_result_to_cache(&mut cache, res);
                }
                if let Some(outcome) = ready_outcome {
                    return MermaidLookup::Ready(outcome);
                }
            }
        }

        match stale {
            Some(outcome) => MermaidLookup::Stale(outcome),
            None => MermaidLookup::Loading,
        }
    }

    pub(crate) fn apply_completed(&self) -> Vec<u64> {
        let results = lock(&self.worker).drain_completed();
        if results.is_empty() {
            return Vec::new();
        }
        let mut updated = Vec::with_capacity(results.len());
        let mut cache = lock(&self.cache);
        for res in results {
            let block_id = res.block_id;
            apply_result_to_cache(&mut cache, res);
            if !updated.contains(&block_id) {
                updated.push(block_id);
            }
        }
        updated
    }

    pub(crate) fn has_pending_or_in_flight(&self) -> bool {
        lock(&self.worker).has_pending_or_in_flight()
    }

    #[cfg(test)]
    pub(crate) fn flush(&self) {
        let handle = {
            let worker = lock(&self.worker);
            if !worker.has_worker() {
                return;
            }
            worker.flush_handle()
        };
        handle.flush();
    }

    #[cfg(test)]
    pub(crate) fn has_worker(&self) -> bool {
        lock(&self.worker).has_worker()
    }

    #[cfg(test)]
    pub(crate) fn jobs_completed(&self) -> usize {
        lock(&self.worker).jobs_completed()
    }

    #[cfg(test)]
    pub(crate) fn last_worker_thread_id(&self) -> Option<std::thread::ThreadId> {
        lock(&self.worker).last_worker_thread_id()
    }

    #[cfg(test)]
    pub(crate) fn set_artificial_delay(&self, delay: Option<Duration>) {
        lock(&self.worker).set_artificial_delay(delay);
    }

    #[cfg(test)]
    pub(crate) fn set_force_spawn_failure(&self, fail: bool) {
        lock(&self.worker).set_force_spawn_failure(fail);
    }

    #[cfg(test)]
    pub(crate) fn cache_len(&self) -> usize {
        lock(&self.cache).entries.len()
    }
}

fn apply_result_to_cache(cache: &mut MermaidCacheState, res: MermaidRenderResult) {
    if cache
        .in_flight
        .get(&res.block_id)
        .is_some_and(|pending| pending == &res.key)
    {
        cache.in_flight.remove(&res.block_id);
    }
    cache.insert_cached(res.key, res.outcome.clone());
    cache.record_last_for_block(res.block_id, res.outcome);
    let rev = cache.revisions.entry(res.block_id).or_insert(0);
    *rev = rev.wrapping_add(1);
}

fn execute_mermaid_layout(
    body: &str,
    style: &MarkdownStyle,
    base_font: TextStyle,
) -> MermaidRenderOutcome {
    match rune_kit::mermaid::try_svg_bare(body, style) {
        Ok(svg) => match parse_bare_mermaid_svg(&svg, base_font) {
            Some(diagram) => MermaidRenderOutcome::Ready(Arc::new(diagram)),
            None => MermaidRenderOutcome::Error(Arc::from("Failed to parse rendered Mermaid SVG")),
        },
        Err(err) => MermaidRenderOutcome::Error(Arc::from(err.to_string())),
    }
}

fn parse_bare_mermaid_svg(svg: &str, base_font: TextStyle) -> Option<MermaidVectorDiagram> {
    let svg_tag_start = svg.find("<svg")?;
    let svg_tag_end = svg[svg_tag_start..].find('>')? + svg_tag_start;
    let svg_attrs = &svg[svg_tag_start + 4..svg_tag_end];
    let total_w = parse_attr_f32(svg_attrs, "width")?;
    let total_h = parse_attr_f32(svg_attrs, "height")?;

    let mut shape = Shape::new();
    let mut labels = Vec::new();
    let mut in_group = false;
    let mut dx = 0.0f32;
    let mut dy = 0.0f32;
    let mut scale = 1.0f32;

    let mut cursor = svg_tag_end + 1;
    let bytes = svg.as_bytes();
    while cursor < bytes.len() {
        let Some(rel_lt) = svg[cursor..].find('<') else {
            break;
        };
        let tag_start = cursor + rel_lt;
        let rest = &svg[tag_start..];
        if rest.starts_with("</g>") {
            in_group = false;
            dx = 0.0;
            dy = 0.0;
            scale = 1.0;
            cursor = tag_start + 4;
            continue;
        }
        if rest.starts_with("</svg>") {
            break;
        }
        if rest.starts_with("<g") {
            let Some(rel_gt) = rest.find('>') else {
                break;
            };
            let g_attrs = &rest[2..rel_gt];
            let (tx, ty, sc) = parse_svg_transform(g_attrs);
            in_group = true;
            dx = tx;
            dy = ty;
            scale = sc;
            cursor = tag_start + rel_gt + 1;
            continue;
        }
        if rest.starts_with("<path") {
            let Some(rel_end) = rest.find("/>") else {
                break;
            };
            let attrs = &rest[5..rel_end];
            let (tx, ty, sc) = if in_group {
                (dx, dy, scale)
            } else {
                (0.0, 0.0, 1.0)
            };
            shape = parse_svg_path_into_shape(shape, attrs, tx, ty, sc);
            cursor = tag_start + rel_end + 2;
            continue;
        }
        if rest.starts_with("<text") {
            let Some(rel_gt) = rest.find('>') else {
                break;
            };
            let open_attrs = &rest[5..rel_gt];
            let content_start = tag_start + rel_gt + 1;
            let Some(rel_close) = svg[content_start..].find("</text>") else {
                break;
            };
            let inner = &svg[content_start..content_start + rel_close];
            let (tx, ty, sc) = if in_group {
                (dx, dy, scale)
            } else {
                (0.0, 0.0, 1.0)
            };
            parse_svg_text_into_labels(open_attrs, inner, base_font, tx, ty, sc, &mut labels);
            cursor = content_start + rel_close + 7;
            continue;
        }
        cursor = tag_start + 1;
    }

    Some(MermaidVectorDiagram {
        size: [total_w, total_h],
        shape,
        labels,
    })
}

fn parse_attr<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    let mut search_from = 0;
    while let Some(rel) = attrs[search_from..].find(name) {
        let idx = search_from + rel;
        let before_ok = idx == 0 || attrs.as_bytes()[idx - 1].is_ascii_whitespace();
        let after = &attrs[idx + name.len()..];
        if before_ok && let Some(after_eq) = after.strip_prefix("=\"") {
            let end = after_eq.find('"')?;
            return Some(&after_eq[..end]);
        }
        search_from = idx + name.len();
    }
    None
}

fn parse_attr_f32(attrs: &str, name: &str) -> Option<f32> {
    parse_attr(attrs, name)?.trim().parse::<f32>().ok()
}

fn parse_svg_color(attrs: &str, attr: &str, opacity_attr: &str) -> Option<Color> {
    let raw = parse_attr(attrs, attr)?;
    if raw == "none" {
        return None;
    }
    let mut color = rune::color::hex(raw)?;
    if let Some(opacity) = parse_attr_f32(attrs, opacity_attr) {
        color.a = (color.a * opacity).clamp(0.0, 1.0);
    }
    Some(color)
}

fn parse_svg_transform(attrs: &str) -> (f32, f32, f32) {
    let Some(t) = parse_attr(attrs, "transform") else {
        return (0.0, 0.0, 1.0);
    };
    let mut dx = 0.0f32;
    let mut dy = 0.0f32;
    let mut scale = 1.0f32;
    if let Some(pos) = t.find("translate(")
        && let Some(end) = t[pos + 10..].find(')')
    {
        let mut nums = t[pos + 10..pos + 10 + end].split_whitespace();
        if let Some(x) = nums.next().and_then(|s| s.parse::<f32>().ok()) {
            dx = x;
        }
        if let Some(y) = nums.next().and_then(|s| s.parse::<f32>().ok()) {
            dy = y;
        }
    }
    if let Some(pos) = t.find("scale(")
        && let Some(end) = t[pos + 6..].find(')')
        && let Ok(s) = t[pos + 6..pos + 6 + end].trim().parse::<f32>()
        && s.is_finite()
        && s > 0.0
    {
        scale = s;
    }
    (dx, dy, scale)
}

fn parse_svg_path_into_shape(shape: Shape, attrs: &str, dx: f32, dy: f32, scale: f32) -> Shape {
    let Some(d) = parse_attr(attrs, "d") else {
        return shape;
    };
    let mut points = Vec::new();
    let mut closed = false;
    let mut tokens = d.split_whitespace().peekable();
    while let Some(tok) = tokens.next() {
        match tok {
            "Z" | "z" => closed = true,
            _ => {
                let x_str = tok.strip_prefix(['M', 'L', 'm', 'l']).unwrap_or(tok);
                let x_opt = if x_str.is_empty() {
                    tokens.next().and_then(|s| s.parse::<f32>().ok())
                } else {
                    x_str.parse::<f32>().ok()
                };
                if let Some(x) = x_opt
                    && let Some(y) = tokens.next().and_then(|s| s.parse::<f32>().ok())
                {
                    points.push([dx + x * scale, dy + y * scale]);
                }
            }
        }
    }
    if points.len() < 2 {
        return shape;
    }

    if let Some(stroke_color) = parse_svg_color(attrs, "stroke", "stroke-opacity") {
        let width = parse_attr_f32(attrs, "stroke-width").unwrap_or(1.0) * scale;
        let cap = match parse_attr(attrs, "stroke-linecap") {
            Some("round") => LineCap::Round,
            Some("square") => LineCap::Square,
            _ => LineCap::Butt,
        };
        shape.stroke_with(points, closed, width, cap, stroke_color)
    } else if let Some(fill_color) = parse_svg_color(attrs, "fill", "fill-opacity") {
        if points.len() >= 3 {
            shape.fill(points, fill_color)
        } else {
            shape
        }
    } else {
        shape
    }
}

fn parse_svg_text_into_labels(
    attrs: &str,
    inner: &str,
    base_font: TextStyle,
    dx: f32,
    dy: f32,
    scale: f32,
    out: &mut Vec<MermaidDiagramLabel>,
) {
    let Some(color) = parse_svg_color(attrs, "fill", "fill-opacity") else {
        return;
    };
    let font_size = parse_attr_f32(attrs, "font-size").unwrap_or(base_font.size);
    let weight = parse_attr_f32(attrs, "font-weight").unwrap_or(400.0);
    let italic = parse_attr(attrs, "font-style") == Some("italic");
    let family_attr = parse_attr(attrs, "font-family").unwrap_or("");
    let family = if family_attr.contains("monospace") {
        rune::tok::Family::Mono
    } else {
        base_font.family
    };
    let mut font = TextStyle::new(font_size, weight).family(family);
    if italic {
        font = font.italic();
    }
    let align = match parse_attr(attrs, "text-anchor") {
        Some("middle") => Align::Center,
        Some("end") => Align::End,
        _ => Align::Start,
    };
    let parent_x = parse_attr_f32(attrs, "x").unwrap_or(0.0);
    let parent_y = parse_attr_f32(attrs, "y");

    if let Some(y) = parent_y {
        push_measured_svg_line(inner, parent_x, y, font, color, align, dx, dy, scale, out);
        return;
    }

    // Multi-line `<text>` with `<tspan x="..." y="...">...</tspan>` children.
    let mut cursor = 0;
    while let Some(rel) = inner[cursor..].find("<tspan ") {
        let start = cursor + rel;
        let rest = &inner[start..];
        let Some(gt) = rest.find('>') else {
            break;
        };
        let tspan_attrs = &rest[7..gt];
        let body_start = start + gt + 1;
        // Find the matching `</tspan>`, accounting for nested inline `<tspan>` tags.
        let mut depth = 1usize;
        let mut scan = body_start;
        let mut end_idx = None;
        while scan < inner.len() {
            let next_open = inner[scan..].find("<tspan").map(|i| scan + i);
            let next_close = inner[scan..].find("</tspan>").map(|i| scan + i);
            match (next_open, next_close) {
                (Some(o), Some(c)) if o < c => {
                    depth += 1;
                    scan = o + 6;
                }
                (_, Some(c)) => {
                    depth -= 1;
                    if depth == 0 {
                        end_idx = Some(c);
                        break;
                    }
                    scan = c + 8;
                }
                _ => break,
            }
        }
        let Some(body_end) = end_idx else {
            break;
        };
        let line_x = parse_attr_f32(tspan_attrs, "x").unwrap_or(parent_x);
        let line_y = parse_attr_f32(tspan_attrs, "y").unwrap_or(0.0);
        push_measured_svg_line(
            &inner[body_start..body_end],
            line_x,
            line_y,
            font,
            color,
            align,
            dx,
            dy,
            scale,
            out,
        );
        cursor = body_end + 8;
    }
}

#[allow(clippy::too_many_arguments)]
fn push_measured_svg_line(
    raw_inner: &str,
    anchor_x: f32,
    baseline_y: f32,
    font: TextStyle,
    color: Color,
    align: Align,
    dx: f32,
    dy: f32,
    scale: f32,
    out: &mut Vec<MermaidDiagramLabel>,
) {
    let (plain, mono_runs) = extract_inline_tspan_runs(raw_inner, font.size);
    if plain.is_empty() {
        return;
    }
    let spans: Vec<Span> = mono_runs
        .iter()
        .map(|run| Span::new(run.start, run.end).mono().size(run.mono_size))
        .collect();
    let (measured_w, _measured_h) = rune::text::measure(&plain, &spans, font, None);
    let baseline = rune::text::measure_lines(&plain, font, None)
        .first()
        .map_or(font.size * 0.8, |(_, b)| *b);
    let left_x = match align {
        Align::Start => anchor_x,
        Align::Center => anchor_x - measured_w * 0.5,
        Align::End => anchor_x - measured_w,
    };
    let top_y = baseline_y - baseline;
    out.push(MermaidDiagramLabel {
        text: plain,
        at: [dx + (left_x - 1.0) * scale, dy + top_y * scale],
        width: measured_w + 2.0,
        font,
        color,
        align,
        scale,
        mono_runs,
    });
}

fn extract_inline_tspan_runs(raw: &str, default_size: f32) -> (String, Vec<MermaidLabelRun>) {
    let mut text_out = String::with_capacity(raw.len());
    let mut runs = Vec::new();
    let mut cursor = 0;
    while cursor < raw.len() {
        let Some(rel) = raw[cursor..].find("<tspan") else {
            unescape_xml_into(&raw[cursor..], &mut text_out);
            break;
        };
        let open_start = cursor + rel;
        unescape_xml_into(&raw[cursor..open_start], &mut text_out);
        let rest = &raw[open_start..];
        let Some(gt) = rest.find('>') else {
            break;
        };
        let attrs = &rest[6..gt];
        let content_start = open_start + gt + 1;
        let Some(rel_close) = raw[content_start..].find("</tspan>") else {
            break;
        };
        let start_byte = text_out.len();
        unescape_xml_into(
            &raw[content_start..content_start + rel_close],
            &mut text_out,
        );
        let end_byte = text_out.len();
        if end_byte > start_byte {
            let mono_size = parse_attr_f32(attrs, "font-size").unwrap_or(default_size);
            runs.push(MermaidLabelRun {
                start: start_byte,
                end: end_byte,
                mono_size,
            });
        }
        cursor = content_start + rel_close + 8;
    }
    (text_out, runs)
}

fn unescape_xml_into(input: &str, out: &mut String) {
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        if let Some(rem) = after.strip_prefix("&amp;") {
            out.push('&');
            rest = rem;
        } else if let Some(rem) = after.strip_prefix("&lt;") {
            out.push('<');
            rest = rem;
        } else if let Some(rem) = after.strip_prefix("&gt;") {
            out.push('>');
            rest = rem;
        } else if let Some(rem) = after.strip_prefix("&quot;") {
            out.push('"');
            rest = rem;
        } else if let Some(rem) = after.strip_prefix("&#39;") {
            out.push('\'');
            rest = rem;
        } else {
            out.push('&');
            rest = &after[1..];
        }
    }
    out.push_str(rest);
}

fn build_mermaid_diagram_el(
    block_id: u64,
    body: &str,
    inner_max_w: f32,
    diagram: &MermaidVectorDiagram,
    lang: Language,
    k: &Kit,
) -> El {
    let [w, h] = diagram.size;
    let mut container = el().size(w, h).child(
        canvas(diagram.shape.clone())
            .absolute(0.0, 0.0)
            .size(w, h)
            .a11y_hidden(),
    );
    for lbl in &diagram.labels {
        let mut t = text(lbl.text.clone())
            .font(lbl.font)
            .color(lbl.color)
            .align(lbl.align)
            .w(lbl.width);
        if !lbl.mono_runs.is_empty() {
            let spans: Vec<Span> = lbl
                .mono_runs
                .iter()
                .map(|r| Span::new(r.start, r.end).mono().size(r.mono_size))
                .collect();
            t = t.spans(spans).span_radius(3.0);
        }
        let mut placed = t.absolute(lbl.at[0], lbl.at[1]);
        if (lbl.scale - 1.0).abs() > 1e-4 {
            placed = placed.origin(0.0, 0.0).scale(lbl.scale);
        }
        container = container.child(placed.a11y_hidden());
    }

    let content = row().px(16.0).py(16.0).center().child(container);
    let body_el = if w > inner_max_w + 0.5 {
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
    let alt = mermaid_diagram_alt(lang, body);
    crate::ui::accessible_image(body_el.key(format!("mermaid-diagram-{block_id}")), alt)
}

fn render_mermaid_loading_placeholder(block_id: u64, body: &str, lang: Language, k: &Kit) -> El {
    let est_h = estimate_mermaid_height_lines(body.lines().count());
    col()
        .key(format!("mermaid-loading-{block_id}"))
        .w_full()
        .min_h(est_h)
        .px(16.0)
        .py(16.0)
        .center()
        .child(
            text(strings(lang).mermaid_placeholder)
                .font(k.ty.ui_compact)
                .color(k.c.text_faint),
        )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_mermaid_memo<V, F>(
    memo_key: String,
    block_id: u64,
    body: &str,
    max_width: f32,
    lang: Language,
    k: &Kit,
    content_version: V,
    mermaid_worker: &MermaidWorker,
    mermaid_rev: u64,
    wake_handle: Option<rune::AppHandle<State>>,
    error_footer: Option<F>,
) -> El
where
    V: Hash,
    F: FnOnce() -> El,
{
    let quantized_w = quantize_mermaid_width(max_width);
    let quantized_w_bits = quantized_w.to_bits();
    let preset = crate::settings::ThemePreset::from_kit(k);
    let text_scale_bits = k.text_scale().to_bits();
    let inner_max_w = (quantized_w - 32.0).max(200.0);

    let mut hasher = DefaultHasher::new();
    content_version.hash(&mut hasher);
    quantized_w_bits.hash(&mut hasher);
    preset.hash(&mut hasher);
    text_scale_bits.hash(&mut hasher);
    lang.hash(&mut hasher);
    mermaid_rev.hash(&mut hasher);
    let version_hash = hasher.finish();

    let diagram_el = memo(
        memo_key.clone(),
        (
            content_version,
            quantized_w_bits,
            preset,
            text_scale_bits,
            lang,
            mermaid_rev,
        ),
        || match mermaid_worker.get_or_request(block_id, body, quantized_w, k, wake_handle) {
            MermaidLookup::Ready(MermaidRenderOutcome::Ready(diagram))
            | MermaidLookup::Stale(MermaidRenderOutcome::Ready(diagram)) => {
                MERMAID_ERROR_STATE.with(|state| {
                    state.borrow_mut().remove(&memo_key);
                });
                col().w_full().child(build_mermaid_diagram_el(
                    block_id,
                    body,
                    inner_max_w,
                    &diagram,
                    lang,
                    k,
                ))
            }
            MermaidLookup::Ready(MermaidRenderOutcome::Error(err_msg))
            | MermaidLookup::Stale(MermaidRenderOutcome::Error(err_msg)) => {
                MERMAID_ERROR_STATE.with(|state| {
                    state.borrow_mut().insert(memo_key.clone(), version_hash);
                });
                col()
                    .w_full()
                    .child(render_mermaid_error_banner(block_id, &err_msg, lang, k))
            }
            MermaidLookup::Loading => {
                MERMAID_ERROR_STATE.with(|state| {
                    state.borrow_mut().remove(&memo_key);
                });
                col()
                    .w_full()
                    .child(render_mermaid_loading_placeholder(block_id, body, lang, k))
            }
        },
    );

    let is_error = MERMAID_ERROR_STATE.with(|state| {
        state
            .borrow()
            .get(&memo_key)
            .is_some_and(|&h| h == version_hash)
    });
    if is_error && let Some(build_footer) = error_footer {
        col().w_full().child(diagram_el).child(build_footer())
    } else {
        diagram_el
    }
}

pub(crate) fn render_mermaid_error_banner(
    block_id: u64,
    message: &str,
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let c = &k.c;
    let border = c.danger.border;
    let bg = k.alpha(c.danger.bg, if k.dark { 0.55 } else { 0.85 });
    let a11y_label = if message.trim().is_empty() {
        format!("{}. {}", t.mermaid_error_title, t.mermaid_error_hint)
    } else {
        format!(
            "{}: {}. {}",
            t.mermaid_error_title,
            message.trim(),
            t.mermaid_error_hint
        )
    };
    let mut banner = col()
        .key(format!("mermaid-error-{block_id}"))
        .label(a11y_label)
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(2.0)
        .fill(bg)
        .border_sides([0.0, 0.0, 0.5, 0.0], border)
        .child(
            text(t.mermaid_error_title.to_owned())
                .font(crate::ui::scaled_text_style(k, 12.0, 600.0, 17.0))
                .color(c.danger.fg)
                .wrap()
                .wrap_anywhere()
                .w_full(),
        )
        .child(
            text(t.mermaid_error_hint.to_owned())
                .font(crate::ui::scaled_text_style(k, 11.5, 400.0, 16.0))
                .color(c.text_muted)
                .wrap()
                .wrap_anywhere()
                .w_full(),
        );
    if !message.trim().is_empty() {
        banner = banner.child(
            text(message.to_owned())
                .font(crate::ui::scaled_text_style(k, 11.5, 400.0, 16.0))
                .color(c.text_faint)
                .wrap()
                .wrap_anywhere()
                .w_full(),
        );
    }
    crate::ui::alert_banner(banner)
}
