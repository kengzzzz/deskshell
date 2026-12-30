//! Made-up AUR packages in each state.
#![allow(
    dead_code,
    reason = "each test file uses other parts of the fixtures"
)]

use deskshell::aur::desk::{Desk, Entry};
use deskshell::aur::review::{
    Approval, Digest, File, FileChange, Files, Loaded, Member, Needs, Ready, ReadyBase,
    ReadyPackage, SrcInfo, Stand, Waiting,
};

pub const HOUR: i64 = 3600;

pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

pub fn files(text: &str) -> Files {
    let file = File { exec: false, bytes: text.as_bytes().to_vec() };
    Files::new([(String::from("PKGBUILD"), file)])
}

pub fn digest(text: &str) -> Digest {
    files(text).digest()
}

pub fn waiting(base: &str, stand: Stand) -> Waiting {
    Waiting {
        base: base.to_owned(),
        packages: vec![Member { name: base.to_owned(), installed: String::from("2.4.1-1") }],
        version: String::from("2.5.0-1"),
        maintainer: Some(String::from("someone")),
        last_modified: unix_now() - 5 * HOUR,
        url_path: format!("/cgit/aur.git/snapshot/{base}.tar.gz"),
        stand,
    }
}

pub fn approval(waiting: &Waiting, digest: &Digest) -> Approval {
    Approval {
        base: waiting.base.clone(),
        digest: digest.clone(),
        version: waiting.version.clone(),
        packages: waiting
            .packages
            .iter()
            .map(|member| member.name.clone())
            .collect(),
        maintainer: waiting.maintainer.clone(),
        last_modified: waiting.last_modified,
        time: waiting.last_modified,
    }
}

/// A package whose files are `files(base)`.
pub fn entry(base: &str, stand: Stand) -> Entry {
    let waiting = waiting(base, stand);
    let approval = (stand != Stand::ToReview).then(|| approval(&waiting, &digest(base)));
    let error =
        (stand == Stand::Failed).then(|| String::from("==> ERROR: A failure occurred in build()."));
    Entry { waiting, approval, needs: Needs::default(), error }
}

pub fn ready(bases: &[&str]) -> Ready {
    Ready {
        stamp: String::from("1"),
        bases: bases
            .iter()
            .map(|base| ReadyBase {
                base: (*base).to_owned(),
                digest: digest(base),
                packages: vec![ReadyPackage {
                    name: (*base).to_owned(),
                    old: String::from("2.4.1-1"),
                    version: String::from("2.5.0-1"),
                    file: format!("/made-up/{base}-2.5.0-1-any.pkg.tar.zst").into(),
                    sha256: digest(base),
                }],
            })
            .collect(),
    }
}

pub fn desk(entries: impl IntoIterator<Item = Entry>) -> Desk {
    let entries: Vec<Entry> = entries.into_iter().collect();
    let built: Vec<&str> = entries
        .iter()
        .filter(|entry| entry.stand() == Stand::Ready)
        .map(|entry| entry.waiting.base.as_str())
        .collect();
    let ready = (!built.is_empty()).then(|| ready(&built));
    Desk { entries, ready }
}

/// The fetched files of [`entry`] with these changes.
pub fn loaded(base: &str, changes: Vec<FileChange>) -> Loaded {
    let waiting = waiting(base, Stand::ToReview);
    Loaded {
        files: files(base),
        digest: digest(base),
        srcinfo: SrcInfo {
            base: base.to_owned(),
            version: waiting.version.clone(),
            ..SrcInfo::default()
        },
        waiting,
        changes,
        labels: Vec::new(),
        needs: Needs::default(),
    }
}
