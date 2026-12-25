//! macOS: `diskutil` lists the drives, and `authopen` opens one after asking
//! for a password. This app itself never runs as root.

use std::fs::File;
use std::io::{IoSliceMut, Read};
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};

use plist::{Dictionary, Value};
use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, recvmsg};

use super::Drive;
use crate::stick::Stick;

fn diskutil(arguments: &[&str]) -> Result<Vec<u8>, String> {
    let output = Command::new("/usr/sbin/diskutil")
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

pub fn list() -> Result<Vec<Drive>, String> {
    let all = told(&["list", "-plist", "physical"])?;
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
            size: facts
                .get("TotalSize")
                .and_then(Value::as_unsigned_integer)
                .unwrap_or(0),
            holds: parts
                .iter()
                .filter_map(|part| {
                    Some(
                        part.as_dictionary()?
                            .get("VolumeName")?
                            .as_string()?
                            .to_owned(),
                    )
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

pub fn open(drive: &Drive, write: bool) -> Result<Stick, String> {
    if write {
        diskutil(&["unmountDisk", &drive.id]).map_err(|said| {
            format!("The stick is in use. Close the files and windows that use it, then try again. ({said})")
        })?;
    }
    let (here, there) = UnixStream::pair().map_err(|error| error.to_string())?;
    let mode = if write {
        rustix::fs::OFlags::RDWR
    } else {
        rustix::fs::OFlags::RDONLY
    };
    let mut helper = Command::new("/usr/libexec/authopen")
        .args([
            "-stdoutpipe",
            "-o",
            &mode.bits().to_string(),
            &format!("/dev/r{}", drive.id),
        ])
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
        Some(file) => Ok(Stick { file, size: drive.size, _hold: Vec::new() }),
        None if said.contains("not permitted") => Err(
            "macOS did not allow it. Open System Settings, Privacy & Security, Files and Folders, and allow Removable Volumes."
                .into(),
        ),
        None => Err("The stick was not opened, so nothing was changed.".into()),
    }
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
    fn a_partition_belongs_to_a_disk() {
        assert_eq!(super::whole("disk4s1"), "disk4");
        assert_eq!(super::whole("disk12s2s1"), "disk12");
        assert_eq!(super::whole("disk4"), "disk4");
    }
}
