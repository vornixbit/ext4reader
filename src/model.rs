use std::collections::BTreeSet;

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["Б", "КБ", "МБ", "ГБ", "ТБ", "ПБ"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} Б")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub fn format_time(seconds: Option<i64>) -> String {
    let Some(seconds) = seconds else {
        return "—".to_string();
    };
    let days = seconds.div_euclid(86_400);
    let seconds_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3600;
    let minute = (seconds_of_day % 3600) / 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

pub fn name_matches_lower(name_lower: &str, needle_lower: &str, needle_escaped: &str) -> bool {
    needle_lower.is_empty()
        || name_lower.contains(needle_lower)
        || name_lower.contains(needle_escaped)
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,

    pub name_lower: String,

    pub path_bytes: Vec<u8>,

    pub size_text: String,

    pub time_text: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,

    pub modified: Option<i64>,
    pub mode: u16,
}

#[derive(Clone, Debug)]
pub struct PartitionInfo {
    pub index: usize,

    pub table: String,

    pub number: Option<u32>,

    pub type_name: String,

    pub offset: u64,
    pub size: u64,
    pub is_ext4: bool,
    pub fs: Option<SuperblockInfo>,

    pub note: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SuperblockInfo {
    pub block_size: u32,
    pub inode_size: u16,
    pub inodes_count: u32,
    pub blocks_count: u64,
    pub blocks_per_group: u32,
    pub inodes_per_group: u32,
    pub first_data_block: u32,
    pub compat: u32,
    pub incompat: u32,
    pub ro_compat: u32,
    pub state: u16,
    pub errors: u16,
    pub revision: u32,
    pub desc_size: u16,
    pub label: String,
    pub uuid: String,
    pub journal_inum: u32,
}

impl SuperblockInfo {
    pub fn clean(&self) -> bool {
        self.state & 1 != 0 && self.incompat & 0x4 == 0 && self.ro_compat & 0x1_0000 == 0
    }

    pub fn needs_recovery(&self) -> bool {
        !self.clean()
    }

    pub fn replays_journal(&self) -> bool {
        self.compat & 0x4 != 0 && self.incompat & 0x4 != 0
    }

    pub fn feature_names(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (bit, name) in COMPAT_FEATURES {
            if self.compat & bit != 0 {
                out.push((*name).to_string());
            }
        }
        for (bit, name) in INCOMPAT_FEATURES {
            if self.incompat & bit != 0 {
                out.push((*name).to_string());
            }
        }
        for (bit, name) in RO_COMPAT_FEATURES {
            if self.ro_compat & bit != 0 {
                out.push((*name).to_string());
            }
        }
        out
    }

    pub fn unsupported(&self) -> Vec<&'static str> {
        let mut out = Vec::new();

        if self.incompat & 0x2 == 0 {
            out.push("filetype (missing — ext4-view requires it)");
        }

        if self.incompat & 0x4 != 0 && (self.incompat & 0x80 == 0 || self.ro_compat & 0x400 == 0) {
            out.push("recover (journal replay requires 64bit + metadata_csum)");
        }

        if self.incompat & 0x8000 != 0 {
            out.push("inline_data");
        }
        if self.incompat & 0x1_0000 != 0 {
            out.push("encrypt");
        }
        if self.incompat & 0x2_0000 != 0 {
            out.push("casefold");
        }
        if self.incompat & 0x1 != 0 {
            out.push("compression");
        }
        if self.incompat & 0x8 != 0 {
            out.push("journal_dev");
        }
        if self.incompat & 0x10 != 0 {
            out.push("meta_bg");
        }
        if self.incompat & 0x100 != 0 {
            out.push("mmp");
        }
        if self.incompat & 0x400 != 0 {
            out.push("ea_inode");
        }
        if self.incompat & 0x1000 != 0 {
            out.push("dirdata");
        }
        if self.incompat & 0x4000 != 0 {
            out.push("large_dir");
        }
        if self.ro_compat & 0x200 != 0 {
            out.push("bigalloc");
        }
        out
    }
}

pub const COMPAT_FEATURES: &[(u32, &str)] = &[
    (0x4, "has_journal"),
    (0x8, "ext_attr"),
    (0x10, "resize_inode"),
    (0x20, "dir_index"),
    (0x200, "sparse_super2"),
    (0x400, "fast_commit"),
    (0x1000, "orphan_file"),
];

pub const INCOMPAT_FEATURES: &[(u32, &str)] = &[
    (0x1, "compression"),
    (0x2, "filetype"),
    (0x4, "recover"),
    (0x8, "journal_dev"),
    (0x10, "meta_bg"),
    (0x40, "extents"),
    (0x80, "64bit"),
    (0x100, "mmp"),
    (0x200, "flex_bg"),
    (0x400, "ea_inode"),
    (0x1000, "dirdata"),
    (0x2000, "csum_seed"),
    (0x4000, "large_dir"),
    (0x8000, "inline_data"),
    (0x1_0000, "encrypt"),
    (0x2_0000, "casefold"),
];

pub const RO_COMPAT_FEATURES: &[(u32, &str)] = &[
    (0x1, "sparse_super"),
    (0x2, "large_file"),
    (0x4, "btree_dir"),
    (0x8, "huge_file"),
    (0x10, "gdt_csum"),
    (0x20, "dir_nlink"),
    (0x40, "extra_isize"),
    (0x100, "quota"),
    (0x200, "bigalloc"),
    (0x400, "metadata_csum"),
    (0x1000, "readonly"),
    (0x2000, "project"),
    (0x8000, "verity"),
    (0x1_0000, "orphan_present"),
];

#[derive(Clone, Debug)]
pub struct FsInfo {
    pub label: String,
    pub uuid: String,
    pub block_size: u32,
    pub inode_size: u16,
    pub features: Vec<String>,
    pub unsupported: Vec<String>,
    pub clean: bool,

    pub replays_journal: bool,
}

impl From<&SuperblockInfo> for FsInfo {
    fn from(sb: &SuperblockInfo) -> Self {
        Self {
            label: sb.label.clone(),
            uuid: sb.uuid.clone(),
            block_size: sb.block_size,
            inode_size: sb.inode_size,
            features: sb.feature_names(),
            unsupported: sb.unsupported().into_iter().map(str::to_string).collect(),
            clean: sb.clean(),
            replays_journal: sb.replays_journal(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub files: u64,
    pub bytes: u64,
    pub current: String,
}

#[derive(Clone, Debug, Default)]
pub struct Summary {
    pub copied_files: u64,
    pub copied_bytes: u64,

    pub skipped: Vec<String>,
    pub skipped_total: u64,

    pub errors: Vec<String>,
    pub errors_total: u64,
    pub canceled: bool,
}

impl Summary {
    const MAX_DETAILS: usize = 1000;

    pub fn add_skipped(&mut self, text: String) {
        self.skipped_total += 1;
        if self.skipped.len() < Self::MAX_DETAILS {
            self.skipped.push(text);
        }
    }

    pub fn add_error(&mut self, text: String) {
        self.errors_total += 1;
        if self.errors.len() < Self::MAX_DETAILS {
            self.errors.push(text);
        }
    }
}

#[derive(Default, Debug)]
pub struct Selection {
    pub indices: BTreeSet<usize>,

    pub revision: u64,
}

#[allow(clippy::items_after_test_module)]
#[cfg(test)]
mod tests {
    use super::name_matches_lower;

    #[test]
    fn filter_accepts_raw_and_escaped_percent() {
        let escaped = |needle: &str| needle.replace('%', "%25");

        assert!(name_matches_lower("100%25.txt", "100%", &escaped("100%")));
        assert!(name_matches_lower(
            "100%25.txt",
            "100%25",
            &escaped("100%25")
        ));
        assert!(!name_matches_lower("100%25.txt", "101%", &escaped("101%")));

        assert!(name_matches_lower("%ff", "%ff", &escaped("%ff")));
    }
}

impl Selection {
    fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn clear(&mut self) {
        self.indices.clear();
        self.bump();
    }

    pub fn toggle(&mut self, index: usize) {
        if !self.indices.remove(&index) {
            self.indices.insert(index);
        }
        self.bump();
    }

    pub fn select_only(&mut self, index: usize) {
        self.indices.clear();
        self.indices.insert(index);
        self.bump();
    }

    pub fn set_indices<I: IntoIterator<Item = usize>>(&mut self, indices: I) {
        self.indices.clear();
        self.indices.extend(indices);
        self.bump();
    }

    pub fn retain<F>(&mut self, mut keep: F)
    where
        F: FnMut(&usize) -> bool,
    {
        self.indices.retain(&mut keep);
        self.bump();
    }
}
