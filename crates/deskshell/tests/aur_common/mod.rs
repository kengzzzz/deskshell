//! Made-up AUR packages in each state.
#![allow(
    dead_code,
    reason = "each test file uses other parts of the fixtures"
)]

pub mod pc;

use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

use deskshell::aur::desk::{Desk, Entry};
use deskshell_pacman::review::{
    Approval, Digest, Files, Loaded, Member, Needs, Ready, ReadyBase, ReadyPackage, SrcInfo, Stand,
    Waiting,
};

pub const HOUR: i64 = 3600;

/// One instant for the whole test, so two fixtures of one package are equal.
pub static NOW: LazyLock<i64> = LazyLock::new(|| {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
});

pub fn digest(base: &str) -> Digest {
    pc::files(base).digest()
}

pub fn waiting(base: &str, stand: Stand) -> Waiting {
    Waiting {
        base: base.to_owned(),
        packages: vec![Member { name: base.to_owned(), installed: String::from("2.4.1-1") }],
        version: String::from("2.5.0-1"),
        maintainer: Some(String::from("someone")),
        last_modified: *NOW - 5 * HOUR,
        url_path: format!("/cgit/aur.git/snapshot/{base}.tar.gz"),
        stand,
    }
}

fn approval(waiting: &Waiting, digest: Digest) -> Approval {
    Approval {
        base: waiting.base.clone(),
        digest,
        version: waiting.version.clone(),
        packages: waiting
            .packages
            .iter()
            .map(|member| member.name.clone())
            .collect(),
        maintainer: Some(String::from("someone")),
        last_modified: waiting.last_modified,
        time: waiting.last_modified,
    }
}

/// A package whose approved files are `pc::files(base)`.
pub fn entry(base: &str, stand: Stand) -> Entry {
    let waiting = waiting(base, stand);
    let approval = (stand != Stand::ToReview).then(|| approval(&waiting, digest(base)));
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

/// The files on the AUR as the panel gets them, beside the ones approved before.
pub fn loaded(waiting: Waiting, old: Option<&Files>, new: Files) -> Loaded {
    let srcinfo = SrcInfo::of(&new, "x86_64").unwrap_or_default();
    let before = old.map(|files| (approval(&waiting, files.digest()), files));
    Loaded::new(
        waiting,
        new,
        srcinfo,
        before
            .as_ref()
            .map(|(approval, files)| (approval, *files)),
        Needs::default(),
        *NOW,
    )
}

/// The approved files of [`entry`], which are still the ones on the AUR.
pub fn unchanged(base: &str) -> Loaded {
    let files = pc::files(base);
    loaded(
        waiting(base, Stand::Approved),
        Some(&files),
        files.clone(),
    )
}
