use std::error::Error;
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::path::Path;

use ext4_view::Ext4Read;

use crate::model::SuperblockInfo;

const DEFAULT_SECTOR: u64 = 512;

const LARGE_SECTOR: u64 = 4096;

const SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;

const SHARE_READ: u32 = 0x1;

pub const EXT4_MAGIC: u16 = 0xEF53;

pub fn describe_open_error(error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(5) => {
            format!("доступ запрещён — запустите приложение от имени администратора ({error})")
        }
        Some(32) => format!("файл или устройство занято другой программой ({error})"),
        _ => error.to_string(),
    }
}

pub trait ReadAt {
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()>;
}

pub struct FileReader {
    file: File,
}

impl FileReader {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ)
            .open(path)?;
        Ok(Self { file })
    }

    pub fn size(&self) -> io::Result<u64> {
        Ok(self.file.metadata()?.len())
    }
}

impl ReadAt for FileReader {
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.read_exact(buf)
    }
}

impl Ext4Read for FileReader {
    fn read(
        &mut self,
        start_byte: u64,
        dst: &mut [u8],
    ) -> Result<(), Box<dyn Error + Send + Sync + 'static>> {
        self.read_at(start_byte, dst)?;
        Ok(())
    }
}

pub struct DeviceReader {
    file: File,
    sector: u64,

    bounce: Vec<u8>,
}

impl DeviceReader {
    pub fn open(index: u32) -> io::Result<Self> {
        let path = format!(r"\\.\PhysicalDrive{index}");
        let file = OpenOptions::new()
            .read(true)
            .share_mode(SHARE_ALL)
            .open(path)?;
        Ok(Self {
            file,
            sector: DEFAULT_SECTOR,
            bounce: Vec::new(),
        })
    }

    pub fn is_available(index: u32) -> bool {
        Self::open(index).is_ok()
    }

    pub fn sector_size(&self) -> u64 {
        self.sector
    }
}

fn read_aligned(
    file: &mut File,
    sector: &mut u64,
    bounce: &mut Vec<u8>,
    offset: u64,
    buf: &mut [u8],
) -> io::Result<()> {
    if buf.is_empty() {
        return Ok(());
    }

    let size = *sector;
    let aligned_start = offset / size * size;
    let end = offset
        .checked_add(buf.len() as u64)
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "offset overflow"))?;
    let aligned_end = end
        .div_ceil(size)
        .checked_mul(size)
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "aligned end overflow"))?;
    let len = usize::try_from(aligned_end - aligned_start)
        .map_err(|_| io::Error::new(ErrorKind::InvalidInput, "read is too large"))?;

    bounce.resize(len, 0);
    let result = (|| -> io::Result<()> {
        let mut done = 0usize;
        while done < bounce.len() {
            let n = file.seek_read(&mut bounce[done..], aligned_start + done as u64)?;
            if n == 0 {
                return Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "raw device returned zero bytes",
                ));
            }
            done += n;
        }
        Ok(())
    })();

    match result {
        Ok(()) => {
            let skip = usize::try_from(offset - aligned_start)
                .map_err(|_| io::Error::new(ErrorKind::InvalidInput, "offset"))?;
            buf.copy_from_slice(&bounce[skip..skip + buf.len()]);
            Ok(())
        }
        Err(err) if err.raw_os_error() == Some(87) && *sector == DEFAULT_SECTOR => {
            *sector = LARGE_SECTOR;
            read_aligned(file, sector, bounce, offset, buf)
        }
        Err(err) => Err(err),
    }
}

impl ReadAt for DeviceReader {
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        read_aligned(
            &mut self.file,
            &mut self.sector,
            &mut self.bounce,
            offset,
            buf,
        )
    }
}

impl Ext4Read for DeviceReader {
    fn read(
        &mut self,
        start_byte: u64,
        dst: &mut [u8],
    ) -> Result<(), Box<dyn Error + Send + Sync + 'static>> {
        self.read_at(start_byte, dst)?;
        Ok(())
    }
}

pub enum AnyReader {
    File(FileReader),
    Device(DeviceReader),
}

impl ReadAt for AnyReader {
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        match self {
            Self::File(r) => r.read_at(offset, buf),
            Self::Device(r) => r.read_at(offset, buf),
        }
    }
}

impl Ext4Read for AnyReader {
    fn read(
        &mut self,
        start_byte: u64,
        dst: &mut [u8],
    ) -> Result<(), Box<dyn Error + Send + Sync + 'static>> {
        self.read_at(start_byte, dst)?;
        Ok(())
    }
}

pub struct PartitionReader<R> {
    inner: R,
    offset: u64,
    len: u64,
}

impl<R> PartitionReader<R> {
    pub fn new(inner: R, offset: u64, len: u64) -> Self {
        Self { inner, offset, len }
    }
}

impl<R: ReadAt> ReadAt for PartitionReader<R> {
    fn read_at(&mut self, start: u64, buf: &mut [u8]) -> io::Result<()> {
        if buf.is_empty() {
            return Ok(());
        }
        let end = start
            .checked_add(buf.len() as u64)
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "offset overflow"))?;
        if end > self.len {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "read past the end of the partition",
            ));
        }
        let absolute = self
            .offset
            .checked_add(start)
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "offset overflow"))?;
        self.inner.read_at(absolute, buf)
    }
}

impl<R: Ext4Read> Ext4Read for PartitionReader<R> {
    fn read(
        &mut self,
        start_byte: u64,
        dst: &mut [u8],
    ) -> Result<(), Box<dyn Error + Send + Sync + 'static>> {
        if dst.is_empty() {
            return Ok(());
        }
        let end = start_byte
            .checked_add(dst.len() as u64)
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "offset overflow"))?;
        if end > self.len {
            return Err(Box::new(io::Error::new(
                ErrorKind::UnexpectedEof,
                "read past the end of the partition",
            )));
        }
        let absolute = self
            .offset
            .checked_add(start_byte)
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "offset overflow"))?;
        self.inner.read(absolute, dst)
    }
}

fn rd16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn rd32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

pub fn read_superblock<R: ReadAt>(reader: &mut R, base: u64) -> io::Result<Option<SuperblockInfo>> {
    let superblock_offset = base
        .checked_add(1024)
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "superblock offset overflow"))?;
    let mut sb = [0u8; 1024];
    reader.read_at(superblock_offset, &mut sb)?;
    if rd16(&sb, 0x38) != EXT4_MAGIC {
        return Ok(None);
    }

    let log_block_size = rd32(&sb, 0x18);
    let block_size = log_block_size
        .checked_add(10)
        .and_then(|shift| 1u32.checked_shl(shift))
        .filter(|size| (1024..=65536).contains(size))
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "invalid ext4 block size"))?;

    let revision = rd32(&sb, 0x4c);
    let raw_inode_size = rd16(&sb, 0x58);
    let inode_size = if revision == 0 {
        128
    } else {
        raw_inode_size.max(128)
    };

    let incompat = rd32(&sb, 0x60);
    let ro_compat = rd32(&sb, 0x64);
    let desc_size = if incompat & 0x80 != 0 {
        rd16(&sb, 0xfe).max(64)
    } else {
        32
    };

    let label = String::from_utf8_lossy(&sb[0x78..0x88])
        .trim_end_matches('\0')
        .to_string();
    let uuid_bytes = &sb[0x68..0x78];
    let uuid = format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        uuid_bytes[0],
        uuid_bytes[1],
        uuid_bytes[2],
        uuid_bytes[3],
        uuid_bytes[4],
        uuid_bytes[5],
        uuid_bytes[6],
        uuid_bytes[7],
        uuid_bytes[8],
        uuid_bytes[9],
        uuid_bytes[10],
        uuid_bytes[11],
        uuid_bytes[12],
        uuid_bytes[13],
        uuid_bytes[14],
        uuid_bytes[15],
    );

    let blocks_count = u64::from(rd32(&sb, 0x4)) | (u64::from(rd32(&sb, 0x150)) << 32);

    Ok(Some(SuperblockInfo {
        block_size,
        inode_size,
        inodes_count: rd32(&sb, 0x0),
        blocks_count,
        blocks_per_group: rd32(&sb, 0x20),
        inodes_per_group: rd32(&sb, 0x28),
        first_data_block: rd32(&sb, 0x14),
        compat: rd32(&sb, 0x5c),
        incompat,
        ro_compat,
        state: rd16(&sb, 0x3a),
        errors: rd16(&sb, 0x3c),
        revision,
        desc_size,
        label,
        uuid,
        journal_inum: rd32(&sb, 0xe0),
    }))
}

pub fn check_supported(sb: &SuperblockInfo) -> Result<(), String> {
    let unsupported = sb.unsupported();
    if !unsupported.is_empty() {
        return Err(format!(
            "Файловая система использует неподдерживаемые функции: {}. \
             Открытие отменено, чтобы не показать неверные данные.",
            unsupported.join(", ")
        ));
    }

    if sb.compat & 0x400 != 0 && sb.incompat & 0x4 != 0 {
        return Err(
            "Файловая система использует fast_commit и не была размонтирована \
             чисто. Воспроизвести такой журнал пока нельзя; откройте раздел \
             после чистой перезагрузки Linux или используйте образ."
                .to_string(),
        );
    }

    Ok(())
}
