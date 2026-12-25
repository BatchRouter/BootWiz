//! Windows keeps itself in one file called install.wim. It is often larger
//! than the 4 GB that a FAT32 stick can hold in a file, so it is split into
//! parts, the way Windows Setup expects them.

use std::fs::File;

use crate::layout::{Content, read_at};

const HEADER: usize = 208;
const ENTRY: usize = 50;
const SPLIT: u32 = 0x08;
const METADATA: u8 = 0x02;
const SOLID: u8 = 0x10;

/// What the file says about the Windows in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct About {
    /// Such as "Windows 11 Pro".
    pub names: Vec<String>,
    /// Such as "amd64".
    pub arch: String,
    pub build: u32,
    /// Such as "sv-SE".
    pub language: String,
}

fn number<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..at + N)?.try_into().ok()
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    number(bytes, at).map(u32::from_le_bytes)
}

fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    number(bytes, at).map(u64::from_le_bytes)
}

/// Where a part of the file is: how long, what kind and where.
#[derive(Clone, Copy, Debug)]
struct Place {
    len: u64,
    flags: u8,
    at: u64,
    size: u64,
}

impl Place {
    fn read(bytes: &[u8], at: usize) -> Option<Self> {
        let first = u64_at(bytes, at)?;
        Some(Self {
            len: first & 0x00FF_FFFF_FFFF_FFFF,
            flags: (first >> 56) as u8,
            at: u64_at(bytes, at + 8)?,
            size: u64_at(bytes, at + 16)?,
        })
    }

    fn write(&self, bytes: &mut [u8]) {
        bytes[..8].copy_from_slice(&(self.len | u64::from(self.flags) << 56).to_le_bytes());
        bytes[8..16].copy_from_slice(&self.at.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.size.to_le_bytes());
    }
}

struct Wim {
    header: Vec<u8>,
    list: Place,
    text: Place,
}

fn open(wim: &Content, image: &File) -> Result<Wim, String> {
    let bad = || "The Windows files in this image are damaged. Download it again.".to_owned();
    let header = wim
        .part(0, HEADER as u64)
        .ok_or_else(bad)?
        .read(image)
        .map_err(|error| error.to_string())?;
    if !header.starts_with(b"MSWIM\0\0\0") || u32_at(&header, 8) != Some(HEADER as u32) {
        return Err(bad());
    }
    let place = |at| Place::read(&header, at).ok_or_else(bad);
    let (list, text) = (place(48)?, place(72)?);
    // The two lists are never this large. A wrong number must not eat memory.
    if list.len > 256 << 20 || text.len > 64 << 20 {
        return Err(bad());
    }
    Ok(Wim { list, text, header })
}

fn piece(wim: &Content, image: &File, place: Place) -> Result<Vec<u8>, String> {
    let bad = "The Windows files in this image are damaged. Download it again.";
    let part = wim.part(place.at, place.len).ok_or(bad)?;
    part.read(image).map_err(|error| error.to_string())
}

pub fn about(wim: &Content, image: &File) -> Result<About, String> {
    let open = open(wim, image)?;
    let bytes = piece(wim, image, open.text)?;
    let wide: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    let text = String::from_utf16_lossy(&wide);
    let mut about = About::default();
    for image in text.split("<IMAGE ").skip(1) {
        let name = tag(image, "DISPLAYNAME").or_else(|| tag(image, "NAME"));
        about.names.extend(name.map(str::to_owned));
        if about.names.len() > 1 {
            continue;
        }
        about.arch = match tag(image, "ARCH") {
            Some("0") => "x86",
            Some("12") => "arm64",
            _ => "amd64",
        }
        .into();
        about.build = tag(image, "BUILD")
            .and_then(|build| build.parse().ok())
            .unwrap_or(0);
        about.language = tag(image, "DEFAULT").unwrap_or_default().into();
    }
    Ok(about)
}

fn tag<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(&format!("<{name}>"))?;
    Some(rest.split_once("</")?.0)
}

/// Splits it into files that are at most `most` long. The data stays as it is
/// in the image, only the lists around it are new.
pub fn split(wim: &Content, image: &File, most: u64) -> Result<Vec<Content>, String> {
    let bad = || "The Windows files in this image are damaged. Download it again.".to_owned();
    let open = open(wim, image)?;
    let list = piece(wim, image, open.list)?;
    let text = piece(wim, image, open.text)?;
    let entries: Vec<(Place, &[u8])> = list
        .chunks_exact(ENTRY)
        .map(|entry| {
            Place::read(entry, 0)
                .map(|place| (place, entry))
                .ok_or_else(bad)
        })
        .collect::<Result<_, _>>()?;
    let packed = open.list.flags & 0x04 != 0 || open.list.len != open.list.size;
    if packed || entries.iter().any(|(place, _)| place.flags & SOLID != 0) {
        return Err("Windows is packed in a way that does not fit on a stick yet.".into());
    }
    // What describes the editions has to be in the first part.
    let mut order: Vec<usize> = (0..entries.len()).collect();
    order.sort_by_key(|at| (entries[*at].0.flags & METADATA == 0, entries[*at].0.at));

    let around = HEADER as u64 + text.len() as u64;
    let mut parts: Vec<Vec<usize>> = vec![Vec::new()];
    let mut len = around;
    for at in order {
        let (place, _) = entries[at];
        let more = place.len + ENTRY as u64;
        if around + more > most {
            return Err("A file inside Windows is too large for a stick.".into());
        }
        if len + more > most {
            parts.push(Vec::new());
            len = around;
        }
        parts.last_mut().expect("there is always one").push(at);
        len += more;
    }
    let total = u16::try_from(parts.len()).map_err(|_| bad())?;
    (1..=total)
        .zip(parts)
        .map(|(number, part)| {
            let mut data = Content::default();
            let mut table = Vec::with_capacity(part.len() * ENTRY);
            for at in part {
                let (mut place, entry) = entries[at];
                data.append(wim.part(place.at, place.len).ok_or_else(bad)?);
                place.at = HEADER as u64 + data.len() - place.len;
                let mut entry = entry.to_vec();
                place.write(&mut entry);
                entry[24..26].copy_from_slice(&number.to_le_bytes());
                table.extend(entry);
            }
            let mut header = open.header.clone();
            let flags = u32_at(&header, 16).ok_or_else(bad)? | SPLIT;
            header[16..20].copy_from_slice(&flags.to_le_bytes());
            header[40..42].copy_from_slice(&number.to_le_bytes());
            header[42..44].copy_from_slice(&total.to_le_bytes());
            let after = HEADER as u64 + data.len();
            let size = table.len() as u64;
            Place {
                len: size,
                size,
                at: after,
                flags: open.list.flags,
            }
            .write(&mut header[48..72]);
            Place {
                at: after + size,
                ..open.text
            }
            .write(&mut header[72..96]);
            // Which edition starts, and the checksums over the whole file. Both
            // are not true for a part, and Setup does not need them.
            header[96..148].fill(0);
            let mut content = Content::from(header);
            content.append(data);
            content.append(table.into());
            content.append(text.clone().into());
            Ok(content)
        })
        .collect()
}

/// Whether the file starts like this format.
pub fn is(file: &File) -> bool {
    let mut magic = [0; 8];
    read_at(file, &mut magic, 0).is_ok_and(|read| read == 8) && &magic == b"MSWIM\0\0\0"
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::Write;

    /// A small file of this format with these resources in it.
    pub fn wim(files: &[(&[u8], u8)]) -> Vec<u8> {
        let text: Vec<u8> = "\u{feff}<WIM><IMAGE INDEX=\"1\"><WINDOWS><ARCH>9</ARCH><LANGUAGES><LANGUAGE>sv-SE</LANGUAGE><DEFAULT>sv-SE</DEFAULT></LANGUAGES><VERSION><BUILD>26200</BUILD></VERSION></WINDOWS><NAME>Windows 11 Home</NAME><DISPLAYNAME>Windows 11 Hem</DISPLAYNAME></IMAGE><IMAGE INDEX=\"2\"><NAME>Windows 11 Pro</NAME></IMAGE></WIM>"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let mut bytes = vec![0; HEADER];
        let mut table = Vec::new();
        for (number, (file, flags)) in files.iter().enumerate() {
            let mut entry = [0; ENTRY];
            let len = file.len() as u64;
            Place {
                len,
                size: len,
                flags: *flags,
                at: bytes.len() as u64,
            }
            .write(&mut entry);
            entry[24] = 1;
            entry[26] = 1;
            entry[30] = number as u8;
            table.extend(entry);
            bytes.extend(*file);
        }
        bytes[..8].copy_from_slice(b"MSWIM\0\0\0");
        bytes[8] = HEADER as u8;
        let len = table.len() as u64;
        Place {
            len,
            size: len,
            flags: METADATA,
            at: bytes.len() as u64,
        }
        .write(&mut bytes[48..72]);
        bytes.extend(table);
        let len = text.len() as u64;
        Place {
            len,
            size: len,
            flags: METADATA,
            at: bytes.len() as u64,
        }
        .write(&mut bytes[72..96]);
        bytes.extend(text);
        bytes
    }

    fn open_file(bytes: &[u8]) -> (File, Content) {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(bytes).unwrap();
        let mut content = Content::default();
        content.push(crate::layout::Piece::Image {
            at: 0,
            len: bytes.len() as u64,
        });
        (file, content)
    }

    #[test]
    fn windows_is_split_and_nothing_is_lost() {
        let (one, two, three) = (vec![1; 3000], vec![2; 3000], vec![3; 500]);
        let (file, content) = open_file(&wim(&[(&one, 0), (&two, 4), (&three, METADATA)]));
        assert!(is(&file));
        let known = about(&content, &file).unwrap();
        assert_eq!(known.names, ["Windows 11 Hem", "Windows 11 Pro"]);
        assert_eq!(
            (known.arch.as_str(), known.build, known.language.as_str()),
            ("amd64", 26200, "sv-SE")
        );

        let parts = split(&content, &file, 5000).unwrap();
        assert_eq!(parts.len(), 2);
        let mut seen = Vec::new();
        for (number, part) in parts.iter().enumerate() {
            assert!(part.len() <= 5000);
            let open = open(part, &file).unwrap();
            assert_eq!(open.header[40..44], [number as u8 + 1, 0, 2, 0]);
            assert_eq!(open.header[16], SPLIT as u8);
            for entry in piece(part, &file, open.list).unwrap().chunks(ENTRY) {
                let place = Place::read(entry, 0).unwrap();
                assert_eq!(entry[24], number as u8 + 1);
                seen.push((number, entry[30], piece(part, &file, place).unwrap()));
            }
            assert_eq!(about(part, &file).unwrap(), known);
        }
        // The description of the editions comes first.
        assert_eq!(seen, [(0, 2, three), (0, 0, one), (1, 1, two)]);
        assert!(
            split(&content, &file, 2000)
                .unwrap_err()
                .contains("too large")
        );
    }

    #[test]
    fn a_damaged_one_is_refused() {
        let good = wim(&[(&[1; 100], 0)]);
        let cut = &good[..good.len() - 20];
        for bad in [cut, &good[..100], b"MSWIM"] {
            let (file, content) = open_file(bad);
            assert!(split(&content, &file, 5000).is_err());
        }
        let mut solid = good.clone();
        let list = u64_at(&good, 56).unwrap() as usize;
        solid[list + 7] = SOLID;
        let (file, content) = open_file(&solid);
        assert!(split(&content, &file, 5000).unwrap_err().contains("packed"));
    }

    /// Splits the file BOOTWIZ_WIM next to itself, for other programs to check.
    #[test]
    #[ignore = "needs a file to split"]
    fn split_a_real_one() {
        let path = std::path::PathBuf::from(std::env::var_os("BOOTWIZ_WIM").unwrap());
        let file = File::open(&path).unwrap();
        let mut content = Content::default();
        content.push(crate::layout::Piece::Image {
            at: 0,
            len: file.metadata().unwrap().len(),
        });
        for (number, part) in split(&content, &file, 1 << 20).unwrap().iter().enumerate() {
            let name = if number == 0 {
                "ours.swm".into()
            } else {
                format!("ours{}.swm", number + 1)
            };
            let mut to = File::create(path.with_file_name(name)).unwrap();
            std::io::copy(&mut part.reader(file.try_clone().unwrap()), &mut to).unwrap();
        }
    }
}
