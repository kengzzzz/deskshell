//! A folder tree that is deeper than a path may be long and than files may be open.

mod common;

use std::fs::{self, File};
use std::os::fd::OwnedFd;

use common::TempDir;
use deskshell_system::install::aur::remove_tree;
use rustix::fs::{Mode, OFlags, fchmod, mkdirat, openat, symlinkat};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

const LEVELS: usize = 3000;

#[test]
fn a_very_deep_tree_is_removed() {
    // What a unit of the user gets.
    let limit = Rlimit { current: Some(1024), ..getrlimit(Resource::Nofile) };
    setrlimit(Resource::Nofile, limit).unwrap();
    let dir = TempDir::new("deep");
    let outside = dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("file"), "").unwrap();
    let root = dir.path().join("root");
    fs::create_dir(&root).unwrap();

    let folder = OFlags::DIRECTORY | OFlags::CLOEXEC;
    let mut here = OwnedFd::from(File::open(&root).unwrap());
    for level in 0..LEVELS {
        for name in ["a", "b"] {
            mkdirat(&here, name, Mode::RWXU).unwrap();
        }
        openat(
            &here,
            "file",
            OFlags::CREATE | OFlags::CLOEXEC,
            Mode::RUSR,
        )
        .unwrap();
        symlinkat(&outside, &here, "link").unwrap();
        let next = openat(&here, "a", folder, Mode::empty()).unwrap();
        if level % 100 == 0 {
            fchmod(&here, Mode::RUSR | Mode::XUSR).unwrap();
        }
        here = next;
    }
    drop(here);

    remove_tree(&root).unwrap();
    assert!(!root.exists());
    assert!(outside.join("file").exists());
    remove_tree(&root).unwrap();
}
