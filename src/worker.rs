use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use crossbeam_channel::{Receiver, Sender, bounded};
use ext4_view::Ext4;

use crate::extract::{extract_directory_contents, extract_paths};
use crate::model::{Entry, FsInfo, PartitionInfo, Progress, Summary, format_size, format_time};
use crate::partition::detect_partitions;
use crate::source::{
    DeviceReader, FileReader, PartitionReader, check_supported, describe_open_error,
    read_superblock,
};

const MAX_ENTRIES: usize = 50_000;

#[derive(Debug)]
pub enum Command {
    ListDisks,
    OpenImage(PathBuf),
    OpenDevice(u32),
    Mount(usize),
    ListDir(Vec<u8>),
    Extract {
        sources: Vec<Vec<u8>>,
        dest: PathBuf,
    },

    ExtractAll {
        dir: Vec<u8>,
        dest: PathBuf,
    },

    SaveReport {
        dest: PathBuf,
        file_name: String,
        report: String,
    },
    Shutdown,
}

#[derive(Debug)]
pub enum Event {
    Disks(Vec<u32>),
    Partitions {
        source: String,
        parts: Vec<PartitionInfo>,
    },
    Mounted {
        info: FsInfo,
        path: Vec<u8>,
        display_path: String,
        entries: Vec<Entry>,
        truncated: bool,
    },
    Listing {
        path: Vec<u8>,
        display_path: String,
        entries: Vec<Entry>,
        truncated: bool,
    },
    Progress(Progress),
    ExtractDone(Summary),
    Error(String),

    Notice(String),
    Busy(bool),
}

pub struct WorkerHandle {
    cmd_tx: Sender<Command>,
    evt_rx: Receiver<Event>,
    cancel: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
}

impl WorkerHandle {
    pub fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = bounded(32);
        let (evt_tx, evt_rx) = bounded(128);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let alive = Arc::new(AtomicBool::new(true));
        let panic_alive = Arc::clone(&alive);

        thread::Builder::new()
            .name("ext4-io".to_string())
            .spawn(move || {
                let _ = catch_unwind(AssertUnwindSafe(|| {
                    worker_loop(cmd_rx, evt_tx, worker_cancel)
                }));
                panic_alive.store(false, Ordering::Relaxed);
            })
            .expect("failed to spawn I/O thread");

        Self {
            cmd_tx,
            evt_rx,
            cancel,
            alive,
        }
    }

    pub fn send(&self, cmd: Command) -> bool {
        if !self.is_alive() {
            return false;
        }
        self.cmd_tx.try_send(cmd).is_ok()
    }

    pub fn try_recv(&self) -> Option<Event> {
        self.evt_rx.try_recv().ok()
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn reset_cancel(&self) {
        self.cancel.store(false, Ordering::Relaxed);
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);

        let _ = self.cmd_tx.try_send(Command::Shutdown);
    }
}

enum Source {
    Image(PathBuf),
    Device(u32),
}

struct Worker {
    source: Option<Source>,
    partitions: Vec<PartitionInfo>,
    fs: Option<Ext4>,
    cancel: Arc<AtomicBool>,
    evt: Sender<Event>,
}

impl Worker {
    fn emit(&self, event: Event) {
        let _ = self.evt.send(event);
    }

    fn emit_progress(&self, progress: Progress) {
        let _ = self.evt.try_send(Event::Progress(progress));
    }
}

fn worker_loop(cmd_rx: Receiver<Command>, evt: Sender<Event>, cancel: Arc<AtomicBool>) {
    let mut worker = Worker {
        source: None,
        partitions: Vec::new(),
        fs: None,
        cancel,
        evt,
    };

    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            Command::Shutdown => break,
            Command::ListDisks => list_disks(&worker),
            Command::OpenImage(path) => open_image(&mut worker, path),
            Command::OpenDevice(index) => open_device(&mut worker, index),
            Command::Mount(index) => mount(&mut worker, index),
            Command::ListDir(path) => list_dir_command(&mut worker, path),
            Command::Extract { sources, dest } => extract_command(&mut worker, sources, dest),
            Command::ExtractAll { dir, dest } => extract_all_command(&mut worker, dir, dest),
            Command::SaveReport {
                dest,
                file_name,
                report,
            } => save_report(&worker, dest, file_name, report),
        }
    }
}

fn list_disks(worker: &Worker) {
    let mut disks = Vec::new();
    for index in 0..16 {
        if DeviceReader::is_available(index) {
            disks.push(index);
        }
    }
    worker.emit(Event::Disks(disks));
}

fn open_image(worker: &mut Worker, path: PathBuf) {
    worker.emit(Event::Busy(true));
    let result = (|| -> Result<Vec<PartitionInfo>, String> {
        let mut reader = FileReader::open(&path)
            .map_err(|e| format!("Не удалось открыть образ: {}", describe_open_error(&e)))?;
        let total = reader
            .size()
            .map_err(|e| format!("Не удалось определить размер образа: {e}"))?;
        let raw = detect_partitions(&mut reader, Some(total))
            .map_err(|e| format!("Ошибка чтения таблицы разделов: {e}"))?;
        build_candidates(&mut reader, raw)
    })();

    match result {
        Ok(parts) => {
            worker.source = Some(Source::Image(path.clone()));
            worker.partitions = parts.clone();
            worker.fs = None;
            worker.emit(Event::Partitions {
                source: format!("Образ: {}", path.display()),
                parts,
            });
        }
        Err(err) => {
            worker.emit(Event::Error(err));
            worker.emit(Event::Busy(false));
        }
    }
}

fn open_device(worker: &mut Worker, index: u32) {
    worker.emit(Event::Busy(true));
    let result = (|| -> Result<Vec<PartitionInfo>, String> {
        let mut reader = DeviceReader::open(index).map_err(|e| {
            format!(
                "Не удалось открыть PhysicalDrive{index}: {}",
                describe_open_error(&e)
            )
        })?;
        let raw = detect_partitions(&mut reader, None)
            .map_err(|e| format!("Ошибка чтения таблицы разделов: {e}"))?;
        if raw.is_empty() {
            return Err(
                "На этом диске не найдено разделов. Возможно, нужны права администратора."
                    .to_string(),
            );
        }
        build_candidates(&mut reader, raw)
    })();

    match result {
        Ok(parts) => {
            worker.source = Some(Source::Device(index));
            worker.partitions = parts.clone();
            worker.fs = None;
            worker.emit(Event::Partitions {
                source: format!("Физический диск {index}"),
                parts,
            });
        }
        Err(err) => {
            worker.emit(Event::Error(err));
            worker.emit(Event::Busy(false));
        }
    }
}

fn build_candidates<R: crate::source::ReadAt>(
    reader: &mut R,
    raw: Vec<crate::partition::RawPartition>,
) -> Result<Vec<PartitionInfo>, String> {
    let mut out = Vec::new();
    for (index, part) in raw.into_iter().enumerate() {
        let (sb, is_ext4, note) = match read_superblock(reader, part.offset) {
            Ok(Some(sb)) => {
                let note = check_supported(&sb).err();
                (Some(sb), true, note)
            }
            Ok(None) => (None, false, Some("это не ext2/3/4".to_string())),
            Err(e) => (None, false, Some(format!("ошибка чтения суперблока: {e}"))),
        };
        out.push(PartitionInfo {
            index,
            table: part.table.to_string(),
            number: part.number,
            type_name: part.type_name,
            offset: part.offset,
            size: part.size,
            is_ext4,
            fs: sb,
            note,
        });
    }
    Ok(out)
}

fn mount(worker: &mut Worker, index: usize) {
    worker.emit(Event::Busy(true));
    let Some(part) = worker.partitions.get(index).cloned() else {
        worker.emit(Event::Error("Раздел не найден".to_string()));
        worker.emit(Event::Busy(false));
        return;
    };
    if !part.is_ext4 {
        worker.emit(Event::Error(
            "Выбранный раздел не содержит ext2/ext3/ext4".to_string(),
        ));
        worker.emit(Event::Busy(false));
        return;
    }
    if let Some(note) = &part.note {
        worker.emit(Event::Error(note.clone()));
        worker.emit(Event::Busy(false));
        return;
    }

    let loaded = match &worker.source {
        Some(Source::Image(path)) => match FileReader::open(path) {
            Ok(reader) => load_ext4(reader, &part),
            Err(e) => Err(format!(
                "Не удалось переоткрыть образ: {}",
                describe_open_error(&e)
            )),
        },
        Some(Source::Device(index)) => match DeviceReader::open(*index) {
            Ok(reader) => load_ext4(reader, &part),
            Err(e) => Err(format!(
                "Не удалось переоткрыть диск: {}",
                describe_open_error(&e)
            )),
        },
        None => Err("Источник не выбран".to_string()),
    };

    match loaded {
        Ok((fs, info)) => {
            let (entries, truncated) = match list_entries(&fs, b"/") {
                Ok(pair) => pair,
                Err(e) => {
                    worker.emit(Event::Error(e));
                    worker.emit(Event::Busy(false));
                    return;
                }
            };
            worker.fs = Some(fs);
            worker.emit(Event::Mounted {
                info,
                path: b"/".to_vec(),
                display_path: "/".to_string(),
                entries,
                truncated,
            });
        }
        Err(err) => {
            worker.emit(Event::Error(err));
            worker.emit(Event::Busy(false));
        }
    }
}

fn load_ext4<R>(reader: R, part: &PartitionInfo) -> Result<(Ext4, FsInfo), String>
where
    R: crate::source::ReadAt + ext4_view::Ext4Read + 'static,
{
    let source = PartitionReader::new(reader, part.offset, part.size);
    let fs = Ext4::load(Box::new(source)).map_err(|e| format!("Не удалось открыть ext4: {e}"))?;
    let info = part
        .fs
        .as_ref()
        .map(FsInfo::from)
        .ok_or_else(|| "Суперблок не был прочитан при сканировании".to_string())?;
    Ok((fs, info))
}

fn list_dir_command(worker: &mut Worker, path: Vec<u8>) {
    let Some(fs) = worker.fs.as_ref() else {
        worker.emit(Event::Error("Файловая система не открыта".to_string()));
        return;
    };
    match list_entries(fs, &path) {
        Ok((entries, truncated)) => worker.emit(Event::Listing {
            display_path: crate::sanitize::display_path(&path),
            path,
            entries,
            truncated,
        }),
        Err(err) => worker.emit(Event::Error(err)),
    }
}

fn list_entries(fs: &Ext4, path: &[u8]) -> Result<(Vec<Entry>, bool), String> {
    let display_path = crate::sanitize::display_path(path);
    let read_dir = fs
        .read_dir(path)
        .map_err(|e| format!("Не удалось прочитать {display_path}: {e}"))?;
    let mut entries = Vec::new();
    let mut truncated = false;

    for item in read_dir {
        if entries.len() >= MAX_ENTRIES {
            truncated = true;
            break;
        }
        let entry = item.map_err(|e| format!("Ошибка чтения каталога: {e}"))?;
        let name_bytes = entry.file_name().as_ref().to_vec();
        if name_bytes == b"." || name_bytes == b".." {
            continue;
        }
        let name_display = crate::sanitize::display_name(&name_bytes);
        let file_type = entry
            .file_type()
            .map_err(|e| format!("{name_display}: {e}"))?;
        let meta = entry.metadata().ok();
        let path_bytes = join_ext4_bytes(path, &name_bytes);
        let is_dir = file_type.is_dir();
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let modified = meta.as_ref().map(|m| m.modified().seconds());
        entries.push(Entry {
            name_lower: name_display.to_lowercase(),
            name: name_display,
            path_bytes,
            size_text: if is_dir {
                "—".to_string()
            } else {
                format_size(size)
            },
            time_text: format_time(modified),
            is_dir,
            is_symlink: file_type.is_symlink(),
            size,
            modified,
            mode: meta.as_ref().map(|m| m.mode()).unwrap_or(0),
        });
    }

    Ok((entries, truncated))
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

fn extract_all_command(worker: &mut Worker, dir: Vec<u8>, dest: PathBuf) {
    let Some(fs) = worker.fs.as_ref() else {
        worker.emit(Event::Error("Файловая система не открыта".to_string()));
        return;
    };
    worker.emit(Event::Busy(true));

    let mut summary = Summary::default();
    let result = extract_directory_contents(
        fs,
        &dir,
        &dest,
        &worker.cancel,
        &mut |progress| worker.emit_progress(progress),
        &mut summary,
    );

    match result {
        Ok(()) => worker.emit(Event::ExtractDone(summary)),
        Err(err) => {
            summary.add_error(err);
            worker.emit(Event::ExtractDone(summary));
        }
    }
    worker.emit(Event::Busy(false));
}

fn extract_command(worker: &mut Worker, sources: Vec<Vec<u8>>, dest: PathBuf) {
    let Some(fs) = worker.fs.as_ref() else {
        worker.emit(Event::Error("Файловая система не открыта".to_string()));
        return;
    };
    worker.emit(Event::Busy(true));

    let mut summary = Summary::default();
    let mut last_progress = Progress::default();
    let result = extract_paths(
        fs,
        &sources,
        &dest,
        &worker.cancel,
        &mut |progress| {
            last_progress = progress;
            worker.emit_progress(last_progress.clone());
        },
        &mut summary,
    );

    match result {
        Ok(()) => worker.emit(Event::ExtractDone(summary)),
        Err(err) => {
            summary.add_error(err);
            worker.emit(Event::ExtractDone(summary));
        }
    }
    worker.emit(Event::Busy(false));
}

fn save_report(worker: &Worker, dest: PathBuf, file_name: String, report: String) {
    use crate::sanitize::extended_path;

    let path = extended_path(&dest.join(&file_name));
    let part = extended_path(&dest.join(format!("{file_name}.part")));
    let result = std::fs::write(&part, &report).and_then(|()| std::fs::rename(&part, &path));
    match result {
        Ok(()) => worker.emit(Event::Notice(format!("Отчёт сохранён: {}", path.display()))),
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            worker.emit(Event::Error(format!(
                "Не удалось сохранить отчёт в {}: {e}",
                dest.display()
            )));
        }
    }
}
