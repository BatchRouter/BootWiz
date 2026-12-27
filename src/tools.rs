//! For tests: files in place of sticks, and other people's programs that
//! check what is on them.

use std::path::PathBuf;
use std::process::Command;

use crate::layout::Content;

fn command(tool: &str) -> Command {
    let mut command = Command::new(tool);
    // The programs for disks are not on everybody's path.
    let path = std::env::var("PATH").unwrap_or_default();
    command
        .env("PATH", format!("{path}:/usr/sbin:/sbin"))
        .env("LC_ALL", "C.UTF-8")
        .env("MTOOLS_SKIP_CHECK", "1");
    command
}

/// Whether the programs are here. The build server has to have them.
pub fn have(tools: &[&str]) -> bool {
    let missing = tools.iter().find(|tool| {
        !std::env::split_paths(&format!(
            "{}:/usr/sbin:/sbin",
            std::env::var("PATH").unwrap_or_default()
        ))
        .any(|folder| folder.join(tool).is_file())
    });
    if let Some(tool) = missing {
        assert!(
            std::env::var_os("BOOTWIZ_ALL_TESTS").is_none(),
            "{tool} is missing"
        );
        eprintln!("skipped, because {tool} is missing");
    }
    missing.is_none()
}

pub fn run(tool: &str, arguments: &[&str]) -> String {
    let output = command(tool).args(arguments).output().unwrap();
    let said = String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned();
    assert!(output.status.success(), "{tool} {arguments:?}: {said}");
    said
}

/// A file with this content and the size of a stick.
pub fn stick(content: &Content, len: u64) -> (tempfile::TempDir, PathBuf) {
    use std::io::{Read, Seek, Write};
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("stick");
    let mut file = std::fs::File::create(&path).unwrap();
    let mut reader = content.reader(tempfile::tempfile().unwrap());
    let mut buffer = vec![0; 1 << 20];
    loop {
        let read = reader.read(&mut buffer).unwrap();
        if read == 0 {
            break;
        }
        // Holes keep a large stick small.
        if buffer[..read].iter().all(|byte| *byte == 0) {
            file.seek_relative(read as i64).unwrap();
        } else {
            file.write_all(&buffer[..read]).unwrap();
        }
    }
    file.set_len(len).unwrap();
    (folder, path)
}
