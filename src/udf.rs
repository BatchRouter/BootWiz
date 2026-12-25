//! Finds the files in a UDF disc image, the format of Windows installers.
//! The image can come from anywhere, so every number in it is checked.

use std::fs::File;

use crate::layout::{Content, Piece, Tree, read_exact_at};

const BLOCK: u64 = 2048;
const MOST: usize = 200_000;

struct Disc<'a> {
    image: &'a File,
    len: u64,
    /// Where the partition starts, in bytes.
    start: u64,
    /// How many files and folders may still come.
    left: usize,
}

type Read<T> = Result<T, String>;

fn u16_at(bytes: &[u8], at: usize) -> Read<u16> {
    bytes
        .get(at..at + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(broken)
}

fn u32_at(bytes: &[u8], at: usize) -> Read<u32> {
    bytes
        .get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(broken)
}

fn u64_at(bytes: &[u8], at: usize) -> Read<u64> {
    Ok(u64::from(u32_at(bytes, at)?) | u64::from(u32_at(bytes, at + 4)?) << 32)
}

fn broken() -> String {
    "The image is damaged. Download it again.".into()
}

/// The name of the disc and everything on it. None when it is not UDF.
pub fn read(image: &File) -> Read<Option<(String, Tree)>> {
    let len = image.metadata().map_err(|error| error.to_string())?.len();
    let mut disc = Disc {
        image,
        len,
        start: 0,
        left: MOST,
    };
    // The anchor points to the list of volumes.
    let Ok(anchor) = disc.block(256 * BLOCK) else {
        return Ok(None);
    };
    if u16_at(&anchor, 0)? != 2 {
        return Ok(None);
    }
    let (list_len, list) = (
        u64::from(u32_at(&anchor, 16)?),
        u64::from(u32_at(&anchor, 20)?),
    );
    let (mut start, mut volume) = (None, None);
    for number in 0..(list_len / BLOCK).min(64) {
        let block = disc.block((list + number) * BLOCK)?;
        match u16_at(&block, 0)? {
            5 if start.is_none() => start = Some(u64::from(u32_at(&block, 188)?) * BLOCK),
            6 if volume.is_none() => volume = Some(block),
            8 => break,
            _ => {}
        }
    }
    let (Some(start), Some(volume)) = (start, volume) else {
        return Err(broken());
    };
    // One plain partition is all that installers use. Map type 1 is 6 long.
    if u32_at(&volume, 212)? != BLOCK as u32 || u32_at(&volume, 268)? != 1 || volume[440] != 1 {
        return Err("This kind of disc image is not supported.".into());
    }
    disc.start = start;
    let name = text(&volume[84..84 + 127], volume[84 + 127]);
    let set = disc.inside(u64::from(u32_at(&volume, 252)?))?;
    if u16_at(&set, 0)? != 256 {
        return Err(broken());
    }
    let root = u64::from(u32_at(&set, 404)?);
    Ok(Some((name, disc.folder(root, 0)?)))
}

impl Disc<'_> {
    fn block(&self, at: u64) -> Read<Vec<u8>> {
        let mut block = vec![0; BLOCK as usize];
        read_exact_at(self.image, &mut block, at).map_err(|_| broken())?;
        Ok(block)
    }

    fn inside(&self, block: u64) -> Read<Vec<u8>> {
        self.block(self.start + block * BLOCK)
    }

    /// What is in the file that this block describes, and whether it is a
    /// folder.
    fn file(&self, block: u64) -> Read<(Content, bool)> {
        let entry = self.inside(block)?;
        let head = match u16_at(&entry, 0)? {
            261 => 168,
            266 => 208,
            _ => return Err(broken()),
        };
        let folder = entry[27] == 4;
        let size = u64_at(&entry, 56)?;
        let from = head + 8 + u32_at(&entry, head)? as usize;
        let places_len = u32_at(&entry, head + 4)? as usize;
        let mut places = entry
            .get(from..from.saturating_add(places_len))
            .ok_or_else(broken)?
            .to_vec();
        let step = match u16_at(&entry, 34)? & 7 {
            0 => 8,
            1 => 16,
            // The file is so small that it is in here.
            3 => {
                places.truncate(size as usize);
                return Ok((places.into(), folder));
            }
            _ => return Err(broken()),
        };
        let mut content = Content::default();
        let (mut at, mut left, mut jumps) = (0, size, 0);
        while left > 0 {
            let len = u32_at(&places, at)?;
            let place = self.start + u64::from(u32_at(&places, at + 4)?) * BLOCK;
            let (kind, len) = (len >> 30, u64::from(len & 0x3FFF_FFFF));
            at += step;
            if len == 0 {
                return Err(broken());
            }
            if kind == 3 {
                // The list goes on in another block.
                jumps += 1;
                let next = self.block(place)?;
                let len = u32_at(&next, 20)? as usize;
                places = next
                    .get(24..24_usize.saturating_add(len))
                    .ok_or_else(broken)?
                    .to_vec();
                at = 0;
                if jumps > 1000 {
                    return Err(broken());
                }
                continue;
            }
            let len = len.min(left);
            if kind == 0 {
                if place + len > self.len {
                    return Err("The image is not complete. Download it again.".into());
                }
                content.push(Piece::Image { at: place, len });
            } else {
                content.push(Piece::Zeros(len));
            }
            left -= len;
        }
        Ok((content, folder))
    }

    fn folder(&mut self, block: u64, depth: usize) -> Read<Tree> {
        let (content, folder) = self.file(block)?;
        if !folder || depth > 32 || content.len() > 64 * 1024 * 1024 {
            return Err(broken());
        }
        let bytes = content.read(self.image).map_err(|_| broken())?;
        let mut tree = Tree::default();
        let mut at = 0;
        while at < bytes.len() {
            if u16_at(&bytes, at)? != 257 {
                return Err(broken());
            }
            self.left = self.left.checked_sub(1).ok_or_else(broken)?;
            let head = bytes.get(at..at + 38).ok_or_else(broken)?;
            let (about, name_len) = (head[18], head[19] as usize);
            let from = at + 38 + u16_at(head, 36)? as usize;
            let name = text(
                bytes.get(from..from + name_len).ok_or_else(broken)?,
                name_len as u8,
            );
            let place = u64::from(u32_at(head, 24)?);
            at = (from + name_len).next_multiple_of(4);
            // Deleted ones, and the way up.
            if about & 0b1100 != 0 {
                continue;
            }
            if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
                return Err(broken());
            }
            if about & 0b10 != 0 {
                tree.folders.push((name, self.folder(place, depth + 1)?));
            } else {
                tree.files.push((name, self.file(place)?.0));
            }
        }
        Ok(tree)
    }
}

/// Text starts with how wide its letters are.
fn text(bytes: &[u8], len: u8) -> String {
    let bytes = &bytes[..bytes.len().min(len.into())];
    match bytes.split_first() {
        Some((8, letters)) => letters.iter().map(|letter| char::from(*letter)).collect(),
        Some((16, letters)) => {
            let wide: Vec<u16> = letters
                .as_chunks()
                .0
                .iter()
                .map(|pair| u16::from_be_bytes(*pair))
                .collect();
            String::from_utf16_lossy(&wide)
        }
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{have, run};
    use std::fs;
    use std::io::Write;
    use std::path::Path;

    /// Compares what was found with the files in a folder.
    fn same(tree: &Tree, folder: &Path, image: &File, most: u64) -> usize {
        let mut count = 0;
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            count += 1;
            if path.is_dir() {
                count += same(
                    tree.folder(name).unwrap_or_else(|| panic!("no {name}")),
                    &path,
                    image,
                    most,
                );
            } else {
                let found = tree.file(name).unwrap_or_else(|| panic!("no {name}"));
                assert_eq!(found.len(), path.metadata().unwrap().len(), "{name}");
                if found.len() <= most {
                    assert!(
                        found.read(image).unwrap() == fs::read(&path).unwrap(),
                        "{name}"
                    );
                }
            }
        }
        assert_eq!(
            tree.files.len() + tree.folders.len(),
            fs::read_dir(folder).unwrap().count()
        );
        count
    }

    #[test]
    fn a_disc_image_has_the_files_that_went_in() {
        if !have(&["genisoimage"]) {
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let files = folder.path().join("files");
        fs::create_dir_all(files.join("sources/Språk")).unwrap();
        fs::write(files.join("setup.exe"), "x".repeat(5000)).unwrap();
        fs::write(files.join("empty.txt"), "").unwrap();
        fs::write(files.join("sources/Språk/A rather long name.ini"), "a").unwrap();
        let iso = folder.path().join("a.iso");
        let said = |path: &Path| path.to_str().unwrap().to_owned();
        run(
            "genisoimage",
            &[
                "-quiet",
                "-udf",
                "-V",
                "MY_DISC",
                "-o",
                &said(&iso),
                &said(&files),
            ],
        );
        let image = File::open(&iso).unwrap();
        let (_, tree) = read(&image).unwrap().unwrap();
        assert_eq!(same(&tree, &files, &image, u64::MAX), 5);
        assert!(tree.file("SOURCES/språk/a rather long name.ini").is_some());

        // Whatever is wrong with an image, it must end in an answer.
        let whole = fs::read(&iso).unwrap();
        let mut seed = 7_u64;
        for _ in 0..3000 {
            let mut bad = whole.clone();
            for _ in 0..4 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                // Most of the numbers are in the first blocks of UDF.
                let at = 256 * 2048 + (seed >> 33) as usize % (40 * 2048);
                let at = at % bad.len();
                bad[at] = (seed >> 20) as u8;
            }
            let mut file = tempfile::tempfile().unwrap();
            file.write_all(&bad).unwrap();
            let _ = read(&file);
        }
        let short = tempfile::tempfile().unwrap();
        assert!(read(&short).unwrap().is_none());
    }

    /// BOOTWIZ_ISO=windows.iso BOOTWIZ_MOUNT=/media/windows cargo test -- --ignored
    #[test]
    #[ignore = "needs a Windows image and the folder it is mounted on"]
    fn a_real_windows_image() {
        let path = |name| std::path::PathBuf::from(std::env::var_os(name).unwrap());
        let image = File::open(path("BOOTWIZ_ISO")).unwrap();
        let (label, tree) = read(&image).unwrap().unwrap();
        println!(
            "{label}: {} files and folders",
            same(&tree, &path("BOOTWIZ_MOUNT"), &image, 64 << 10)
        );
        let install = tree.file("sources/install.wim").unwrap();
        println!("{:?}", crate::wim::about(install, &image).unwrap());
        let parts = crate::wim::split(install, &image, 3800 << 20).unwrap();
        println!(
            "{:?}",
            parts
                .iter()
                .map(crate::layout::Content::len)
                .collect::<Vec<_>>()
        );
    }
}
