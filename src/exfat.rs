//! Makes an empty exFAT file system, for sticks that carry files between
//! computers.

use crate::layout::{Content, MIB, SECTOR, START};

const END: u32 = 0xFFFF_FFFF;

/// The checksum that exFAT uses everywhere.
fn sum(start: u32, bytes: impl IntoIterator<Item = u8>) -> u32 {
    bytes.into_iter().fold(start, |sum, byte| {
        sum.rotate_right(1).wrapping_add(byte.into())
    })
}

/// Every letter as its capital, so names that only differ there are the same.
/// Letters that stay as they are come as one mark and how many there are.
fn capitals() -> Vec<u8> {
    let capital = |code: u16| {
        let mut capital = char::from_u32(code.into())?.to_uppercase();
        let first = capital.next()?;
        capital
            .next()
            .is_none()
            .then(|| u16::try_from(u32::from(first)).ok())?
    };
    let mut table = Vec::new();
    let mut same = 0;
    for code in 0..=u16::MAX {
        let capital = capital(code).unwrap_or(code);
        if capital == code && code < u16::MAX {
            same += 1;
            continue;
        }
        if same > 0 {
            table.extend([u16::MAX, same]);
            same = 0;
        }
        if capital != code {
            table.push(capital);
        }
    }
    table.iter().flat_map(|code| code.to_le_bytes()).collect()
}

pub fn make(label: &str, len: u64, id: u32) -> Result<Content, String> {
    if len < 8 * MIB {
        return Err("The stick is too small.".into());
    }
    let shift: u32 = match len / MIB {
        0..=256 => 3,
        257..=32768 => 6,
        _ => 8,
    };
    let cluster = SECTOR << shift;
    let sectors = len / SECTOR;
    let table_at = MIB / SECTOR;
    let table_len = ((sectors >> shift) + 2).div_ceil(SECTOR / 4);
    let heap = (table_at + table_len).next_multiple_of(MIB / SECTOR);
    let count = (sectors - heap) >> shift;

    let capitals = capitals();
    let map_len = count.div_ceil(8);
    let map_clusters = map_len.div_ceil(cluster) as u32;
    let capital_clusters = (capitals.len() as u64).div_ceil(cluster) as u32;
    let capitals_at = 2 + map_clusters;
    let root = capitals_at + capital_clusters;
    let used = root - 1;

    let mut boot = [0; SECTOR as usize];
    boot[..11].copy_from_slice(b"\xEB\x76\x90EXFAT   ");
    boot[64..72].copy_from_slice(&(START / SECTOR).to_le_bytes());
    boot[72..80].copy_from_slice(&sectors.to_le_bytes());
    for (at, number) in [
        (80, table_at as u32),
        (84, table_len as u32),
        (88, heap as u32),
        (92, count as u32),
        (96, root),
        (100, id),
    ] {
        boot[at..at + 4].copy_from_slice(&number.to_le_bytes());
    }
    boot[104..106].copy_from_slice(&0x0100_u16.to_le_bytes());
    boot[108] = 9;
    boot[109] = shift as u8;
    boot[110] = 1;
    boot[111] = 0x80;
    boot[112] = (u64::from(used) * 100 / count) as u8;
    boot[120..122].copy_from_slice(&[0xCD, 0x18]);
    boot[510..].copy_from_slice(&[0x55, 0xAA]);
    let mut region = boot.to_vec();
    for _ in 0..8 {
        region.resize(region.len() + 508, 0);
        region.extend([0, 0, 0x55, 0xAA]);
    }
    region.resize(11 * SECTOR as usize, 0);
    let changing = [106, 107, 112];
    let fixed = region
        .iter()
        .enumerate()
        .filter(|(at, _)| !changing.contains(at))
        .map(|(_, byte)| *byte);
    let check = sum(0, fixed);
    region.extend(check.to_le_bytes().repeat(SECTOR as usize / 4));

    let mut table = vec![0xFFFF_FFF8, END];
    for clusters in [map_clusters, capital_clusters, 1] {
        let next = table.len() as u32 + 1;
        table.extend((next..next + clusters - 1).chain([END]));
    }
    let mut map = vec![0xFF; used as usize / 8];
    map.push((1_u16 << (used % 8)) as u8 - 1);

    let mut root = Vec::new();
    let letters: Vec<u16> = label.trim().encode_utf16().take(11).collect();
    if !letters.is_empty() {
        root.extend([0x83, letters.len() as u8]);
        root.extend(letters.iter().flat_map(|letter| letter.to_le_bytes()));
        root.resize(32, 0);
    }
    let mut file = |kind: u8, check: u32, first: u32, len: u64| {
        let mut entry = [0; 32];
        entry[0] = kind;
        entry[4..8].copy_from_slice(&check.to_le_bytes());
        entry[20..24].copy_from_slice(&first.to_le_bytes());
        entry[24..].copy_from_slice(&len.to_le_bytes());
        root.extend(entry);
    };
    file(0x81, 0, 2, map_len);
    file(
        0x82,
        sum(0, capitals.iter().copied()),
        capitals_at,
        capitals.len() as u64,
    );

    let mut all = Content::from([region.clone(), region].concat());
    all.fill(table_at * SECTOR);
    all.append(
        table
            .iter()
            .flat_map(|next| next.to_le_bytes())
            .collect::<Vec<u8>>()
            .into(),
    );
    all.fill(heap * SECTOR);
    let clusters = |number: u32| heap * SECTOR + u64::from(number - 2) * cluster;
    all.append(map.into());
    all.fill(clusters(capitals_at));
    all.append(capitals.into());
    all.fill(clusters(capitals_at + capital_clusters));
    all.append(root.into());
    all.fill(clusters(capitals_at + capital_clusters + 1));
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Kind, table};
    use crate::tools::{have, run, stick};

    #[test]
    fn other_programs_agree_with_the_empty_stick() {
        if !have(&["fsck.exfat", "sfdisk"]) {
            return;
        }
        for size in [64, 300, 8000, 60_000] {
            let len = size * MIB;
            let (_folder, alone) = stick(&make("Bilder å", len, 0xABCD_1234).unwrap(), len);
            let said = run("fsck.exfat", &["-n", alone.to_str().unwrap()]);
            assert!(said.contains("clean"), "{said}");
            if have(&["exfatlabel"]) {
                assert!(run("exfatlabel", &[alone.to_str().unwrap()]).contains("Bilder å"));
            }
            let (_folder, whole) = stick(&table(Kind::ExFat, len, 5), START + len);
            assert!(run("sfdisk", &["--dump", whole.to_str().unwrap()]).contains("type=7"));
        }
        assert!(make("", MIB, 1).is_err());
    }
}
