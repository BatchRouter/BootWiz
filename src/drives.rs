//! The sticks and cards that are plugged in, and how to open one.

#[cfg_attr(target_os = "linux", path = "drives/linux.rs")]
#[cfg_attr(target_os = "macos", path = "drives/macos.rs")]
#[cfg_attr(windows, path = "drives/windows.rs")]
mod system;

pub use system::finish;
#[cfg(windows)]
pub use system::helper;

use crate::stick::Stick;

/// Backup disks are often larger than this, sticks rarely.
const LARGE: u64 = 256_000_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drive {
    /// What the system calls it: `/dev/sdb`, `disk4` or `1`.
    pub id: String,
    /// Such as "SanDisk Cruzer".
    pub name: String,
    pub serial: String,
    pub size: u64,
    /// The names of what is on it now.
    pub holds: Vec<String>,
    pub read_only: bool,
}

impl Drive {
    /// Whether it may be somebody's backup disk.
    pub fn large(&self) -> bool {
        self.size > LARGE
    }
}

/// Every stick and card. Disks that the system runs from are never in here.
pub fn list() -> Result<Vec<Drive>, String> {
    let mut drives = system::list()?;
    // An empty card reader is a drive without a size.
    drives.retain(|drive| drive.size > 0);
    drives.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(drives)
}

/// Opens a stick so that nobody else can use it. The system may ask for a
/// password, so this can take a while.
pub fn open(drive: &Drive, write: bool) -> Result<Stick, String> {
    // Another stick can have taken the place since the list was made.
    let now = list()?;
    let same = |other: &&Drive| {
        (&other.id, &other.serial, other.size) == (&drive.id, &drive.serial, drive.size)
    };
    let drive = now
        .iter()
        .find(same)
        .ok_or("The stick is gone. Plug it in and choose it again.")?;
    if write && drive.read_only {
        return Err("The stick is locked. Look for a small switch on its side.".into());
    }
    system::open(drive, write)
}

#[cfg(test)]
mod tests {
    /// Prints what is there. It opens nothing.
    #[test]
    fn listing_works_here() {
        match super::list() {
            Ok(drives) => drives.iter().for_each(|drive| println!("{drive:?}")),
            Err(problem) => println!("{problem}"),
        }
    }
}
