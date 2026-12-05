use std::collections::HashSet;
use std::io;

use crate::source::ReadAt;

const SECTOR: u64 = 512;

#[derive(Clone, Debug)]
pub struct RawPartition {
    pub table: &'static str,
    pub number: Option<u32>,
    pub type_name: String,
    pub offset: u64,
    pub size: u64,
}

fn rd32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn rd64(b: &[u8], o: usize) -> u64 {
    let mut v = [0u8; 8];
    v.copy_from_slice(&b[o..o + 8]);
    u64::from_le_bytes(v)
}

pub fn partition_type_name(t: u8) -> String {
    let name = match t {
        0x01 => "FAT12",
        0x04 | 0x06 | 0x0e => "FAT16",
        0x07 => "NTFS/exFAT",
        0x0b | 0x0c => "FAT32",
        0x05 | 0x0f => "Расширенный",
        0x82 => "Linux swap",
        0x83 => "Linux",
        0x8e => "Linux LVM",
        0xee => "GPT (защитный)",
        0xef => "EFI",
        0xa5 => "FreeBSD",
        0xaf => "HFS+",
        _ => return format!("0x{t:02X}"),
    };
    name.to_string()
}

fn gpt_type_name(guid: &[u8]) -> String {
    const LINUX_DATA: [u8; 16] = [
        0xaf, 0x3d, 0xc6, 0x0f, 0x83, 0x84, 0x72, 0x47, 0x8e, 0x79, 0x3d, 0x69, 0xd8, 0x47, 0x7d,
        0xe4,
    ];
    const EFI_SYSTEM: [u8; 16] = [
        0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9,
        0x3b,
    ];
    const MS_BASIC: [u8; 16] = [
        0xa2, 0xa0, 0xd0, 0xeb, 0xe5, 0xb9, 0x33, 0x44, 0x87, 0xc0, 0x68, 0xb6, 0xb7, 0x26, 0x99,
        0xc7,
    ];
    const LINUX_ROOT_X86: [u8; 16] = [
        0x44, 0x47, 0xd0, 0x8b, 0xbe, 0x3d, 0x4c, 0x4f, 0x8e, 0x79, 0x3d, 0x69, 0xd8, 0x47, 0x7d,
        0xe4,
    ];
    if guid == LINUX_DATA || guid == LINUX_ROOT_X86 {
        "Linux data".to_string()
    } else if guid == EFI_SYSTEM {
        "EFI System".to_string()
    } else if guid == MS_BASIC {
        "Microsoft basic data".to_string()
    } else {
        "GPT раздел".to_string()
    }
}

pub fn detect_partitions<R: ReadAt>(
    reader: &mut R,
    total_size: Option<u64>,
) -> io::Result<Vec<RawPartition>> {
    let mut sector = [0u8; 512];
    reader.read_at(0, &mut sector)?;

    if sector[510] != 0x55 || sector[511] != 0xAA {
        return Ok(fallback(total_size));
    }

    let has_gpt = (0..4).any(|i| sector[446 + i * 16 + 4] == 0xEE);
    if has_gpt
        && let Ok(parts) = parse_gpt(reader)
        && !parts.is_empty()
    {
        return Ok(parts);
    }

    let mut parts = Vec::new();
    for i in 0..4 {
        let o = 446 + i * 16;
        let part_type = sector[o + 4];
        let lba = u64::from(rd32(&sector, o + 8));
        let count = u64::from(rd32(&sector, o + 12));
        if count == 0 {
            continue;
        }
        if part_type == 0x05 || part_type == 0x0f {
            let _ = parse_ebr(reader, lba, &mut parts);
        } else {
            parts.push(RawPartition {
                table: "MBR",
                number: Some(i as u32 + 1),
                type_name: partition_type_name(part_type),
                offset: lba * SECTOR,
                size: count * SECTOR,
            });
        }
    }

    if parts.is_empty() {
        Ok(fallback(total_size))
    } else {
        Ok(parts)
    }
}

fn fallback(total_size: Option<u64>) -> Vec<RawPartition> {
    total_size
        .filter(|size| *size > 0)
        .map(|size| RawPartition {
            table: "Образ",
            number: None,
            type_name: "Файловая система".to_string(),
            offset: 0,
            size,
        })
        .into_iter()
        .collect()
}

fn parse_ebr<R: ReadAt>(
    reader: &mut R,
    ext_start_lba: u64,
    out: &mut Vec<RawPartition>,
) -> io::Result<()> {
    let mut ebr_lba = ext_start_lba;
    let mut seen = HashSet::new();
    for logical in 1..=64u32 {
        if !seen.insert(ebr_lba) {
            break;
        }
        let mut sector = [0u8; 512];
        let offset = ebr_lba
            .checked_mul(SECTOR)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "EBR offset"))?;
        if reader.read_at(offset, &mut sector).is_err() {
            break;
        }
        if sector[510] != 0x55 || sector[511] != 0xAA {
            break;
        }

        let o = 446;
        let part_type = sector[o + 4];
        let rel_lba = u64::from(rd32(&sector, o + 8));
        let count = u64::from(rd32(&sector, o + 12));
        if part_type != 0 && count != 0 {
            let start_lba = ebr_lba
                .checked_add(rel_lba)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "EBR LBA"))?;
            out.push(RawPartition {
                table: "EBR",
                number: Some(logical),
                type_name: partition_type_name(part_type),
                offset: start_lba * SECTOR,
                size: count * SECTOR,
            });
        }

        let link = o + 16;
        let next_rel = u64::from(rd32(&sector, link + 8));
        if next_rel == 0 {
            break;
        }
        ebr_lba = ext_start_lba
            .checked_add(next_rel)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "EBR link"))?;
    }
    Ok(())
}

#[allow(clippy::items_after_test_module)]
#[cfg(test)]
mod tests {
    use super::*;

    struct Mem(Vec<u8>);

    impl ReadAt for Mem {
        fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
            let start = usize::try_from(offset)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "offset"))?;
            let end = start
                .checked_add(buf.len())
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "len"))?;
            if end > self.0.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof"));
            }
            buf.copy_from_slice(&self.0[start..end]);
            Ok(())
        }
    }

    #[test]
    fn parses_mbr() {
        let mut data = vec![0u8; 4096];
        data[510] = 0x55;
        data[511] = 0xAA;

        let entry = 446;
        data[entry + 4] = 0x83;
        data[entry + 8..entry + 12].copy_from_slice(&2048u32.to_le_bytes());
        data[entry + 12..entry + 16].copy_from_slice(&1000u32.to_le_bytes());

        let mut mem = Mem(data);
        let parts = detect_partitions(&mut mem, Some(4096)).unwrap();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].table, "MBR");
        assert_eq!(parts[0].number, Some(1));
        assert_eq!(parts[0].offset, 2048 * 512);
        assert_eq!(parts[0].size, 1000 * 512);
        assert_eq!(parts[0].type_name, "Linux");
    }

    #[test]
    fn falls_back_to_whole_image() {
        let mem = Mem(vec![0u8; 4096]);
        let mut mem = mem;
        let parts = detect_partitions(&mut mem, Some(12345)).unwrap();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].offset, 0);
        assert_eq!(parts[0].size, 12345);
    }

    #[test]
    fn parses_gpt() {
        let mut data = vec![0u8; 4096];
        data[510] = 0x55;
        data[511] = 0xAA;

        data[446 + 4] = 0xEE;
        data[446 + 8..446 + 12].copy_from_slice(&1u32.to_le_bytes());
        data[446 + 12..446 + 16].copy_from_slice(&1u32.to_le_bytes());

        data[512..520].copy_from_slice(b"EFI PART");
        data[512 + 72..512 + 80].copy_from_slice(&2u64.to_le_bytes());
        data[512 + 80..512 + 84].copy_from_slice(&1u32.to_le_bytes());
        data[512 + 84..512 + 88].copy_from_slice(&128u32.to_le_bytes());

        let e = 1024;
        data[e..e + 16].copy_from_slice(&[
            0xaf, 0x3d, 0xc6, 0x0f, 0x83, 0x84, 0x72, 0x47, 0x8e, 0x79, 0x3d, 0x69, 0xd8, 0x47,
            0x7d, 0xe4,
        ]);
        data[e + 32..e + 40].copy_from_slice(&2048u64.to_le_bytes());
        data[e + 40..e + 48].copy_from_slice(&3047u64.to_le_bytes());

        let mut mem = Mem(data);
        let parts = detect_partitions(&mut mem, Some(4096)).unwrap();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].table, "GPT");
        assert_eq!(parts[0].offset, 2048 * 512);
        assert_eq!(parts[0].size, 1000 * 512);
        assert!(parts[0].type_name.contains("Linux"));
    }
}

fn parse_gpt<R: ReadAt>(reader: &mut R) -> io::Result<Vec<RawPartition>> {
    let mut header = [0u8; 512];
    reader.read_at(SECTOR, &mut header)?;
    if &header[0..8] != b"EFI PART" {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "no GPT header"));
    }

    let entries_lba = rd64(&header, 72);
    let count = rd32(&header, 80);
    let entry_size = rd32(&header, 84);
    if !(128..=4096).contains(&entry_size) || count == 0 || count > 4096 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "bad GPT table"));
    }

    let total = usize::try_from(u64::from(count) * u64::from(entry_size))
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "GPT table too large"))?;
    let mut table = vec![0u8; total];
    let entries_offset = entries_lba
        .checked_mul(SECTOR)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "GPT table offset"))?;
    reader.read_at(entries_offset, &mut table)?;

    let mut out = Vec::new();
    let entry_size = entry_size as usize;
    for i in 0..count as usize {
        let entry = &table[i * entry_size..(i + 1) * entry_size];
        if entry[0..16].iter().all(|b| *b == 0) {
            continue;
        }
        let first = rd64(entry, 32);
        let last = rd64(entry, 40);
        if last < first {
            continue;
        }
        let name_utf16: Vec<u16> = entry[56..56 + 72]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .take_while(|c| *c != 0)
            .collect();
        let name = String::from_utf16_lossy(&name_utf16);
        let mut type_name = gpt_type_name(&entry[0..16]);
        if !name.is_empty() {
            type_name.push_str(" / ");
            type_name.push_str(&name);
        }
        let offset = first
            .checked_mul(SECTOR)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "GPT partition offset"))?;
        let sectors = (last - first)
            .checked_add(1)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "GPT partition size"))?;
        let size = sectors
            .checked_mul(SECTOR)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "GPT partition size"))?;
        out.push(RawPartition {
            table: "GPT",
            number: Some(i as u32 + 1),
            type_name,
            offset,
            size,
        });
    }
    Ok(out)
}
