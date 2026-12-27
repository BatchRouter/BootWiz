//! Finds out what an image file is and what to do with it.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek};
use std::path::{Path, PathBuf};

use crate::layout::{Tree, read_at};
use crate::wim::About;
use crate::{udf, wim};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pack {
    Gzip,
    Xz,
    Zstd,
    Bzip2,
    Zip,
}

#[derive(Clone, Debug)]
pub enum Form {
    /// A disk with partitions, or a disc image that can also be a disk.
    /// It is written as it is.
    Disk,
    /// Files that need a file system of their own.
    Windows(Box<Windows>),
    /// It has no partitions, so it probably starts from a DVD only.
    Disc,
    /// Nothing in it looks like a disk.
    Unknown,
}

#[derive(Clone, Debug)]
pub struct Windows {
    pub tree: Tree,
    pub label: String,
    pub about: About,
}

#[derive(Clone, Debug)]
pub struct Image {
    pub path: PathBuf,
    pub form: Form,
    pub pack: Option<Pack>,
    /// How long the file is.
    pub len: u64,
    /// How much goes on the stick, when the file says so.
    pub size: Option<u64>,
    /// The name inside the image, such as "Ubuntu 26.04 LTS amd64".
    pub title: Option<String>,
}

/// The start of an image, enough to see what it is.
const HEAD: usize = 64 * 1024;

pub fn open(path: &Path) -> Result<Image, String> {
    let file =
        File::open(path).map_err(|error| format!("The image cannot be opened ({error})."))?;
    let about = file.metadata().map_err(|error| error.to_string())?;
    if !about.is_file() {
        return Err("This is not a file.".into());
    }
    let len = about.len();
    let mut magic = [0; 6];
    read_at(&file, &mut magic, 0).map_err(|error| error.to_string())?;
    let pack = match magic {
        [0x1F, 0x8B, ..] => Some(Pack::Gzip),
        [0xFD, b'7', b'z', b'X', b'Z', 0] => Some(Pack::Xz),
        [0x28, 0xB5, 0x2F, 0xFD, ..] => Some(Pack::Zstd),
        [b'B', b'Z', b'h', b'1'..=b'9', ..] => Some(Pack::Bzip2),
        [b'P', b'K', 3, 4, ..] => Some(Pack::Zip),
        _ => None,
    };
    let mut head = Vec::with_capacity(HEAD);
    unpack(&file, pack)?
        .take(HEAD as u64)
        .read_to_end(&mut head)
        .map_err(|_| damaged())?;
    let size = match pack {
        None => Some(len),
        Some(Pack::Zip) => Some(zipped(&file)?.1),
        Some(Pack::Xz) => xz_size(&file, len),
        Some(_) => None,
    };
    let mut image = Image {
        path: path.to_owned(),
        form: Form::Unknown,
        pack,
        len,
        size: size.and_then(|size| size.checked_next_multiple_of(crate::layout::SECTOR)),
        title: title(&head),
    };
    let disc = head.get(32769..32774) == Some(b"CD001") || head.get(32769..32774) == Some(b"BEA01");
    image.form = if has_partitions(&head) {
        Form::Disk
    } else if disc && pack.is_none() {
        match windows(&file)? {
            Some(windows) => Form::Windows(Box::new(windows)),
            None => Form::Disc,
        }
    } else if disc {
        Form::Disc
    } else {
        Form::Unknown
    };
    Ok(image)
}

fn damaged() -> String {
    "The image is damaged. Download it again.".into()
}

fn windows(file: &File) -> Result<Option<Windows>, String> {
    let Some((label, tree)) = udf::read(file)? else {
        return Ok(None);
    };
    let starts = tree.file("bootmgr").or(tree.file("bootmgr.efi")).is_some();
    let Some(install) = tree
        .file("sources/install.wim")
        .or(tree.file("sources/install.esd"))
        .filter(|_| starts)
    else {
        return Ok(None);
    };
    let about = wim::about(install, file)?;
    Ok(Some(Windows { about, label, tree }))
}

/// Whether the start has a list of partitions with something in it. Many disc
/// images carry the mark at the end without any partition, so the mark alone
/// says nothing.
fn has_partitions(head: &[u8]) -> bool {
    let Some(first) = head.get(..512) else {
        return false;
    };
    let mbr = first[510..] == [0x55, 0xAA]
        && (0..4).any(|number| {
            let entry = &first[446 + number * 16..][..16];
            matches!(entry[0], 0 | 0x80) && entry[4] != 0 && entry[12..16] != [0; 4]
        });
    let gpt = [512, 4096]
        .iter()
        .any(|at| head.get(*at..at + 8) == Some(b"EFI PART"));
    // A file system without partitions has the mark too, with letters where
    // the list would be. It starts with a jump.
    let bare = matches!(first[0], 0xEB | 0xE9)
        && (&first[54..58] == b"FAT1" || &first[82..87] == b"FAT32");
    (mbr && !bare) || gpt || bare
}

fn title(head: &[u8]) -> Option<String> {
    if head.get(32769..32774) != Some(b"CD001") {
        return None;
    }
    let name = String::from_utf8_lossy(head.get(32808..32840)?)
        .trim_end_matches([' ', '\0'])
        .replace('_', " ");
    Some(name).filter(|name| !name.trim().is_empty())
}

/// The bytes that go on the stick.
pub fn unpack(file: &File, pack: Option<Pack>) -> Result<Box<dyn Read + Send>, String> {
    let mut file = file.try_clone().map_err(|error| error.to_string())?;
    file.rewind().map_err(|error| error.to_string())?;
    let whole = BufReader::with_capacity(1 << 20, Whole { file, at: 0 });
    Ok(match pack {
        None => Box::new(whole),
        Some(Pack::Gzip) => Box::new(flate2::bufread::MultiGzDecoder::new(whole)),
        Some(Pack::Xz) => Box::new(lzma_rust2::XzReader::new(whole, true)),
        Some(Pack::Zstd) => Box::new(Zstd {
            file: Some(whole),
            now: None,
        }),
        Some(Pack::Bzip2) => Box::new(bzip2::bufread::MultiBzDecoder::new(whole)),
        Some(Pack::Zip) => {
            let (name, _) = zipped(&whole.get_ref().file)?;
            // The reader of a zip borrows the list of files, so it goes
            // through a thread of its own.
            let (mut send, receive) = pipe();
            std::thread::spawn(move || {
                let result = zip::ZipArchive::new(whole)
                    .map_err(io::Error::from)
                    .and_then(|mut zip| {
                        let mut entry = zip.by_name(&name).map_err(io::Error::from)?;
                        io::copy(&mut entry, &mut send).map(drop)
                    });
                send.end(result);
            });
            Box::new(receive)
        }
    })
}

/// Reads with its own position, so clones of a file do not get in each
/// other's way.
struct Whole {
    file: File,
    at: u64,
}

impl Read for Whole {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = read_at(&self.file, buffer, self.at)?;
        self.at += read as u64;
        Ok(read)
    }
}

impl Seek for Whole {
    fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
        let at = match to {
            io::SeekFrom::Start(at) => Some(at),
            io::SeekFrom::Current(by) => self.at.checked_add_signed(by),
            io::SeekFrom::End(by) => self.file.metadata()?.len().checked_add_signed(by),
        };
        self.at = at.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

type Frame = ruzstd::decoding::StreamingDecoder<BufReader<Whole>, ruzstd::decoding::FrameDecoder>;

/// A zstd file can have several parts after each other.
struct Zstd {
    file: Option<BufReader<Whole>>,
    now: Option<Frame>,
}

impl Read for Zstd {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            if let Some(frame) = &mut self.now {
                let read = frame.read(buffer)?;
                if read > 0 || buffer.is_empty() {
                    return Ok(read);
                }
                // The library reads this number but does not look at it.
                let promised = frame.decoder.get_checksum_from_data();
                if promised.is_some() && promised != frame.decoder.get_calculated_checksum() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "the checksum is different",
                    ));
                }
                self.file = self.now.take().map(|frame| frame.into_inner());
            }
            let Some(mut file) = self.file.take() else {
                return Ok(0);
            };
            if io::BufRead::fill_buf(&mut file)?.is_empty() {
                return Ok(0);
            }
            let frame = Frame::new(file)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
            self.now = Some(frame);
        }
    }
}

struct Inlet {
    to: std::sync::mpsc::SyncSender<io::Result<Vec<u8>>>,
}

struct Outlet {
    from: std::sync::mpsc::Receiver<io::Result<Vec<u8>>>,
    now: io::Cursor<Vec<u8>>,
    ended: bool,
}

fn pipe() -> (Inlet, Outlet) {
    let (to, from) = std::sync::mpsc::sync_channel(8);
    (
        Inlet { to },
        Outlet {
            from,
            now: io::Cursor::default(),
            ended: false,
        },
    )
}

impl Inlet {
    /// An empty part says that all of it came through.
    fn end(self, result: io::Result<()>) {
        let _ = self.to.send(result.map(|()| Vec::new()));
    }
}

impl io::Write for Inlet {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if !bytes.is_empty() {
            self.to
                .send(Ok(bytes.to_vec()))
                .map_err(|_| io::ErrorKind::BrokenPipe)?;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Read for Outlet {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while !self.ended && self.now.position() == self.now.get_ref().len() as u64 {
            let part = self
                .from
                .recv()
                .map_err(|_| io::Error::from(io::ErrorKind::UnexpectedEof))??;
            self.ended = part.is_empty();
            self.now = io::Cursor::new(part);
        }
        self.now.read(buffer)
    }
}

/// The one image in a zip file.
fn zipped(file: &File) -> Result<(String, u64), String> {
    let file = Whole {
        file: file.try_clone().map_err(|error| error.to_string())?,
        at: 0,
    };
    let mut zip = zip::ZipArchive::new(BufReader::new(file)).map_err(|_| damaged())?;
    let mut images = Vec::new();
    for at in 0..zip.len() {
        let entry = zip.by_index_raw(at).map_err(|_| damaged())?;
        let name = entry.name().map_err(|_| damaged())?.into_owned();
        let ending = name
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if matches!(
            ending.as_str(),
            "img" | "iso" | "raw" | "bin" | "wic" | "dd"
        ) {
            images.push((name, entry.size()));
        }
    }
    match images.len() {
        1 => Ok(images.remove(0)),
        0 => Err("There is no disk image in this zip file.".into()),
        _ => Err("This zip file has several images. Unpack it and choose one.".into()),
    }
}

/// An xz file has a list of its parts at the end, with their sizes.
fn xz_size(file: &File, len: u64) -> Option<u64> {
    let mut foot = [0; 12];
    crate::layout::read_exact_at(file, &mut foot, len.checked_sub(12)?).ok()?;
    if &foot[10..] != b"YZ" {
        return None;
    }
    let list_len = (u64::from(u32::from_le_bytes(foot[4..8].try_into().ok()?)) + 1) * 4;
    if list_len > 64 << 20 {
        return None;
    }
    let mut list = vec![0; list_len as usize];
    crate::layout::read_exact_at(file, &mut list, len.checked_sub(12 + list_len)?).ok()?;
    let mut bytes = list.iter();
    let mut number = || {
        let mut number = 0_u64;
        for at in 0..9 {
            let byte = *bytes.next()?;
            number |= u64::from(byte & 0x7F) << (at * 7);
            if byte & 0x80 == 0 {
                return Some(number);
            }
        }
        None
    };
    if number()? != 0 {
        return None;
    }
    let (count, mut size, mut packed) = (number()?, 0_u64, 0_u64);
    for _ in 0..count {
        packed = packed.checked_add(number()?.next_multiple_of(4))?;
        size = size.checked_add(number()?)?;
    }
    // Several files behind each other have several lists.
    (packed.checked_add(list_len + 24)? == len).then_some(size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn file(bytes: &[u8]) -> tempfile::NamedTempFile {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(bytes).unwrap();
        file
    }

    #[test]
    fn a_disc_image_that_ends_early_is_no_problem() {
        let mut bytes = vec![0; 32_800];
        bytes[32769..32774].copy_from_slice(b"CD001");
        let image = open(file(&bytes).path()).unwrap();
        assert!(matches!(image.form, Form::Disc) && image.title.is_none());
    }

    #[test]
    fn a_damaged_zstd_image_is_noticed() {
        use ruzstd::encoding::{CompressionLevel, compress_to_vec};
        let image: Vec<u8> = (0..300_000_u32).map(|at| (at / 7) as u8).collect();
        let mut packed = compress_to_vec(&image[..], CompressionLevel::Uncompressed);
        let read = |packed: &[u8]| {
            let mut out = Vec::new();
            unpack(file(packed).as_file(), Some(Pack::Zstd))
                .unwrap()
                .read_to_end(&mut out)
                .map(|_| out)
        };
        // Two parts after each other are one image.
        let two = [&packed[..], &packed].concat();
        assert!(read(&two).unwrap() == [&image[..], &image].concat());
        packed[200_000] ^= 1;
        assert!(read(&packed).unwrap_err().to_string().contains("checksum"));
    }
}
