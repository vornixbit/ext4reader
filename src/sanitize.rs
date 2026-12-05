use std::collections::HashSet;
use std::path::{Path, PathBuf};

fn is_invalid(c: char) -> bool {
    matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (c as u32) < 0x20
}

fn is_reserved(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn trim_tail(s: &mut String) {
    while s.ends_with(' ') || s.ends_with('.') {
        s.pop();
    }
}

pub fn sanitize_bytes(name: &[u8]) -> String {
    sanitize_component(&escape_invalid_utf8(name))
}

fn escape_invalid_utf8(bytes: &[u8]) -> String {
    let mut out = String::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(valid) => {
                out.push_str(&valid.replace('%', "%25"));
                break;
            }
            Err(err) => {
                let valid = err.valid_up_to();
                if valid > 0
                    && let Ok(text) = std::str::from_utf8(&rest[..valid])
                {
                    out.push_str(&text.replace('%', "%25"));
                }
                let bad = err.error_len().unwrap_or(1);
                for byte in &rest[valid..valid + bad] {
                    out.push_str(&format!("%{byte:02X}"));
                }
                rest = &rest[valid + bad..];
            }
        }
    }
    out
}

pub fn display_name(bytes: &[u8]) -> String {
    escape_invalid_utf8(bytes)
}

pub fn display_path(bytes: &[u8]) -> String {
    bytes
        .split(|byte| *byte == b'/')
        .map(display_name)
        .collect::<Vec<_>>()
        .join("/")
}

pub fn display_bytes(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

pub fn sanitize_component(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| if is_invalid(c) { '_' } else { c })
        .collect();

    trim_tail(&mut out);
    if out.is_empty() || out == "." || out == ".." {
        out.push('_');
    }

    let stem = out.split('.').next().unwrap_or("");
    if is_reserved(stem) {
        out.insert(0, '_');
    }

    if out.len() > 255 {
        let cut = out.floor_char_boundary(255);
        out.truncate(cut);
        trim_tail(&mut out);
        if out.is_empty() {
            out.push('_');
        }
    }

    out
}

pub fn unique_name(parent: &Path, name: &str, used: &mut HashSet<String>) -> String {
    let base = sanitize_component(name);
    let mut candidate = base.clone();
    let mut counter = 2u32;

    loop {
        let key = candidate.to_lowercase();
        let full = extended_path(&parent.join(&candidate));
        if !used.contains(&key) && !full.exists() {
            used.insert(key);
            return candidate;
        }

        let path = Path::new(&base);
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(&base);
        let ext = path.extension().and_then(|s| s.to_str());
        let suffix = format!(" ({counter})");
        let ext_part = match ext {
            Some(ext) if !ext.is_empty() => format!(".{ext}"),
            _ => String::new(),
        };

        let max_stem = 255usize.saturating_sub(suffix.len() + ext_part.len());
        let stem = if stem.len() > max_stem {
            &stem[..stem.floor_char_boundary(max_stem)]
        } else {
            stem
        };
        candidate = format!("{stem}{suffix}{ext_part}");
        counter = counter.saturating_add(1);
        if counter > 100_000 {
            let key = candidate.to_lowercase();
            used.insert(key);
            return candidate;
        }
    }
}

pub fn extended_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if text.len() >= 240 && path.is_absolute() && !text.starts_with(r"\\?\") {
        if let Some(rest) = text.strip_prefix(r"\\") {
            PathBuf::from(format!(r"\\?\UNC\{rest}"))
        } else {
            PathBuf::from(format!(r"\\?\{text}"))
        }
    } else {
        path.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_chars_are_replaced() {
        assert_eq!(sanitize_component("a:b*c?.txt"), "a_b_c_.txt");

        assert_eq!(sanitize_component("  name. "), "  name");
    }

    #[test]
    fn reserved_names_are_prefixed() {
        assert_eq!(sanitize_component("CON"), "_CON");
        assert_eq!(sanitize_component("nul.txt"), "_nul.txt");
    }

    #[test]
    fn unique_names_get_suffixes() {
        let mut used = HashSet::new();
        let dir = Path::new(r"C:\__ext4reader_test_missing__");
        assert_eq!(unique_name(dir, "readme.txt", &mut used), "readme.txt");
        assert_eq!(unique_name(dir, "README.txt", &mut used), "README (2).txt");
    }

    #[test]
    fn collision_suffix_respects_255_bytes() {
        let mut used = HashSet::new();
        let dir = Path::new(r"C:\__ext4reader_test_missing__");
        let name = "a".repeat(255);
        let first = unique_name(dir, &name, &mut used);
        let second = unique_name(dir, &name, &mut used);
        assert!(first.len() <= 255);
        assert!(second.len() <= 255);
        assert!(second.contains("(2)"));
    }

    #[test]
    fn invalid_utf8_bytes_are_escaped() {
        assert_eq!(sanitize_bytes(&[0xFF, b'a']), "%FFa");
        assert_eq!(sanitize_bytes(b"normal.txt"), "normal.txt");
    }

    #[test]
    fn percent_escape_does_not_collide() {
        assert_eq!(sanitize_bytes(b"%FF"), "%25FF");
        assert_eq!(sanitize_bytes(&[0xFF]), "%FF");
        assert_ne!(sanitize_bytes(b"%FF"), sanitize_bytes(&[0xFF]));
    }

    #[test]
    fn valid_utf8_bytes_are_preserved() {
        let name = "файл.txt";
        assert_eq!(sanitize_bytes(name.as_bytes()), name);
    }

    #[test]
    fn long_paths_get_extended_prefix() {
        let long = PathBuf::from(format!(r"C:\{}", "a".repeat(300)));
        assert!(extended_path(&long).to_string_lossy().starts_with(r"\\?\"));
    }

    #[test]
    fn unc_paths_use_unc_prefix() {
        let long = PathBuf::from(format!(r"\\server\share\{}", "a".repeat(300)));
        let text = extended_path(&long).to_string_lossy().into_owned();
        assert!(text.starts_with(r"\\?\UNC\server\share"));
    }
}
