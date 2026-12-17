//! Platform services with portable fallbacks.
pub fn on_main_thread() -> bool {
    #[cfg(target_os = "macos")]
    {
        objc2::MainThreadMarker::new().is_some()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}
pub fn system_dark() -> bool {
    #[cfg(target_os = "macos")]
    {
        crate::macos::dark()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}
pub fn drain_pool<R>(f: impl FnOnce() -> R) -> R {
    #[cfg(target_os = "macos")]
    {
        objc2::rc::autoreleasepool(|_| f())
    }
    #[cfg(not(target_os = "macos"))]
    {
        f()
    }
}
pub fn reduced_motion() -> bool {
    #[cfg(target_os = "macos")]
    {
        objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
    }
    #[cfg(target_os = "linux")]
    {
        if std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "enable-animations"])
            .output()
            .is_ok_and(|o| {
                o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "false"
            })
        {
            return true;
        }
        let path = std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|p| std::path::PathBuf::from(p).join(".config"))
            });
        path.and_then(|p| std::fs::read_to_string(p.join("kdeglobals")).ok())
            .is_some_and(|text| kde_animations_off(&text))
    }
    #[cfg(target_os = "windows")]
    {
        #[link(name = "user32")]
        extern "system" {
            fn SystemParametersInfoW(action: u32, param: u32, value: *mut i32, flags: u32) -> i32;
        }
        let mut on = 0;
        unsafe { SystemParametersInfoW(0x1042, 0, &mut on, 0) != 0 && on == 0 }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        false
    }
}
/// Save with exclusive creation and Go's `name (n).ext` collision behavior.
pub fn save_to_downloads(name: &str, data: &[u8]) -> std::io::Result<std::path::PathBuf> {
    use std::{
        io::Write,
        path::{Path, PathBuf},
    };
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "home directory unavailable")
        })?;
    let dir = PathBuf::from(home).join("Downloads");
    let normalized = name.replace('\\', "/");
    let base = Path::new(&normalized)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty() && *s != ".")
        .unwrap_or("download");
    let dot = base.rfind('.').unwrap_or(base.len());
    let (stem, ext) = base.split_at(dot);
    let mut path = dir.join(base);
    let mut n = 1;
    loop {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut f) => {
                f.write_all(data)?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                path = dir.join(format!("{stem} ({n}){ext}"));
                n += 1;
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(any(target_os = "linux", test))]
fn kde_animations_off(text: &str) -> bool {
    let mut section = "";
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line;
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            if section == "[KDE]" && key.trim() == "AnimationDurationFactor" {
                return value.trim() == "0";
            }
        }
    }
    false
}
pub fn quit_allowed(sender: &str) -> bool {
    sender != "linkd"
}

pub fn clipboard_text() -> String {
    #[cfg(target_os = "macos")]
    {
        crate::macos::clipboard_text()
    }
    #[cfg(not(target_os = "macos"))]
    {
        String::new()
    }
}

pub fn set_clipboard_text(text: &str) {
    #[cfg(target_os = "macos")]
    {
        crate::macos::set_clipboard_text(text);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = text;
    }
}

pub fn open_url(url: &str) -> Result<(), String> {
    if !caution_proto::openable_url(url) {
        return Err("unsupported url scheme".into());
    }
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(url);
        c
    };
    #[cfg(target_os = "linux")]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(url);
        c
    };
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "start", "", url]);
        c
    };
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        return Err("unsupported".into());
    }
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    {
        cmd.spawn().map_err(|e| e.to_string())?;
        Ok(())
    }
}
#[cfg(test)]
mod motion_tests {
    use super::*;
    #[test]
    fn kde_setting() {
        assert!(kde_animations_off("[KDE]\nAnimationDurationFactor = 0"));
        assert!(!kde_animations_off("[Other]\nAnimationDurationFactor=0"));
    }
    #[test]
    fn quit_filter() {
        assert!(!quit_allowed("linkd"));
        assert!(quit_allowed("Finder"));
    }
}
