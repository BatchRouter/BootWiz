//! Makes a FAT32 file system with files in it, the one that every computer
//! can start from. Every file is in one piece, so it can be written from the
//! first byte to the last.

use std::collections::HashSet;

use crate::layout::{Content, MIB, SECTOR, START, Tree};

/// The largest file FAT32 can hold.
pub const MOST: u64 = u32::MAX as u64;
const ENTRY: usize = 32;
const END: u32 = 0x0FFF_FFFF;

pub struct Fat {
    content: Content,
    table: Vec<u32>,
    cluster: u64,
    /// 1 January 2026, so the same files always make the same stick.
    date: u16,
}

/// The size of a cluster that fits the size of the partition, in bytes.
fn cluster(len: u64) -> u64 {
    match len / MIB {
        0..=259 => 512,
        260..=8191 => 4096,
        8192..=16383 => 8192,
        16384..=32767 => 16384,
        _ => 32768,
    }
}

/// How much room the files need, counting whole clusters.
pub fn need(tree: &Tree, len: u64) -> u64 {
    fn count(tree: &Tree, cluster: u64) -> u64 {
        let files: u64 = tree
            .files
            .iter()
            .map(|(_, file)| file.len().next_multiple_of(cluster))
            .sum();
        // A folder with many long names takes more than one cluster.
        let names = (tree.files.len() + tree.folders.len()) as u64 * 21 * ENTRY as u64;
        let own = (names + 64).next_multiple_of(cluster);
        files
            + own
            + tree
                .folders
                .iter()
                .map(|(_, tree)| count(tree, cluster))
                .sum::<u64>()
    }
    let tables = len / cluster(len) * 8 + 2 * MIB;
    count(tree, cluster(len)) + tables
}

/// The whole partition. `len` is its size in bytes.
pub fn make(tree: &Tree, label: &str, len: u64, id: u32) -> Result<Content, String> {
    let cluster = cluster(len);
    let sectors = len / SECTOR;
    let table_len = ((len / cluster + 2) * 4).div_ceil(SECTOR);
    // The files start at a whole MiB, which is faster on most sticks.
    let head = (32 + 2 * table_len).next_multiple_of(MIB / SECTOR);
    let reserved = head - 2 * table_len;
    let count = sectors.saturating_sub(head) / (cluster / SECTOR);
    if count < 65525 || sectors > u64::from(u32::MAX) {
        return Err("The stick has the wrong size for FAT32.".into());
    }
    let mut fat = Fat {
        content: Content::default(),
        table: vec![0x0FFF_FFF8, END],
        cluster,
        date: (46 << 9) | (1 << 5) | 1,
    };
    let label = label_of(label);
    fat.folder(tree, None, Some(label))?;
    let used = fat.table.len() as u64 - 2;
    if used > count {
        return Err("The files do not fit on the stick.".into());
    }

    let mut boot = [0; SECTOR as usize];
    boot[..11].copy_from_slice(b"\xEB\x58\x90MSWIN4.1");
    boot[11..13].copy_from_slice(&(SECTOR as u16).to_le_bytes());
    boot[13] = (cluster / SECTOR) as u8;
    boot[14..16].copy_from_slice(&(reserved as u16).to_le_bytes());
    boot[16] = 2;
    boot[21] = 0xF8;
    boot[24..26].copy_from_slice(&63_u16.to_le_bytes());
    boot[26..28].copy_from_slice(&255_u16.to_le_bytes());
    boot[28..32].copy_from_slice(&((START / SECTOR) as u32).to_le_bytes());
    boot[32..36].copy_from_slice(&(sectors as u32).to_le_bytes());
    boot[36..40].copy_from_slice(&(table_len as u32).to_le_bytes());
    boot[44..48].copy_from_slice(&2_u32.to_le_bytes());
    boot[48..50].copy_from_slice(&1_u16.to_le_bytes());
    boot[50..52].copy_from_slice(&6_u16.to_le_bytes());
    boot[64] = 0x80;
    boot[66] = 0x29;
    boot[67..71].copy_from_slice(&id.to_le_bytes());
    boot[71..82].copy_from_slice(&label);
    boot[82..90].copy_from_slice(b"FAT32   ");
    // A computer that tries to start here goes on to the next disk.
    boot[90..92].copy_from_slice(&[0xCD, 0x18]);
    boot[510..].copy_from_slice(&[0x55, 0xAA]);
    let mut info = [0; SECTOR as usize];
    info[..4].copy_from_slice(b"RRaA");
    info[484..488].copy_from_slice(b"rrAa");
    info[488..492].copy_from_slice(&((count - used) as u32).to_le_bytes());
    info[492..496].copy_from_slice(&(fat.table.len() as u32).to_le_bytes());
    info[510..].copy_from_slice(&[0x55, 0xAA]);
    let mut third = [0; SECTOR as usize];
    third[510..].copy_from_slice(&[0x55, 0xAA]);

    let start = [boot, info, third].concat();
    let mut all = Content::from(start.clone());
    all.fill(6 * SECTOR);
    all.append(start.into());
    all.fill(reserved * SECTOR);
    let table: Content = fat
        .table
        .iter()
        .flat_map(|next| next.to_le_bytes())
        .collect::<Vec<u8>>()
        .into();
    for number in 1..=2 {
        all.append(table.clone());
        all.fill((reserved + number * table_len) * SECTOR);
    }
    all.append(fat.content);
    Ok(all)
}

impl Fat {
    /// Takes the next clusters and returns the first one.
    fn take(&mut self, len: u64) -> u32 {
        let first = self.table.len() as u32;
        let count = len.div_ceil(self.cluster) as u32;
        if count == 0 {
            return 0;
        }
        self.table.extend((first + 1..first + count).chain([END]));
        first
    }

    /// Puts a folder and all in it on the disk and returns its first cluster.
    fn folder(
        &mut self,
        tree: &Tree,
        parent: Option<u32>,
        label: Option<[u8; 11]>,
    ) -> Result<u32, String> {
        let mut used = HashSet::new();
        let mut names = Vec::new();
        for name in tree
            .folders
            .iter()
            .map(|(name, _)| name)
            .chain(tree.files.iter().map(|(name, _)| name))
        {
            names.push(names_of(name, &mut used)?);
        }
        let own = if parent.is_some() { 2 } else { 1 };
        let entries: usize = names.iter().map(|(long, _)| long.len() + 1).sum::<usize>() + own;
        let len = ((entries * ENTRY) as u64).next_multiple_of(self.cluster);
        if len > 2 * MIB {
            return Err("A folder in this image has too many files for FAT32.".into());
        }
        let here = self.take(len);
        // The list comes before what is in it, but it says where that is.
        let before = std::mem::take(&mut self.content);
        let mut list = Vec::with_capacity(len as usize);
        match (parent, label) {
            (Some(parent), _) => {
                list.extend(self.entry(b".          ", 0x10, here, 0));
                list.extend(self.entry(b"..         ", 0x10, parent, 0));
            }
            (None, label) => list.extend(self.entry(&label.unwrap_or(*b"NO NAME    "), 0x08, 0, 0)),
        }
        let mut names = names.into_iter();
        // The first folder of all is called 0 by the folders in it.
        let up = if parent.is_some() { here } else { 0 };
        for (_, folder) in &tree.folders {
            let first = self.folder(folder, Some(up), None)?;
            let (long, short) = names.next().expect("every folder has a name");
            list.extend(long.concat());
            list.extend(self.entry(&short, 0x10, first, 0));
        }
        for (name, file) in &tree.files {
            let len = file.len();
            if len > MOST {
                return Err(format!(
                    "{name} is larger than 4 GB, which FAT32 cannot hold."
                ));
            }
            let first = self.take(len);
            self.content.append(file.clone());
            self.content
                .fill(self.content.len().next_multiple_of(self.cluster));
            let (long, short) = names.next().expect("every file has a name");
            list.extend(long.concat());
            list.extend(self.entry(&short, 0x20, first, len as u32));
        }
        list.resize(len as usize, 0);
        let inside = std::mem::replace(&mut self.content, before);
        self.content.append(list.into());
        self.content.append(inside);
        Ok(here)
    }

    fn entry(&self, name: &[u8; 11], kind: u8, first: u32, len: u32) -> [u8; ENTRY] {
        let mut entry = [0; ENTRY];
        entry[..11].copy_from_slice(name);
        entry[11] = kind;
        for at in [16, 18, 24] {
            entry[at..at + 2].copy_from_slice(&self.date.to_le_bytes());
        }
        entry[20..22].copy_from_slice(&((first >> 16) as u16).to_le_bytes());
        entry[26..28].copy_from_slice(&(first as u16).to_le_bytes());
        entry[28..].copy_from_slice(&len.to_le_bytes());
        entry
    }
}

fn plain(letter: char) -> bool {
    letter.is_ascii_uppercase() || letter.is_ascii_digit() || "!#$%&'()-@^_`{}~".contains(letter)
}

fn label_of(name: &str) -> [u8; 11] {
    let mut label = *b"           ";
    let letters = name.to_uppercase();
    let letters = letters
        .chars()
        .filter(|letter| plain(*letter) || *letter == ' ');
    for (at, letter) in letters.take(11).enumerate() {
        label[at] = letter as u8;
    }
    if label == *b"           " {
        *b"NO NAME    "
    } else {
        label
    }
}

type Names = (Vec<[u8; ENTRY]>, [u8; 11]);

/// The entries with the long name, and the short name old systems use.
fn names_of(name: &str, used: &mut HashSet<[u8; 11]>) -> Result<Names, String> {
    let mut wide: Vec<u16> = name.encode_utf16().collect();
    let odd = |letter: char| letter < ' ' || "\"*/:<>?\\|".contains(letter);
    if wide.is_empty() || wide.len() > 255 || name.contains(odd) || name.ends_with(['.', ' ']) {
        return Err(format!("The name {name} cannot be on a FAT32 stick."));
    }
    let short = short_of(name, used);
    let check = short
        .iter()
        .fold(0_u8, |sum, byte| sum.rotate_right(1).wrapping_add(*byte));
    if !wide.len().is_multiple_of(13) {
        wide.push(0);
        wide.resize(wide.len().next_multiple_of(13), 0xFFFF);
    }
    let count = wide.len() / 13;
    let mut entries: Vec<[u8; ENTRY]> = wide
        .chunks(13)
        .enumerate()
        .map(|(at, letters)| {
            let mut entry = [0; ENTRY];
            entry[0] = (at + 1) as u8 | if at + 1 == count { 0x40 } else { 0 };
            entry[11] = 0x0F;
            entry[13] = check;
            let places = (1..11)
                .step_by(2)
                .chain((14..26).step_by(2))
                .chain([28, 30]);
            for (letter, place) in letters.iter().zip(places) {
                entry[place..place + 2].copy_from_slice(&letter.to_le_bytes());
            }
            entry
        })
        .collect();
    entries.reverse();
    Ok((entries, short))
}

fn short_of(name: &str, used: &mut HashSet<[u8; 11]>) -> [u8; 11] {
    let upper = name.to_uppercase();
    let (stem, end) = upper
        .rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .unwrap_or((&upper, ""));
    let fits = |part: &str, most| part.len() <= most && part.chars().all(plain);
    let clean = |part: &str, most: usize| -> String {
        part.chars()
            .filter(|letter| plain(*letter))
            .take(most)
            .collect()
    };
    let join = |stem: &str, end: &str| {
        let mut short = *b"           ";
        short[..stem.len()].copy_from_slice(stem.as_bytes());
        short[8..8 + end.len()].copy_from_slice(end.as_bytes());
        short
    };
    if fits(stem, 8) && fits(end, 3) {
        let short = join(stem, end);
        if used.insert(short) {
            return short;
        }
    }
    let (stem, end) = (clean(stem, 8), clean(end, 3));
    (1..)
        .map(|number| {
            let tail = format!("~{number}");
            join(
                &format!("{}{tail}", &stem[..stem.len().min(8 - tail.len())]),
                &end,
            )
        })
        .find(|short| used.insert(*short))
        .expect("there is always a free number")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Kind, table};
    use crate::tools::{have, run, stick};

    fn tree() -> Tree {
        let file = |name: &str, len: usize| {
            (
                name.to_owned(),
                Content::from(vec![name.as_bytes()[0]; len]),
            )
        };
        let boot = Tree {
            folders: vec![],
            files: vec![file("bootx64.efi", 5000), file("empty", 0)],
        };
        let mut many = Tree::default();
        for number in 0..300 {
            many.files.push(file(
                &format!("A long name with number {number}.manifest"),
                number,
            ));
        }
        Tree {
            folders: vec![
                (
                    "EFI".into(),
                    Tree {
                        folders: vec![("Boot".into(), boot)],
                        files: vec![],
                    },
                ),
                ("många".into(), many),
            ],
            files: vec![
                file("setup.exe", 70_000),
                file("SETUP.EXE.config", 1),
                file("install.swm", 3),
            ],
        }
    }

    #[test]
    fn other_programs_agree_with_the_file_system() {
        if !have(&["fsck.fat", "mdir", "mcopy", "sfdisk"]) {
            return;
        }
        for size in [64, 300, 9000] {
            let len = size * MIB;
            let mut all = table(Kind::Fat32, len, 0x1234_5678);
            all.append(make(&tree(), "my stick å", len, 0xABCD_1234).unwrap());
            let (folder, path) = stick(&all, START + len);
            let part = folder.path().join("part");
            // A partition of its own for the checker, which knows no offsets.
            let (_own, alone) = stick(&make(&tree(), "my stick å", len, 0xABCD_1234).unwrap(), len);
            let said = run("fsck.fat", &["-n", "-v", alone.to_str().unwrap()]);
            assert!(
                !said.contains("differ") && !said.contains("wrong"),
                "{said}"
            );
            let image = format!("{}@@1M", path.display());
            let listed = run("mdir", &["-/", "-b", "-i", &image, "::"]);
            assert!(listed.contains("::/EFI/Boot/bootx64.efi"), "{listed}");
            assert!(
                listed.contains("::/många/A long name with number 299.manifest"),
                "{listed}"
            );
            assert_eq!(
                listed.lines().filter(|line| !line.ends_with('/')).count(),
                305
            );
            run(
                "mcopy",
                &["-i", &image, "::/setup.exe", part.to_str().unwrap()],
            );
            assert_eq!(std::fs::read(&part).unwrap(), vec![b's'; 70_000]);
            assert!(
                run("sfdisk", &["--dump", path.to_str().unwrap()]).contains("type=c, bootable")
            );
        }
    }

    #[test]
    fn what_does_not_fit_is_said_before_anything_is_written() {
        let mut big = Content::default();
        big.push(crate::layout::Piece::Zeros(MOST + 1));
        let tree = |name: &str, file: Content| Tree {
            folders: vec![],
            files: vec![(name.into(), file)],
        };
        let problem = |tree: &Tree, size: u64| make(tree, "", size * MIB, 1).unwrap_err();
        assert!(problem(&tree("a", big.clone()), 9000).contains("4 GB"));
        assert!(problem(&tree("a", big.part(0, 400 * MIB).unwrap()), 300).contains("do not fit"));
        assert!(problem(&tree("a?", Content::default()), 300).contains("a?"));
        assert!(problem(&Tree::default(), 20).contains("wrong size"));
    }

    #[test]
    fn short_names_are_never_the_same() {
        let mut used = HashSet::new();
        let mut short = |name| String::from_utf8(short_of(name, &mut used).to_vec()).unwrap();
        assert_eq!(short("boot.wim"), "BOOT    WIM");
        assert_eq!(short("BOOT.WIM"), "BOOT~1  WIM");
        assert_eq!(short("autounattend.xml"), "AUTOUN~1XML");
        assert_eq!(short("autounattended.xml"), "AUTOUN~2XML");
        assert_eq!(short("långt namn.jpeg"), "LNGTNA~1JPE");
        assert_eq!(short(".hidden"), "HIDDEN~1   ");
    }
}
