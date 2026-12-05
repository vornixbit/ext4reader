use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use std::os::windows::fs::FileTimesExt;

use ext4_view::{Ext4, FileType, Metadata, Timestamp};

use crate::model::{Progress, Summary};
use crate::sanitize::{display_path, extended_path, sanitize_bytes, unique_name};

const CHUNK: usize = 1024 * 1024;

const WRITE_BUF: usize = 256 * 1024;
const MAX_DEPTH: u32 = 64;

struct CopyState<'a> {
    cancel: &'a AtomicBool,
    progress: &'a mut dyn FnMut(Progress),
    summary: &'a mut Summary,
    read_buf: &'a mut [u8],
}

pub fn extract_paths(
    fs: &Ext4,
    sources: &[Vec<u8>],
    dest: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
    summary: &mut Summary,
) -> Result<(), String> {
    let dest_for_create = extended_path(dest);
    fs::create_dir_all(&dest_for_create)
        .map_err(|e| format!("Не удалось создать {}: {e}", dest.display()))?;
    let mut read_buf = vec![0u8; CHUNK];
    let mut state = CopyState {
        cancel,
        progress,
        summary,
        read_buf: &mut read_buf,
    };

    for source in sources {
        if state.cancel.load(Ordering::Relaxed) {
            state.summary.canceled = true;
            return Ok(());
        }
        let source = normalize_path(source);

        let meta = match fs.metadata(source) {
            Ok(m) => m,
            Err(e) => {
                state
                    .summary
                    .add_error(format!("{}: {e}", display_path(source)));
                continue;
            }
        };

        let name_bytes = basename_bytes(source);
        let name = sanitize_bytes(name_bytes);
        match meta.file_type() {
            FileType::Directory => {
                if name_bytes.is_empty() {
                    copy_dir_contents(fs, &mut state, source, dest, 0)?;
                } else {
                    let mut used = HashSet::new();
                    let dir_name = unique_name(dest, &name, &mut used);
                    let target = extended_path(&dest.join(dir_name));
                    fs::create_dir_all(&target)
                        .map_err(|e| format!("Не удалось создать {}: {e}", target.display()))?;
                    copy_dir_contents(fs, &mut state, source, &target, 0)?;
                    apply_times_dir(&target, &meta);
                }
            }
            FileType::Regular => {
                let mut used = HashSet::new();
                let file_name = unique_name(dest, &name, &mut used);
                let target = dest.join(file_name);
                copy_file(fs, &mut state, source, &target, &meta);
            }
            _ => {
                state.summary.add_skipped(format!(
                    "{} ({:?})",
                    display_path(source),
                    meta.file_type()
                ));
            }
        }
    }

    Ok(())
}

pub fn extract_directory_contents(
    fs: &Ext4,
    source_dir: &[u8],
    dest: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
    summary: &mut Summary,
) -> Result<(), String> {
    let source_dir = normalize_path(source_dir);
    let dest_for_create = extended_path(dest);
    fs::create_dir_all(&dest_for_create)
        .map_err(|e| format!("Не удалось создать {}: {e}", dest.display()))?;
    let mut read_buf = vec![0u8; CHUNK];
    let mut state = CopyState {
        cancel,
        progress,
        summary,
        read_buf: &mut read_buf,
    };
    copy_dir_contents(fs, &mut state, source_dir, dest, 0)
}

fn normalize_path(path: &[u8]) -> &[u8] {
    if path.is_empty() {
        return b"/";
    }
    let mut end = path.len();
    while end > 1 && path[end - 1] == b'/' {
        end -= 1;
    }
    &path[..end]
}

fn basename_bytes(path: &[u8]) -> &[u8] {
    match path.iter().rposition(|b| *b == b'/') {
        Some(index) => &path[index + 1..],
        None => path,
    }
}

fn join_ext4_bytes(parent: &[u8], name: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(parent.len() + 1 + name.len());
    out.extend_from_slice(parent);
    if !out.ends_with(b"/") {
        out.push(b'/');
    }
    out.extend_from_slice(name);
    out
}

fn copy_dir_contents(
    fs: &Ext4,
    state: &mut CopyState<'_>,
    src_dir: &[u8],
    dest_dir: &Path,
    depth: u32,
) -> Result<(), String> {
    let src_dir_display = display_path(src_dir);
    if depth > MAX_DEPTH {
        state
            .summary
            .add_error(format!("{src_dir_display}: превышена глубина вложенности"));
        return Ok(());
    }

    let read_dir = match fs.read_dir(src_dir) {
        Ok(rd) => rd,
        Err(e) => {
            state.summary.add_error(format!("{src_dir_display}: {e}"));
            return Ok(());
        }
    };

    let mut used = HashSet::new();
    for entry in read_dir {
        if state.cancel.load(Ordering::Relaxed) {
            state.summary.canceled = true;
            return Ok(());
        }
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                state.summary.add_error(format!("{src_dir_display}: {e}"));
                continue;
            }
        };

        let file_name = entry.file_name();
        let name_bytes = file_name.as_ref();

        if name_bytes == b"." || name_bytes == b".." {
            continue;
        }
        let name = sanitize_bytes(name_bytes);
        let src_path = join_ext4_bytes(src_dir, name_bytes);
        let file_type = match entry.file_type() {
            Ok(t) => t,
            Err(e) => {
                state
                    .summary
                    .add_error(format!("{}: {e}", display_path(&src_path)));
                continue;
            }
        };

        match file_type {
            FileType::Directory => {
                let dir_name = unique_name(dest_dir, &name, &mut used);
                let target = extended_path(&dest_dir.join(dir_name));
                if let Err(e) = fs::create_dir_all(&target) {
                    state
                        .summary
                        .add_error(format!("{}: {e}", target.display()));
                    continue;
                }
                copy_dir_contents(fs, state, &src_path, &target, depth + 1)?;
                if let Ok(meta) = entry.metadata() {
                    apply_times_dir(&target, &meta);
                }
            }
            FileType::Regular => {
                let meta = match entry.metadata() {
                    Ok(m) => m,
                    Err(e) => {
                        state
                            .summary
                            .add_error(format!("{}: {e}", display_path(&src_path)));
                        continue;
                    }
                };
                let file_name = unique_name(dest_dir, &name, &mut used);
                let target = dest_dir.join(file_name);
                copy_file(fs, state, &src_path, &target, &meta);
            }
            _ => {
                state
                    .summary
                    .add_skipped(format!("{} ({file_type:?})", display_path(&src_path)));
            }
        }
    }

    Ok(())
}

fn copy_file(
    fs: &Ext4,
    state: &mut CopyState<'_>,
    src_path: &[u8],
    target: &Path,
    meta: &Metadata,
) {
    let src_display = display_path(src_path);
    let mut input = match fs.open(src_path) {
        Ok(f) => f,
        Err(e) => {
            state.summary.add_error(format!("{src_display}: {e}"));
            return;
        }
    };

    let target = extended_path(target);
    let part = part_path(&target);
    let mut output = match File::create(&part) {
        Ok(f) => BufWriter::with_capacity(WRITE_BUF, f),
        Err(e) => {
            state.summary.add_error(format!("{}: {e}", part.display()));
            return;
        }
    };

    let mut file_bytes = 0u64;
    let mut reported_bytes = 0u64;
    loop {
        if state.cancel.load(Ordering::Relaxed) {
            state.summary.canceled = true;
            drop(output);
            let _ = fs::remove_file(&part);
            return;
        }

        let n = match input.read(state.read_buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                state.summary.add_error(format!("{src_display}: {e}"));
                drop(output);
                let _ = fs::remove_file(&part);
                return;
            }
        };

        if let Err(e) = output.write_all(&state.read_buf[..n]) {
            state.summary.add_error(format!("{}: {e}", part.display()));
            drop(output);
            let _ = fs::remove_file(&part);
            return;
        }

        file_bytes += n as u64;
        if file_bytes - reported_bytes >= CHUNK as u64 {
            reported_bytes = file_bytes;
            (state.progress)(Progress {
                files: state.summary.copied_files,
                bytes: state.summary.copied_bytes + file_bytes,
                current: src_display.clone(),
            });
        }
    }

    if let Err(e) = output.flush() {
        state.summary.add_error(format!("{}: {e}", part.display()));
        drop(output);
        let _ = fs::remove_file(&part);
        return;
    }
    drop(output);

    if state.cancel.load(Ordering::Relaxed) {
        state.summary.canceled = true;
        let _ = fs::remove_file(&part);
        return;
    }

    if let Err(e) = fs::rename(&part, &target) {
        state
            .summary
            .add_error(format!("{}: {e}", target.display()));
        let _ = fs::remove_file(&part);
        return;
    }

    apply_times_file(&target, meta);
    state.summary.copied_bytes += file_bytes;
    state.summary.copied_files += 1;
    (state.progress)(Progress {
        files: state.summary.copied_files,
        bytes: state.summary.copied_bytes,
        current: target.display().to_string(),
    });
}

fn part_path(target: &Path) -> PathBuf {
    let mut s = target.as_os_str().to_os_string();
    s.push(".part");
    PathBuf::from(s)
}

fn to_system_time(ts: Timestamp) -> Option<SystemTime> {
    let seconds = ts.seconds();
    let nanos = ts.nanoseconds();
    if seconds >= 0 {
        UNIX_EPOCH.checked_add(Duration::new(seconds as u64, nanos))
    } else {
        let abs = seconds.unsigned_abs();
        UNIX_EPOCH
            .checked_sub(Duration::new(abs, 0))?
            .checked_add(Duration::from_nanos(u64::from(nanos)))
    }
}

fn file_times(meta: &Metadata) -> fs::FileTimes {
    let mut times = fs::FileTimes::new();
    if let Some(t) = to_system_time(meta.accessed()) {
        times = times.set_accessed(t);
    }
    if let Some(t) = to_system_time(meta.modified()) {
        times = times.set_modified(t);
    }
    #[cfg(windows)]
    if let Some(t) = meta.created().and_then(to_system_time) {
        times = times.set_created(t);
    }
    times
}

fn apply_times_file(path: &Path, meta: &Metadata) {
    let _ = fs::set_times(extended_path(path), file_times(meta));
}

fn apply_times_dir(path: &Path, meta: &Metadata) {
    let _ = fs::set_times(extended_path(path), file_times(meta));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_paths_are_split_correctly() {
        assert_eq!(basename_bytes(b"/etc/default"), b"default");
        assert_eq!(basename_bytes(b"/"), b"");
        assert_eq!(join_ext4_bytes(b"/", b"etc"), b"/etc");
        assert_eq!(join_ext4_bytes(b"/etc", b"default"), b"/etc/default");
        assert_eq!(normalize_path(b"/etc/"), b"/etc");
        assert_eq!(normalize_path(b"/"), b"/");
    }
}
