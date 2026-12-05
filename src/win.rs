use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::MAX_PATH;
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetVolumeInformationW, GetVolumePathNameW,
};

use crate::sanitize::extended_path;
use windows::Win32::UI::Shell::{IsUserAnAdmin, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::PCWSTR;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn quote_arg_wide(arg: &std::ffi::OsStr) -> Vec<u16> {
    const BACKSLASH: u16 = b'\\' as u16;
    const QUOTE: u16 = b'"' as u16;

    let mut out = Vec::with_capacity(arg.len() + 2);
    out.push(QUOTE);
    let mut backslashes = 0usize;
    for unit in arg.encode_wide() {
        match unit {
            BACKSLASH => backslashes += 1,
            QUOTE => {
                out.extend(std::iter::repeat_n(BACKSLASH, backslashes * 2 + 1));
                out.push(QUOTE);
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n(BACKSLASH, backslashes));
                out.push(unit);
                backslashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat_n(BACKSLASH, backslashes * 2));
    out.push(QUOTE);
    out
}

pub fn is_admin() -> bool {
    unsafe { IsUserAnAdmin().as_bool() }
}

pub fn suspicious_ext4_drivers() -> Vec<String> {
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let drivers = root.join("System32").join("drivers");
    let mut out = Vec::new();

    if let Ok(entries) = std::fs::read_dir(drivers) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name.ends_with(".sys")
                && (name.contains("ext2")
                    || name.contains("ext4")
                    || name.contains("paragon")
                    || name.contains("diskint"))
            {
                out.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
    }

    out.sort();
    out
}

pub fn volume_fs_name(path: &Path) -> Option<String> {
    let path = extended_path(path);
    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut root = [0u16; 261];
    unsafe {
        GetVolumePathNameW(PCWSTR(wide_path.as_ptr()), &mut root).ok()?;
    }
    let mut fs_name = [0u16; MAX_PATH as usize];
    unsafe {
        GetVolumeInformationW(
            PCWSTR(root.as_ptr()),
            None,
            None,
            None,
            None,
            Some(&mut fs_name),
        )
        .ok()?;
    }
    let len = fs_name.iter().position(|&c| c == 0).unwrap_or(0);
    Some(String::from_utf16_lossy(&fs_name[..len]))
}

pub fn destination_is_ext(path: &Path) -> bool {
    volume_fs_name(path).is_some_and(|name| {
        let name = name.to_lowercase();
        name.starts_with("ext2")
            || name.starts_with("ext3")
            || name.starts_with("ext4")
            || name.contains("ext2fsd")
            || name.contains("extfs")
            || name.contains("paragon")
            || name.contains("fuse")
            || name.contains("winfsp")
            || name.contains("dokan")
    })
}

pub fn destination_is_wsl(path: &Path) -> bool {
    let text = path.to_string_lossy().to_lowercase();
    text.starts_with(r"\\wsl$\")
        || text.starts_with(r"\\wsl.localhost\")
        || text.starts_with(r"\\?\unc\wsl$\")
        || text.starts_with(r"\\?\unc\wsl.localhost\")
}

pub fn free_disk_space(path: &Path) -> Option<u64> {
    let path = extended_path(path);
    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut available = 0u64;
    let result = unsafe {
        GetDiskFreeSpaceExW(PCWSTR(wide_path.as_ptr()), Some(&mut available), None, None)
    };
    if result.is_ok() {
        Some(available)
    } else {
        None
    }
}

pub fn relaunch_elevated() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe_wide: Vec<u16> = exe
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let operation = wide("runas");
    let mut parameters: Vec<u16> = Vec::new();
    for (index, arg) in std::env::args_os().skip(1).enumerate() {
        if index > 0 {
            parameters.push(b' ' as u16);
        }
        parameters.extend(quote_arg_wide(&arg));
    }
    parameters.push(0);
    let empty = wide("");

    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(operation.as_ptr()),
            PCWSTR(exe_wide.as_ptr()),
            PCWSTR(parameters.as_ptr()),
            PCWSTR(empty.as_ptr()),
            SW_SHOWNORMAL,
        )
    };

    if result.0 as isize <= 32 {
        Err("Не удалось запросить повышение прав (UAC)".to_string())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::quote_arg_wide;
    use std::ffi::OsStr;

    fn quote(arg: &str) -> String {
        String::from_utf16_lossy(&quote_arg_wide(OsStr::new(arg)))
    }

    #[test]
    fn elevates_arguments_verbatim() {
        assert_eq!(quote(""), "\"\"");
        assert_eq!(quote("plain"), "\"plain\"");

        assert_eq!(quote(r"C:\dir\"), r#""C:\dir\\""#);

        assert_eq!(quote("a\"b"), r#""a\"b""#);
        assert_eq!(quote(r"C:\Program Files\x"), r#""C:\Program Files\x""#);
    }

    #[test]
    fn volume_probe_reads_a_real_volume() {
        let name = super::volume_fs_name(&std::env::temp_dir());
        assert!(name.as_deref().is_some_and(|n| !n.is_empty()));
    }

    #[test]
    fn wsl_destinations_are_detected() {
        use std::path::Path;
        assert!(super::destination_is_wsl(Path::new(r"\\wsl$\Ubuntu\home")));
        assert!(super::destination_is_wsl(Path::new(
            r"\\WSL.LOCALHOST\Ubuntu\home"
        )));
        assert!(!super::destination_is_wsl(Path::new(r"C:\Temp")));
    }
}
