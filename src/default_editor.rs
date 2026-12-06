use std::path::{Path, PathBuf};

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
    OpenedSystemSettings,
    Unsupported,
}

pub trait DefaultEditorBackend: Send + Sync {
    fn status(&self) -> DefaultEditorStatus;
    fn set_as_default(&self) -> Result<SetDefaultOutcome, String>;
}

pub struct SystemDefaultEditorBackend;

pub struct NoopDefaultEditorBackend;

impl DefaultEditorBackend for NoopDefaultEditorBackend {
    fn status(&self) -> DefaultEditorStatus {
        DefaultEditorStatus::NotDefault
    }

    fn set_as_default(&self) -> Result<SetDefaultOutcome, String> {
        Ok(SetDefaultOutcome::Unsupported)
    }
}

impl DefaultEditorBackend for SystemDefaultEditorBackend {
    fn status(&self) -> DefaultEditorStatus {
        platform_status()
    }

    fn set_as_default(&self) -> Result<SetDefaultOutcome, String> {
        platform_set_as_default()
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

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn windows_command_value(exe: &Path) -> String {
    format!("\"{}\" \"%1\"", strip_verbatim_prefix(exe).display())
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn windows_default_icon_value(exe: &Path) -> String {
    format!("\"{}\",0", strip_verbatim_prefix(exe).display())
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn escape_desktop_exec_arg(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' | '"' | '$' | '`' => {
                out.push('\\');
                out.push(ch);
            }
            '%' => out.push_str("%%"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub(crate) fn linux_desktop_entry(exe: &Path) -> String {
    let exec = escape_desktop_exec_arg(&exe.to_string_lossy());
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=mdx\n\
         Exec={exec} %F\n\
         MimeType=text/markdown;text/x-markdown;\n\
         NoDisplay=false\n\
         Terminal=false\n\
         Categories=Utility;TextEditor;\n"
    )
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

    fn reg_err(path: &str, err: impl std::fmt::Display) -> String {
        format!("{path}: {err}")
    }

    fn set_default_str(subkey: &str, value: &str) -> Result<(), String> {
        let key = CURRENT_USER
            .create(subkey)
            .map_err(|e| reg_err(subkey, e))?;
        key.set_string("", value).map_err(|e| reg_err(subkey, e))
    }

    fn set_named_str(subkey: &str, name: &str, value: &str) -> Result<(), String> {
        let key = CURRENT_USER
            .create(subkey)
            .map_err(|e| reg_err(subkey, e))?;
        key.set_string(name, value).map_err(|e| reg_err(subkey, e))
    }

    fn register_windows_hkcu(exe: &Path) -> Result<(), String> {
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

    fn open_windows_default_apps_settings() -> Result<(), String> {
        if shell_execute_open("ms-settings:defaultapps?registeredAppUser=mdx") {
            return Ok(());
        }
        if shell_execute_open("ms-settings:defaultapps") {
            return Ok(());
        }
        Err("unable to open Windows Default Apps settings".to_owned())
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

    pub fn set_as_default() -> Result<SetDefaultOutcome, String> {
        let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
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

    pub fn set_as_default() -> Result<SetDefaultOutcome, String> {
        let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
        let Some(desktop_path) = desktop_file_path() else {
            return Err("unable to determine XDG applications directory".to_owned());
        };
        if let Some(apps_dir) = desktop_path.parent() {
            std::fs::create_dir_all(apps_dir)
                .map_err(|e| format!("create desktop directory: {e}"))?;
            std::fs::write(&desktop_path, linux_desktop_entry(&exe))
                .map_err(|e| format!("write desktop entry: {e}"))?;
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
                Err(err) => return Err(format!("xdg-mime: {err}")),
            };
            if !status.success() {
                return Err(format!("xdg-mime exited with status {status}"));
            }
            let _ = Command::new("update-desktop-database")
                .arg(apps_dir)
                .status();
            Ok(SetDefaultOutcome::SetImmediately)
        } else {
            Err("invalid desktop file path".to_owned())
        }
    }
}

#[cfg(target_os = "windows")]
fn platform_status() -> DefaultEditorStatus {
    windows_impl::status()
}

#[cfg(target_os = "windows")]
fn platform_set_as_default() -> Result<SetDefaultOutcome, String> {
    windows_impl::set_as_default()
}

#[cfg(target_os = "linux")]
fn platform_status() -> DefaultEditorStatus {
    linux_impl::status()
}

#[cfg(target_os = "linux")]
fn platform_set_as_default() -> Result<SetDefaultOutcome, String> {
    linux_impl::set_as_default()
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn platform_status() -> DefaultEditorStatus {
    DefaultEditorStatus::Unsupported
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn platform_set_as_default() -> Result<SetDefaultOutcome, String> {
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
        let entry = linux_desktop_entry(exe);
        assert!(entry.contains("MimeType=text/markdown;text/x-markdown;"));
        assert!(entry.contains(r#"Exec="/opt/my apps/bin/mdx" %F"#));
        assert!(linux_desktop_exec_matches(&entry, exe));
        assert!(!linux_desktop_exec_matches(
            &entry,
            Path::new("/usr/local/bin/mdx")
        ));

        let unquoted = "[Desktop Entry]\nExec=/usr/bin/mdx %f\n";
        assert!(linux_desktop_exec_matches(
            unquoted,
            Path::new("/usr/bin/mdx")
        ));
    }
}
