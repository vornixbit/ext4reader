use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result};
use ext4_view::Ext4;

use ext4reader::extract::{extract_directory_contents, extract_paths};
use ext4reader::model::Summary;
use ext4reader::partition::detect_partitions;
use ext4reader::source::{
    AnyReader, DeviceReader, FileReader, PartitionReader, check_supported, read_superblock,
};

enum Spec {
    Image(PathBuf),
    Device(u32),
}

impl Spec {
    fn open(&self) -> Result<AnyReader> {
        Ok(match self {
            Self::Image(path) => AnyReader::File(FileReader::open(path)?),
            Self::Device(index) => AnyReader::Device(DeviceReader::open(*index)?),
        })
    }

    fn label(&self) -> String {
        match self {
            Self::Image(path) => path.display().to_string(),
            Self::Device(index) => format!("PhysicalDrive{index}"),
        }
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let first = args.next().context(
        "usage: probe <image> [partition-index] [path]\n       \
         probe --device <N> [partition-index] [path]",
    )?;

    let (spec, rest): (Spec, Vec<String>) = if first == "--device" {
        let index: u32 = args
            .next()
            .context("--device requires a drive number")?
            .parse()
            .context("drive number must be an integer")?;
        (Spec::Device(index), args.collect())
    } else {
        (Spec::Image(PathBuf::from(&first)), args.collect())
    };

    println!("source: {}", spec.label());

    let mut reader = spec.open()?;
    let total_size = match &reader {
        AnyReader::File(f) => Some(f.size()?),
        AnyReader::Device(_) => None,
    };
    let raw = detect_partitions(&mut reader, total_size)?;

    if raw.is_empty() {
        anyhow::bail!("no partitions found");
    }

    let mut first_ext4 = None;
    for (index, part) in raw.iter().enumerate() {
        let sb = read_superblock(&mut reader, part.offset)?;
        let is_ext4 = sb.is_some();
        if is_ext4 && first_ext4.is_none() {
            first_ext4 = Some(index);
        }
        println!(
            "#{index}: table={} number={:?} type={} offset={} size={} ext4={} label={:?}",
            part.table,
            part.number,
            part.type_name,
            part.offset,
            part.size,
            is_ext4,
            sb.as_ref().map(|s| s.label.as_str()).unwrap_or("")
        );
        if let Some(sb) = &sb {
            println!(
                "    block={} inode={} features=[{}] state=0x{:x} uuid={}",
                sb.block_size,
                sb.inode_size,
                sb.feature_names().join(","),
                sb.state,
                sb.uuid
            );
            if let Err(note) = check_supported(sb) {
                println!("    NOTE: {note}");
            }
        }
    }

    let part_index = match rest.first().and_then(|s| s.parse::<usize>().ok()) {
        Some(index) => index,
        None => match &spec {
            Spec::Image(_) => first_ext4.context("no ext4 partition found")?,
            Spec::Device(index) => anyhow::bail!(
                "for --device {index} specify the partition index explicitly \
                 (see the list above)"
            ),
        },
    };
    let part = raw
        .get(part_index)
        .with_context(|| format!("partition {part_index} not found"))?;

    let source = PartitionReader::new(reader, part.offset, part.size);
    let fs = Ext4::load(Box::new(source)).context("failed to load ext4")?;

    if rest.get(1).map(String::as_str) == Some("--out") {
        let dest = PathBuf::from(
            rest.get(2)
                .context("--out requires a destination directory")?,
        );
        let src = rest.get(3).map(String::as_str).unwrap_or("/");
        let contents = rest.get(4).map(String::as_str) == Some("--contents");
        let cancel = AtomicBool::new(false);
        let mut summary = Summary::default();
        let mut report = |p: ext4reader::model::Progress| {
            print!("\r{} файлов, {} байт", p.files, p.bytes);
            let _ = std::io::stdout().flush();
        };
        let result = if contents {
            extract_directory_contents(
                &fs,
                src.as_bytes(),
                &dest,
                &cancel,
                &mut report,
                &mut summary,
            )
        } else {
            extract_paths(
                &fs,
                &[src.as_bytes().to_vec()],
                &dest,
                &cancel,
                &mut report,
                &mut summary,
            )
        };
        result.map_err(|e| anyhow::anyhow!(e))?;
        println!();
        println!(
            "copied={} bytes={} skipped={} canceled={} errors={} details={:?}",
            summary.copied_files,
            summary.copied_bytes,
            summary.skipped_total,
            summary.canceled,
            summary.errors_total,
            summary.errors
        );
        return Ok(());
    }

    let path = rest.get(1).map(String::as_str).unwrap_or("/");
    let meta = fs
        .metadata(path)
        .with_context(|| format!("failed to stat {path}"))?;

    if meta.is_dir() {
        println!("directory {path}:");
        for entry in fs.read_dir(path)? {
            let entry = entry?;
            let meta = entry.metadata().ok();
            println!(
                "  {} {:>12} {}",
                if entry.file_type()?.is_dir() {
                    "d"
                } else {
                    "-"
                },
                meta.as_ref().map(|m| m.len()).unwrap_or(0),
                entry.file_name().display()
            );
        }
    } else {
        let mut file = fs.open(path)?;
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        let mut buf = vec![0u8; 1024 * 1024];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
        }
    }

    Ok(())
}
