use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use rune::{Image, ImageCache, ImageLimits};

use crate::app::State;
use crate::http_redirect::{self, RedirectError};

pub(crate) const DEFAULT_IMAGE_BLOCK_HEIGHT: f32 = 220.0;
pub(crate) const IMAGE_ERROR_CARD_HEIGHT: f32 = 88.0;
pub(crate) const MAX_IMAGE_DISPLAY_HEIGHT: f32 = 640.0;
pub(crate) const IMAGE_CAPTION_HEIGHT: f32 = 24.0;
pub(crate) const IMAGE_CARD_VERTICAL_PAD: f32 = 16.0;
pub(crate) const IMAGE_EDITOR_BAR_HEIGHT: f32 = 88.0;

pub(crate) const DEFAULT_REMOTE_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const DEFAULT_MAX_REDIRECTS: u32 = 5;
pub(crate) const DEFAULT_MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
const DEFAULT_REMOTE_WORKERS: usize = 4;

#[derive(Clone, Debug)]
pub(crate) struct RemoteImagePolicy {
    pub(crate) allow_http: bool,
    #[cfg(test)]
    pub(crate) allow_loopback: bool,
    pub(crate) timeout: Duration,
    pub(crate) max_redirects: u32,
    pub(crate) max_bytes: usize,
    pub(crate) image_limits: ImageLimits,
}

impl Default for RemoteImagePolicy {
    fn default() -> Self {
        Self {
            allow_http: false,
            #[cfg(test)]
            allow_loopback: false,
            timeout: DEFAULT_REMOTE_TIMEOUT,
            max_redirects: DEFAULT_MAX_REDIRECTS,
            max_bytes: DEFAULT_MAX_IMAGE_BYTES,
            image_limits: ImageLimits::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ImageSourceKey {
    Local(PathBuf),
    Remote(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ImageLoadError {
    EmptySource,
    HttpsRequired,
    UnsupportedScheme(String),
    CredentialsInUrl,
    InvalidUrl(String),
    BlockedHost(String),
    LocalNotFound,
    LocalPermissionDenied,
    LocalNotAFile,
    LocalIo(String),
    FileTooLarge { max_mb: usize },
    TooManyRedirects { max_redirects: u32 },
    HttpStatus(u16),
    TimedOut,
    Network(String),
    DecodeFailed(String),
}

impl ImageLoadError {
    pub(crate) fn detail(&self) -> Option<&str> {
        match self {
            Self::InvalidUrl(detail)
            | Self::BlockedHost(detail)
            | Self::LocalIo(detail)
            | Self::Network(detail)
            | Self::DecodeFailed(detail) => (!detail.is_empty()).then_some(detail.as_str()),
            Self::EmptySource
            | Self::HttpsRequired
            | Self::UnsupportedScheme(_)
            | Self::CredentialsInUrl
            | Self::LocalNotFound
            | Self::LocalPermissionDenied
            | Self::LocalNotAFile
            | Self::FileTooLarge { .. }
            | Self::TooManyRedirects { .. }
            | Self::HttpStatus(_)
            | Self::TimedOut => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum ImageLoadState {
    Loading,
    Ready {
        image: Image,
        intrinsic_size: [f32; 2],
    },
    Failed(ImageLoadError),
}

pub(crate) fn strip_angle_brackets(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.starts_with('<') && trimmed.ends_with('>') && trimmed.len() >= 2 {
        trimmed[1..trimmed.len() - 1].trim()
    } else {
        trimmed
    }
}

fn decode_percent_spaces(s: &str) -> String {
    s.replace("%20", " ")
}

fn has_url_scheme(s: &str) -> Option<&str> {
    let idx = s.find("://")?;
    let scheme = &s[..idx];
    if !scheme.is_empty()
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        Some(scheme)
    } else {
        None
    }
}

fn canonicalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(v4) => IpAddr::V4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
    }
}

fn is_blocked_ipv4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    // 0.0.0.0/8 ("this network" / unspecified)
    if o[0] == 0 {
        return true;
    }
    // RFC 1918 private, loopback, link-local (includes 169.254.169.254),
    // broadcast, multicast, documentation (TEST-NET-1/2/3).
    if v4.is_private()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_multicast()
        || v4.is_documentation()
        || v4.is_unspecified()
    {
        return true;
    }
    // 100.64.0.0/10 (CGNAT / RFC 6598 shared address space)
    if o[0] == 100 && (o[1] & 0xc0) == 64 {
        return true;
    }
    // 192.0.0.0/24 (IETF protocol assignments)
    if o[0] == 192 && o[1] == 0 && o[2] == 0 {
        return true;
    }
    // 198.18.0.0/15 (benchmarking, RFC 2544)
    if o[0] == 198 && (o[1] == 18 || o[1] == 19) {
        return true;
    }
    // 240.0.0.0/4 (reserved for future use, includes broadcast)
    if o[0] >= 240 {
        return true;
    }
    false
}

fn is_blocked_ipv6(v6: Ipv6Addr) -> bool {
    if let Some(v4) = v6.to_ipv4_mapped() {
        return is_blocked_ipv4(v4);
    }
    if v6.is_loopback()
        || v6.is_unspecified()
        || v6.is_multicast()
        || v6.is_unique_local()
        || v6.is_unicast_link_local()
    {
        return true;
    }
    let segs = v6.segments();
    // 2001:db8::/32 (documentation, RFC 3849)
    if segs[0] == 0x2001 && segs[1] == 0x0db8 {
        return true;
    }
    // 3fff::/20 (documentation, RFC 9637)
    if segs[0] == 0x3fff && (segs[1] & 0xf000) == 0 {
        return true;
    }
    // 2001:2::/48 (benchmarking, RFC 5180)
    if segs[0] == 0x2001 && segs[1] == 0x0002 && segs[2] == 0x0000 {
        return true;
    }
    // 100::/64 (discard-only, RFC 6666)
    if segs[0] == 0x0100 && segs[1] == 0 && segs[2] == 0 && segs[3] == 0 {
        return true;
    }
    // fec0::/10 (deprecated site-local)
    if (segs[0] & 0xffc0) == 0xfec0 {
        return true;
    }
    // 64:ff9b:1::/48 (NAT64 local-use, RFC 8215)
    if segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2] == 0x0001 {
        return true;
    }
    // 64:ff9b::/96 (NAT64 well-known prefix embedding IPv4)
    if segs[0] == 0x0064
        && segs[1] == 0xff9b
        && segs[2] == 0
        && segs[3] == 0
        && segs[4] == 0
        && segs[5] == 0
    {
        let embedded = Ipv4Addr::new(
            (segs[6] >> 8) as u8,
            (segs[6] & 0xff) as u8,
            (segs[7] >> 8) as u8,
            (segs[7] & 0xff) as u8,
        );
        if is_blocked_ipv4(embedded) {
            return true;
        }
    }
    // ::/96 (deprecated IPv4-compatible IPv6 addresses)
    if segs[0] == 0 && segs[1] == 0 && segs[2] == 0 && segs[3] == 0 && segs[4] == 0 && segs[5] == 0
    {
        return true;
    }
    false
}

pub(crate) fn is_blocked_remote_ip(ip: IpAddr) -> bool {
    match canonicalize_ip(ip) {
        IpAddr::V4(v4) => is_blocked_ipv4(v4),
        IpAddr::V6(v6) => is_blocked_ipv6(v6),
    }
}

fn is_blocked_remote_ip_with_loopback(ip: IpAddr, allow_loopback: bool) -> bool {
    let canonical = canonicalize_ip(ip);
    if allow_loopback && canonical.is_loopback() {
        return false;
    }
    is_blocked_remote_ip(canonical)
}

fn policy_allows_loopback(policy: &RemoteImagePolicy) -> bool {
    #[cfg(test)]
    {
        policy.allow_loopback
    }
    #[cfg(not(test))]
    {
        let _ = policy;
        false
    }
}

fn validate_remote_image_url(url: &str, policy: &RemoteImagePolicy) -> Result<(), ImageLoadError> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(ImageLoadError::EmptySource);
    }
    let without_fragment = trimmed
        .split_once('#')
        .map_or(trimmed, |(before, _)| before);
    let uri: ureq::http::Uri = without_fragment
        .parse::<ureq::http::Uri>()
        .map_err(|e| ImageLoadError::InvalidUrl(e.to_string()))?;
    let scheme = uri
        .scheme_str()
        .ok_or_else(|| ImageLoadError::InvalidUrl("missing scheme".to_owned()))?;
    if scheme.eq_ignore_ascii_case("https") {
        // allowed
    } else if scheme.eq_ignore_ascii_case("http") {
        if !policy.allow_http {
            return Err(ImageLoadError::HttpsRequired);
        }
    } else {
        return Err(ImageLoadError::UnsupportedScheme(scheme.to_owned()));
    }

    let authority = uri
        .authority()
        .ok_or_else(|| ImageLoadError::InvalidUrl("missing host".to_owned()))?;
    if authority.as_str().contains('@') {
        return Err(ImageLoadError::CredentialsInUrl);
    }
    let raw_host = authority.host();
    if raw_host.is_empty() {
        return Err(ImageLoadError::InvalidUrl("missing host".to_owned()));
    }

    // Strip brackets from IPv6 literals (http::Uri retains them) and trailing FQDN dot.
    let unbracketed = raw_host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(raw_host);
    if unbracketed.is_empty() {
        return Err(ImageLoadError::InvalidUrl("missing host".to_owned()));
    }
    // Reject IPv6 zone IDs (e.g. [fe80::1%25eth0]).
    if raw_host.starts_with('[') && unbracketed.contains('%') {
        return Err(ImageLoadError::BlockedHost(raw_host.to_owned()));
    }

    let normalized_host = unbracketed.trim_end_matches('.').to_ascii_lowercase();
    if normalized_host.is_empty() {
        return Err(ImageLoadError::InvalidUrl("missing host".to_owned()));
    }

    if normalized_host == "localhost"
        || normalized_host.ends_with(".localhost")
        || normalized_host.ends_with(".local")
        || normalized_host.ends_with(".internal")
    {
        return Err(ImageLoadError::BlockedHost(raw_host.to_owned()));
    }

    if let Ok(ip) = normalized_host.parse::<IpAddr>()
        && is_blocked_remote_ip_with_loopback(ip, policy_allows_loopback(policy))
    {
        return Err(ImageLoadError::BlockedHost(raw_host.to_owned()));
    }

    Ok(())
}

fn is_blocked_local_network_or_device_path(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && matches!(bytes[0], b'/' | b'\\') && matches!(bytes[1], b'/' | b'\\') {
        return true;
    }
    if bytes.len() >= 4
        && matches!(bytes[0], b'/' | b'\\')
        && bytes[1] == b'?'
        && bytes[2] == b'?'
        && matches!(bytes[3], b'/' | b'\\')
    {
        return true;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if let Some(Component::Prefix(prefix)) = Path::new(raw).components().next() {
            match prefix.kind() {
                Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _) | Prefix::DeviceNS(_) => {
                    return true;
                }
                Prefix::Verbatim(verbatim) => {
                    let s = verbatim.to_string_lossy();
                    if s.eq_ignore_ascii_case("UNC")
                        || s.as_bytes().get(..4).is_some_and(|head| {
                            head.eq_ignore_ascii_case(b"UNC\\")
                                || head.eq_ignore_ascii_case(b"UNC/")
                        })
                    {
                        return true;
                    }
                }
                Prefix::Disk(_) | Prefix::VerbatimDisk(_) => {}
            }
        }
    }
    false
}

fn parse_local_file_uri(trimmed: &str, scheme_len: usize) -> Result<PathBuf, ImageLoadError> {
    let after_double_slash = &trimmed[scheme_len + 3..];
    if after_double_slash.is_empty() {
        return Err(ImageLoadError::InvalidUrl(
            "missing path in file URL".to_owned(),
        ));
    }
    if after_double_slash.starts_with('\\') {
        return Err(ImageLoadError::BlockedHost(trimmed.to_owned()));
    }

    let rest = if let Some(rest) = after_double_slash.strip_prefix('/') {
        rest
    } else {
        let (authority, remainder) = match after_double_slash.find(['/', '\\']) {
            Some(idx) => (&after_double_slash[..idx], Some(&after_double_slash[idx..])),
            None => (after_double_slash, None),
        };
        if !authority.eq_ignore_ascii_case("localhost") {
            return Err(ImageLoadError::BlockedHost(authority.to_owned()));
        }
        match remainder.and_then(|r| r.strip_prefix('/')) {
            Some(rest) => rest,
            None => {
                return Err(ImageLoadError::InvalidUrl(
                    "missing path in file URL".to_owned(),
                ));
            }
        }
    };

    if rest.is_empty() {
        return Err(ImageLoadError::InvalidUrl(
            "missing path in file URL".to_owned(),
        ));
    }

    let local = if rest.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && rest.as_bytes().get(1) == Some(&b':')
    {
        decode_percent_spaces(rest)
    } else {
        format!("/{}", decode_percent_spaces(rest))
    };

    if is_blocked_local_network_or_device_path(rest)
        || is_blocked_local_network_or_device_path(&local)
    {
        return Err(ImageLoadError::BlockedHost(trimmed.to_owned()));
    }

    Ok(PathBuf::from(local))
}

pub(crate) fn resolve_image_source(
    raw_url: &str,
    doc_path: Option<&Path>,
    policy: &RemoteImagePolicy,
) -> Result<ImageSourceKey, ImageLoadError> {
    let trimmed = strip_angle_brackets(raw_url);
    if trimmed.is_empty() {
        return Err(ImageLoadError::EmptySource);
    }

    if let Some(scheme) = has_url_scheme(trimmed) {
        if scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http") {
            validate_remote_image_url(trimmed, policy)?;
            return Ok(ImageSourceKey::Remote(trimmed.to_owned()));
        }
        if scheme.eq_ignore_ascii_case("file") {
            let local = parse_local_file_uri(trimmed, scheme.len())?;
            return Ok(ImageSourceKey::Local(local));
        }
        return Err(ImageLoadError::UnsupportedScheme(scheme.to_owned()));
    }

    if is_blocked_local_network_or_device_path(trimmed) {
        return Err(ImageLoadError::BlockedHost(trimmed.to_owned()));
    }

    let decoded = decode_percent_spaces(trimmed);
    if is_blocked_local_network_or_device_path(&decoded) {
        return Err(ImageLoadError::BlockedHost(trimmed.to_owned()));
    }

    let candidate = PathBuf::from(&decoded);
    if candidate.is_absolute() {
        Ok(ImageSourceKey::Local(candidate))
    } else if let Some(base_dir) = doc_path
        .and_then(Path::parent)
        .filter(|p| !p.as_os_str().is_empty())
    {
        Ok(ImageSourceKey::Local(base_dir.join(candidate)))
    } else {
        Ok(ImageSourceKey::Local(candidate))
    }
}

pub(crate) fn fitted_image_size(intrinsic: [f32; 2], max_w: f32, max_h: f32) -> [f32; 2] {
    let iw = intrinsic[0].max(1.0);
    let ih = intrinsic[1].max(1.0);
    let mw = max_w.max(64.0);
    let mh = max_h.max(64.0);
    let scale = (mw / iw).min(mh / ih).min(1.0);
    [(iw * scale).max(1.0), (ih * scale).max(1.0)]
}

pub(crate) fn estimate_image_block_height(
    state: Option<&ImageLoadState>,
    has_alt: bool,
    editing: bool,
    prose_w: f32,
) -> f32 {
    let avail_w = (prose_w - 2.0).max(200.0);
    let base = match state {
        Some(ImageLoadState::Ready { intrinsic_size, .. }) => {
            let [_, h] = fitted_image_size(*intrinsic_size, avail_w, MAX_IMAGE_DISPLAY_HEIGHT);
            let caption = if has_alt && !editing {
                IMAGE_CAPTION_HEIGHT
            } else {
                0.0
            };
            h + caption + IMAGE_CARD_VERTICAL_PAD
        }
        Some(ImageLoadState::Failed(_)) => IMAGE_ERROR_CARD_HEIGHT,
        Some(ImageLoadState::Loading) | None => DEFAULT_IMAGE_BLOCK_HEIGHT,
    };
    if editing {
        base + IMAGE_EDITOR_BAR_HEIGHT
    } else {
        base
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkerLane {
    Local,
    Remote,
}

struct ImageLoadJob {
    key: ImageSourceKey,
    policy: RemoteImagePolicy,
    agent: Option<ureq::Agent>,
    wake_handle: Option<rune::AppHandle<State>>,
}

struct ImageLoadResult {
    key: ImageSourceKey,
    state: ImageLoadState,
}

struct ImageLoaderInner {
    policy: RemoteImagePolicy,
    remote_agent: Option<ureq::Agent>,
    entries: HashMap<ImageSourceKey, ImageLoadState>,
    revisions: HashMap<ImageSourceKey, u64>,
    local_pending: VecDeque<ImageLoadJob>,
    remote_pending: VecDeque<ImageLoadJob>,
    completed: VecDeque<ImageLoadResult>,
    local_in_flight: usize,
    remote_in_flight: usize,
    shutdown: bool,
    local_worker: Option<std::thread::JoinHandle<()>>,
    remote_workers: Vec<std::thread::JoinHandle<()>>,
    #[cfg(test)]
    jobs_completed: usize,
    #[cfg(test)]
    last_worker_thread_id: Option<std::thread::ThreadId>,
    #[cfg(test)]
    artificial_delay: Option<Duration>,
}

impl ImageLoaderInner {
    fn has_pending_or_in_flight(&self) -> bool {
        self.local_in_flight > 0
            || self.remote_in_flight > 0
            || !self.local_pending.is_empty()
            || !self.remote_pending.is_empty()
    }
}

pub(crate) struct ImageLoader {
    shared: Arc<(Mutex<ImageLoaderInner>, Condvar)>,
    rune_cache: Arc<ImageCache>,
}

impl Default for ImageLoader {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageLoader {
    pub(crate) fn new() -> Self {
        Self {
            shared: Arc::new((
                Mutex::new(ImageLoaderInner {
                    policy: RemoteImagePolicy::default(),
                    remote_agent: None,
                    entries: HashMap::new(),
                    revisions: HashMap::new(),
                    local_pending: VecDeque::new(),
                    remote_pending: VecDeque::new(),
                    completed: VecDeque::new(),
                    local_in_flight: 0,
                    remote_in_flight: 0,
                    shutdown: false,
                    local_worker: None,
                    remote_workers: Vec::new(),
                    #[cfg(test)]
                    jobs_completed: 0,
                    #[cfg(test)]
                    last_worker_thread_id: None,
                    #[cfg(test)]
                    artificial_delay: None,
                }),
                Condvar::new(),
            )),
            rune_cache: Arc::new(ImageCache::new(Arc::new(|| {}))),
        }
    }

    pub(crate) fn revision_for(&self, raw_url: &str, doc_path: Option<&Path>) -> u64 {
        let (lock, _) = &*self.shared;
        let inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(key) = resolve_image_source(raw_url, doc_path, &inner.policy) else {
            return 0;
        };
        inner.revisions.get(&key).copied().unwrap_or(0)
    }

    pub(crate) fn policy(&self) -> RemoteImagePolicy {
        let (lock, _) = &*self.shared;
        lock.lock()
            .unwrap_or_else(|e| e.into_inner())
            .policy
            .clone()
    }

    pub(crate) fn peek_key(&self, key: &ImageSourceKey) -> Option<ImageLoadState> {
        let (lock, _) = &*self.shared;
        let inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        inner.entries.get(key).cloned()
    }

    #[cfg(test)]
    pub(crate) fn peek(&self, raw_url: &str, doc_path: Option<&Path>) -> Option<ImageLoadState> {
        let (lock, _) = &*self.shared;
        let inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        let key = match resolve_image_source(raw_url, doc_path, &inner.policy) {
            Ok(key) => key,
            Err(err) => return Some(ImageLoadState::Failed(err)),
        };
        inner.entries.get(&key).cloned()
    }

    pub(crate) fn get_or_request(
        &self,
        raw_url: &str,
        doc_path: Option<&Path>,
        wake_handle: Option<rune::AppHandle<State>>,
    ) -> ImageLoadState {
        self.request_inner(raw_url, doc_path, wake_handle, false)
    }

    pub(crate) fn invalidate_failed(
        &self,
        raw_url: &str,
        doc_path: Option<&Path>,
    ) -> Option<ImageSourceKey> {
        let (lock, _) = &*self.shared;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        let key = resolve_image_source(raw_url, doc_path, &inner.policy).ok()?;
        let removed = matches!(inner.entries.get(&key), Some(ImageLoadState::Failed(_)));
        if removed {
            inner.entries.remove(&key);
            inner.completed.retain(|res| res.key != key);
            let rev = inner.revisions.entry(key.clone()).or_insert(0);
            *rev = rev.wrapping_add(1);
            Some(key)
        } else {
            None
        }
    }

    pub(crate) fn retry(
        &self,
        raw_url: &str,
        doc_path: Option<&Path>,
        wake_handle: Option<rune::AppHandle<State>>,
    ) -> ImageLoadState {
        self.request_inner(raw_url, doc_path, wake_handle, true)
    }

    fn request_inner(
        &self,
        raw_url: &str,
        doc_path: Option<&Path>,
        wake_handle: Option<rune::AppHandle<State>>,
        retry_failed: bool,
    ) -> ImageLoadState {
        let mut fallback_job: Option<ImageLoadJob> = None;
        let state = {
            let (lock, cvar) = &*self.shared;
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            let key = match resolve_image_source(raw_url, doc_path, &inner.policy) {
                Ok(key) => key,
                Err(err) => return ImageLoadState::Failed(err),
            };
            if retry_failed && matches!(inner.entries.get(&key), Some(ImageLoadState::Failed(_))) {
                inner.entries.remove(&key);
                inner.completed.retain(|res| res.key != key);
                let rev = inner.revisions.entry(key.clone()).or_insert(0);
                *rev = rev.wrapping_add(1);
            }
            if let Some(existing) = inner.entries.get(&key) {
                return existing.clone();
            }
            inner.entries.insert(key.clone(), ImageLoadState::Loading);
            let policy = inner.policy.clone();
            let is_remote = matches!(key, ImageSourceKey::Remote(_));
            let agent = if is_remote {
                Some(
                    inner
                        .remote_agent
                        .get_or_insert_with(|| build_remote_agent(&policy))
                        .clone(),
                )
            } else {
                None
            };
            let job = ImageLoadJob {
                key,
                policy,
                agent,
                wake_handle,
            };
            if is_remote {
                inner.remote_pending.push_back(job);
                let needed = inner.remote_in_flight + inner.remote_pending.len();
                if inner.remote_workers.len() < DEFAULT_REMOTE_WORKERS
                    && (inner.remote_workers.is_empty() || needed > inner.remote_workers.len())
                {
                    let worker_idx = inner.remote_workers.len();
                    let shared = Arc::clone(&self.shared);
                    let rune_cache = Arc::clone(&self.rune_cache);
                    match std::thread::Builder::new()
                        .name(format!("mdx-image-remote-{worker_idx}"))
                        .spawn(move || {
                            image_loader_worker_loop(WorkerLane::Remote, shared, rune_cache)
                        }) {
                        Ok(handle) => {
                            inner.remote_workers.push(handle);
                        }
                        Err(_) if inner.remote_workers.is_empty() => {
                            fallback_job = inner.remote_pending.pop_back();
                        }
                        Err(_) => {}
                    }
                }
            } else {
                inner.local_pending.push_back(job);
                if inner.local_worker.is_none() {
                    let shared = Arc::clone(&self.shared);
                    let rune_cache = Arc::clone(&self.rune_cache);
                    match std::thread::Builder::new()
                        .name("mdx-image-local".to_owned())
                        .spawn(move || {
                            image_loader_worker_loop(WorkerLane::Local, shared, rune_cache)
                        }) {
                        Ok(handle) => {
                            inner.local_worker = Some(handle);
                        }
                        Err(_) => {
                            fallback_job = inner.local_pending.pop_back();
                        }
                    }
                }
            }
            cvar.notify_all();
            ImageLoadState::Loading
        };

        if let Some(job) = fallback_job {
            let loaded =
                execute_image_load(&job.key, &job.policy, job.agent.as_ref(), &self.rune_cache);
            let wake_handle = job.wake_handle;
            {
                let (lock, cvar) = &*self.shared;
                let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
                inner.completed.push_back(ImageLoadResult {
                    key: job.key,
                    state: loaded,
                });
                #[cfg(test)]
                {
                    inner.jobs_completed += 1;
                    inner.last_worker_thread_id = Some(std::thread::current().id());
                }
                cvar.notify_all();
            }
            if let Some(handle) = wake_handle {
                handle.update_if(|s, _tx| s.apply_completed_image_loads());
            }
        }

        state
    }

    pub(crate) fn apply_completed(&self) -> Vec<ImageSourceKey> {
        let (lock, _) = &*self.shared;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        if inner.completed.is_empty() {
            return Vec::new();
        }
        let mut updated = Vec::with_capacity(inner.completed.len());
        while let Some(res) = inner.completed.pop_front() {
            inner.entries.insert(res.key.clone(), res.state);
            let rev = inner.revisions.entry(res.key.clone()).or_insert(0);
            *rev = rev.wrapping_add(1);
            updated.push(res.key);
        }
        updated
    }

    pub(crate) fn has_pending_or_in_flight(&self) -> bool {
        let (lock, _) = &*self.shared;
        let inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        inner.has_pending_or_in_flight()
    }

    pub(crate) fn rekey_local_entry(&self, old_path: &Path, new_path: &Path) {
        let (lock, _) = &*self.shared;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        let old_key = ImageSourceKey::Local(old_path.to_path_buf());
        if let Some(state) = inner.entries.remove(&old_key) {
            let new_key = ImageSourceKey::Local(new_path.to_path_buf());
            inner.entries.insert(new_key.clone(), state);
            if new_key != old_key {
                let old_rev = inner.revisions.entry(old_key).or_insert(0);
                *old_rev = old_rev.wrapping_add(1);
            }
            let new_rev = inner.revisions.entry(new_key).or_insert(0);
            *new_rev = new_rev.wrapping_add(1);
        }
    }

    #[cfg(test)]
    pub(crate) fn flush(&self) {
        let (lock, cvar) = &*self.shared;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        while inner.has_pending_or_in_flight() {
            inner = cvar.wait(inner).unwrap_or_else(|e| e.into_inner());
        }
    }

    #[cfg(test)]
    pub(crate) fn jobs_completed(&self) -> usize {
        let (lock, _) = &*self.shared;
        lock.lock()
            .unwrap_or_else(|e| e.into_inner())
            .jobs_completed
    }

    #[cfg(test)]
    pub(crate) fn last_worker_thread_id(&self) -> Option<std::thread::ThreadId> {
        let (lock, _) = &*self.shared;
        lock.lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_worker_thread_id
    }

    #[cfg(test)]
    pub(crate) fn set_artificial_delay(&self, delay: Option<Duration>) {
        let (lock, _) = &*self.shared;
        lock.lock()
            .unwrap_or_else(|e| e.into_inner())
            .artificial_delay = delay;
    }

    #[cfg(test)]
    pub(crate) fn set_policy(&self, policy: RemoteImagePolicy) {
        let (lock, _) = &*self.shared;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        inner.policy = policy;
        inner.remote_agent = None;
    }

    #[cfg(test)]
    pub(crate) fn local_worker_spawned(&self) -> bool {
        let (lock, _) = &*self.shared;
        lock.lock()
            .unwrap_or_else(|e| e.into_inner())
            .local_worker
            .is_some()
    }

    #[cfg(test)]
    pub(crate) fn remote_worker_count(&self) -> usize {
        let (lock, _) = &*self.shared;
        lock.lock()
            .unwrap_or_else(|e| e.into_inner())
            .remote_workers
            .len()
    }

    #[cfg(test)]
    pub(crate) fn push_completed_for_test(
        &self,
        raw_url: &str,
        doc_path: Option<&Path>,
        state: ImageLoadState,
    ) {
        let (lock, _) = &*self.shared;
        let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
        let key = resolve_image_source(raw_url, doc_path, &inner.policy)
            .expect("valid image source key for test");
        inner.completed.push_back(ImageLoadResult { key, state });
    }
}

impl Drop for ImageLoader {
    fn drop(&mut self) {
        let (local_handle, remote_handles) = {
            let (lock, cvar) = &*self.shared;
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            inner.shutdown = true;
            inner.local_pending.clear();
            inner.remote_pending.clear();
            cvar.notify_all();
            (
                inner.local_worker.take(),
                std::mem::take(&mut inner.remote_workers),
            )
        };
        if let Some(handle) = local_handle {
            let _ = handle.join();
        }
        for handle in remote_handles {
            let _ = handle.join();
        }
    }
}

fn image_loader_worker_loop(
    lane: WorkerLane,
    shared: Arc<(Mutex<ImageLoaderInner>, Condvar)>,
    rune_cache: Arc<ImageCache>,
) {
    let (lock, cvar) = &*shared;
    loop {
        let job_with_delay = {
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if inner.shutdown {
                    break None;
                }
                let next_job = match lane {
                    WorkerLane::Local => inner.local_pending.pop_front(),
                    WorkerLane::Remote => inner.remote_pending.pop_front(),
                };
                if let Some(job) = next_job {
                    match lane {
                        WorkerLane::Local => inner.local_in_flight += 1,
                        WorkerLane::Remote => inner.remote_in_flight += 1,
                    }
                    #[cfg(test)]
                    let delay = inner.artificial_delay;
                    #[cfg(not(test))]
                    let delay: Option<Duration> = None;
                    break Some((job, delay));
                }
                inner = cvar.wait(inner).unwrap_or_else(|e| e.into_inner());
            }
        };
        let Some((job, delay)) = job_with_delay else {
            break;
        };
        if let Some(delay) = delay {
            std::thread::sleep(delay);
        }
        let state = execute_image_load(&job.key, &job.policy, job.agent.as_ref(), &rune_cache);
        let wake_handle = job.wake_handle;
        {
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            inner.completed.push_back(ImageLoadResult {
                key: job.key,
                state,
            });
            match lane {
                WorkerLane::Local => {
                    inner.local_in_flight = inner.local_in_flight.saturating_sub(1)
                }
                WorkerLane::Remote => {
                    inner.remote_in_flight = inner.remote_in_flight.saturating_sub(1)
                }
            }
            #[cfg(test)]
            {
                inner.jobs_completed += 1;
                inner.last_worker_thread_id = Some(std::thread::current().id());
            }
            if !inner.has_pending_or_in_flight() {
                cvar.notify_all();
            }
        }
        if let Some(handle) = wake_handle {
            handle.update_if(|s, _tx| s.apply_completed_image_loads());
        }
    }
}

fn map_local_io_error(err: std::io::Error) -> ImageLoadError {
    match err.kind() {
        std::io::ErrorKind::NotFound => ImageLoadError::LocalNotFound,
        std::io::ErrorKind::PermissionDenied => ImageLoadError::LocalPermissionDenied,
        std::io::ErrorKind::IsADirectory => ImageLoadError::LocalNotAFile,
        _ => ImageLoadError::LocalIo(err.to_string()),
    }
}

fn read_local_image_bytes(path: &Path, max_bytes: usize) -> Result<Vec<u8>, ImageLoadError> {
    let meta = std::fs::metadata(path).map_err(map_local_io_error)?;
    if !meta.is_file() {
        return Err(ImageLoadError::LocalNotAFile);
    }
    if meta.len() > max_bytes as u64 {
        return Err(ImageLoadError::FileTooLarge {
            max_mb: (max_bytes / (1024 * 1024)).max(1),
        });
    }
    let file = std::fs::File::open(path).map_err(map_local_io_error)?;
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(map_local_io_error)?;
    if bytes.len() > max_bytes {
        return Err(ImageLoadError::FileTooLarge {
            max_mb: (max_bytes / (1024 * 1024)).max(1),
        });
    }
    Ok(bytes)
}

#[derive(Debug)]
struct ValidatedRemoteResolver {
    inner: ureq::unversioned::resolver::DefaultResolver,
    allow_loopback: bool,
}

impl ValidatedRemoteResolver {
    fn new(policy: &RemoteImagePolicy) -> Self {
        Self {
            inner: ureq::unversioned::resolver::DefaultResolver::default(),
            allow_loopback: policy_allows_loopback(policy),
        }
    }
}

const BLOCKED_REMOTE_ADDR_PREFIX: &str = "Blocked non-public remote IP address: ";

fn validate_resolved_addrs(
    addrs: &[SocketAddr],
    allow_loopback: bool,
) -> Result<(), ImageLoadError> {
    if addrs.is_empty() {
        return Err(ImageLoadError::BlockedHost("no addresses".to_owned()));
    }
    for addr in addrs {
        if is_blocked_remote_ip_with_loopback(addr.ip(), allow_loopback) {
            return Err(ImageLoadError::BlockedHost(addr.ip().to_string()));
        }
    }
    Ok(())
}

impl ureq::unversioned::resolver::Resolver for ValidatedRemoteResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let resolved = self.inner.resolve(uri, config, timeout)?;
        validate_resolved_addrs(&resolved, self.allow_loopback).map_err(|err| {
            let msg = match err {
                ImageLoadError::BlockedHost(host) => format!("{BLOCKED_REMOTE_ADDR_PREFIX}{host}"),
                other => format!("{other:?}"),
            };
            ureq::Error::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                msg,
            ))
        })?;
        Ok(resolved)
    }
}

fn build_remote_agent(policy: &RemoteImagePolicy) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(policy.timeout))
        .https_only(!policy.allow_http)
        .max_redirects(0)
        .build();
    ureq::Agent::with_parts(
        config,
        ureq::unversioned::transport::DefaultConnector::default(),
        ValidatedRemoteResolver::new(policy),
    )
}

fn follow_validated_image_redirects_with<T>(
    initial_url: &str,
    policy: &RemoteImagePolicy,
    send: impl FnMut(&str) -> Result<(u16, Option<String>, T), ImageLoadError>,
) -> Result<T, ImageLoadError> {
    http_redirect::follow_validated_redirects_with(
        initial_url,
        policy.max_redirects as usize,
        "image",
        |url| validate_remote_image_url(url, policy),
        send,
    )
    .map_err(|err| match err {
        RedirectError::TooManyRedirects { .. } => ImageLoadError::TooManyRedirects {
            max_redirects: policy.max_redirects,
        },
        RedirectError::MissingLocation { status } => {
            ImageLoadError::InvalidUrl(format!("redirect ({status}) missing Location header"))
        }
        RedirectError::InvalidRedirectUrl(msg) => ImageLoadError::InvalidUrl(msg),
        RedirectError::Caller(err) => err,
    })
}

fn map_ureq_error(err: ureq::Error) -> ImageLoadError {
    match err {
        ureq::Error::StatusCode(code) => ImageLoadError::HttpStatus(code),
        ureq::Error::Timeout(_) => ImageLoadError::TimedOut,
        ureq::Error::Io(io_err) => {
            if io_err.kind() == std::io::ErrorKind::TimedOut {
                return ImageLoadError::TimedOut;
            }
            let msg = io_err.to_string();
            if io_err.kind() == std::io::ErrorKind::PermissionDenied
                && let Some(host) = msg.strip_prefix(BLOCKED_REMOTE_ADDR_PREFIX)
            {
                return ImageLoadError::BlockedHost(host.to_owned());
            }
            ImageLoadError::Network(msg)
        }
        other => ImageLoadError::Network(other.to_string()),
    }
}

fn fetch_remote_image_bytes(
    url: &str,
    policy: &RemoteImagePolicy,
    agent: &ureq::Agent,
) -> Result<Vec<u8>, ImageLoadError> {
    let deadline = Instant::now() + policy.timeout;
    let response = follow_validated_image_redirects_with(url, policy, |target_url| {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(ImageLoadError::TimedOut);
        }
        let response = agent
            .get(target_url)
            .config()
            .timeout_global(Some(remaining))
            .build()
            .call()
            .map_err(map_ureq_error)?;
        let status = response.status().as_u16();
        let location = http_redirect::extract_redirect_location(status, &response)
            .map_err(ImageLoadError::InvalidUrl)?;
        Ok((status, location, response))
    })?;
    let mut bytes = Vec::new();
    response
        .into_body()
        .into_reader()
        .take((policy.max_bytes as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::TimedOut {
                ImageLoadError::TimedOut
            } else {
                ImageLoadError::Network(e.to_string())
            }
        })?;
    if bytes.len() > policy.max_bytes {
        return Err(ImageLoadError::FileTooLarge {
            max_mb: (policy.max_bytes / (1024 * 1024)).max(1),
        });
    }
    Ok(bytes)
}

fn execute_image_load(
    key: &ImageSourceKey,
    policy: &RemoteImagePolicy,
    agent: Option<&ureq::Agent>,
    rune_cache: &ImageCache,
) -> ImageLoadState {
    let bytes = match key {
        ImageSourceKey::Local(path) => read_local_image_bytes(path, policy.max_bytes),
        ImageSourceKey::Remote(url) => match agent {
            Some(shared_agent) => fetch_remote_image_bytes(url, policy, shared_agent),
            None => {
                let fallback_agent = build_remote_agent(policy);
                fetch_remote_image_bytes(url, policy, &fallback_agent)
            }
        },
    };
    let bytes = match bytes {
        Ok(b) => b,
        Err(err) => return ImageLoadState::Failed(err),
    };
    let image = rune_cache.load_with_limits(bytes, policy.image_limits);
    match image.wait() {
        Ok([w, h]) => {
            let intrinsic_size = image.intrinsic_size().unwrap_or([w as f32, h as f32]);
            ImageLoadState::Ready {
                image,
                intrinsic_size,
            }
        }
        Err(err) => ImageLoadState::Failed(ImageLoadError::DecodeFailed(err.0.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn decode_b64(input: &str) -> Vec<u8> {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = Vec::new();
        let mut buf = 0u32;
        let mut bits = 0u8;
        for b in input.bytes() {
            if b == b'=' || b.is_ascii_whitespace() {
                continue;
            }
            let val = TABLE.iter().position(|&c| c == b).expect("valid b64") as u32;
            buf = (buf << 6) | val;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push(((buf >> bits) & 0xFF) as u8);
            }
        }
        out
    }

    const PNG_64X48_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAEAAAAAwCAIAAAAuKetIAAAAU0lEQVR4nO3PQQ3AIADAQEANEhGLmIngcVnSU9DOfe74s6UDXjWgNaA1oDWgNaA1oDWgNaA1oDWgNaA1oDWgNaA1oDWgNaA1oDWgNaA1oDWgNaB9pEgB3E2WCYUAAAAASUVORK5CYII=";
    const JPEG_64X48_B64: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/2wBDAQkJCQwLDBgNDRgyIRwhMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjL/wAARCAAwAEADASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9oADAMBAAIRAxEAPwDKooor7g+UCiiigAooooAKKKKACiiigAooooAKKKKACiiigAooooAKKKKACiiigAooooA//9k=";
    const WEBP_64X48_B64: &str = "UklGRlIAAABXRUJQVlA4IEYAAAAwBACdASpAADAAPm02mEkkIyKhIqgAgA2JZwB2APwAACAfwH082pp8GYAA/pxHn//6En4JPwSfun///mCV+QbtFtiAAAAA";

    #[test]
    fn image_loader_decodes_local_png_jpeg_webp_off_ui_thread_and_deduplicates_by_content() {
        let dir = tempfile::tempdir().expect("tempdir");
        let doc_path = dir.path().join("doc.md");
        std::fs::write(dir.path().join("a.png"), decode_b64(PNG_64X48_B64)).expect("write png");
        std::fs::write(dir.path().join("a_copy.png"), decode_b64(PNG_64X48_B64))
            .expect("write png copy");
        std::fs::write(dir.path().join("b.jpg"), decode_b64(JPEG_64X48_B64)).expect("write jpg");
        std::fs::write(dir.path().join("c.webp"), decode_b64(WEBP_64X48_B64)).expect("write webp");

        let loader = ImageLoader::new();
        let main_tid = std::thread::current().id();
        for name in ["a.png", "a_copy.png", "b.jpg", "c.webp"] {
            let state = loader.get_or_request(name, Some(&doc_path), None);
            assert!(matches!(state, ImageLoadState::Loading));
        }
        loader.flush();
        assert!(!loader.apply_completed().is_empty());
        assert_eq!(loader.jobs_completed(), 4);
        assert_ne!(
            loader.last_worker_thread_id(),
            Some(main_tid),
            "image decoding must happen on background worker thread"
        );

        let img_a = match loader.peek("a.png", Some(&doc_path)) {
            Some(ImageLoadState::Ready {
                image,
                intrinsic_size,
            }) => {
                assert_eq!(intrinsic_size, [64.0, 48.0]);
                image
            }
            other => panic!("expected Ready for a.png, got {other:?}"),
        };
        let img_copy = match loader.peek("a_copy.png", Some(&doc_path)) {
            Some(ImageLoadState::Ready {
                image,
                intrinsic_size,
            }) => {
                assert_eq!(intrinsic_size, [64.0, 48.0]);
                image
            }
            other => panic!("expected Ready for a_copy.png, got {other:?}"),
        };
        assert_eq!(
            img_a.id(),
            img_copy.id(),
            "identical image payloads should share the same content-keyed texture id"
        );

        for name in ["b.jpg", "c.webp"] {
            match loader.peek(name, Some(&doc_path)) {
                Some(ImageLoadState::Ready { intrinsic_size, .. }) => {
                    assert_eq!(
                        intrinsic_size,
                        [64.0, 48.0],
                        "dimensions mismatch for {name}"
                    );
                }
                other => panic!("expected Ready for {name}, got {other:?}"),
            }
        }
    }

    #[test]
    fn image_loader_blocks_insecure_http_by_default_and_fetches_valid_remote_when_allowed() {
        let loader = ImageLoader::new();
        let state = loader.get_or_request("http://example.com/pic.png", None, None);
        assert!(
            matches!(state, ImageLoadState::Failed(ImageLoadError::HttpsRequired)),
            "default policy must reject insecure http:// URLs, got {state:?}"
        );

        let png_bytes = decode_b64(PNG_64X48_B64);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let body_clone = png_bytes.clone();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut req_buf = Vec::new();
                let mut chunk = [0u8; 512];
                while req_buf.len() < 8192 {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            req_buf.extend_from_slice(&chunk[..n]);
                            if req_buf.array_windows().any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                    }
                }
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body_clone.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&body_clone);
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });

        let test_loader = ImageLoader::new();
        test_loader.set_policy(RemoteImagePolicy {
            allow_http: true,
            allow_loopback: true,
            ..RemoteImagePolicy::default()
        });
        let url = format!("http://{addr}/remote.png");
        let st = test_loader.get_or_request(&url, None, None);
        assert!(matches!(st, ImageLoadState::Loading));
        test_loader.flush();
        assert!(!test_loader.apply_completed().is_empty());
        server.join().expect("join server");

        match test_loader.peek(&url, None) {
            Some(ImageLoadState::Ready { intrinsic_size, .. }) => {
                assert_eq!(intrinsic_size, [64.0, 48.0]);
            }
            other => panic!("expected Ready for loopback remote PNG, got {other:?}"),
        }
    }

    #[test]
    fn image_loader_reports_missing_files_cleanly_and_rekeys_local_entries() {
        let dir = tempfile::tempdir().expect("tempdir");
        let doc_path = dir.path().join("doc.md");
        let old_path = dir.path().join("staged.png");
        let new_path = dir.path().join("assets").join("moved.png");
        std::fs::create_dir_all(new_path.parent().unwrap()).expect("mkdir assets");
        std::fs::write(&old_path, decode_b64(PNG_64X48_B64)).expect("write staged");

        let loader = ImageLoader::new();
        let _ = loader.get_or_request("does-not-exist.png", Some(&doc_path), None);
        let _ = loader.get_or_request(&old_path.to_string_lossy(), None, None);
        loader.flush();
        assert!(!loader.apply_completed().is_empty());

        assert!(matches!(
            loader.peek("does-not-exist.png", Some(&doc_path)),
            Some(ImageLoadState::Failed(_))
        ));
        assert!(matches!(
            loader.peek(&old_path.to_string_lossy(), None),
            Some(ImageLoadState::Ready { .. })
        ));

        loader.rekey_local_entry(&old_path, &new_path);
        assert!(matches!(
            loader.peek("assets/moved.png", Some(&doc_path)),
            Some(ImageLoadState::Ready { intrinsic_size, .. }) if intrinsic_size == [64.0, 48.0]
        ));
    }

    fn read_http_request_headers(stream: &mut std::net::TcpStream) -> Option<String> {
        let mut req_buf = Vec::new();
        let mut chunk = [0u8; 512];
        while req_buf.len() < 8192 {
            match stream.read(&mut chunk) {
                Ok(0) => {
                    if req_buf.is_empty() {
                        return None;
                    }
                    break;
                }
                Ok(n) => {
                    req_buf.extend_from_slice(&chunk[..n]);
                    if req_buf.array_windows().any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                Err(_) => return None,
            }
        }
        if req_buf.is_empty() {
            None
        } else {
            Some(String::from_utf8_lossy(&req_buf).into_owned())
        }
    }

    #[test]
    fn image_loader_spawns_workers_lazily_and_bounds_remote_pool() {
        let dir = tempfile::tempdir().expect("tempdir");
        let doc_path = dir.path().join("doc.md");
        std::fs::write(dir.path().join("local.png"), decode_b64(PNG_64X48_B64))
            .expect("write local png");

        let loader = ImageLoader::new();
        assert!(!loader.local_worker_spawned());
        assert_eq!(loader.remote_worker_count(), 0);

        let _ = loader.get_or_request("local.png", Some(&doc_path), None);
        assert!(loader.local_worker_spawned());
        assert_eq!(loader.remote_worker_count(), 0);
        loader.flush();
        assert!(!loader.apply_completed().is_empty());

        let png_bytes = decode_b64(PNG_64X48_B64);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let server = std::thread::spawn(move || {
            let mut handles = Vec::new();
            for _ in 0..6 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let body = png_bytes.clone();
                handles.push(std::thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    if read_http_request_headers(&mut stream).is_some() {
                        std::thread::sleep(Duration::from_millis(60));
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(&body);
                        let _ = stream.flush();
                        let _ = stream.shutdown(std::net::Shutdown::Write);
                    }
                }));
            }
            for h in handles {
                let _ = h.join();
            }
        });

        loader.set_policy(RemoteImagePolicy {
            allow_http: true,
            allow_loopback: true,
            ..RemoteImagePolicy::default()
        });
        for i in 0..6 {
            let url = format!("http://{addr}/img-{i}.png");
            let state = loader.get_or_request(&url, None, None);
            assert!(matches!(state, ImageLoadState::Loading));
        }
        assert!(
            loader.remote_worker_count() > 0
                && loader.remote_worker_count() <= DEFAULT_REMOTE_WORKERS,
            "remote worker pool must be lazily spawned and bounded by DEFAULT_REMOTE_WORKERS, got {}",
            loader.remote_worker_count()
        );
        loader.flush();
        assert!(!loader.apply_completed().is_empty());
        server.join().expect("join server");
        assert_eq!(loader.remote_worker_count(), DEFAULT_REMOTE_WORKERS);
    }

    #[test]
    fn image_loader_local_image_completes_while_remote_request_is_stalled() {
        let dir = tempfile::tempdir().expect("tempdir");
        let doc_path = dir.path().join("doc.md");
        std::fs::write(dir.path().join("fast-local.png"), decode_b64(PNG_64X48_B64))
            .expect("write local png");

        let png_bytes = decode_b64(PNG_64X48_B64);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let accepted = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let accepted_server = Arc::clone(&accepted);
        let release_server = Arc::clone(&release);
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = read_http_request_headers(&mut stream);
                {
                    let (lock, cvar) = &*accepted_server;
                    *lock.lock().unwrap() = true;
                    cvar.notify_all();
                }
                {
                    let (lock, cvar) = &*release_server;
                    let mut guard = lock.lock().unwrap();
                    while !*guard {
                        guard = cvar.wait(guard).unwrap();
                    }
                }
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    png_bytes.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&png_bytes);
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });

        let loader = ImageLoader::new();
        loader.set_policy(RemoteImagePolicy {
            allow_http: true,
            allow_loopback: true,
            timeout: Duration::from_secs(5),
            ..RemoteImagePolicy::default()
        });

        let remote_url = format!("http://{addr}/stalled.png");
        assert!(matches!(
            loader.get_or_request(&remote_url, None, None),
            ImageLoadState::Loading
        ));

        // Wait until the stalled remote request is actively blocked in flight.
        {
            let (lock, cvar) = &*accepted;
            let mut guard = lock.lock().unwrap();
            let (g, wait_res) = cvar
                .wait_timeout_while(guard, Duration::from_secs(2), |started| !*started)
                .unwrap();
            guard = g;
            assert!(
                *guard && !wait_res.timed_out(),
                "remote request should reach loopback server"
            );
        }

        // Queue a local image after the stalled remote request; it must complete immediately.
        assert!(matches!(
            loader.get_or_request("fast-local.png", Some(&doc_path), None),
            ImageLoadState::Loading
        ));

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let mut local_ready = false;
        while std::time::Instant::now() < deadline {
            loader.apply_completed();
            if matches!(
                loader.peek("fast-local.png", Some(&doc_path)),
                Some(ImageLoadState::Ready { intrinsic_size, .. }) if intrinsic_size == [64.0, 48.0]
            ) {
                local_ready = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            local_ready,
            "local image must complete without waiting for stalled remote request"
        );
        assert!(
            matches!(
                loader.peek(&remote_url, None),
                Some(ImageLoadState::Loading)
            ),
            "remote image should still be loading while server is stalled"
        );
        assert!(
            loader.has_pending_or_in_flight(),
            "loader must still report in-flight work while remote request is stalled"
        );

        // Release the stalled remote server and verify clean completion.
        {
            let (lock, cvar) = &*release;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        loader.flush();
        assert!(!loader.apply_completed().is_empty());
        assert!(!loader.has_pending_or_in_flight());
        assert!(matches!(
            loader.peek(&remote_url, None),
            Some(ImageLoadState::Ready { intrinsic_size, .. }) if intrinsic_size == [64.0, 48.0]
        ));
        server.join().expect("join server");
    }

    #[test]
    fn image_loader_fetches_remote_images_concurrently() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        const REMOTE_COUNT: usize = 4;
        const REQUEST_DELAY: Duration = Duration::from_millis(160);

        let png_bytes = decode_b64(PNG_64X48_B64);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let active = Arc::new(AtomicUsize::new(0));
        let max_concurrent = Arc::new(AtomicUsize::new(0));
        let active_server = Arc::clone(&active);
        let max_server = Arc::clone(&max_concurrent);

        let server = std::thread::spawn(move || {
            let mut handles = Vec::new();
            for _ in 0..REMOTE_COUNT {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let body = png_bytes.clone();
                let active_h = Arc::clone(&active_server);
                let max_h = Arc::clone(&max_server);
                handles.push(std::thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    if read_http_request_headers(&mut stream).is_some() {
                        let cur = active_h.fetch_add(1, Ordering::SeqCst) + 1;
                        max_h.fetch_max(cur, Ordering::SeqCst);
                        std::thread::sleep(REQUEST_DELAY);
                        active_h.fetch_sub(1, Ordering::SeqCst);
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(&body);
                        let _ = stream.flush();
                        let _ = stream.shutdown(std::net::Shutdown::Write);
                    }
                }));
            }
            for h in handles {
                let _ = h.join();
            }
        });

        let loader = ImageLoader::new();
        loader.set_policy(RemoteImagePolicy {
            allow_http: true,
            allow_loopback: true,
            ..RemoteImagePolicy::default()
        });

        let urls: Vec<String> = (0..REMOTE_COUNT)
            .map(|i| format!("http://{addr}/concurrent-{i}.png"))
            .collect();
        for url in &urls {
            assert!(matches!(
                loader.get_or_request(url, None, None),
                ImageLoadState::Loading
            ));
        }
        loader.flush();
        assert!(!loader.apply_completed().is_empty());
        server.join().expect("join server");

        for url in &urls {
            assert!(matches!(
                loader.peek(url, None),
                Some(ImageLoadState::Ready { intrinsic_size, .. }) if intrinsic_size == [64.0, 48.0]
            ));
        }
        assert_eq!(
            max_concurrent.load(Ordering::SeqCst),
            REMOTE_COUNT,
            "all four remote requests should overlap concurrently"
        );
    }

    #[test]
    fn image_loader_reuses_keep_alive_connection_across_remote_requests() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let png_bytes = decode_b64(PNG_64X48_B64);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let accepted_connections = Arc::new(AtomicUsize::new(0));
        let requests_served = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));

        let accepted_server = Arc::clone(&accepted_connections);
        let served_server = Arc::clone(&requests_served);
        let stop_server = Arc::clone(&stop);

        let server = std::thread::spawn(move || {
            let mut conn_handles = Vec::new();
            while let Ok((mut stream, _)) = listener.accept() {
                if stop_server.load(Ordering::SeqCst) {
                    break;
                }
                accepted_server.fetch_add(1, Ordering::SeqCst);
                let body = png_bytes.clone();
                let served = Arc::clone(&served_server);
                conn_handles.push(std::thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    while read_http_request_headers(&mut stream).is_some() {
                        served.fetch_add(1, Ordering::SeqCst);
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
                            body.len()
                        );
                        if stream.write_all(header.as_bytes()).is_err()
                            || stream.write_all(&body).is_err()
                            || stream.flush().is_err()
                        {
                            break;
                        }
                    }
                }));
            }
            for h in conn_handles {
                let _ = h.join();
            }
        });

        let loader = ImageLoader::new();
        loader.set_policy(RemoteImagePolicy {
            allow_http: true,
            allow_loopback: true,
            ..RemoteImagePolicy::default()
        });

        for i in 0..3 {
            let url = format!("http://{addr}/keepalive-{i}.png");
            assert!(matches!(
                loader.get_or_request(&url, None, None),
                ImageLoadState::Loading
            ));
            loader.flush();
            assert!(!loader.apply_completed().is_empty());
            assert!(matches!(
                loader.peek(&url, None),
                Some(ImageLoadState::Ready { intrinsic_size, .. }) if intrinsic_size == [64.0, 48.0]
            ));
        }

        // Drop the loader to close idle pooled sockets so the keep-alive handler exits cleanly.
        drop(loader);
        stop.store(true, Ordering::SeqCst);
        let _ = std::net::TcpStream::connect(addr);
        server.join().expect("join server");

        assert_eq!(requests_served.load(Ordering::SeqCst), 3);
        assert_eq!(
            accepted_connections.load(Ordering::SeqCst),
            1,
            "sequential requests to the same host should reuse a single pooled TCP connection"
        );
    }

    #[test]
    fn image_loader_set_policy_rebuilds_shared_remote_client() {
        let png_bytes = decode_b64(PNG_64X48_B64);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let server = std::thread::spawn(move || {
            // Serve 3 requests:
            // 1. /redirect-blocked.png -> 302 to /final.png (rejected when max_redirects == 0)
            // 2. /redirect-allowed.png -> 302 to /final.png (followed when max_redirects == 2)
            // 3. /final.png -> 200 OK with PNG bytes
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let Some(req) = read_http_request_headers(&mut stream) else {
                    continue;
                };
                let first_line = req.lines().next().unwrap_or("");
                if first_line.contains("/final.png") {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        png_bytes.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(&png_bytes);
                } else {
                    let header = format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{addr}/final.png\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(header.as_bytes());
                }
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });

        let loader = ImageLoader::new();
        loader.set_policy(RemoteImagePolicy {
            allow_http: true,
            allow_loopback: true,
            max_redirects: 0,
            ..RemoteImagePolicy::default()
        });
        let blocked_url = format!("http://{addr}/redirect-blocked.png");
        assert!(matches!(
            loader.get_or_request(&blocked_url, None, None),
            ImageLoadState::Loading
        ));
        loader.flush();
        assert!(!loader.apply_completed().is_empty());
        assert!(
            matches!(
                loader.peek(&blocked_url, None),
                Some(ImageLoadState::Failed(_))
            ),
            "redirect should fail when shared client is built with max_redirects = 0"
        );

        loader.set_policy(RemoteImagePolicy {
            allow_http: true,
            allow_loopback: true,
            max_redirects: 2,
            ..RemoteImagePolicy::default()
        });
        let allowed_url = format!("http://{addr}/redirect-allowed.png");
        assert!(matches!(
            loader.get_or_request(&allowed_url, None, None),
            ImageLoadState::Loading
        ));
        loader.flush();
        assert!(!loader.apply_completed().is_empty());
        assert!(
            matches!(
                loader.peek(&allowed_url, None),
                Some(ImageLoadState::Ready { intrinsic_size, .. }) if intrinsic_size == [64.0, 48.0]
            ),
            "redirect should succeed after set_policy rebuilds the shared client with max_redirects = 2"
        );

        server.join().expect("join server");
    }

    #[test]
    fn image_loader_tracks_revisions_independently_per_key_on_completion_and_rekey() {
        let dir = tempfile::tempdir().expect("tempdir");
        let doc_path = dir.path().join("doc.md");
        let path_a = dir.path().join("a.png");
        let path_b = dir.path().join("b.png");
        let moved_a = dir.path().join("assets").join("a_moved.png");
        std::fs::create_dir_all(moved_a.parent().unwrap()).expect("mkdir assets");
        std::fs::write(&path_a, decode_b64(PNG_64X48_B64)).expect("write a.png");
        std::fs::write(&path_b, decode_b64(PNG_64X48_B64)).expect("write b.png");

        let loader = ImageLoader::new();
        assert_eq!(loader.revision_for("a.png", Some(&doc_path)), 0);
        assert_eq!(loader.revision_for("b.png", Some(&doc_path)), 0);

        // Request and complete only a.png.
        assert!(matches!(
            loader.get_or_request("a.png", Some(&doc_path), None),
            ImageLoadState::Loading
        ));
        loader.flush();
        let updated = loader.apply_completed();
        assert_eq!(updated, vec![ImageSourceKey::Local(path_a.clone())]);
        assert_eq!(loader.revision_for("a.png", Some(&doc_path)), 1);
        assert_eq!(
            loader.revision_for("b.png", Some(&doc_path)),
            0,
            "completing a.png must not increment revision for b.png"
        );

        // Request and complete b.png; a.png revision must stay 1.
        assert!(matches!(
            loader.get_or_request("b.png", Some(&doc_path), None),
            ImageLoadState::Loading
        ));
        loader.flush();
        let updated_b = loader.apply_completed();
        assert_eq!(updated_b, vec![ImageSourceKey::Local(path_b.clone())]);
        assert_eq!(loader.revision_for("a.png", Some(&doc_path)), 1);
        assert_eq!(loader.revision_for("b.png", Some(&doc_path)), 1);

        // Rekey a.png -> assets/a_moved.png; b.png revision must remain unchanged.
        let moved_rev_before = loader.revision_for("assets/a_moved.png", Some(&doc_path));
        loader.rekey_local_entry(&path_a, &moved_a);
        assert_eq!(
            loader.revision_for("assets/a_moved.png", Some(&doc_path)),
            moved_rev_before + 1
        );
        assert_eq!(
            loader.revision_for("a.png", Some(&doc_path)),
            2,
            "old key revision should also advance on rekey"
        );
        assert_eq!(
            loader.revision_for("b.png", Some(&doc_path)),
            1,
            "rekeying a.png must not affect unrelated b.png revision"
        );
    }

    #[test]
    fn is_blocked_remote_ip_rejects_non_public_and_mapped_ranges() {
        let blocked = [
            "127.0.0.1",
            "127.255.255.254",
            "::1",
            "::ffff:127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.1.1",
            "::ffff:10.0.0.1",
            "::ffff:192.168.1.1",
            "169.254.169.254",
            "::ffff:169.254.169.254",
            "fe80::1",
            "100.64.0.1",
            "100.127.255.254",
            "fc00::1",
            "fd12:3456::1",
            "0.0.0.0",
            "0.1.2.3",
            "::",
            "255.255.255.255",
            "224.0.0.1",
            "ff02::1",
            "192.0.2.1",
            "198.51.100.1",
            "203.0.113.1",
            "2001:db8::1",
            "198.18.0.1",
            "198.19.255.254",
            "2001:2::1",
            "64:ff9b::169.254.169.254",
            "64:ff9b:1::1",
        ];
        for raw in blocked {
            let ip: IpAddr = raw.parse().expect("valid ip");
            assert!(
                is_blocked_remote_ip(ip),
                "expected non-public IP {raw} to be blocked"
            );
        }

        let allowed = [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "2606:4700:4700::1111",
            "2001:4860:4860::8888",
            "::ffff:93.184.216.34",
        ];
        for raw in allowed {
            let ip: IpAddr = raw.parse().expect("valid ip");
            assert!(
                !is_blocked_remote_ip(ip),
                "expected public IP {raw} to be allowed"
            );
        }
    }

    #[test]
    fn resolve_image_source_rejects_loopback_private_local_and_metadata_urls() {
        let policy = RemoteImagePolicy::default();
        let blocked_urls = [
            "https://127.0.0.1/pic.png",
            "https://[::1]/pic.png",
            "https://localhost/pic.png",
            "https://localhost./pic.png",
            "https://sub.localhost/pic.png",
            "https://printer.local/pic.png",
            "https://metadata.google.internal/computeMetadata/v1/",
            "https://[::ffff:127.0.0.1]/pic.png",
            "https://10.0.0.1/pic.png",
            "https://172.16.0.1/pic.png",
            "https://192.168.1.1/pic.png",
            "https://169.254.169.254/latest/meta-data/",
            "https://[fe80::1]/pic.png",
            "https://[fc00::1]/pic.png",
            "https://100.64.0.1/pic.png",
            "https://user:pass@example.com/pic.png",
        ];
        for url in blocked_urls {
            assert!(
                resolve_image_source(url, None, &policy).is_err(),
                "expected {url} to be rejected under default policy"
            );
        }

        assert!(
            resolve_image_source("https://example.com/pic.png", None, &policy).is_ok(),
            "public HTTPS host should be accepted"
        );
        assert!(
            resolve_image_source("https://93.184.216.34/pic.png", None, &policy).is_ok(),
            "public HTTPS IP literal should be accepted"
        );
    }

    #[test]
    fn image_loader_blocks_loopback_and_metadata_without_opening_tcp_connection() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback listener");
        listener
            .set_nonblocking(true)
            .expect("set listener nonblocking");
        let addr = listener.local_addr().expect("local addr");
        let accepted = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let accepted_bg = Arc::clone(&accepted);
        let stop_bg = Arc::clone(&stop);

        let monitor = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((_stream, _)) => {
                        accepted_bg.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let loader = ImageLoader::new();
        let loopback_url = format!("https://{addr}/mdx-ssrf-marker.png");
        let state = loader.get_or_request(&loopback_url, None, None);
        assert!(
            matches!(state, ImageLoadState::Failed(_)),
            "default policy must fail loopback URL immediately, got {state:?}"
        );
        loader.flush();
        std::thread::sleep(Duration::from_millis(30));

        stop.store(true, Ordering::SeqCst);
        monitor.join().expect("join monitor");
        assert_eq!(
            accepted.load(Ordering::SeqCst),
            0,
            "loopback listener must accept 0 connections for blocked URL"
        );

        let metadata_res = resolve_image_source(
            "https://169.254.169.254/latest/meta-data/",
            None,
            &RemoteImagePolicy::default(),
        );
        assert!(metadata_res.is_err());
    }

    #[test]
    fn validate_resolved_addrs_rejects_any_non_public_record() {
        let public_v4: SocketAddr = "93.184.216.34:443".parse().unwrap();
        let public_v6: SocketAddr = "[2606:4700:4700::1111]:443".parse().unwrap();
        let private_v4: SocketAddr = "10.0.0.1:443".parse().unwrap();
        let loopback_v4: SocketAddr = "127.0.0.1:443".parse().unwrap();
        let mapped_loopback: SocketAddr = "[::ffff:127.0.0.1]:443".parse().unwrap();
        let metadata_v4: SocketAddr = "169.254.169.254:443".parse().unwrap();

        assert!(validate_resolved_addrs(&[public_v4, public_v6], false).is_ok());
        assert!(validate_resolved_addrs(&[], false).is_err());
        assert!(validate_resolved_addrs(&[loopback_v4], false).is_err());
        assert!(validate_resolved_addrs(&[mapped_loopback], false).is_err());
        assert!(validate_resolved_addrs(&[metadata_v4], false).is_err());
        // Multi-record DNS response containing both public and private records must be rejected.
        assert!(validate_resolved_addrs(&[public_v4, private_v4], false).is_err());
        assert!(validate_resolved_addrs(&[public_v4, loopback_v4], false).is_err());
        // Loopback opt-in allows loopback only, still blocks private/metadata.
        assert!(validate_resolved_addrs(&[loopback_v4], true).is_ok());
        assert!(validate_resolved_addrs(&[private_v4], true).is_err());
        assert!(validate_resolved_addrs(&[metadata_v4], true).is_err());
    }

    #[test]
    fn follow_validated_image_redirects_blocks_non_public_targets_and_scheme_downgrade() {
        let policy = RemoteImagePolicy::default();
        let blocked_targets = [
            "https://127.0.0.1/secret.png",
            "https://[::1]/secret.png",
            "https://localhost/secret.png",
            "https://[::ffff:127.0.0.1]/secret.png",
            "https://10.0.0.1/secret.png",
            "https://192.168.1.1/secret.png",
            "https://169.254.169.254/latest/meta-data/",
            "http://example.com/downgraded.png",
        ];

        for target in blocked_targets {
            let mut hops = 0usize;
            let res: Result<&str, ImageLoadError> = follow_validated_image_redirects_with(
                "https://example.com/start.png",
                &policy,
                |_url| {
                    hops += 1;
                    Ok((302, Some(target.to_owned()), "redirect"))
                },
            );
            assert!(
                res.is_err(),
                "redirect to {target} must be rejected under default policy"
            );
            assert_eq!(
                hops, 1,
                "blocked redirect target {target} must fail before issuing hop 2"
            );
        }

        // Valid relative redirect on a public HTTPS host should succeed.
        let mut seen = Vec::new();
        let res = follow_validated_image_redirects_with(
            "https://example.com/images/start.png",
            &policy,
            |url| {
                seen.push(url.to_owned());
                if seen.len() == 1 {
                    Ok((302, Some("../final.png".to_owned()), "hop"))
                } else {
                    Ok((200, None, "ok"))
                }
            },
        );
        assert_eq!(res.as_deref(), Ok("ok"));
        assert_eq!(
            seen,
            vec![
                "https://example.com/images/start.png".to_owned(),
                "https://example.com/final.png".to_owned(),
            ]
        );
    }

    #[test]
    fn image_loader_blocks_http_redirect_to_metadata_and_private_ips() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let server = std::thread::spawn(move || {
            let targets = [
                "http://169.254.169.254/latest/meta-data/",
                "http://10.0.0.1/internal.png",
                "http://192.168.1.1/router.png",
            ];
            for target in targets {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = read_http_request_headers(&mut stream);
                let header = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });

        let loader = ImageLoader::new();
        loader.set_policy(RemoteImagePolicy {
            allow_http: true,
            allow_loopback: true,
            ..RemoteImagePolicy::default()
        });

        for i in 0..3 {
            let url = format!("http://{addr}/redir-{i}.png");
            assert!(matches!(
                loader.get_or_request(&url, None, None),
                ImageLoadState::Loading
            ));
            loader.flush();
            assert!(!loader.apply_completed().is_empty());
            assert!(
                matches!(
                    loader.peek(&url, None),
                    Some(ImageLoadState::Failed(ImageLoadError::BlockedHost(_)))
                ),
                "redirect #{i} to non-public target must fail with BlockedHost error, got {:?}",
                loader.peek(&url, None)
            );
        }

        server.join().expect("join server");
    }

    #[test]
    fn validated_remote_resolver_blocks_loopback_before_tcp_connect() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback listener");
        listener
            .set_nonblocking(true)
            .expect("set listener nonblocking");
        let addr = listener.local_addr().expect("local addr");
        let accepted = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let accepted_bg = Arc::clone(&accepted);
        let stop_bg = Arc::clone(&stop);

        let monitor = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((_stream, _)) => {
                        accepted_bg.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        // Build an agent with allow_http = true and allow_loopback = false (default).
        // Calling agent.get directly bypasses resolve_image_source and exercises
        // ValidatedRemoteResolver on the ureq::Agent.
        let policy = RemoteImagePolicy {
            allow_http: true,
            ..RemoteImagePolicy::default()
        };
        let agent = build_remote_agent(&policy);
        let url = format!("http://{addr}/resolver-check.png");
        let err = agent
            .get(&url)
            .call()
            .expect_err("ValidatedRemoteResolver must block loopback before TCP connect");
        assert!(
            err.to_string().contains("Blocked non-public remote IP"),
            "unexpected resolver error: {err}"
        );

        std::thread::sleep(Duration::from_millis(30));
        stop.store(true, Ordering::SeqCst);
        monitor.join().expect("join monitor");
        assert_eq!(
            accepted.load(Ordering::SeqCst),
            0,
            "ValidatedRemoteResolver must prevent TCP connection to loopback"
        );
    }

    #[test]
    fn image_loader_retry_evicts_failed_entry_bumps_revision_and_reloads_when_available() {
        let dir = tempfile::tempdir().expect("tempdir");
        let doc_path = dir.path().join("doc.md");
        let target_path = dir.path().join("recover.png");

        let loader = ImageLoader::new();
        assert!(matches!(
            loader.get_or_request("recover.png", Some(&doc_path), None),
            ImageLoadState::Loading
        ));
        loader.flush();
        assert!(!loader.apply_completed().is_empty());
        assert!(matches!(
            loader.peek("recover.png", Some(&doc_path)),
            Some(ImageLoadState::Failed(ImageLoadError::LocalNotFound))
        ));
        let rev_after_fail = loader.revision_for("recover.png", Some(&doc_path));
        assert!(rev_after_fail >= 1);

        // Without retry, get_or_request continues returning the cached failure.
        assert!(matches!(
            loader.get_or_request("recover.png", Some(&doc_path), None),
            ImageLoadState::Failed(ImageLoadError::LocalNotFound)
        ));

        // Create the file and invoke retry.
        std::fs::write(&target_path, decode_b64(PNG_64X48_B64)).expect("write png");
        let retry_state = loader.retry("recover.png", Some(&doc_path), None);
        assert!(matches!(retry_state, ImageLoadState::Loading));
        let rev_after_retry = loader.revision_for("recover.png", Some(&doc_path));
        assert!(
            rev_after_retry > rev_after_fail,
            "retry must increment entry revision"
        );
        loader.flush();
        assert!(!loader.apply_completed().is_empty());
        assert!(matches!(
            loader.peek("recover.png", Some(&doc_path)),
            Some(ImageLoadState::Ready { intrinsic_size, .. }) if intrinsic_size == [64.0, 48.0]
        ));
    }

    #[test]
    fn image_loader_classifies_typed_errors_for_local_size_http_and_decode() {
        let dir = tempfile::tempdir().expect("tempdir");
        let doc_path = dir.path().join("doc.md");
        let subdir = dir.path().join("folder");
        std::fs::create_dir(&subdir).expect("create subdir");
        let bad_bytes = dir.path().join("corrupt.png");
        std::fs::write(&bad_bytes, b"not an image").expect("write corrupt");
        let huge_file = dir.path().join("huge.png");
        std::fs::write(&huge_file, vec![0u8; 2048]).expect("write huge");

        let loader = ImageLoader::new();
        loader.set_policy(RemoteImagePolicy {
            allow_http: true,
            allow_loopback: true,
            max_bytes: 1024,
            ..RemoteImagePolicy::default()
        });

        assert!(matches!(
            loader.get_or_request("", Some(&doc_path), None),
            ImageLoadState::Failed(ImageLoadError::EmptySource)
        ));
        assert!(matches!(
            loader.get_or_request("ftp://example.com/a.png", Some(&doc_path), None),
            ImageLoadState::Failed(ImageLoadError::UnsupportedScheme(_))
        ));

        for (rel, check) in [
            (
                "folder",
                Box::new(|e: &ImageLoadError| matches!(e, ImageLoadError::LocalNotAFile))
                    as Box<dyn Fn(&ImageLoadError) -> bool>,
            ),
            (
                "corrupt.png",
                Box::new(|e: &ImageLoadError| matches!(e, ImageLoadError::DecodeFailed(_))),
            ),
            (
                "huge.png",
                Box::new(|e: &ImageLoadError| matches!(e, ImageLoadError::FileTooLarge { .. })),
            ),
        ] {
            let _ = loader.get_or_request(rel, Some(&doc_path), None);
            loader.flush();
            let _ = loader.apply_completed();
            match loader.peek(rel, Some(&doc_path)) {
                Some(ImageLoadState::Failed(ref err)) => {
                    assert!(check(err), "unexpected error variant for {rel}: {err:?}");
                }
                other => panic!("expected Failed for {rel}, got {other:?}"),
            }
        }

        // HTTP 404 maps to ImageLoadError::HttpStatus(404).
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind 404 server");
        let addr = listener.local_addr().expect("local addr");
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
            }
        });
        let url_404 = format!("http://{addr}/missing.png");
        let _ = loader.get_or_request(&url_404, None, None);
        loader.flush();
        let _ = loader.apply_completed();
        assert!(
            matches!(
                loader.peek(&url_404, None),
                Some(ImageLoadState::Failed(ImageLoadError::HttpStatus(404)))
            ),
            "expected HttpStatus(404), got {:?}",
            loader.peek(&url_404, None)
        );
        server.join().expect("join 404 server");
    }

    #[test]
    fn resolve_image_source_and_loader_reject_unc_device_and_network_file_uris() {
        let policy = RemoteImagePolicy::default();
        let doc_path = Path::new("/tmp/untrusted.md");
        let blocked_sources = [
            "//example.invalid/share/probe.png",
            r"\\example.invalid\share\probe.png",
            r"/\example.invalid/share/probe.png",
            r"\/example.invalid/share/probe.png",
            r"\\?\UNC\example.invalid\share\probe.png",
            r"\\.\pipe\probe",
            r"\??\UNC\example.invalid\share\probe.png",
            "file:////example.invalid/share/probe.png",
            r"file://\\example.invalid\share\probe.png",
            r"file:///\\example.invalid\share\probe.png",
            "file://example.invalid/share/probe.png",
            "FILE://example.invalid/share/probe.png",
            "File://localhost//example.invalid/share/probe.png",
            r"File://localhost/\example.invalid\share\probe.png",
            "//169.254.169.254/share/probe.png",
            r"<\\example.invalid\share\probe.png>",
            "file://",
            "file:///",
            "file://localhost",
            "file://localhost/",
        ];

        for url in blocked_sources {
            assert!(
                resolve_image_source(url, None, &policy).is_err(),
                "expected {url} to be rejected without doc_path"
            );
            assert!(
                resolve_image_source(url, Some(doc_path), &policy).is_err(),
                "expected {url} to be rejected with doc_path"
            );
            let loader = ImageLoader::new();
            let state = loader.get_or_request(url, Some(doc_path), None);
            assert!(
                matches!(state, ImageLoadState::Failed(_)),
                "expected immediate failure for {url}, got {state:?}"
            );
            loader.flush();
            assert_eq!(
                loader.jobs_completed(),
                0,
                "blocked source {url} must not enqueue a worker job"
            );
            assert_eq!(
                loader.last_worker_thread_id(),
                None,
                "blocked source {url} must not spawn or wake a worker thread"
            );
        }
    }

    #[test]
    fn resolve_image_source_preserves_valid_local_paths_and_local_file_uris() {
        let policy = RemoteImagePolicy::default();
        let doc_path = Path::new("/tmp/docs/readme.md");

        assert_eq!(
            resolve_image_source("assets/pic.png", Some(doc_path), &policy),
            Ok(ImageSourceKey::Local(PathBuf::from(
                "/tmp/docs/assets/pic.png"
            )))
        );
        assert_eq!(
            resolve_image_source("assets/my%20pic.png", None, &policy),
            Ok(ImageSourceKey::Local(PathBuf::from("assets/my pic.png")))
        );
        assert_eq!(
            resolve_image_source("/tmp/pic.png", Some(doc_path), &policy),
            Ok(ImageSourceKey::Local(PathBuf::from("/tmp/pic.png")))
        );
        assert_eq!(
            resolve_image_source(r"C:\dir\pic.png", None, &policy),
            Ok(ImageSourceKey::Local(PathBuf::from(r"C:\dir\pic.png")))
        );
        assert_eq!(
            resolve_image_source("file:///tmp/my%20pic.png", Some(doc_path), &policy),
            Ok(ImageSourceKey::Local(PathBuf::from("/tmp/my pic.png")))
        );
        assert_eq!(
            resolve_image_source("File:///tmp/pic.png", Some(doc_path), &policy),
            Ok(ImageSourceKey::Local(PathBuf::from("/tmp/pic.png")))
        );
        assert_eq!(
            resolve_image_source("file:///C:/dir/pic.png", Some(doc_path), &policy),
            Ok(ImageSourceKey::Local(PathBuf::from("C:/dir/pic.png")))
        );
        assert_eq!(
            resolve_image_source("file://localhost/tmp/pic.png", Some(doc_path), &policy),
            Ok(ImageSourceKey::Local(PathBuf::from("/tmp/pic.png")))
        );
        assert_eq!(
            resolve_image_source("FILE://LOCALHOST/C:/dir/pic.png", Some(doc_path), &policy),
            Ok(ImageSourceKey::Local(PathBuf::from("C:/dir/pic.png")))
        );
    }
}
