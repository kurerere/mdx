use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return;
    }

    let Some(rc_exe) = find_rc_exe() else {
        println!("cargo:warning=rc.exe not found; skipping Windows exe icon embedding");
        return;
    };

    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let ico_path = manifest_dir.join("assets").join("icon.ico");
    if !ico_path.is_file() {
        println!("cargo:warning=assets/icon.ico not found; skipping Windows exe icon embedding");
        return;
    }

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let rc_path = out_dir.join("mdx.rc");
    let res_path = out_dir.join("mdx.res");

    let ico_escaped = ico_path.to_string_lossy().replace('\\', "/");
    let rc_content = format!("1 ICON \"{ico_escaped}\"\n");
    fs::write(&rc_path, rc_content).expect("write mdx.rc");

    let status = Command::new(&rc_exe)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .status()
        .expect("invoke rc.exe");

    if !status.success() {
        panic!("rc.exe failed with status {status}");
    }

    println!("cargo:rustc-link-arg-bin=mdx={}", res_path.display());
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let arch_dir = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "x64",
        Ok("aarch64") => "arm64",
        Ok("x86") => "x86",
        _ => return None,
    };

    let kits_roots = [
        env::var_os("WindowsSdkDir").map(PathBuf::from),
        Some(PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10")),
        Some(PathBuf::from(r"C:\Program Files\Windows Kits\10")),
    ];

    for root in kits_roots.into_iter().flatten() {
        let bin_dir = root.join("bin");
        if let Some(found) = latest_rc_in_bin(&bin_dir, arch_dir) {
            return Some(found);
        }
    }

    None
}

fn latest_rc_in_bin(bin_dir: &Path, arch_dir: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(bin_dir).ok()?;
    let mut versions: Vec<(Vec<u64>, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if !path.is_dir() {
                return None;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let parts: Vec<u64> = name
                .split('.')
                .map(|part| part.parse::<u64>().ok())
                .collect::<Option<Vec<_>>>()?;
            let rc = path.join(arch_dir).join("rc.exe");
            rc.is_file().then_some((parts, rc))
        })
        .collect();

    versions.sort_by(|a, b| b.0.cmp(&a.0));
    versions.into_iter().next().map(|(_, path)| path)
}
