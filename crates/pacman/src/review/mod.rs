//! The review of AUR packages: their files, the approval, and what a build made of them.

mod built;
mod dep;
mod digest;
mod files;
mod srcinfo;
mod store;
mod text;

pub use built::check_built;
pub use digest::{BadDigest, Digest};
pub use files::{File, Files, Refused};
pub use srcinfo::{SrcInfo, SrcPackage};
pub use store::{Approval, Failure, Ready, ReadyBase, ReadyPackage, Store, stamp, valid_name};
pub use text::{Part, parts, shown};

/// Whether the version of a package comes from the state of its source repository, so the
/// AUR's version says nothing about a newer one.
pub(crate) fn from_vcs<'a>(base: &str, packages: impl IntoIterator<Item = &'a str>) -> bool {
    let vcs = |name: &str| {
        ["-git", "-svn", "-hg", "-bzr"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
    };
    vcs(base) || packages.into_iter().any(vcs)
}
