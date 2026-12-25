//! What goes on the stick, as one list of pieces from the first byte to the
//! last. A Windows installer, an empty stick and a plain image all become such
//! a list, so there is one way to write and one way to check.

use std::fs::File;
use std::io::{self, Read};
use std::sync::Arc;

pub const SECTOR: u64 = 512;
pub const MIB: u64 = 1024 * 1024;
/// Partitions start here, which fits every stick's own blocks.
pub const START: u64 = MIB;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    Bytes(Arc<[u8]>),
    /// A range of the image file.
    Image {
        at: u64,
        len: u64,
    },
    Zeros(u64),
}

impl Piece {
    pub fn len(&self) -> u64 {
        match self {
            Self::Bytes(bytes) => bytes.len() as u64,
            Self::Image { len, .. } | Self::Zeros(len) => *len,
        }
    }

    fn part(&self, from: u64, len: u64) -> Self {
        match self {
            Self::Bytes(bytes) => Self::Bytes(bytes[from as usize..(from + len) as usize].into()),
            Self::Image { at, .. } => Self::Image { at: at + from, len },
            Self::Zeros(_) => Self::Zeros(len),
        }
    }
}

/// What is in one file, or in a whole stick.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Content(Vec<Piece>);

impl Content {
    pub fn push(&mut self, piece: Piece) {
        if piece.len() > 0 {
            self.0.push(piece);
        }
    }

    pub fn append(&mut self, other: Self) {
        self.0.extend(other.0);
    }

    pub fn len(&self) -> u64 {
        self.0.iter().map(Piece::len).sum()
    }

    /// Adds zeros until it is `len` long.
    pub fn fill(&mut self, len: u64) {
        let now = self.len();
        debug_assert!(now <= len);
        self.push(Piece::Zeros(len.saturating_sub(now)));
    }

    /// A range of it. None when it is shorter than that.
    pub fn part(&self, from: u64, len: u64) -> Option<Self> {
        let end = from.checked_add(len)?;
        let mut part = Self::default();
        let mut start = 0;
        for piece in &self.0 {
            let stop = start + piece.len();
            let (first, last) = (from.max(start), end.min(stop));
            if first < last {
                part.push(piece.part(first - start, last - first));
            }
            start = stop;
        }
        (end <= start).then_some(part)
    }

    /// Reads all of it. Only for small ones.
    pub fn read(&self, image: &File) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::with_capacity(self.len() as usize);
        self.reader(image.try_clone()?).read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    pub fn reader(&self, image: File) -> Reader {
        Reader {
            image,
            pieces: self.0.clone().into_iter(),
            now: Piece::Zeros(0),
            done: 0,
        }
    }
}

impl From<Vec<u8>> for Content {
    fn from(bytes: Vec<u8>) -> Self {
        let mut content = Self::default();
        content.push(Piece::Bytes(bytes.into()));
        content
    }
}

pub struct Reader {
    image: File,
    pieces: std::vec::IntoIter<Piece>,
    now: Piece,
    done: u64,
}

impl Read for Reader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while self.done == self.now.len() {
            match self.pieces.next() {
                Some(piece) => (self.now, self.done) = (piece, 0),
                None => return Ok(0),
            }
        }
        let want = (self.now.len() - self.done).min(buffer.len() as u64) as usize;
        let buffer = &mut buffer[..want];
        let read = match &self.now {
            Piece::Bytes(bytes) => {
                let from = self.done as usize;
                buffer.copy_from_slice(&bytes[from..from + want]);
                want
            }
            Piece::Zeros(_) => {
                buffer.fill(0);
                want
            }
            Piece::Image { at, .. } => match read_at(&self.image, buffer, at + self.done)? {
                0 if want > 0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                read => read,
            },
        };
        self.done += read as u64;
        Ok(read)
    }
}

pub fn read_at(file: &File, buffer: &mut [u8], at: u64) -> io::Result<usize> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_at(file, buffer, at);
    #[cfg(windows)]
    return std::os::windows::fs::FileExt::seek_read(file, buffer, at);
}

/// Fills the whole buffer or fails.
pub fn read_exact_at(file: &File, buffer: &mut [u8], at: u64) -> io::Result<()> {
    let mut done = 0;
    while done < buffer.len() {
        match read_at(file, &mut buffer[done..], at + done as u64) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(read) => done += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Folders and files that go into a file system.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tree {
    pub folders: Vec<(String, Tree)>,
    pub files: Vec<(String, Content)>,
}

impl Tree {
    /// Finds a file. Windows does not care about upper and lower case, so
    /// neither does this.
    pub fn file(&self, path: &str) -> Option<&Content> {
        match path.split_once('/') {
            Some((folder, rest)) => self.folder(folder)?.file(rest),
            None => self
                .files
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(path))
                .map(|(_, file)| file),
        }
    }

    pub fn folder(&self, name: &str) -> Option<&Tree> {
        self.folders
            .iter()
            .find(|(known, _)| known.eq_ignore_ascii_case(name))
            .map(|(_, tree)| tree)
    }

    pub fn size(&self) -> u64 {
        let files: u64 = self.files.iter().map(|(_, file)| file.len()).sum();
        files
            + self
                .folders
                .iter()
                .map(|(_, tree)| tree.size())
                .sum::<u64>()
    }
}

/// The kinds of partition this app makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Fat32 = 0x0C,
    ExFat = 0x07,
}

/// Printed by computers that only know the old way to start.
const OLD: &[u8] = b"This stick needs UEFI. Turn on UEFI in the setup of this computer.\r\n\0";
/// Prints what follows it and waits: xor ax,ax; mov ds,ax; mov ss,ax;
/// mov sp,7C00h; cld; mov si,7C1Fh; next: lodsb; test al,al; jz stop;
/// mov ah,0Eh; mov bx,7; int 10h; jmp next; stop: hlt; jmp stop
const PRINT: [u8; 31] = [
    0x31, 0xC0, 0x8E, 0xD8, 0x8E, 0xD0, 0xBC, 0x00, 0x7C, 0xFC, 0xBE, 0x1F, 0x7C, 0xFB, 0xAC, 0x84,
    0xC0, 0x74, 0x09, 0xB4, 0x0E, 0xBB, 0x07, 0x00, 0xCD, 0x10, 0xEB, 0xF2, 0xF4, 0xEB, 0xFD,
];

/// The first MiB of a stick with one partition on it.
/// shortcut: an MBR ends at 2 TiB, add GPT when sticks get larger than that.
pub fn table(kind: Kind, len: u64, id: u32) -> Content {
    let mut sector = [0; SECTOR as usize];
    sector[..PRINT.len()].copy_from_slice(&PRINT);
    sector[PRINT.len()..PRINT.len() + OLD.len()].copy_from_slice(OLD);
    sector[440..444].copy_from_slice(&id.to_le_bytes());
    let entry = &mut sector[446..462];
    entry[0] = 0x80;
    entry[1..4].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
    entry[4] = kind as u8;
    entry[5..8].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
    entry[8..12].copy_from_slice(&((START / SECTOR) as u32).to_le_bytes());
    entry[12..16].copy_from_slice(&((len / SECTOR) as u32).to_le_bytes());
    sector[510..].copy_from_slice(&[0x55, 0xAA]);
    let mut content = Content::from(sector.to_vec());
    content.fill(START);
    content
}

/// How much room the partition gets on a stick of this size.
pub fn room(stick: u64) -> u64 {
    let len = stick
        .saturating_sub(START)
        .min(u64::from(u32::MAX) * SECTOR);
    len / MIB * MIB
}

/// A number that tells one stick from another. Not a secret.
pub fn new_id() -> u32 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish() as u32
        | 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn parts_and_reading_agree() {
        let mut image = tempfile::tempfile().unwrap();
        image.write_all(b"0123456789").unwrap();
        let mut content = Content::from(b"abc".to_vec());
        content.push(Piece::Image { at: 2, len: 5 });
        content.push(Piece::Zeros(2));
        content.append(Content::from(b"z".to_vec()));
        let whole = b"abc23456\0\0z";
        assert_eq!(content.len(), 11);
        assert_eq!(content.read(&image).unwrap(), whole);
        for from in 0..=11 {
            for len in 0..=11 - from {
                let part = content.part(from as u64, len as u64).unwrap();
                assert_eq!(part.read(&image).unwrap(), &whole[from..from + len]);
            }
        }
        assert!(content.part(5, 7).is_none());
        assert!(content.part(u64::MAX, 2).is_none());
        // An image that got shorter must not count as written.
        let mut gone = Content::default();
        gone.push(Piece::Image { at: 8, len: 5 });
        assert!(gone.read(&image).is_err());
    }

    #[test]
    fn the_table_has_one_partition_and_a_message() {
        let bytes = table(Kind::Fat32, 64 * MIB, 7)
            .read(&tempfile::tempfile().unwrap())
            .unwrap();
        assert_eq!(bytes.len() as u64, START);
        assert_eq!(&bytes[510..512], [0x55, 0xAA]);
        assert_eq!(bytes[450], 0x0C);
        assert_eq!(&bytes[31..35], b"This");
        assert!(bytes[31 + OLD.len()..440].iter().all(|byte| *byte == 0));
        assert_eq!(room(8 * MIB + 5), 7 * MIB);
    }
}
