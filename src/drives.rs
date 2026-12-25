//! The sticks and cards that are plugged in, and how to open one.

#[cfg_attr(target_os = "linux", path = "drives/linux.rs")]
#[cfg_attr(target_os = "macos", path = "drives/macos.rs")]
#[cfg_attr(windows, path = "drives/windows.rs")]
mod system;

pub use system::finish;
#[cfg(all(test, target_os = "linux"))]
pub use system::stand_in;
#[cfg(windows)]
pub use system::{helper, look_again};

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
    /// The name and the kind of everything that is on it now.
    pub holds: Vec<String>,
    pub read_only: bool,
}

impl Drive {
    /// Whether it may be somebody's backup disk.
    pub fn large(&self) -> bool {
        self.size > LARGE
    }

    /// What to call it in the window.
    pub fn called(&self) -> &str {
        if self.name.is_empty() {
            "Stick without a name"
        } else {
            &self.name
        }
    }

    /// Tells two sticks of the same kind apart.
    pub fn place(&self) -> String {
        let id = if cfg!(windows) {
            format!("Disk {}", self.id)
        } else {
            let name = self.id.trim_start_matches("/dev/");
            format!("/dev/{name}")
        };
        let mut end: Vec<char> = self.serial.chars().rev().take(6).collect();
        end.reverse();
        if end.is_empty() {
            format!("{id}, no serial number")
        } else {
            let end: String = end.into_iter().collect();
            format!("{id}, serial number ends with {end}")
        }
    }

    /// In words, for the question before it is erased.
    pub fn on_it(&self) -> String {
        if self.holds.is_empty() {
            "Nothing on it that can be seen".into()
        } else {
            format!("On it now: {}", self.holds.join(", "))
        }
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

/// One line for something that is on a stick.
fn describe(name: &str, kind: &str) -> String {
    let kind = if kind.is_empty() { "unknown" } else { kind };
    if name.is_empty() {
        kind.to_owned()
    } else {
        format!("{name} ({kind})")
    }
}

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
    use super::*;

    #[test]
    fn two_sticks_of_the_same_kind_look_different() {
        let mut one = Drive {
            id: "7".into(),
            name: String::new(),
            serial: "4C530001230815".into(),
            session: String::new(),
            size: 1,
            holds: vec![],
            read_only: false,
        };
        assert_eq!(one.called(), "Stick without a name");
        let place = if cfg!(windows) { "Disk 7" } else { "/dev/7" };
        let wanted = format!("{place}, serial number ends with 230815");
        assert_eq!(one.place(), wanted);
        one.serial.clear();
        assert_eq!(one.place(), format!("{place}, no serial number"));
        one.holds = vec![describe("Photos", "exfat"), describe("", "")];
        assert_eq!(one.on_it(), "On it now: Photos (exfat), unknown");
    }

    /// Prints what is there. It opens nothing.
    #[test]
    fn listing_works_here() {
        match list() {
            Ok(drives) => drives.iter().for_each(|drive| println!("{drive:?}")),
            Err(problem) => println!("{problem}"),
        }
    }
}
