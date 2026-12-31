//! The warnings about approvals on the disk.
//!
//! One test only. A log line that another thread reaches first can stay off for every subscriber.

mod common;

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{TempDir, files};
use deskshell_pacman::review::{Approval, Ready, Store};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

/// Counts the lines of the log.
#[derive(Clone, Default)]
struct Lines(Arc<AtomicUsize>);

impl Subscriber for Lines {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, _: &Event<'_>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

#[test]
fn only_a_broken_approval_is_worth_a_warning() {
    let dir = TempDir::new("store-log");
    let root = dir.path.join("aur");
    let store = Store::new(root.clone());
    let files = files(&[("PKGBUILD", "a")]);
    let approval = Approval {
        base: String::from("example-tool"),
        digest: files.digest(),
        version: String::from("1.2-1"),
        packages: vec![String::from("example-tool")],
        maintainer: None,
        last_modified: 100,
        time: 200,
    };
    store
        .approve(&approval, &files)
        .unwrap();
    store
        .write_ready(&Ready { stamp: String::from("1.2"), bases: Vec::new() })
        .unwrap();
    assert!(root.join("ready.json").is_file());
    let lines = Lines::default();
    let list = || tracing::subscriber::with_default(lines.clone(), || store.approvals());
    assert_eq!(list(), std::slice::from_ref(&approval));
    assert_eq!(
        lines.0.load(Ordering::Relaxed),
        0,
        "ready.json is no package"
    );

    let broken = root.join("example-lib");
    fs::create_dir(&broken).unwrap();
    fs::write(broken.join("approval.json"), "{").unwrap();
    assert_eq!(list(), [approval]);
    assert_eq!(lines.0.load(Ordering::Relaxed), 1);
}
