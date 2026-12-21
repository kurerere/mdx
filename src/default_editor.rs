use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, mpsc};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DefaultEditorStatus {
    #[default]
    NotDefault,
    Default,
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetDefaultOutcome {
    SetImmediately,
    #[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
    OpenedSystemSettings,
    Unsupported,
}

#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DefaultEditorError {
    ResolveExecutable {
        kind: Option<std::io::ErrorKind>,
        detail: String,
    },
    InvalidExecutablePath {
        detail: String,
    },
    DesktopDirectoryUnavailable,
    WriteDesktopEntry {
        kind: std::io::ErrorKind,
        detail: String,
    },
    CommandFailed {
        program: &'static str,
        detail: String,
    },
    RegistryWrite {
        detail: String,
    },
    OpenSystemSettings {
        detail: String,
    },
    LaunchServices {
        code: Option<i32>,
        detail: String,
    },
    #[cfg_attr(not(test), allow(dead_code))]
    Other {
        detail: String,
    },
}

impl DefaultEditorError {
    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::ResolveExecutable { detail, .. }
            | Self::InvalidExecutablePath { detail }
            | Self::WriteDesktopEntry { detail, .. }
            | Self::CommandFailed { detail, .. }
            | Self::RegistryWrite { detail }
            | Self::OpenSystemSettings { detail }
            | Self::LaunchServices { detail, .. }
            | Self::Other { detail } => {
                let trimmed = detail.trim();
                (!trimmed.is_empty()).then_some(trimmed)
            }
            Self::DesktopDirectoryUnavailable => None,
        }
    }
}

pub trait DefaultEditorBackend: Send + Sync {
    fn status(&self) -> DefaultEditorStatus;
    fn set_as_default(&self) -> Result<SetDefaultOutcome, DefaultEditorError>;
}

pub struct SystemDefaultEditorBackend;

pub struct NoopDefaultEditorBackend;

impl DefaultEditorBackend for NoopDefaultEditorBackend {
    fn status(&self) -> DefaultEditorStatus {
        DefaultEditorStatus::NotDefault
    }

    fn set_as_default(&self) -> Result<SetDefaultOutcome, DefaultEditorError> {
        Ok(SetDefaultOutcome::Unsupported)
    }
}

impl DefaultEditorBackend for SystemDefaultEditorBackend {
    fn status(&self) -> DefaultEditorStatus {
        platform_status()
    }

    fn set_as_default(&self) -> Result<SetDefaultOutcome, DefaultEditorError> {
        platform_set_as_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefaultEditorRequestKind {
    CheckStatus,
    SetAsDefault,
}

#[derive(Debug)]
pub enum DefaultEditorResponseKind {
    Status(DefaultEditorStatus),
    SetResult {
        outcome: Result<SetDefaultOutcome, DefaultEditorError>,
        status: DefaultEditorStatus,
    },
}

#[derive(Debug)]
pub struct DefaultEditorResponse {
    pub generation: u64,
    pub kind: DefaultEditorResponseKind,
}

struct WorkerRequest {
    generation: u64,
    kind: DefaultEditorRequestKind,
    backend: Arc<dyn DefaultEditorBackend>,
    wake: Option<Box<dyn FnOnce() + Send>>,
}

struct WorkerSync {
    pending: usize,
}

pub struct DefaultEditorWorker {
    latest_generation: u64,
    in_flight: Option<(u64, DefaultEditorRequestKind)>,
    req_tx: Option<mpsc::Sender<WorkerRequest>>,
    resp_rx: Option<mpsc::Receiver<DefaultEditorResponse>>,
    fallback_responses: VecDeque<DefaultEditorResponse>,
    sync: Arc<(Mutex<WorkerSync>, Condvar)>,
}

impl Default for DefaultEditorWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl DefaultEditorWorker {
    pub fn new() -> Self {
        Self {
            latest_generation: 0,
            in_flight: None,
            req_tx: None,
            resp_rx: None,
            fallback_responses: VecDeque::new(),
            sync: Arc::new((Mutex::new(WorkerSync { pending: 0 }), Condvar::new())),
        }
    }

    pub fn latest_generation(&self) -> u64 {
        self.latest_generation
    }

    pub fn is_in_flight(&self) -> bool {
        self.in_flight.is_some()
    }

    pub fn is_setting(&self) -> bool {
        matches!(
            self.in_flight,
            Some((_, DefaultEditorRequestKind::SetAsDefault))
        )
    }

    pub fn submit(
        &mut self,
        kind: DefaultEditorRequestKind,
        backend: Arc<dyn DefaultEditorBackend>,
        wake: Option<Box<dyn FnOnce() + Send>>,
    ) -> u64 {
        self.latest_generation = self.latest_generation.wrapping_add(1);
        let generation = self.latest_generation;
        self.in_flight = Some((generation, kind));

        if self.req_tx.is_none() {
            let (req_tx, req_rx) = mpsc::channel::<WorkerRequest>();
            let (resp_tx, resp_rx) = mpsc::channel::<DefaultEditorResponse>();
            let sync = Arc::clone(&self.sync);
            if std::thread::Builder::new()
                .name("mdx-default-editor".to_owned())
                .spawn(move || worker_loop(req_rx, resp_tx, sync))
                .is_ok()
            {
                self.req_tx = Some(req_tx);
                self.resp_rx = Some(resp_rx);
            }
        }

        if let Some(req_tx) = &self.req_tx {
            {
                let (lock, _) = &*self.sync;
                let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                state.pending += 1;
            }
            match req_tx.send(WorkerRequest {
                generation,
                kind,
                backend,
                wake,
            }) {
                Ok(()) => return generation,
                Err(send_err) => {
                    {
                        let (lock, cvar) = &*self.sync;
                        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                        state.pending = state.pending.saturating_sub(1);
                        cvar.notify_all();
                    }
                    self.req_tx = None;
                    let req = send_err.0;
                    let resp_kind = execute_worker_request(req.kind, req.backend.as_ref());
                    self.fallback_responses.push_back(DefaultEditorResponse {
                        generation: req.generation,
                        kind: resp_kind,
                    });
                    if let Some(wake) = req.wake {
                        wake();
                    }
                    return generation;
                }
            }
        }

        let resp_kind = execute_worker_request(kind, backend.as_ref());
        self.fallback_responses.push_back(DefaultEditorResponse {
            generation,
            kind: resp_kind,
        });
        if let Some(wake) = wake {
            wake();
        }
        generation
    }

    pub fn try_recv(&mut self) -> Option<DefaultEditorResponse> {
        let resp = self
            .fallback_responses
            .pop_front()
            .or_else(|| self.resp_rx.as_ref()?.try_recv().ok())?;
        if self
            .in_flight
            .is_some_and(|(in_flight_gen, _)| in_flight_gen == resp.generation)
        {
            self.in_flight = None;
        }
        Some(resp)
    }

    #[cfg(test)]
    pub(crate) fn flush_for_test(&self) {
        let (lock, cvar) = &*self.sync;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        while state.pending > 0 {
            state = cvar.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
}

fn execute_worker_request(
    kind: DefaultEditorRequestKind,
    backend: &dyn DefaultEditorBackend,
) -> DefaultEditorResponseKind {
    match kind {
        DefaultEditorRequestKind::CheckStatus => {
            DefaultEditorResponseKind::Status(backend.status())
        }
        DefaultEditorRequestKind::SetAsDefault => {
            let outcome = backend.set_as_default();
            let status = match &outcome {
                Ok(SetDefaultOutcome::SetImmediately) => DefaultEditorStatus::Default,
                Ok(SetDefaultOutcome::Unsupported) => DefaultEditorStatus::Unsupported,
                Ok(SetDefaultOutcome::OpenedSystemSettings) | Err(_) => backend.status(),
            };
            DefaultEditorResponseKind::SetResult { outcome, status }
        }
    }
}

fn worker_loop(
    req_rx: mpsc::Receiver<WorkerRequest>,
    resp_tx: mpsc::Sender<DefaultEditorResponse>,
    sync: Arc<(Mutex<WorkerSync>, Condvar)>,
) {
    while let Ok(req) = req_rx.recv() {
        let kind = execute_worker_request(req.kind, req.backend.as_ref());
        let _ = resp_tx.send(DefaultEditorResponse {
            generation: req.generation,
            kind,
        });
        {
            let (lock, cvar) = &*sync;
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            state.pending = state.pending.saturating_sub(1);
            cvar.notify_all();
        }
        if let Some(wake) = req.wake {
            wake();
        }
    }
}

#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", test)),
    allow(dead_code)
)]
pub(crate) fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", test)),
    allow(dead_code)
)]
fn normalize_exe_for_compare(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim().trim_matches('"');
    let stripped = strip_verbatim_prefix(Path::new(trimmed));
    let resolved = std::fs::canonicalize(&stripped)
        .map(|p| strip_verbatim_prefix(&p))
        .unwrap_or(stripped);
    if cfg!(target_os = "windows") {
        PathBuf::from(
            resolved
                .to_string_lossy()
                .replace('/', "\\")
                .to_ascii_lowercase(),
        )
    } else {
        resolved
    }
}

#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", test)),
    allow(dead_code)
)]
pub(crate) fn paths_refer_to_same_exe(a: &Path, b: &Path) -> bool {
    normalize_exe_for_compare(a) == normalize_exe_for_compare(b)
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) fn macos_app_bundle_dir(exe: &Path) -> Option<PathBuf> {
    let macos_dir = exe.parent()?;
    if macos_dir.file_name().and_then(|s| s.to_str()) != Some("MacOS") {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name().and_then(|s| s.to_str()) != Some("Contents") {
        return None;
    }
    let app_dir = contents_dir.parent()?;
    let is_app = app_dir
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"));
    is_app.then(|| app_dir.to_path_buf())
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn windows_command_value(exe: &Path) -> String {
    format!("\"{}\" \"%1\"", strip_verbatim_prefix(exe).display())
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn windows_default_icon_value(exe: &Path) -> String {
    format!("\"{}\",0", strip_verbatim_prefix(exe).display())
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn escape_desktop_exec_arg(raw: &str) -> Result<String, DefaultEditorError> {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            ch if ch.is_control() => {
                return Err(DefaultEditorError::InvalidExecutablePath {
                    detail: "executable path contains control characters".to_owned(),
                });
            }
            '\\' | '"' | '$' | '`' => {
                out.push('\\');
                out.push(ch);
            }
            '%' => out.push_str("%%"),
            other => out.push(other),
        }
    }
    out.push('"');
    Ok(out)
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub(crate) fn linux_desktop_entry(exe: &Path) -> Result<String, DefaultEditorError> {
    let raw = exe
        .to_str()
        .ok_or_else(|| DefaultEditorError::InvalidExecutablePath {
            detail: "executable path is not valid UTF-8".to_owned(),
        })?;
    let exec = escape_desktop_exec_arg(raw)?;
    Ok(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=mdx\n\
         Exec={exec} %F\n\
         MimeType=text/markdown;text/x-markdown;\n\
         NoDisplay=false\n\
         Terminal=false\n\
         Categories=Utility;TextEditor;\n"
    ))
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn parse_desktop_exec_program(line: &str) -> Option<String> {
    let rest = line.trim_start().strip_prefix("Exec=")?.trim_start();
    if let Some(after_quote) = rest.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = after_quote.chars();
        while let Some(ch) = chars.next() {
            match ch {
                '"' => return Some(out),
                '\\' => {
                    if let Some(next) = chars.next() {
                        out.push(next);
                    }
                }
                '%' => {
                    if let Some(next) = chars.next() {
                        if next == '%' {
                            out.push('%');
                        } else {
                            out.push('%');
                            out.push(next);
                        }
                    } else {
                        out.push('%');
                    }
                }
                other => out.push(other),
            }
        }
        None
    } else {
        rest.split_whitespace().next().map(str::to_owned)
    }
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub(crate) fn linux_desktop_exec_matches(desktop_contents: &str, exe: &Path) -> bool {
    let Some(program) = desktop_contents
        .lines()
        .find_map(parse_desktop_exec_program)
    else {
        return false;
    };
    paths_refer_to_same_exe(Path::new(&program), exe)
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};

    use windows_registry::CURRENT_USER;
    use windows_sys::Win32::UI::Shell::{
        ASSOCF_NONE, ASSOCSTR_EXECUTABLE, AssocQueryStringW, SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
        SHChangeNotify, ShellExecuteW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    use super::{
        DefaultEditorStatus, SetDefaultOutcome, paths_refer_to_same_exe, strip_verbatim_prefix,
        windows_command_value, windows_default_icon_value,
    };

    const PROG_ID: &str = "mdx.Markdown";
    const APP_REG_NAME: &str = "mdx";
    const CAPABILITIES_SUBKEY: &str = r"Software\mdx\Capabilities";
    const MD_EXTENSIONS: &[&str] = &[".md", ".markdown"];

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    #[allow(unsafe_code)]
    fn query_assoc_executable(ext: &str) -> Option<PathBuf> {
        let ext_w = wide(ext);
        let verb_w = wide("open");
        let mut len: u32 = 0;
        // SAFETY: `ext_w` and `verb_w` are NUL-terminated UTF-16 buffers; `pszout` is null to query length.
        let hr_len = unsafe {
            AssocQueryStringW(
                ASSOCF_NONE,
                ASSOCSTR_EXECUTABLE,
                ext_w.as_ptr(),
                verb_w.as_ptr(),
                std::ptr::null_mut(),
                &mut len,
            )
        };
        if hr_len < 0 || len == 0 {
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        // SAFETY: `buf` is allocated with `len` u16 elements and `len` points to a valid mutable `u32`.
        let hr = unsafe {
            AssocQueryStringW(
                ASSOCF_NONE,
                ASSOCSTR_EXECUTABLE,
                ext_w.as_ptr(),
                verb_w.as_ptr(),
                buf.as_mut_ptr(),
                &mut len,
            )
        };
        if hr < 0 || len == 0 {
            return None;
        }
        let slice = &buf[..(len as usize).min(buf.len())];
        let trimmed_len = slice.iter().position(|&ch| ch == 0).unwrap_or(slice.len());
        if trimmed_len == 0 {
            return None;
        }
        Some(PathBuf::from(OsString::from_wide(&slice[..trimmed_len])))
    }

    #[allow(unsafe_code)]
    fn notify_assoc_changed() {
        // SAFETY: `SHCNE_ASSOCCHANGED` with `SHCNF_IDLIST` accepts null item pointers per Win32 docs.
        unsafe {
            SHChangeNotify(
                SHCNE_ASSOCCHANGED as i32,
                SHCNF_IDLIST,
                std::ptr::null(),
                std::ptr::null(),
            );
        }
    }

    #[allow(unsafe_code)]
    fn shell_execute_open(target: &str) -> bool {
        let op = wide("open");
        let file = wide(target);
        // SAFETY: `op` and `file` are NUL-terminated UTF-16 strings outliving the synchronous call.
        let ret = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        (ret as isize) > 32
    }

    fn has_user_choice(ext: &str) -> bool {
        let legacy_path = format!(
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{ext}\UserChoice"
        );
        let latest_path = format!(
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{ext}\UserChoiceLatest\ProgId"
        );
        for path in [legacy_path, latest_path] {
            if let Ok(key) = CURRENT_USER.open(&path)
                && key
                    .get_string("ProgId")
                    .is_ok_and(|prog_id| !prog_id.trim().is_empty())
            {
                return true;
            }
        }
        false
    }

    fn reg_err(path: &str, err: impl std::fmt::Display) -> super::DefaultEditorError {
        super::DefaultEditorError::RegistryWrite {
            detail: format!("{path}: {err}"),
        }
    }

    fn set_default_str(subkey: &str, value: &str) -> Result<(), super::DefaultEditorError> {
        let key = CURRENT_USER
            .create(subkey)
            .map_err(|e| reg_err(subkey, e))?;
        key.set_string("", value).map_err(|e| reg_err(subkey, e))
    }

    fn set_named_str(
        subkey: &str,
        name: &str,
        value: &str,
    ) -> Result<(), super::DefaultEditorError> {
        let key = CURRENT_USER
            .create(subkey)
            .map_err(|e| reg_err(subkey, e))?;
        key.set_string(name, value).map_err(|e| reg_err(subkey, e))
    }

    fn register_windows_hkcu(exe: &Path) -> Result<(), super::DefaultEditorError> {
        let clean_exe = strip_verbatim_prefix(exe);
        let exe_name = clean_exe
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
            .unwrap_or("mdx.exe");
        let cmd = windows_command_value(&clean_exe);
        let icon = windows_default_icon_value(&clean_exe);

        let prog_key = format!(r"Software\Classes\{PROG_ID}");
        set_default_str(&prog_key, "Markdown Document")?;
        set_named_str(&prog_key, "FriendlyTypeName", "Markdown Document")?;
        set_default_str(&format!(r"{prog_key}\DefaultIcon"), &icon)?;
        set_default_str(&format!(r"{prog_key}\shell\open\command"), &cmd)?;

        let app_key = format!(r"Software\Classes\Applications\{exe_name}");
        set_named_str(&app_key, "FriendlyAppName", "mdx")?;
        set_default_str(&format!(r"{app_key}\DefaultIcon"), &icon)?;
        for ext in MD_EXTENSIONS {
            set_named_str(&format!(r"{app_key}\SupportedTypes"), ext, "")?;
        }
        set_default_str(&format!(r"{app_key}\shell\open\command"), &cmd)?;

        for ext in MD_EXTENSIONS {
            set_named_str(
                &format!(r"Software\Classes\{ext}\OpenWithProgids"),
                PROG_ID,
                "",
            )?;
            if !has_user_choice(ext) {
                set_default_str(&format!(r"Software\Classes\{ext}"), PROG_ID)?;
            }
        }

        set_named_str(CAPABILITIES_SUBKEY, "ApplicationName", APP_REG_NAME)?;
        set_named_str(
            CAPABILITIES_SUBKEY,
            "ApplicationDescription",
            "Markdown editor and previewer",
        )?;
        let assoc_key = format!(r"{CAPABILITIES_SUBKEY}\FileAssociations");
        for ext in MD_EXTENSIONS {
            set_named_str(&assoc_key, ext, PROG_ID)?;
        }
        set_named_str(
            r"Software\RegisteredApplications",
            APP_REG_NAME,
            CAPABILITIES_SUBKEY,
        )?;

        notify_assoc_changed();
        Ok(())
    }

    fn open_windows_default_apps_settings() -> Result<(), super::DefaultEditorError> {
        if shell_execute_open("ms-settings:defaultapps?registeredAppUser=mdx") {
            return Ok(());
        }
        if shell_execute_open("ms-settings:defaultapps") {
            return Ok(());
        }
        Err(super::DefaultEditorError::OpenSystemSettings {
            detail: "unable to open Windows Default Apps settings".to_owned(),
        })
    }

    pub fn status() -> DefaultEditorStatus {
        let Ok(exe) = std::env::current_exe() else {
            return DefaultEditorStatus::NotDefault;
        };
        let Some(resolved) = query_assoc_executable(".md") else {
            return DefaultEditorStatus::NotDefault;
        };
        if paths_refer_to_same_exe(&resolved, &exe) {
            DefaultEditorStatus::Default
        } else {
            DefaultEditorStatus::NotDefault
        }
    }

    pub fn set_as_default() -> Result<SetDefaultOutcome, super::DefaultEditorError> {
        let exe =
            std::env::current_exe().map_err(|e| super::DefaultEditorError::ResolveExecutable {
                kind: Some(e.kind()),
                detail: format!("current_exe: {e}"),
            })?;
        register_windows_hkcu(&exe)?;
        if status() == DefaultEditorStatus::Default {
            return Ok(SetDefaultOutcome::SetImmediately);
        }
        open_windows_default_apps_settings()?;
        Ok(SetDefaultOutcome::OpenedSystemSettings)
    }
}

#[cfg(target_os = "linux")]
mod linux_impl {
    use std::io::ErrorKind;
    use std::path::PathBuf;
    use std::process::Command;

    use super::{
        DefaultEditorStatus, SetDefaultOutcome, linux_desktop_entry, linux_desktop_exec_matches,
    };

    const DESKTOP_FILE_NAME: &str = "mdx.desktop";

    fn desktop_file_path() -> Option<PathBuf> {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
            })
            .map(|data_dir| data_dir.join("applications").join(DESKTOP_FILE_NAME))
    }

    pub fn status() -> DefaultEditorStatus {
        let Ok(exe) = std::env::current_exe() else {
            return DefaultEditorStatus::NotDefault;
        };
        let output = match Command::new("xdg-mime")
            .args(["query", "default", "text/markdown"])
            .output()
        {
            Ok(out) => out,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                return DefaultEditorStatus::Unsupported;
            }
            Err(_) => return DefaultEditorStatus::NotDefault,
        };
        if !output.status.success() {
            return DefaultEditorStatus::NotDefault;
        }
        let default_desktop = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if default_desktop != DESKTOP_FILE_NAME {
            return DefaultEditorStatus::NotDefault;
        }
        let Some(path) = desktop_file_path() else {
            return DefaultEditorStatus::NotDefault;
        };
        let Ok(contents) = std::fs::read_to_string(&path) else {
            return DefaultEditorStatus::NotDefault;
        };
        if linux_desktop_exec_matches(&contents, &exe) {
            DefaultEditorStatus::Default
        } else {
            DefaultEditorStatus::NotDefault
        }
    }

    pub fn set_as_default() -> Result<SetDefaultOutcome, super::DefaultEditorError> {
        let exe =
            std::env::current_exe().map_err(|e| super::DefaultEditorError::ResolveExecutable {
                kind: Some(e.kind()),
                detail: format!("current_exe: {e}"),
            })?;
        let desktop_entry = linux_desktop_entry(&exe)?;
        let Some(desktop_path) = desktop_file_path() else {
            return Err(super::DefaultEditorError::DesktopDirectoryUnavailable);
        };
        if let Some(apps_dir) = desktop_path.parent() {
            std::fs::create_dir_all(apps_dir).map_err(|e| {
                super::DefaultEditorError::WriteDesktopEntry {
                    kind: e.kind(),
                    detail: format!("create desktop directory: {e}"),
                }
            })?;
            std::fs::write(&desktop_path, desktop_entry).map_err(|e| {
                super::DefaultEditorError::WriteDesktopEntry {
                    kind: e.kind(),
                    detail: format!("write desktop entry: {e}"),
                }
            })?;
            let status = match Command::new("xdg-mime")
                .args([
                    "default",
                    DESKTOP_FILE_NAME,
                    "text/markdown",
                    "text/x-markdown",
                ])
                .status()
            {
                Ok(status) => status,
                Err(err) if err.kind() == ErrorKind::NotFound => {
                    return Ok(SetDefaultOutcome::Unsupported);
                }
                Err(err) => {
                    return Err(super::DefaultEditorError::CommandFailed {
                        program: "xdg-mime",
                        detail: format!("xdg-mime: {err}"),
                    });
                }
            };
            if !status.success() {
                return Err(super::DefaultEditorError::CommandFailed {
                    program: "xdg-mime",
                    detail: format!("xdg-mime exited with status {status}"),
                });
            }
            let _ = Command::new("update-desktop-database")
                .arg(apps_dir)
                .status();
            Ok(SetDefaultOutcome::SetImmediately)
        } else {
            Err(super::DefaultEditorError::DesktopDirectoryUnavailable)
        }
    }
}

#[cfg(target_os = "macos")]
mod macos_impl {
    use std::sync::{Mutex, mpsc};
    use std::time::Duration;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSBundle, NSError, NSString, NSURL};
    use objc2_uniform_type_identifiers::UTType;

    use super::{DefaultEditorStatus, SetDefaultOutcome, macos_app_bundle_dir};

    const COMPLETION_TIMEOUT: Duration = Duration::from_secs(10);

    struct CurrentAppBundle {
        bundle_id: String,
        bundle_url: Retained<NSURL>,
    }

    fn current_app_bundle() -> Option<CurrentAppBundle> {
        let exe = std::env::current_exe().ok()?;
        macos_app_bundle_dir(&exe)?;
        let bundle = NSBundle::mainBundle();
        let bundle_id = bundle.bundleIdentifier()?.to_string();
        if bundle_id.trim().is_empty() {
            return None;
        }
        let bundle_url = bundle.bundleURL();
        Some(CurrentAppBundle {
            bundle_id,
            bundle_url,
        })
    }

    fn preferred_ut_type_for_ext(ext: &str) -> Option<Retained<UTType>> {
        let ext_ns = NSString::from_str(ext);
        let ut_type = UTType::typeWithFilenameExtension(&ext_ns)?;
        if ut_type.isDynamic() || ut_type.identifier().to_string().trim().is_empty() {
            None
        } else {
            Some(ut_type)
        }
    }

    fn markdown_fallback_ut_type() -> Option<Retained<UTType>> {
        let ident = NSString::from_str("net.daringfireball.markdown");
        UTType::typeWithIdentifier(&ident)
    }

    fn urls_refer_to_same_bundle(a: &NSURL, b: &NSURL) -> bool {
        let normalize = |url: &NSURL| -> Option<String> {
            let resolved = url
                .URLByResolvingSymlinksInPath()
                .or_else(|| url.URLByStandardizingPath());
            let target = resolved.as_deref().unwrap_or(url);
            target
                .path()
                .map(|p| p.to_string().trim_end_matches('/').to_owned())
        };
        match (normalize(a), normalize(b)) {
            (Some(pa), Some(pb)) => pa == pb,
            _ => false,
        }
    }

    #[allow(unsafe_code)]
    fn error_from_nserror(error: *mut NSError) -> Option<super::DefaultEditorError> {
        if error.is_null() {
            return None;
        }
        // SAFETY: `NSWorkspace` invokes the completion handler with either a null pointer
        // or a valid `NSError` pointer for the duration of the callback.
        let err = unsafe { &*error };
        Some(super::DefaultEditorError::LaunchServices {
            code: i32::try_from(err.code()).ok(),
            detail: err.localizedDescription().to_string(),
        })
    }

    fn set_default_for_content_type(
        workspace: &NSWorkspace,
        app_url: &NSURL,
        content_type: &UTType,
    ) -> Result<(), super::DefaultEditorError> {
        let (tx, rx) = mpsc::channel::<Result<(), super::DefaultEditorError>>();
        let sender = Mutex::new(Some(tx));
        let completion = RcBlock::new(move |error: *mut NSError| {
            let result = match error_from_nserror(error) {
                Some(err) => Err(err),
                None => Ok(()),
            };
            if let Ok(mut guard) = sender.lock()
                && let Some(tx) = guard.take()
            {
                let _ = tx.send(result);
            }
        });
        workspace.setDefaultApplicationAtURL_toOpenContentType_completionHandler(
            app_url,
            content_type,
            Some(&completion),
        );
        match rx.recv_timeout(COMPLETION_TIMEOUT) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err(super::DefaultEditorError::LaunchServices {
                    code: None,
                    detail: "timed out waiting for NSWorkspace default application update"
                        .to_owned(),
                })
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(super::DefaultEditorError::LaunchServices {
                    code: None,
                    detail: "NSWorkspace completion handler dropped without result".to_owned(),
                })
            }
        }
    }

    pub fn status() -> DefaultEditorStatus {
        let Some(current) = current_app_bundle() else {
            return DefaultEditorStatus::Unsupported;
        };
        let Some(target_type) = preferred_ut_type_for_ext("md").or_else(markdown_fallback_ut_type)
        else {
            return DefaultEditorStatus::NotDefault;
        };
        let workspace = NSWorkspace::sharedWorkspace();
        let Some(app_url) = workspace.URLForApplicationToOpenContentType(&target_type) else {
            return DefaultEditorStatus::NotDefault;
        };
        if let Some(handler_id) = NSBundle::bundleWithURL(&app_url)
            .and_then(|bundle| bundle.bundleIdentifier())
            .map(|id| id.to_string())
            .filter(|id| !id.trim().is_empty())
        {
            if handler_id.eq_ignore_ascii_case(&current.bundle_id) {
                return DefaultEditorStatus::Default;
            }
            return DefaultEditorStatus::NotDefault;
        }
        if urls_refer_to_same_bundle(&app_url, &current.bundle_url) {
            DefaultEditorStatus::Default
        } else {
            DefaultEditorStatus::NotDefault
        }
    }

    pub fn set_as_default() -> Result<SetDefaultOutcome, super::DefaultEditorError> {
        let Some(current) = current_app_bundle() else {
            return Ok(SetDefaultOutcome::Unsupported);
        };
        let mut targets: Vec<Retained<UTType>> = Vec::new();
        let push_unique = |targets: &mut Vec<Retained<UTType>>, candidate: Retained<UTType>| {
            let candidate_id = candidate.identifier().to_string();
            if !targets.iter().any(|t| {
                t.identifier()
                    .to_string()
                    .eq_ignore_ascii_case(&candidate_id)
            }) {
                targets.push(candidate);
            }
        };

        if let Some(ut_type) = preferred_ut_type_for_ext("md") {
            push_unique(&mut targets, ut_type);
        }
        if let Some(ut_type) = markdown_fallback_ut_type() {
            push_unique(&mut targets, ut_type);
        }
        if let Some(ut_type) = preferred_ut_type_for_ext("markdown") {
            push_unique(&mut targets, ut_type);
        }
        if targets.is_empty() {
            return Err(super::DefaultEditorError::LaunchServices {
                code: None,
                detail: "failed to resolve Markdown content type".to_owned(),
            });
        }

        let workspace = NSWorkspace::sharedWorkspace();
        for ut_type in &targets {
            set_default_for_content_type(&workspace, &current.bundle_url, ut_type)?;
        }
        Ok(SetDefaultOutcome::SetImmediately)
    }
}

#[cfg(target_os = "windows")]
fn platform_status() -> DefaultEditorStatus {
    windows_impl::status()
}

#[cfg(target_os = "windows")]
fn platform_set_as_default() -> Result<SetDefaultOutcome, DefaultEditorError> {
    windows_impl::set_as_default()
}

#[cfg(target_os = "linux")]
fn platform_status() -> DefaultEditorStatus {
    linux_impl::status()
}

#[cfg(target_os = "linux")]
fn platform_set_as_default() -> Result<SetDefaultOutcome, DefaultEditorError> {
    linux_impl::set_as_default()
}

#[cfg(target_os = "macos")]
fn platform_status() -> DefaultEditorStatus {
    macos_impl::status()
}

#[cfg(target_os = "macos")]
fn platform_set_as_default() -> Result<SetDefaultOutcome, DefaultEditorError> {
    macos_impl::set_as_default()
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn platform_status() -> DefaultEditorStatus {
    DefaultEditorStatus::Unsupported
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn platform_set_as_default() -> Result<SetDefaultOutcome, DefaultEditorError> {
    Ok(SetDefaultOutcome::Unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_verbatim_prefix_handles_regular_drive_and_unc_paths() {
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"C:\Apps\mdx.exe")),
            PathBuf::from(r"C:\Apps\mdx.exe")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\C:\Apps\mdx.exe")),
            PathBuf::from(r"C:\Apps\mdx.exe")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\UNC\server\share\mdx.exe")),
            PathBuf::from(r"\\server\share\mdx.exe")
        );
    }

    #[test]
    fn paths_refer_to_same_exe_handles_quotes_prefixes_and_mismatches() {
        assert!(paths_refer_to_same_exe(
            Path::new(r"\\?\C:\Tools\mdx.exe"),
            Path::new(r#""C:\Tools\mdx.exe""#)
        ));
        assert!(!paths_refer_to_same_exe(
            Path::new(r"C:\Tools\mdx.exe"),
            Path::new(r"D:\Other\mdx.exe")
        ));

        #[cfg(target_os = "windows")]
        assert!(paths_refer_to_same_exe(
            Path::new(r"C:\Tools\mdx.exe"),
            Path::new(r"c:/tools/MDX.EXE")
        ));
    }

    #[test]
    fn windows_command_and_icon_strip_verbatim_prefix() {
        let verbatim = Path::new(r"\\?\C:\Program Files\mdx\mdx.exe");
        assert_eq!(
            windows_command_value(verbatim),
            r#""C:\Program Files\mdx\mdx.exe" "%1""#
        );
        assert_eq!(
            windows_default_icon_value(verbatim),
            r#""C:\Program Files\mdx\mdx.exe",0"#
        );
    }

    #[test]
    fn linux_desktop_entry_escapes_exec_and_matches_executable() {
        let exe = Path::new(r#"/opt/my apps/bin/mdx"#);
        let entry = linux_desktop_entry(exe).expect("valid path should build desktop entry");
        assert!(entry.contains("MimeType=text/markdown;text/x-markdown;"));
        assert!(entry.contains(r#"Exec="/opt/my apps/bin/mdx" %F"#));
        assert!(linux_desktop_exec_matches(&entry, exe));
        assert!(!linux_desktop_exec_matches(
            &entry,
            Path::new("/usr/local/bin/mdx")
        ));

        let metachars = Path::new(r#"/opt/my "quoted" $app `v1` 100%\bin/mdx"#);
        let meta_entry = linux_desktop_entry(metachars)
            .expect("path with spaces and shell metacharacters should build desktop entry");
        assert!(meta_entry.contains(r#"Exec="/opt/my \"quoted\" \$app \`v1\` 100%%\\bin/mdx" %F"#));
        assert!(linux_desktop_exec_matches(&meta_entry, metachars));

        let unquoted = "[Desktop Entry]\nExec=/usr/bin/mdx %f\n";
        assert!(linux_desktop_exec_matches(
            unquoted,
            Path::new("/usr/bin/mdx")
        ));
    }

    #[test]
    fn linux_desktop_entry_rejects_control_characters() {
        for bad in [
            "/opt/mdx\nExec=/bin/sh",
            "/opt/mdx\rExec=/bin/sh",
            "/opt/mdx\0/bin/mdx",
            "/opt/mdx\t/bin/mdx",
            "/opt/mdx\x7f/bin/mdx",
            "/opt/mdx\u{0085}/bin/mdx",
        ] {
            let err = linux_desktop_entry(Path::new(bad))
                .expect_err("control characters in executable path should be rejected");
            assert!(
                matches!(err, DefaultEditorError::InvalidExecutablePath { ref detail } if detail.contains("control characters")),
                "unexpected error for {bad:?}: {err:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn linux_desktop_entry_rejects_non_utf8_path() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let non_utf8 = Path::new(OsStr::from_bytes(b"/opt/\xff/mdx"));
        let err = linux_desktop_entry(non_utf8)
            .expect_err("non-UTF-8 executable path should be rejected");
        assert!(
            matches!(err, DefaultEditorError::InvalidExecutablePath { ref detail } if detail.contains("UTF-8")),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn macos_app_bundle_dir_recognizes_bundle_and_rejects_bare_binary() {
        assert_eq!(
            macos_app_bundle_dir(Path::new("/Applications/mdx.app/Contents/MacOS/mdx")),
            Some(PathBuf::from("/Applications/mdx.app"))
        );
        assert_eq!(macos_app_bundle_dir(Path::new("/tmp/mdx")), None);
        assert_eq!(
            macos_app_bundle_dir(Path::new("/tmp/Contents/MacOS/mdx")),
            None
        );
    }
}
