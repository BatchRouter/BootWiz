//! macOS: `diskutil` lists the drives, and `authopen` opens one after asking
//! for a password. This app itself never runs as root.

use std::collections::HashMap;
use std::fs::File;
use std::io::{IoSliceMut, Read};
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};

use plist::{Dictionary, Value};
use rustix::ioctl::{Getter, Opcode, ioctl, opcode};
use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, recvmsg};

use super::{CHANGED, Drive, Found, describe, still};
use crate::stick::Stick;

fn diskutil(arguments: &[&str]) -> Result<Vec<u8>, String> {
    run("/usr/sbin/diskutil", arguments)
}

fn run(program: &str, arguments: &[&str]) -> Result<Vec<u8>, String> {
    let output = Command::new(program)
        .args(arguments)
        .output()
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let said = [output.stdout, output.stderr].concat();
    Err(String::from_utf8_lossy(&said).trim().to_owned())
}

fn told(arguments: &[&str]) -> Result<Dictionary, String> {
    let value: Value =
        plist::from_bytes(&diskutil(arguments)?).map_err(|error| error.to_string())?;
    value
        .into_dictionary()
        .ok_or_else(|| "The system's list of drives cannot be read.".into())
}

/// The number that macOS gave each disk when it came. No number is used twice,
/// so a stick that was taken out and put back has another one.
fn numbers(ioreg: &[u8]) -> HashMap<String, u64> {
    let found = plist::from_bytes(ioreg)
        .ok()
        .and_then(Value::into_array)
        .unwrap_or_default();
    found
        .iter()
        .filter_map(|disk| {
            let disk = disk.as_dictionary()?;
            let id = disk.get("BSD Name")?.as_string()?.to_owned();
            Some((id, disk.get("IORegistryEntryID")?.as_unsigned_integer()?))
        })
        .collect()
}

pub fn list() -> Result<Vec<Drive>, String> {
    // The tests use a disk that is made of a file.
    let physical = (!cfg!(test)).then_some("physical");
    let words: Vec<&str> = ["list", "-plist"].into_iter().chain(physical).collect();
    let all = told(&words)?;
    let disks = all
        .get("AllDisksAndPartitions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    // The system can run from an outside disk too.
    let system = told(&["info", "-plist", "/"])?;
    let parent = |facts: &Dictionary| {
        let stores = facts
            .get("APFSPhysicalStores")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let names = stores
            .iter()
            .filter_map(|store| store.as_dictionary()?.get("APFSPhysicalStore")?.as_string());
        let own = facts.get("ParentWholeDisk").and_then(Value::as_string);
        names
            .chain(own)
            .map(|name| whole(name).to_owned())
            .collect::<Vec<_>>()
    };
    let needed = parent(&system);
    let ioreg = ["-a", "-r", "-d", "1", "-c", "IOMedia"];
    let numbers = numbers(&run("/usr/sbin/ioreg", &ioreg).unwrap_or_default());
    let mut drives = Vec::new();
    for disk in disks.iter().filter_map(Value::as_dictionary) {
        let Some(id) = disk.get("DeviceIdentifier").and_then(Value::as_string) else {
            continue;
        };
        let Ok(facts) = told(&["info", "-plist", id]) else {
            continue;
        };
        let flag = |name| facts.get(name).and_then(Value::as_boolean).unwrap_or(false);
        let text = |name| {
            facts
                .get(name)
                .and_then(Value::as_string)
                .unwrap_or_default()
                .trim()
                .to_owned()
        };
        let outside = !flag("Internal") || flag("RemovableMedia") || flag("Removable");
        if !outside || flag("SystemImage") || needed.iter().any(|name| name == id) {
            continue;
        }
        let parts = disk
            .get("Partitions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        drives.push(Drive {
            id: id.to_owned(),
            name: text("MediaName"),
            serial: text("DiskUUID"),
            session: numbers.get(id).map(u64::to_string).unwrap_or_default(),
            size: facts
                .get("TotalSize")
                .and_then(Value::as_unsigned_integer)
                .unwrap_or(0),
            holds: parts
                .iter()
                .filter_map(Value::as_dictionary)
                // Without partitions, the disk itself can have a name.
                .chain(Some(disk).filter(|disk| disk.contains_key("VolumeName")))
                .map(|part| {
                    let text = |name| part.get(name).and_then(Value::as_string);
                    let kind = text("Content").unwrap_or_default();
                    describe(text("VolumeName").unwrap_or_default(), kind)
                })
                .collect(),
            read_only: !facts
                .get("WritableMedia")
                .and_then(Value::as_boolean)
                .unwrap_or(true),
        });
    }
    Ok(drives)
}

/// `disk4` for `disk4s1`.
fn whole(name: &str) -> &str {
    let end = name
        .strip_prefix("disk")
        .and_then(|rest| rest.find('s'))
        .map_or(name.len(), |at| at + 4);
    &name[..end]
}

pub fn open(found: &Found, write: bool) -> Result<Stick, String> {
    let drive = &found.drive;
    if drive.serial.is_empty() && drive.session.is_empty() {
        return Err(
            "macOS does not tell this stick from others. Plug it in again and choose it again."
                .into(),
        );
    }
    // A stick that is in use cannot be opened for writing.
    if write {
        diskutil(&["unmountDisk", &drive.id]).map_err(|said| {
            format!("The stick is in use. Close the files and windows that use it, then try again. ({said})")
        })?;
    }
    let stick = ask(drive, write);
    if write && stick.is_err() {
        // Nothing was changed, so what is on it can be used again.
        let _ = diskutil(&["mountDisk", &drive.id]);
    }
    stick
}

/// Opens the stick and looks whether it is the right one.
fn ask(drive: &Drive, write: bool) -> Result<Stick, String> {
    let place = format!("/dev/r{}", drive.id);
    let (here, there) = UnixStream::pair().map_err(|error| error.to_string())?;
    let mode = if write {
        rustix::fs::OFlags::RDWR
    } else {
        rustix::fs::OFlags::RDONLY
    };
    let mut helper = Command::new("/usr/libexec/authopen")
        .args(["-stdoutpipe", "-o", &mode.bits().to_string(), &place])
        .stdout(Stdio::from(OwnedFd::from(there)))
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    let file = receive(&here);
    let mut said = String::new();
    if let Some(mut errors) = helper.stderr.take() {
        let _ = errors.read_to_string(&mut said);
    }
    let _ = helper.wait();
    match file {
        Some(file) => {
            let unreadable = |error: std::io::Error| format!("The stick cannot be read ({error}).");
            let size = size(&file).map_err(|error| unreadable(error.into()))?;
            let number = file.metadata().map_err(unreadable)?.rdev();
            let now = std::fs::metadata(&place).map_err(unreadable)?.rdev();
            still(drive)?;
            if size != drive.size || number != now {
                return Err(CHANGED.into());
            }
            Ok(Stick { file, size, _hold: Vec::new() })
        }
        None if said.contains("not permitted") => Err(
            "macOS did not allow it. Open System Settings, Privacy & Security, Files and Folders, and allow Removable Volumes."
                .into(),
        ),
        None => Err("The stick was not opened, so nothing was changed.".into()),
    }
}

/// The size of an open disk, from the disk itself.
fn size(file: &File) -> rustix::io::Result<u64> {
    const BLOCK: Opcode = opcode::read::<u32>(b'd', 24);
    const COUNT: Opcode = opcode::read::<u64>(b'd', 25);
    // SAFETY: these are DKIOCGETBLOCKSIZE and DKIOCGETBLOCKCOUNT from
    // sys/disk.h, with the kinds of number that are written there.
    let (block, count) = unsafe {
        (
            ioctl(file, Getter::<BLOCK, u32>::new())?,
            ioctl(file, Getter::<COUNT, u64>::new())?,
        )
    };
    Ok(count.saturating_mul(block.into()))
}

/// The open stick comes through the pipe, not as text but as itself.
fn receive(from: &UnixStream) -> Option<File> {
    let mut byte = [0; 64];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut extra = RecvAncillaryBuffer::new(&mut space);
    recvmsg(
        from,
        &mut [IoSliceMut::new(&mut byte)],
        &mut extra,
        RecvFlags::empty(),
    )
    .ok()?;
    extra.drain().find_map(|message| match message {
        RecvAncillaryMessage::ScmRights(mut files) => files.next().map(File::from),
        _ => None,
    })
}

pub fn finish(drive: &Drive) -> bool {
    std::thread::sleep(std::time::Duration::from_secs(2));
    diskutil(&["eject", &drive.id]).is_ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_disk_has_the_number_it_came_with() {
        let said = br#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><array>
            <dict><key>BSD Name</key><string>disk4</string>
            <key>IORegistryEntryID</key><integer>4294969000</integer></dict>
            <dict><key>Size</key><integer>1</integer></dict></array></plist>"#;
        let numbers = super::numbers(said);
        assert_eq!((numbers.len(), numbers["disk4"]), (1, 4_294_969_000));
        assert!(super::numbers(b"").is_empty());
    }

    #[test]
    fn a_partition_belongs_to_a_disk() {
        assert_eq!(super::whole("disk4s1"), "disk4");
        assert_eq!(super::whole("disk12s2s1"), "disk12");
        assert_eq!(super::whole("disk4"), "disk4");
    }
}
