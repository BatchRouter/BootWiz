//! The sticks and cards that are plugged in, and how to open one.

#[cfg_attr(target_os = "linux", path = "drives/linux.rs")]
#[cfg_attr(target_os = "macos", path = "drives/macos.rs")]
#[cfg_attr(windows, path = "drives/windows.rs")]
mod system;

pub use system::finish;
#[cfg(windows)]
pub use system::helper;
#[cfg(all(test, target_os = "linux"))]
pub use system::stand_in;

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
    /// Another one each time a stick is plugged in, where the system tells.
    pub session: String,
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

    /// Whether it is the same stick, not only one in the same place. What is
    /// on it does not count.
    fn same(&self, other: &Self) -> bool {
        let who = |drive: &Self| {
            let Self {
                id,
                name,
                serial,
                session,
                ..
            } = drive.clone();
            (id, name, serial, session, drive.size)
        };
        who(self) == who(other)
    }
}

const CHANGED: &str =
    "The stick is not the one you chose any more, so nothing was changed. Choose it again.";

/// A stick that was chosen and is still there.
pub struct Found {
    drive: Drive,
    #[cfg(windows)]
    watch: system::Watch,
}

/// Every stick and card. Disks that the system runs from are never in here.
pub fn list() -> Result<Vec<Drive>, String> {
    let mut drives = system::list()?;
    // An empty card reader is a drive without a size.
    drives.retain(|drive| drive.size > 0);
    drives.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(drives)
}

/// Finds the stick that was chosen. Another one can have taken its place.
pub fn find(drive: &Drive, write: bool) -> Result<Found, String> {
    let drive = list()?
        .into_iter()
        .find(|other| other.same(drive))
        .ok_or("The stick is gone. Plug it in and choose it again.")?;
    if write && drive.read_only {
        return Err("The stick is locked. Look for a small switch on its side.".into());
    }
    Ok(Found {
        #[cfg(windows)]
        watch: system::Watch::new(&drive)?,
        drive,
    })
}

/// Opens a stick so that nobody else can use it. The system may ask for a
/// password, so this can take a while.
pub fn open(found: &Found, write: bool) -> Result<Stick, String> {
    // The question for another stick can have taken a while too.
    still(&found.drive)?;
    system::open(found, write)
}

/// Looks again, because sticks can be swapped while the system asks for a
/// password. To be used with the stick open and before anything changes. The
/// size and the list decide again, so a disk of the system or a large one
/// cannot come in here.
fn still(drive: &Drive) -> Result<(), String> {
    if list()?.iter().any(|other| other.same(drive)) {
        Ok(())
    } else {
        Err(CHANGED.into())
    }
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
