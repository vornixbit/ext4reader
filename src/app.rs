use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, Context, FontId, Frame, Margin, Rect, RichText, Sense, Stroke,
    Ui, Vec2,
};
use ext4reader::model::{
    Entry, FsInfo, PartitionInfo, Progress, Selection, Summary, civil_from_days, format_size,
};
use ext4reader::sanitize::{display_name, display_path};
use ext4reader::win;
use ext4reader::worker::{Command, Event, WorkerHandle};

const ACCENT: Color32 = Color32::from_rgb(0x64, 0xb5, 0xf6);
const GOOD: Color32 = Color32::from_rgb(0x34, 0xd3, 0x99);
const WARN: Color32 = Color32::from_rgb(0xfb, 0xbb, 0x24);
const BAD: Color32 = Color32::from_rgb(0xf2, 0x71, 0x6c);
const MUTED: Color32 = Color32::from_rgb(0x9a, 0xa3, 0xad);

const ROW_HEIGHT: f32 = 24.0;
const HEADER_HEIGHT: f32 = 26.0;
const COL_TYPE: f32 = 92.0;
const COL_MODIFIED: f32 = 150.0;
const COL_SIZE: f32 = 92.0;
const SIDEBAR_WIDTH: f32 = 280.0;
const TOAST_TTL: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Start,
    Partitions,
    Browser,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SortKey {
    Name,
    Size,
    Modified,
    Type,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialog {
    None,
    Confirm,
    Progress,
    Done,
}

enum RowAction {
    Enter(Vec<u8>),
    ExtractSelection,

    ExtractAllHere(Vec<u8>, bool),
}

enum StartAction {
    OpenImage,
    ListDisks,
    OpenDevice(u32),
}

struct ExtractPlan {
    selection_mode: bool,

    filtered: bool,

    dir: Vec<u8>,

    dir_display: String,

    sources: Vec<Vec<u8>>,
    files: u64,
    known_bytes: u64,
    unknown_dirs: u64,

    symlinks: u64,

    total_known: Option<u64>,
}

struct Toast {
    kind: ToastKind,
    text: String,
    born: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToastKind {
    Info,
    Warn,
    Error,
}

#[derive(Default)]
struct SpeedState {
    last_bytes: u64,
    last_time: Option<Instant>,
    speed_bps: f64,
}

impl SpeedState {
    fn reset(&mut self) {
        self.last_bytes = 0;
        self.last_time = Some(Instant::now());
        self.speed_bps = 0.0;
    }

    fn update(&mut self, bytes: u64) {
        let Some(prev) = self.last_time else {
            self.last_time = Some(Instant::now());
            self.last_bytes = bytes;
            return;
        };
        let dt = prev.elapsed().as_secs_f64();
        if dt < 0.25 {
            return;
        }
        let delta = bytes.saturating_sub(self.last_bytes) as f64 / dt;
        self.speed_bps = if self.speed_bps <= 0.0 {
            delta
        } else {
            self.speed_bps * 0.6 + delta * 0.4
        };
        self.last_bytes = bytes;
        self.last_time = Some(Instant::now());
    }
}

pub struct App {
    worker: WorkerHandle,
    screen: Screen,
    disks: Vec<u32>,
    partitions: Vec<PartitionInfo>,
    source_label: String,
    fs_info: Option<FsInfo>,

    path: String,

    path_bytes: Vec<u8>,
    entries: Vec<Entry>,

    order: Vec<usize>,

    sorted: Vec<usize>,
    sort_key: SortKey,
    sort_desc: bool,

    filter: String,
    search_focus: bool,
    selection: Selection,
    sel_revision: u64,
    sel_files: usize,
    sel_bytes: u64,

    anchor_row: Option<usize>,

    cursor_row: Option<usize>,
    scroll_to_cursor: bool,
    busy: bool,

    pending_list: Option<Vec<u8>>,
    truncated: bool,
    admin: bool,
    driver_warnings: Vec<String>,
    warned_drivers: bool,
    pending_mount: Option<usize>,
    pending_path: Option<Vec<u8>>,
    toasts: Vec<Toast>,
    dialog: Dialog,
    plan: Option<ExtractPlan>,
    dest: Option<PathBuf>,

    extract_source: Option<String>,
    free_space: Option<u64>,

    expected_total: Option<u64>,
    extract_started: Option<Instant>,
    speed: SpeedState,
    progress: Option<Progress>,
    summary: Option<Summary>,

    dead_reported: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_theme(&cc.egui_ctx);
        let worker = WorkerHandle::spawn();

        let driver_warnings = win::suspicious_ext4_drivers();
        let mut pending_mount = None;
        let mut pending_path = None;
        let mut auto_open = false;
        let args: Vec<String> = std::env::args().collect();
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--device" => {
                    if let Some(index) = args.get(i + 1).and_then(|s| s.parse::<u32>().ok()) {
                        worker.send(Command::OpenDevice(index));
                        auto_open = true;
                    }
                    i += 2;
                }
                "--image" => {
                    if let Some(path) = args.get(i + 1) {
                        worker.send(Command::OpenImage(path.into()));
                        auto_open = true;
                    }
                    i += 2;
                }
                "--partition" => {
                    pending_mount = args.get(i + 1).and_then(|s| s.parse::<usize>().ok());
                    i += 2;
                }
                "--path" => {
                    pending_path = args.get(i + 1).map(|s| s.as_bytes().to_vec());
                    i += 2;
                }
                _ => i += 1,
            }
        }
        if !auto_open {
            worker.send(Command::ListDisks);
        }

        Self {
            worker,
            screen: Screen::Start,
            disks: Vec::new(),
            partitions: Vec::new(),
            source_label: String::new(),
            fs_info: None,
            path: "/".to_string(),
            path_bytes: b"/".to_vec(),
            entries: Vec::new(),
            order: Vec::new(),
            sorted: Vec::new(),
            sort_key: SortKey::Name,
            sort_desc: false,
            filter: String::new(),
            search_focus: false,
            selection: Selection::default(),
            sel_revision: u64::MAX,
            sel_files: 0,
            sel_bytes: 0,
            anchor_row: None,
            cursor_row: None,
            scroll_to_cursor: false,
            busy: false,
            pending_list: None,
            truncated: false,
            admin: win::is_admin(),
            driver_warnings,
            warned_drivers: false,
            pending_mount,
            pending_path,
            toasts: Vec::new(),
            dialog: Dialog::None,
            plan: None,
            dest: None,
            extract_source: None,
            free_space: None,
            expected_total: None,
            extract_started: None,
            speed: SpeedState::default(),
            progress: None,
            summary: None,
            dead_reported: false,
        }
    }

    fn poll(&mut self) {
        while let Some(event) = self.worker.try_recv() {
            self.handle(event);
        }
        if !self.worker.is_alive() {
            if !self.dead_reported {
                self.dead_reported = true;
                self.toast(
                    ToastKind::Error,
                    "I/O-поток завершился с ошибкой. Перезапустите приложение.".to_string(),
                );
            }

            if self.busy || self.progress.is_some() {
                self.busy = false;
                self.pending_list = None;
                self.progress = None;
                self.dialog = Dialog::None;
            }
        }
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Disks(disks) => {
                self.disks = disks;
                self.busy = false;
            }
            Event::Partitions { source, parts } => {
                self.source_label = source;
                self.partitions = parts;
                self.screen = Screen::Partitions;
                self.busy = false;

                self.pending_list = None;
                if let Some(index) = self.pending_mount.take() {
                    self.busy = true;
                    self.send_command(Command::Mount(index));
                }
            }
            Event::Mounted {
                info,
                path,
                display_path,
                entries,
                truncated,
            } => {
                self.fs_info = Some(info);
                self.path = display_path;
                self.path_bytes = path;
                self.entries = entries;
                self.selection.clear();
                self.anchor_row = None;
                self.cursor_row = None;
                self.truncated = truncated;
                self.filter.clear();
                self.screen = Screen::Browser;
                self.busy = false;
                self.pending_list = None;
                self.summary = None;
                self.dialog = Dialog::None;
                self.expected_total = None;
                self.plan = None;
                self.rebuild_order();
                if let Some(next) = self.pending_path.take() {
                    self.navigate(next);
                }
            }
            Event::Listing {
                path,
                display_path,
                entries,
                truncated,
            } => {
                if let Some(expected) = &self.pending_list
                    && expected != &path
                {
                    return;
                }
                self.pending_list = None;
                let same_path = self.path_bytes == path;
                self.path = display_path;
                self.path_bytes = path;
                self.entries = entries;
                self.selection.clear();
                self.anchor_row = None;
                self.cursor_row = None;
                self.truncated = truncated;
                if !same_path {
                    self.filter.clear();
                }
                self.busy = false;
                self.rebuild_order();
            }
            Event::Progress(progress) => {
                self.speed.update(progress.bytes);
                self.progress = Some(progress);
            }
            Event::ExtractDone(summary) => {
                self.progress = None;
                self.summary = Some(summary);
                self.dialog = Dialog::Done;
                self.busy = false;
            }
            Event::Error(error) => {
                self.toast(ToastKind::Error, error);
                self.busy = false;

                self.pending_mount = None;
                self.pending_path = None;
                self.pending_list = None;
            }
            Event::Notice(notice) => {
                self.toast(ToastKind::Info, notice);
            }
            Event::Busy(busy) => {
                self.busy = busy;
            }
        }
    }

    fn toast(&mut self, kind: ToastKind, text: String) {
        self.toasts.push(Toast {
            kind,
            text,
            born: Instant::now(),
        });
        if self.toasts.len() > 6 {
            self.toasts.remove(0);
        }
    }

    fn open_image(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Образы дисков", &["img", "raw", "dd", "bin"])
            .pick_file()
        {
            self.busy = true;
            self.send_command(Command::OpenImage(path));
        }
    }

    fn list_disks(&mut self) {
        self.busy = true;
        self.send_command(Command::ListDisks);
    }

    fn open_device(&mut self, index: u32) {
        self.busy = true;
        self.send_command(Command::OpenDevice(index));
    }

    fn open_partition(&mut self, index: usize) {
        self.busy = true;
        self.pending_list = None;
        self.send_command(Command::Mount(index));
    }

    fn send_command(&mut self, command: Command) -> bool {
        if self.worker.send(command) {
            return true;
        }
        self.busy = false;
        self.pending_list = None;
        self.toast(
            ToastKind::Error,
            "I/O-поток недоступен или занят. Перезапустите приложение.".to_string(),
        );
        false
    }

    fn navigate(&mut self, path: Vec<u8>) {
        self.busy = true;
        self.pending_list = Some(path.clone());
        self.send_command(Command::ListDir(path));
    }

    fn go_up(&mut self) {
        let bytes = &self.path_bytes;
        if bytes != b"/" {
            let end = if bytes.ends_with(b"/") {
                bytes.len().saturating_sub(1)
            } else {
                bytes.len()
            };
            let new_len = bytes[..end]
                .iter()
                .rposition(|b| *b == b'/')
                .map(|index| if index == 0 { 1 } else { index })
                .unwrap_or(1);
            self.navigate(bytes[..new_len].to_vec());
        }
    }

    fn rebuild_order(&mut self) {
        let mut sorted: Vec<usize> = (0..self.entries.len()).collect();
        let (key, desc) = (self.sort_key, self.sort_desc);
        let entries = &self.entries;
        sorted.sort_by(|&a, &b| compare_entries(&entries[a], &entries[b], key, desc));
        self.sorted = sorted;
        self.apply_filter();
    }

    fn apply_filter(&mut self) {
        let needle = self.filter.to_lowercase();
        let needle_escaped = needle.replace('%', "%25");
        let entries = &self.entries;
        let sorted = &self.sorted;
        self.order.clear();
        if needle.is_empty() {
            self.order.extend_from_slice(sorted);
        } else {
            self.order.extend(sorted.iter().copied().filter(|&index| {
                entries.get(index).is_some_and(|entry| {
                    ext4reader::model::name_matches_lower(
                        &entry.name_lower,
                        &needle,
                        &needle_escaped,
                    )
                })
            }));
        }
    }

    fn set_filter(&mut self, filter: String) {
        if self.filter == filter {
            return;
        }
        self.filter = filter;
        self.anchor_row = None;
        self.cursor_row = None;
        self.apply_filter();

        if !self.selection.indices.is_empty() {
            let visible: std::collections::HashSet<usize> = self.order.iter().copied().collect();
            self.selection.retain(|index| visible.contains(index));
        }
    }

    fn set_sort(&mut self, key: SortKey) {
        if self.sort_key == key {
            self.sort_desc = !self.sort_desc;
        } else {
            self.sort_key = key;
            self.sort_desc = false;
        }

        self.anchor_row = None;
        self.cursor_row = None;
        self.rebuild_order();
    }

    fn build_plan(&self, selection_mode: bool, respect_filter: bool) -> Option<ExtractPlan> {
        let mut files = 0u64;
        let mut known_bytes = 0u64;
        let mut unknown_dirs = 0u64;
        let mut symlinks = 0u64;
        let mut sources = Vec::new();
        let filtered = !selection_mode && respect_filter && !self.filter.is_empty();

        if selection_mode {
            for &i in &self.selection.indices {
                let Some(entry) = self.entries.get(i) else {
                    continue;
                };
                if entry.is_symlink {
                    symlinks += 1;
                }
                if entry.is_dir {
                    unknown_dirs += 1;
                } else {
                    files += 1;
                    known_bytes += entry.size;
                }
                sources.push(entry.path_bytes.clone());
            }
        } else if filtered {
            for &i in &self.order {
                let Some(entry) = self.entries.get(i) else {
                    continue;
                };
                if entry.is_symlink {
                    symlinks += 1;
                }
                if entry.is_dir {
                    unknown_dirs += 1;
                } else {
                    files += 1;
                    known_bytes += entry.size;
                }
                sources.push(entry.path_bytes.clone());
            }
        } else {
            for entry in &self.entries {
                if entry.is_symlink {
                    symlinks += 1;
                }
                if entry.is_dir {
                    unknown_dirs += 1;
                } else {
                    files += 1;
                    known_bytes += entry.size;
                }
            }
        }

        if files + unknown_dirs == 0 {
            return None;
        }

        Some(ExtractPlan {
            selection_mode: selection_mode || filtered,
            filtered,
            dir: self.path_bytes.clone(),
            dir_display: self.path.clone(),
            sources,
            files,
            known_bytes,
            unknown_dirs,
            symlinks,
            total_known: if unknown_dirs == 0 {
                Some(known_bytes)
            } else {
                None
            },
        })
    }

    fn begin_extract(&mut self, selection_mode: bool, respect_filter: bool) {
        if self.busy {
            self.toast(
                ToastKind::Warn,
                "Дождитесь окончания текущей операции".to_string(),
            );
            return;
        }
        if !selection_mode && respect_filter && !self.filter.is_empty() && self.order.is_empty() {
            self.toast(
                ToastKind::Warn,
                "По фильтру ничего не найдено — извлекать нечего".to_string(),
            );
            return;
        }
        if !selection_mode && respect_filter && !self.filter.is_empty() && self.truncated {
            self.toast(
                ToastKind::Warn,
                "Каталог показан не полностью (лимит 50 000 записей): фильтр не видит \
                 остальные файлы. Очистите фильтр или выберите записи вручную."
                    .to_string(),
            );
            return;
        }
        let Some(plan) = self.build_plan(selection_mode, respect_filter) else {
            self.toast(
                ToastKind::Warn,
                "Нечего извлекать: каталог пуст или выделение снято".to_string(),
            );
            return;
        };

        self.pick_dest_and_confirm(plan);
    }

    fn begin_extract_dir(&mut self, dir: Vec<u8>, is_symlink: bool) {
        if self.busy {
            self.toast(
                ToastKind::Warn,
                "Дождитесь окончания текущей операции".to_string(),
            );
            return;
        }
        let plan = ExtractPlan {
            selection_mode: false,
            filtered: false,
            dir_display: display_path(&dir),
            dir,
            sources: Vec::new(),
            files: 0,
            known_bytes: 0,

            unknown_dirs: 1,
            symlinks: u64::from(is_symlink),
            total_known: None,
        };
        self.pick_dest_and_confirm(plan);
    }

    fn pick_dest_and_confirm(&mut self, plan: ExtractPlan) {
        let Some(dest) = rfd::FileDialog::new()
            .set_title("Папка для извлечения")
            .pick_folder()
        else {
            return;
        };

        if win::destination_is_wsl(&dest) || win::destination_is_ext(&dest) {
            self.toast(
                ToastKind::Error,
                "Папка назначения находится на ext-томе или в WSL. Запись туда \
                 изменила бы сам ext-раздел, поэтому извлечение отменено. \
                 Выберите папку на NTFS."
                    .to_string(),
            );
            return;
        }

        self.free_space = win::free_disk_space(&dest);
        self.dest = Some(dest);
        self.plan = Some(plan);
        self.dialog = Dialog::Confirm;
    }

    fn confirm_extract(&mut self) {
        let Some(plan) = self.plan.take() else {
            self.dialog = Dialog::None;
            return;
        };

        self.summary = None;
        self.progress = Some(Progress::default());
        self.expected_total = plan.total_known;
        self.extract_source = Some(plan.dir_display.clone());
        self.worker.reset_cancel();

        if let Some(dest) = &self.dest {
            self.free_space = win::free_disk_space(dest);
        }
        self.extract_started = Some(Instant::now());
        self.speed.reset();
        self.dialog = Dialog::Progress;

        let sent = if plan.selection_mode {
            self.send_command(Command::Extract {
                sources: plan.sources,
                dest: self.dest.clone().unwrap_or_default(),
            })
        } else {
            self.send_command(Command::ExtractAll {
                dir: plan.dir,
                dest: self.dest.clone().unwrap_or_default(),
            })
        };
        if !sent {
            self.progress = None;
            self.dialog = Dialog::None;
        }
    }

    fn save_report(&mut self) {
        let (Some(summary), Some(dest)) = (&self.summary, &self.dest) else {
            return;
        };
        let report = self.build_report(summary, dest);
        self.send_command(Command::SaveReport {
            dest: dest.clone(),
            file_name: format!("ext4reader_report_{}.txt", timestamp_now()),
            report,
        });
    }

    fn build_report(&self, summary: &Summary, dest: &Path) -> String {
        let mut out = String::new();
        out.push_str("ext4reader — отчёт о копировании\r\n");
        out.push_str(&format!("Дата (UTC): {}\r\n", timestamp_now()));
        out.push_str(&format!("Источник: {}\r\n", self.source_label));
        if let Some(fs) = &self.fs_info {
            out.push_str(&format!(
                "Файловая система: {} ({})\r\n",
                if fs.label.is_empty() {
                    "(без метки)"
                } else {
                    &fs.label
                },
                fs.uuid
            ));
        }
        out.push_str(&format!(
            "Путь источника: {}\r\n",
            self.extract_source.as_deref().unwrap_or(&self.path)
        ));
        out.push_str(&format!("Назначение: {}\r\n", dest.display()));
        out.push_str(&format!(
            "\r\nСкопировано: {} файлов, {}\r\n",
            summary.copied_files,
            format_size(summary.copied_bytes)
        ));
        if summary.canceled {
            out.push_str("Операция отменена пользователем.\r\n");
        }
        out.push_str(&format!(
            "Пропущено (симлинки/спецфайлы): {}\r\n",
            summary.skipped_total
        ));
        for path in &summary.skipped {
            out.push_str(&format!("  SKIP {path}\r\n"));
        }
        if summary.skipped_total as usize > summary.skipped.len() {
            out.push_str(&format!(
                "  …и ещё {} (подробности не сохранялись)\r\n",
                summary.skipped_total as usize - summary.skipped.len()
            ));
        }
        out.push_str(&format!("Ошибок: {}\r\n", summary.errors_total));
        for error in &summary.errors {
            out.push_str(&format!("  ERR {error}\r\n"));
        }
        out
    }

    fn bottom_panel(&mut self, ui: &mut Ui) {
        if self.screen != Screen::Browser {
            supported_info(ui);
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(2.0);
        }

        ui.horizontal(|ui| {
            readonly_badge(ui);
            if self.busy {
                ui.spinner();
            }
            if self.screen == Screen::Browser {
                self.status_bar(ui);
            } else if !self.source_label.is_empty() {
                ui.add(
                    egui::Label::new(RichText::new(&self.source_label).small().weak()).truncate(),
                );
            }

            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if admin_badge(ui, self.admin) {
                    if self.busy {
                        self.toast(
                            ToastKind::Warn,
                            "Дождитесь окончания текущей операции".to_string(),
                        );
                    } else {
                        match win::relaunch_elevated() {
                            Ok(()) => std::process::exit(0),
                            Err(e) => self.toast(ToastKind::Error, e),
                        }
                    }
                }

                match self.screen {
                    Screen::Browser => {
                        let extract = ui.button("Извлечь…");
                        if extract.clicked() {
                            self.begin_extract(!self.selection.indices.is_empty(), true);
                        }
                        extract.on_hover_text(
                            "Извлечь выделенные объекты; без выделения — найденные \
                             фильтром (если фильтр пуст — весь каталог)",
                        );
                        if ui.button("Обновить").clicked() {
                            self.navigate(self.path_bytes.clone());
                        }
                        if ui.button("Вверх").clicked() {
                            self.go_up();
                        }
                        if ui.button("< Разделы").clicked() {
                            self.screen = Screen::Partitions;
                        }
                    }
                    Screen::Partitions => {
                        if ui.button("Открыть образ…").clicked() {
                            self.open_image();
                        }
                        if ui.button("< Другой источник").clicked() {
                            self.screen = Screen::Start;
                        }
                    }
                    Screen::Start => {}
                }
            });
        });
    }

    fn sidebar(&mut self, ui: &mut Ui) {
        ui.add_space(10.0);
        Frame::group(ui.style())
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.set_width(SIDEBAR_WIDTH - 24.0);
                ui.label(RichText::new("ИСТОЧНИК").small().color(MUTED));
                ui.label(RichText::new(&self.source_label).small());
                ui.add_space(8.0);

                if let Some(info) = &self.fs_info {
                    kv_line(ui, "Метка", &display_label(info));
                    kv_line(ui, "UUID", &info.uuid);
                    kv_line(ui, "Блок", &format!("{} Б", info.block_size));
                    kv_line(ui, "Inode", &format!("{} Б", info.inode_size));
                    ui.add_space(6.0);

                    if info.clean {
                        ui.label(RichText::new("ФС размонтирована чисто").small().color(GOOD));
                    } else if info.replays_journal {
                        ui.label(
                            RichText::new("Нечистое размонтирование (журнал применён в памяти)")
                                .small()
                                .color(WARN),
                        );
                    } else {
                        ui.label(
                            RichText::new(
                                "ФС помечена грязной, но журнал не требует воспроизведения \
                                 (данные читаются как есть, только чтение)",
                            )
                            .small()
                            .color(WARN),
                        );
                    }

                    if !info.unsupported.is_empty() {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!(
                                "Не поддерживаются: {}",
                                info.unsupported.join(", ")
                            ))
                            .small()
                            .color(BAD),
                        );
                    }

                    ui.add_space(6.0);
                    ui.label(RichText::new("Фичи ФС").small().color(MUTED));
                    ui.label(RichText::new(info.features.join(", ")).small().weak());
                } else {
                    ui.label(RichText::new("Файловая система не открыта").weak());
                }

                if self.selection.indices.len() == 1
                    && let Some(&index) = self.selection.indices.iter().next()
                    && let Some(entry) = self.entries.get(index)
                {
                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(6.0);
                    ui.label(RichText::new("ВЫБРАНО").small().color(MUTED));
                    kv_line(ui, "Имя", &truncate(&entry.name, 34));
                    let kind = if entry.is_dir {
                        "каталог"
                    } else if entry.is_symlink {
                        "симлинк"
                    } else {
                        "файл"
                    };
                    kv_line(ui, "Тип", kind);
                    if !entry.is_dir {
                        kv_line(ui, "Размер", &entry.size_text);
                    }
                    kv_line(ui, "Изменён", &entry.time_text);
                    kv_line(ui, "Права", &format!("0{:o}", entry.mode));
                    kv_line(ui, "Путь", &truncate(&display_path(&entry.path_bytes), 40));
                } else if self.selection.indices.len() > 1 {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(format!(
                            "Выбрано объектов: {}",
                            self.selection.indices.len()
                        ))
                        .small()
                        .color(MUTED),
                    );
                }

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(6.0);
                readonly_badge(ui);
            });
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        if self.sel_revision != self.selection.revision {
            self.sel_revision = self.selection.revision;
            self.sel_files = 0;
            self.sel_bytes = 0;
            for &i in &self.selection.indices {
                if let Some(entry) = self.entries.get(i)
                    && !entry.is_dir
                {
                    self.sel_files += 1;
                    self.sel_bytes = self.sel_bytes.saturating_add(entry.size);
                }
            }
        }
        let selected_files = self.sel_files;
        let selected_bytes = self.sel_bytes;

        let count = if self.filter.is_empty() {
            format!("{} записей", self.entries.len())
        } else {
            format!("{} из {} записей", self.order.len(), self.entries.len())
        };
        ui.label(RichText::new(format!("  {count}")).small());
        if self.truncated {
            ui.label(RichText::new("(усечено)").small().color(WARN));
        }
        if selected_files > 0 {
            ui.label(
                RichText::new(format!(
                    "  · выбрано: {selected_files} файлов, {}",
                    format_size(selected_bytes)
                ))
                .small(),
            );
        }
    }

    fn start_screen(&mut self, ui: &mut Ui) {
        if !self.driver_warnings.is_empty() && !self.warned_drivers {
            self.warned_drivers = true;
            self.toast(
                ToastKind::Warn,
                format!(
                    "Найдены сторонние драйверы ext4: {} — раздел может быть смонтирован ими",
                    self.driver_warnings.join(", ")
                ),
            );
        }

        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("Чтение ext2 / ext3 / ext4")
                    .size(26.0)
                    .strong(),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "Приложение только читает источник: раздел не монтируется, \
                     не блокируется и не изменяется.",
                )
                .color(MUTED),
            );
        });
        ui.add_space(24.0);

        let mut action = None;
        let gap = 16.0;
        let available = ui.available_width();

        let card_width = (((available - gap) / 2.0) - 28.0).clamp(180.0, 420.0);
        let total = (card_width + 28.0) * 2.0 + gap;
        let pad = ((available - total) / 2.0).max(0.0);
        ui.horizontal(|ui| {
            ui.add_space(pad);
            if source_card(
                ui,
                card_width,
                "Открыть образ…",
                "Файл .img / .raw / .dd с копией раздела или диска.\n\
                 Права администратора не нужны.",
                "Выбрать файл",
            ) {
                action = Some(StartAction::OpenImage);
            }
            ui.add_space(gap);
            if source_card(
                ui,
                card_width,
                "Физические диски",
                "Разделы на установленных дисках (\\\\.\\PhysicalDriveN).\n\
                 Обычно нужны права администратора.",
                "Найти диски",
            ) {
                action = Some(StartAction::ListDisks);
            }
        });

        ui.add_space(16.0);
        if !self.driver_warnings.is_empty() {
            Frame::group(ui.style())
                .stroke(Stroke::new(1.0, WARN))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(format!(
                            "Внимание: в системе есть драйверы {} — они могут монтировать ext4 \
                             в запись. Убедитесь, что раздел не смонтирован ими.",
                            self.driver_warnings.join(", ")
                        ))
                        .color(WARN),
                    );
                });
            ui.add_space(8.0);
        }

        if self.busy {
            ui.vertical_centered(|ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Сканирование дисков…");
                });
            });
        } else if self.disks.is_empty() {
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(
                        "Физические диски не найдены. Для чтения диска обычно нужны \
                         права администратора.",
                    )
                    .weak(),
                );
            });
        } else {
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("Доступные диски:").strong());
            });
            let button_width = 150.0;
            let gap = 8.0;
            let available = ui.available_width();
            let per_row = (((available + gap) / (button_width + gap)).floor() as usize).max(1);
            for chunk in self.disks.chunks(per_row) {
                let row_width =
                    chunk.len() as f32 * button_width + chunk.len().saturating_sub(1) as f32 * gap;
                let pad = ((available - row_width) / 2.0).max(0.0);
                ui.horizontal(|ui| {
                    ui.add_space(pad);
                    for (i, &disk) in chunk.iter().enumerate() {
                        if i > 0 {
                            ui.add_space(gap);
                        }
                        if ui
                            .add_sized(
                                [button_width, 30.0],
                                egui::Button::new(format!("PhysicalDrive{disk}")),
                            )
                            .on_hover_text("Показать разделы этого диска")
                            .clicked()
                        {
                            action = Some(StartAction::OpenDevice(disk));
                        }
                    }
                });
                ui.add_space(4.0);
            }
        }

        if let Some(action) = action {
            match action {
                StartAction::OpenImage => self.open_image(),
                StartAction::ListDisks => self.list_disks(),
                StartAction::OpenDevice(index) => self.open_device(index),
            }
        }
    }

    fn partitions_screen(&mut self, ui: &mut Ui) {
        ui.add_space(8.0);
        ui.label(RichText::new(&self.source_label).strong());
        ui.add_space(8.0);

        if self.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Чтение таблицы разделов…");
            });
            return;
        }
        if self.partitions.is_empty() {
            ui.label("Разделы не найдены.");
            return;
        }

        let mut open: Option<usize> = None;
        for part in &self.partitions {
            Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(part_number(part)).strong().size(15.0));
                    badge(ui, &part.table, MUTED);
                    ui.label(&part.type_name);
                    ui.label(RichText::new(format_size(part.size)).color(MUTED));
                    let labeled = part.fs.as_ref().is_some_and(|fs| !fs.label.is_empty());
                    if labeled && let Some(fs) = &part.fs {
                        ui.label(RichText::new(format!("«{}»", fs.label)).italics());
                    }

                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        if part.is_ext4 && part.note.is_none() {
                            if ui.button("Открыть").clicked() {
                                open = Some(part.index);
                            }
                        } else if part.is_ext4 {
                            ui.label(RichText::new("не поддерживается").small().color(WARN));
                        } else {
                            ui.label(RichText::new("не ext4").small().weak());
                        }
                    });
                });

                if let Some(fs) = &part.fs {
                    ui.label(
                        RichText::new(format!(
                            "block {} Б · inode {} Б · {} inode · {} block",
                            fs.block_size, fs.inode_size, fs.inodes_count, fs.blocks_count
                        ))
                        .small()
                        .weak(),
                    );
                    let features = fs.feature_names().join(", ");
                    if !features.is_empty() {
                        ui.label(RichText::new(features).small().weak());
                    }
                    if !fs.clean() {
                        ui.label(
                            RichText::new(
                                "ФС не размонтирована чисто — журнал будет применён в памяти \
                                 (на диск ничего не пишется).",
                            )
                            .small()
                            .color(WARN),
                        );
                    }
                }
                if let Some(note) = &part.note {
                    ui.label(
                        RichText::new(format!("Причина: {note}"))
                            .small()
                            .color(WARN),
                    );
                }
            });
            ui.add_space(4.0);
        }

        if let Some(index) = open {
            self.open_partition(index);
        }
    }

    fn browser(&mut self, ui: &mut Ui) {
        if self.dialog == Dialog::None
            && ui
                .ctx()
                .input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::F))
        {
            self.search_focus = true;
        }
        self.breadcrumb(ui);
        ui.add_space(4.0);

        self.handle_browser_keys(ui);

        let mut actions: Vec<RowAction> = Vec::new();
        self.file_table(ui, &mut actions);

        for action in actions {
            match action {
                RowAction::Enter(path) => self.navigate(path),
                RowAction::ExtractSelection => self.begin_extract(true, false),
                RowAction::ExtractAllHere(dir, is_symlink) => {
                    self.begin_extract_dir(dir, is_symlink)
                }
            }
        }
    }

    fn breadcrumb(&mut self, ui: &mut Ui) {
        let path = self.path_bytes.clone();
        ui.horizontal_wrapped(|ui| {
            if ui.button("корень /").clicked() {
                self.navigate(b"/".to_vec());
            }
            let mut acc = Vec::new();
            for component in path.split(|b| *b == b'/').filter(|c| !c.is_empty()) {
                ui.label(RichText::new(">").weak());
                acc.push(b'/');
                acc.extend_from_slice(component);
                if ui.button(display_name(component)).clicked() {
                    self.navigate(acc.clone());
                }
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if self.busy {
                    ui.spinner();
                    ui.label(RichText::new("Чтение…").weak());
                }
                if !self.filter.is_empty()
                    && ui.button("x").on_hover_text("Очистить фильтр").clicked()
                {
                    self.set_filter(String::new());
                }
                let mut filter = self.filter.clone();
                let response = ui.add(
                    egui::TextEdit::singleline(&mut filter)
                        .hint_text("Поиск…")
                        .desired_width(190.0)
                        .event_filter(egui::EventFilter {
                            escape: true,
                            ..Default::default()
                        }),
                );
                if response.changed() {
                    self.set_filter(filter);
                }
                if self.search_focus {
                    response.request_focus();
                    self.search_focus = false;
                }
            });
        });
    }

    fn file_table(&mut self, ui: &mut Ui, actions: &mut Vec<RowAction>) {
        let width = ui.available_width();
        let name_w = (width - COL_TYPE - COL_MODIFIED - COL_SIZE).max(120.0);

        if self.truncated {
            ui.label(
                RichText::new(
                    "Каталог очень большой: показаны первые 50 000 записей \
                     (извлечение не ограничено).",
                )
                .small()
                .color(WARN),
            );
        }

        let header = draw_header(ui, name_w, self.sort_key, self.sort_desc);
        if let Some(key) = header {
            self.set_sort(key);
        }
        ui.separator();

        let empty = self.order.is_empty();
        let scroll_requested = std::mem::take(&mut self.scroll_to_cursor);
        let order = &self.order;
        let entries = &self.entries;
        let selection = &mut self.selection;
        let cursor_row = &mut self.cursor_row;
        let anchor_row = &mut self.anchor_row;

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt("file_table")
            .show_rows(ui, ROW_HEIGHT, order.len(), |ui, range| {
                for row in range {
                    let Some(&index) = order.get(row) else {
                        continue;
                    };
                    let Some(entry) = entries.get(index) else {
                        continue;
                    };
                    let selected = selection.indices.contains(&index);
                    let cursor = *cursor_row == Some(row);
                    draw_row(
                        ui,
                        entry,
                        row,
                        index,
                        selected,
                        cursor,
                        cursor && scroll_requested,
                        selection,
                        cursor_row,
                        anchor_row,
                        order,
                        actions,
                    );
                }
            });

        if empty {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| {
                let text = if self.filter.is_empty() {
                    "Каталог пуст"
                } else {
                    "Ничего не найдено"
                };
                ui.label(RichText::new(text).color(MUTED));
            });
        }
    }

    fn handle_browser_keys(&mut self, ui: &mut Ui) {
        if self.dialog != Dialog::None {
            return;
        }

        if ui.ctx().text_edit_focused() {
            if ui.ctx().input(|i| i.key_pressed(egui::Key::Escape)) {
                if !self.filter.is_empty() {
                    self.set_filter(String::new());
                }

                ui.ctx().memory_mut(|memory| {
                    if let Some(id) = memory.focused() {
                        memory.surrender_focus(id);
                    }
                });
            }
            return;
        }

        let rows = self.order.len();
        let (up, down, home, end, page_up, page_down, enter, back, ctrl_a, esc, shift) =
            ui.ctx().input(|i| {
                (
                    i.key_pressed(egui::Key::ArrowUp),
                    i.key_pressed(egui::Key::ArrowDown),
                    i.key_pressed(egui::Key::Home),
                    i.key_pressed(egui::Key::End),
                    i.key_pressed(egui::Key::PageUp),
                    i.key_pressed(egui::Key::PageDown),
                    i.key_pressed(egui::Key::Enter),
                    i.key_pressed(egui::Key::Backspace),
                    i.modifiers.ctrl && i.key_pressed(egui::Key::A),
                    i.key_pressed(egui::Key::Escape),
                    i.modifiers.shift,
                )
            });

        if rows > 0 && (up || down || home || end || page_up || page_down) {
            let last = rows.saturating_sub(1);
            let current = self.cursor_row.unwrap_or(0);
            let next = if up {
                current.saturating_sub(1)
            } else if down {
                (current + 1).min(last)
            } else if page_up {
                current.saturating_sub(15)
            } else if page_down {
                (current + 15).min(last)
            } else if home {
                0
            } else {
                last
            };

            if shift && rows > 0 {
                let anchor = self.anchor_row.unwrap_or(current).min(last);
                let (lo, hi) = if anchor <= next {
                    (anchor, next)
                } else {
                    (next, anchor)
                };
                let indices: Vec<usize> = self.order[lo..=hi].to_vec();
                self.selection.set_indices(indices);
                self.anchor_row = Some(anchor);
                self.cursor_row = Some(next);
                self.scroll_to_cursor = true;
            } else {
                self.set_cursor_row(Some(next));
            }
        }

        if enter
            && let Some(entry) = self.cursor_entry().cloned()
            && entry.is_dir
        {
            self.navigate(entry.path_bytes.clone());
        }
        if back {
            self.go_up();
        }
        if ctrl_a && rows > 0 {
            let indices: Vec<usize> = self.order.to_vec();
            self.selection.set_indices(indices);
            self.anchor_row = None;
        }
        if esc {
            self.selection.clear();
            self.anchor_row = None;
            self.cursor_row = None;
        }
    }

    fn set_cursor_row(&mut self, row: Option<usize>) {
        let Some(row) = row else { return };
        self.cursor_row = Some(row);
        self.anchor_row = Some(row);
        self.scroll_to_cursor = true;
        if let Some(&index) = self.order.get(row) {
            self.selection.select_only(index);
        }
    }

    fn cursor_entry(&self) -> Option<&Entry> {
        let row = self.cursor_row?;
        let index = *self.order.get(row)?;
        self.entries.get(index)
    }

    fn show_confirm_modal(&mut self, ctx: &Context) {
        let Some(plan) = self.plan.as_ref() else {
            self.dialog = Dialog::None;
            return;
        };

        let plan = ExtractPlan {
            selection_mode: plan.selection_mode,
            filtered: plan.filtered,
            dir: plan.dir.clone(),
            dir_display: plan.dir_display.clone(),
            sources: Vec::new(),
            files: plan.files,
            known_bytes: plan.known_bytes,
            unknown_dirs: plan.unknown_dirs,
            symlinks: plan.symlinks,
            total_known: plan.total_known,
        };

        let modal = egui::Modal::new(egui::Id::unique("extract_confirm")).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.label(RichText::new("Извлечение").size(17.0).strong());
            ui.add_space(6.0);

            if plan.filtered {
                ui.label(format!(
                    "Найдено фильтром: {} объектов",
                    plan.files + plan.unknown_dirs
                ));
            } else if plan.selection_mode {
                ui.label(format!("Объектов: {}", plan.files + plan.unknown_dirs));
            } else {
                ui.label(format!(
                    "Каталог: {} — всё содержимое ({} объектов верхнего уровня)",
                    plan.dir_display,
                    plan.files + plan.unknown_dirs
                ));
            }

            if plan.symlinks > 0 {
                ui.label(
                    RichText::new(format!(
                        "Симлинков в наборе: {}. Они будут разыменованы; для симлинка \
                         на каталог скопируется содержимое цели.",
                        plan.symlinks
                    ))
                    .small()
                    .color(WARN),
                );
            }

            ui.add_space(6.0);
            if !plan.selection_mode && self.truncated && plan.dir == self.path_bytes {
                ui.label(
                    RichText::new(
                        "Список в окне усечён до 50 000 записей; копирование всё равно \
                         обойдёт каталог целиком.",
                    )
                    .small()
                    .color(WARN),
                );
            }
            if plan.unknown_dirs > 0 {
                ui.label(
                    RichText::new(format!(
                        "Оценка: {} по {} файлам; размер {} каталог(ов) заранее не известен",
                        format_size(plan.known_bytes),
                        plan.files,
                        plan.unknown_dirs
                    ))
                    .color(WARN),
                );
            } else {
                ui.label(format!(
                    "Оценка: {} ({} файлов)",
                    format_size(plan.known_bytes),
                    plan.files
                ));
            }

            let Some(dest) = self.dest.clone() else {
                self.dialog = Dialog::None;
                return;
            };
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!("Назначение: {}", dest.display()))
                    .small()
                    .weak(),
            );

            match self.free_space {
                Some(free) => {
                    let text = format!("Свободно на диске: {}", format_size(free));
                    let over = plan.total_known.is_some_and(|total| total > free);
                    ui.label(RichText::new(text).color(if over { BAD } else { MUTED }));
                    if over {
                        ui.label(
                            RichText::new(
                                "Оценка превышает свободное место — копирование \
                                 может прерваться!",
                            )
                            .color(BAD)
                            .strong(),
                        );
                    }
                }
                None => {
                    ui.label(
                        RichText::new("Свободное место: неизвестно")
                            .small()
                            .color(WARN),
                    );
                }
            }

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("Начать копирование").clicked() {
                    self.confirm_extract();
                }
                if ui.button("Отмена").clicked() {
                    self.dialog = Dialog::None;
                }
            });
        });

        if modal.should_close() {
            self.dialog = Dialog::None;
        }
    }

    fn show_progress_modal(&mut self, ctx: &Context) {
        let Some(progress) = self.progress.as_ref() else {
            self.dialog = Dialog::None;
            return;
        };
        let mut cancel = false;
        let total = self.expected_total;
        let started = self.extract_started;
        let speed = self.speed.speed_bps;

        egui::Modal::new(egui::Id::unique("extract_progress")).show(ctx, |ui| {
            ui.set_width(470.0);
            ui.label(RichText::new("Копирование…").size(17.0).strong());
            ui.add_space(8.0);

            let fraction = total.map(|total| {
                if total == 0 {
                    1.0
                } else {
                    (progress.bytes as f32 / total as f32).clamp(0.0, 1.0)
                }
            });
            let bar = match fraction {
                Some(f) => egui::ProgressBar::new(f)
                    .desired_width(440.0)
                    .show_percentage(),
                None => egui::ProgressBar::new(0.0)
                    .desired_width(440.0)
                    .animate(true),
            };
            ui.add(bar);
            ui.add_space(6.0);

            if let Some(total) = total {
                ui.label(format!(
                    "{} / {} · {} файлов",
                    format_size(progress.bytes),
                    format_size(total),
                    progress.files
                ));
            } else {
                ui.label(format!(
                    "{} · {} файлов",
                    format_size(progress.bytes),
                    progress.files
                ));
                ui.label(
                    RichText::new("Общий размер заранее не известен")
                        .small()
                        .weak(),
                );
            }
            ui.label(
                RichText::new(truncate(&progress.current, 70))
                    .small()
                    .weak(),
            );

            if let Some(started) = started {
                let elapsed = started.elapsed().as_secs_f64().max(0.1);
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "{} · прошло {}",
                        format_speed(speed),
                        format_elapsed(elapsed)
                    ))
                    .small(),
                );
                if total.is_some() && speed > 1.0 {
                    let remaining =
                        total.unwrap_or(0).saturating_sub(progress.bytes) as f64 / speed;
                    if remaining.is_finite() {
                        ui.label(
                            RichText::new(format!(
                                "Осталось примерно {}",
                                format_elapsed(remaining)
                            ))
                            .small(),
                        );
                    }
                }
            }

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);
            if ui.button("Отменить").clicked() {
                cancel = true;
            }
            ui.label(
                RichText::new("Текущий файл при отмене удаляется; скопированные сохраняются.")
                    .small()
                    .weak(),
            );
        });

        if cancel {
            self.worker.cancel();
        }
    }

    fn show_done_modal(&mut self, ctx: &Context) {
        let Some(summary) = self.summary.as_ref() else {
            self.dialog = Dialog::None;
            return;
        };
        let mut save = false;
        let mut close = false;

        let modal = egui::Modal::new(egui::Id::unique("extract_done")).show(ctx, |ui| {
            ui.set_width(480.0);
            ui.label(RichText::new("Готово").size(17.0).strong());
            ui.add_space(6.0);
            ui.label(format!(
                "Скопировано: {} файлов, {}",
                summary.copied_files,
                format_size(summary.copied_bytes)
            ));
            if summary.canceled {
                ui.label(RichText::new("Операция отменена пользователем.").color(WARN));
            }
            if summary.skipped_total > 0 {
                ui.add_space(4.0);
                ui.label(format!(
                    "Пропущено (симлинки/спецфайлы): {}",
                    summary.skipped_total
                ));
                egui::ScrollArea::vertical()
                    .max_height(120.0)
                    .id_salt("done_skipped")
                    .show(ui, |ui| {
                        for path in &summary.skipped {
                            ui.label(RichText::new(path).small().weak());
                        }
                        if summary.skipped_total as usize > summary.skipped.len() {
                            ui.label(
                                RichText::new(format!(
                                    "…и ещё {}",
                                    summary.skipped_total as usize - summary.skipped.len()
                                ))
                                .small()
                                .weak(),
                            );
                        }
                    });
            }
            if summary.errors_total > 0 {
                ui.add_space(4.0);
                ui.label(RichText::new(format!("Ошибок: {}", summary.errors_total)).color(BAD));
                egui::ScrollArea::vertical()
                    .max_height(120.0)
                    .id_salt("done_errors")
                    .show(ui, |ui| {
                        for error in &summary.errors {
                            ui.label(RichText::new(error).small().color(BAD));
                        }
                        if summary.errors_total as usize > summary.errors.len() {
                            ui.label(
                                RichText::new(format!(
                                    "…и ещё {}",
                                    summary.errors_total as usize - summary.errors.len()
                                ))
                                .color(BAD)
                                .small(),
                            );
                        }
                    });
            }

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("Сохранить отчёт").clicked() {
                    save = true;
                }
                if ui.button("Закрыть").clicked() {
                    close = true;
                }
            });
        });

        if save {
            self.save_report();
        }
        if close || modal.should_close() {
            self.dialog = Dialog::None;
        }
    }

    fn draw_toasts(&mut self, ctx: &Context) {
        let now = Instant::now();
        self.toasts
            .retain(|toast| now.duration_since(toast.born) < TOAST_TTL);
        if self.toasts.is_empty() {
            return;
        }

        let toasts = &self.toasts;
        egui::Area::new(egui::Id::unique("toasts"))
            .order(egui::Order::Foreground)
            .anchor(Align2::RIGHT_BOTTOM, [-12.0, -12.0])
            .show(ctx, |ui| {
                ui.set_max_width(440.0);
                ui.with_layout(egui::Layout::bottom_up(Align::RIGHT), |ui| {
                    for toast in toasts {
                        let color = match toast.kind {
                            ToastKind::Info => ACCENT,
                            ToastKind::Warn => WARN,
                            ToastKind::Error => BAD,
                        };
                        Frame::popup(ui.style())
                            .stroke(Stroke::new(1.0, color))
                            .inner_margin(Margin::same(10))
                            .show(ui, |ui| {
                                ui.set_max_width(420.0);
                                ui.label(RichText::new(&toast.text).size(13.0));
                            });
                    }
                });
            });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.poll();

        let ctx = ui.ctx().clone();
        if self.busy || self.progress.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        } else if !self.toasts.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }

        let browser = self.screen == Screen::Browser;

        egui::Panel::bottom("status_bar")
            .frame(Frame::NONE.inner_margin(Margin::symmetric(10, 5)))
            .show(ui, |ui| self.bottom_panel(ui));
        if browser {
            egui::Panel::left("sidebar")
                .exact_size(SIDEBAR_WIDTH)
                .resizable(false)
                .frame(Frame::NONE.inner_margin(Margin::same(10)))
                .show(ui, |ui| self.sidebar(ui));
        }

        egui::CentralPanel::default()
            .frame(Frame::NONE.inner_margin(Margin::same(10)))
            .show(ui, |ui| match self.screen {
                Screen::Start => self.start_screen(ui),
                Screen::Partitions => self.partitions_screen(ui),
                Screen::Browser => self.browser(ui),
            });

        match self.dialog {
            Dialog::None => {}
            Dialog::Confirm => self.show_confirm_modal(&ctx),
            Dialog::Progress => self.show_progress_modal(&ctx),
            Dialog::Done => self.show_done_modal(&ctx),
        }

        self.draw_toasts(&ctx);
    }
}

fn draw_header(ui: &mut Ui, name_w: f32, key: SortKey, desc: bool) -> Option<SortKey> {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, HEADER_HEIGHT), Sense::hover());
    let x = rect.min.x;
    let y = rect.min.y;

    let name_rect = Rect::from_min_size(egui::pos2(x, y), Vec2::new(name_w, HEADER_HEIGHT));
    let size_rect = Rect::from_min_size(
        egui::pos2(x + name_w, y),
        Vec2::new(COL_SIZE, HEADER_HEIGHT),
    );
    let modified_rect = Rect::from_min_size(
        egui::pos2(x + name_w + COL_SIZE, y),
        Vec2::new(COL_MODIFIED, HEADER_HEIGHT),
    );
    let type_rect = Rect::from_min_size(
        egui::pos2(x + name_w + COL_SIZE + COL_MODIFIED, y),
        Vec2::new(COL_TYPE, HEADER_HEIGHT),
    );

    let mut clicked = None;
    if header_cell(ui, name_rect, "Имя", key == SortKey::Name, desc, false) {
        clicked = Some(SortKey::Name);
    }
    if header_cell(ui, size_rect, "Размер", key == SortKey::Size, desc, true) {
        clicked = Some(SortKey::Size);
    }
    if header_cell(
        ui,
        modified_rect,
        "Изменён (UTC)",
        key == SortKey::Modified,
        desc,
        true,
    ) {
        clicked = Some(SortKey::Modified);
    }
    if header_cell(ui, type_rect, "Тип", key == SortKey::Type, desc, false) {
        clicked = Some(SortKey::Type);
    }

    ui.painter().hline(
        rect.x_range(),
        rect.bottom(),
        Stroke::new(0.5, ui.visuals().widgets.noninteractive.bg_stroke.color),
    );
    clicked
}

fn header_cell(
    ui: &mut Ui,
    rect: Rect,
    label: &str,
    active: bool,
    desc: bool,
    right_aligned: bool,
) -> bool {
    let response = ui.interact(rect, ui.scope_id().with(("header", label)), Sense::click());
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, 3.0, ui.visuals().widgets.hovered.bg_fill);
    }

    let text = if active {
        if desc {
            format!("{label} v")
        } else {
            format!("{label} ^")
        }
    } else {
        label.to_string()
    };
    let (pos, align) = if right_aligned {
        (
            egui::pos2(rect.max.x - 8.0, rect.center().y),
            Align2::RIGHT_CENTER,
        )
    } else {
        (
            egui::pos2(rect.min.x + 6.0, rect.center().y),
            Align2::LEFT_CENTER,
        )
    };
    ui.painter().text(
        pos,
        align,
        text,
        FontId::proportional(13.0),
        ui.visuals().strong_text_color(),
    );
    response.clicked()
}

#[allow(clippy::too_many_arguments)]
fn draw_row(
    ui: &mut Ui,
    entry: &Entry,
    row: usize,
    index: usize,
    selected: bool,
    cursor: bool,
    scroll: bool,
    selection: &mut Selection,
    cursor_row: &mut Option<usize>,
    anchor_row: &mut Option<usize>,
    order: &[usize],
    actions: &mut Vec<RowAction>,
) {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, ROW_HEIGHT), Sense::click());

    if scroll {
        response.scroll_to_me(Some(Align::Center));
    }

    if response.double_clicked() && entry.is_dir {
        actions.push(RowAction::Enter(entry.path_bytes.clone()));
    }
    if response.clicked() {
        let (ctrl, shift) = ui.input(|i| (i.modifiers.ctrl, i.modifiers.shift));
        if shift {
            let anchor = anchor_row.unwrap_or(row);
            let (lo, hi) = if anchor <= row {
                (anchor, row)
            } else {
                (row, anchor)
            };
            selection.set_indices(order[lo..=hi].iter().copied());
        } else if ctrl {
            selection.toggle(index);
            *anchor_row = Some(row);
        } else {
            selection.select_only(index);
            *anchor_row = Some(row);
        }
        *cursor_row = Some(row);
    } else if response.secondary_clicked() {
        if !selected {
            selection.select_only(index);
            *anchor_row = Some(row);
        }
        *cursor_row = Some(row);
    }

    response.context_menu(|ui| {
        if entry.is_dir && ui.button("Открыть").clicked() {
            actions.push(RowAction::Enter(entry.path_bytes.clone()));
            ui.close();
        }
        if ui.button("Извлечь выделенное…").clicked() {
            actions.push(RowAction::ExtractSelection);
            ui.close();
        }
        if entry.is_dir && ui.button("Извлечь содержимое каталога…").clicked()
        {
            actions.push(RowAction::ExtractAllHere(
                entry.path_bytes.clone(),
                entry.is_symlink,
            ));
            ui.close();
        }
    });

    let visuals = ui.visuals();
    let hovered_fill = visuals.widgets.hovered.bg_fill;
    let bg = if selected {
        visuals.selection.bg_fill
    } else if cursor || response.hovered() {
        hovered_fill
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, 3.0, bg);
    }

    let text_color = if selected {
        visuals.selection.stroke.color
    } else {
        visuals.text_color()
    };
    let name_color = if entry.is_dir {
        ACCENT
    } else if entry.is_symlink {
        WARN
    } else {
        text_color
    };
    let (type_text, type_color) = if entry.is_dir {
        ("каталог", ACCENT)
    } else if entry.is_symlink {
        ("симлинк", WARN)
    } else {
        ("файл", MUTED)
    };

    let name_w = (width - COL_TYPE - COL_MODIFIED - COL_SIZE).max(120.0);
    let suffix = if entry.is_symlink { " ->" } else { "" };
    let name_clip = egui::Rect::from_min_max(
        rect.min,
        egui::pos2((rect.min.x + name_w).max(rect.min.x), rect.max.y),
    );
    ui.painter().with_clip_rect(name_clip).text(
        egui::pos2(rect.min.x + 6.0, rect.center().y),
        Align2::LEFT_CENTER,
        format!("{}{}", entry.name, suffix),
        FontId::proportional(13.5),
        name_color,
    );

    ui.painter().text(
        egui::pos2(rect.min.x + name_w + COL_SIZE - 8.0, rect.center().y),
        Align2::RIGHT_CENTER,
        &entry.size_text,
        FontId::proportional(12.5),
        text_color,
    );

    ui.painter().text(
        egui::pos2(
            rect.min.x + name_w + COL_SIZE + COL_MODIFIED - 8.0,
            rect.center().y,
        ),
        Align2::RIGHT_CENTER,
        &entry.time_text,
        FontId::proportional(12.5),
        text_color,
    );

    ui.painter().text(
        egui::pos2(
            rect.min.x + name_w + COL_SIZE + COL_MODIFIED + 6.0,
            rect.center().y,
        ),
        Align2::LEFT_CENTER,
        type_text,
        FontId::proportional(12.0),
        type_color,
    );

    ui.painter().hline(
        rect.x_range(),
        rect.bottom(),
        Stroke::new(0.5, visuals.widgets.noninteractive.bg_stroke.color),
    );
}

fn readonly_badge(ui: &mut Ui) {
    Frame::NONE
        .fill(Color32::from_rgb(0x12, 0x2b, 0x22))
        .stroke(Stroke::new(1.0, GOOD))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(RichText::new("READ-ONLY").strong().small().color(GOOD));
        });
}

fn admin_badge(ui: &mut Ui, admin: bool) -> bool {
    let (color, text, tip) = if admin {
        (
            GOOD,
            "ADMIN",
            "Права администратора есть: доступны физические диски.",
        )
    } else {
        (
            BAD,
            "NO ADMIN",
            "Программа запущена без прав администратора. Нажмите, чтобы \
             перезапустить с повышением прав.",
        )
    };

    let font = FontId::proportional(11.5);
    let text_width = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font.clone(), color)
        .size()
        .x;
    let icon_size = 15.0;
    let gap = 5.0;
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(icon_size + gap + text_width, 18.0),
        if admin {
            Sense::hover()
        } else {
            Sense::click()
        },
    );

    let painter = ui.painter();
    let cx = rect.left() + icon_size / 2.0;
    let top = rect.center().y - icon_size / 2.0;
    let half = icon_size * 0.43;
    let shoulder = top + icon_size * 0.16;
    let waist = top + icon_size * 0.56;
    let bottom = top + icon_size;

    painter.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(cx, top),
            egui::pos2(cx + half, shoulder),
            egui::pos2(cx + half, waist),
            egui::pos2(cx, bottom),
            egui::pos2(cx - half, waist),
            egui::pos2(cx - half, shoulder),
        ],
        color,
        Stroke::NONE,
    ));

    if admin {
        painter.line_segment(
            [
                egui::pos2(cx - half * 0.48, top + icon_size * 0.52),
                egui::pos2(cx - half * 0.10, top + icon_size * 0.70),
            ],
            Stroke::new(1.6, Color32::WHITE),
        );
        painter.line_segment(
            [
                egui::pos2(cx - half * 0.10, top + icon_size * 0.70),
                egui::pos2(cx + half * 0.52, top + icon_size * 0.36),
            ],
            Stroke::new(1.6, Color32::WHITE),
        );
    } else {
        painter.line_segment(
            [
                egui::pos2(cx, top + icon_size * 0.30),
                egui::pos2(cx, top + icon_size * 0.62),
            ],
            Stroke::new(1.6, Color32::WHITE),
        );
        painter.circle_filled(egui::pos2(cx, top + icon_size * 0.76), 1.2, Color32::WHITE);
    }

    painter.text(
        egui::pos2(rect.left() + icon_size + gap, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        font,
        color,
    );

    let response = response.on_hover_text(tip);
    !admin && response.clicked()
}

fn supported_info(ui: &mut Ui) {
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new("Поддерживается:")
                .small()
                .strong()
                .color(MUTED),
        );
        ui.label(
            RichText::new(
                "ext2/3/4 (extents, 64bit, flex_bg, metadata_csum, htree) · \
                 MBR/GPT/EBR · образы .img/.raw/.dd",
            )
            .small()
            .weak(),
        );
    });
    ui.label(
        RichText::new(
            "Не поддерживается: inline_data, bigalloc, encryption, casefold, meta_bg — \
             раздел будет отклонён с понятным пояснением.",
        )
        .small()
        .weak(),
    );
}

fn badge(ui: &mut Ui, text: &str, color: Color32) {
    Frame::NONE
        .stroke(Stroke::new(1.0, color))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).small().color(color));
        });
}

fn kv_line(ui: &mut Ui, key: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{key}:")).small().weak());
        ui.label(RichText::new(value).small());
    });
}

fn source_card(ui: &mut Ui, width: f32, title: &str, description: &str, button: &str) -> bool {
    let mut button_clicked = false;
    let response = Frame::group(ui.style())
        .stroke(Stroke::new(1.0, ACCENT.gamma_multiply(0.5)))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(width);
            ui.vertical_centered(|ui| {
                ui.add(
                    egui::Label::new(RichText::new(title).size(16.0).strong())
                        .halign(Align::Center),
                );
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(RichText::new(description).small().color(MUTED))
                        .halign(Align::Center),
                );
                ui.add_space(8.0);
                if ui.button(button).clicked() {
                    button_clicked = true;
                }
            });
        });
    button_clicked || response.response.clicked()
}

fn display_label(info: &FsInfo) -> String {
    if info.label.is_empty() {
        "(без метки)".to_string()
    } else {
        info.label.clone()
    }
}

fn part_number(part: &PartitionInfo) -> String {
    part.number
        .map(|n| format!("#{n}"))
        .unwrap_or_else(|| "#—".to_string())
}

fn compare_entries(a: &Entry, b: &Entry, key: SortKey, desc: bool) -> std::cmp::Ordering {
    let by_key = match key {
        SortKey::Name => a.name_lower.cmp(&b.name_lower),
        SortKey::Size => a.size.cmp(&b.size),
        SortKey::Modified => modified_key(a).cmp(&modified_key(b)),
        SortKey::Type => type_rank(a).cmp(&type_rank(b)),
    };
    let by_key = if desc { by_key.reverse() } else { by_key };

    b.is_dir.cmp(&a.is_dir).then_with(|| by_key)
}

fn modified_key(entry: &Entry) -> (u8, i64) {
    match entry.modified {
        Some(seconds) => (0, seconds),
        None => (1, 0),
    }
}

fn type_rank(entry: &Entry) -> u8 {
    if entry.is_dir {
        0
    } else if entry.is_symlink {
        1
    } else {
        2
    }
}

fn format_speed(bps: f64) -> String {
    if bps <= 0.0 {
        "скорость: —".to_string()
    } else {
        format!("скорость: {}/с", format_size(bps as u64))
    }
}

fn format_elapsed(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

fn timestamp_now() -> String {
    let duration = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let seconds = duration.as_secs() as i64;
    let millis = duration.subsec_millis();
    let days = seconds.div_euclid(86_400);
    let seconds_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}_{:02}-{:02}-{:02}-{millis:03}",
        seconds_of_day / 3600,
        (seconds_of_day % 3600) / 60,
        seconds_of_day % 60
    )
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn apply_theme(ctx: &Context) {
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::from_rgb(0x1b, 0x1d, 0x21);
        visuals.window_fill = Color32::from_rgb(0x22, 0x24, 0x29);
        visuals.extreme_bg_color = Color32::from_rgb(0x14, 0x16, 0x19);
        visuals.selection.bg_fill = ACCENT.gamma_multiply(0.25);
        visuals.selection.stroke = Stroke::new(1.0, ACCENT);
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(0x2a, 0x2d, 0x33);
        visuals.widgets.active.bg_fill = ACCENT.gamma_multiply(0.35);
        visuals.widgets.noninteractive.bg_stroke =
            Stroke::new(0.5, Color32::from_rgb(0x33, 0x36, 0x3c));
        visuals.hyperlink_color = ACCENT;
        visuals.override_text_color = Some(Color32::from_rgb(0xe6, 0xe9, 0xed));
        visuals.window_corner_radius = 6.0.into();
        visuals.menu_corner_radius = 4.0.into();
        style.visuals = visuals;
        style.spacing.item_spacing = Vec2::new(8.0, 4.0);
        style.spacing.button_padding = Vec2::new(10.0, 4.0);
        style
            .text_styles
            .insert(egui::TextStyle::Body, FontId::proportional(14.5));
    });
}
