//! The review of AUR packages: their files, the approval, and what a build made of them.

mod built;
mod dep;
mod diff;
mod digest;
mod files;
mod labels;
mod load;
mod needs;
mod srcinfo;
mod store;
mod text;
mod waiting;

pub use built::check_built;
pub use diff::{FileChange, Line, Note, Row, changes};
pub use digest::{BadDigest, Digest};
pub use files::{File, Files, Refused};
pub use labels::Label;
pub use load::{Loaded, Problem, load};
pub use needs::{Choice, Needs, Tool, needs};
pub use srcinfo::{SrcInfo, SrcPackage};
pub use store::{Approval, Failure, Ready, ReadyBase, ReadyPackage, Store, stamp, valid_name};
pub use text::{Part, parts, shown};
pub(crate) use waiting::{Disk, by_base, from_approval};
pub use waiting::{Member, Stand, Waiting, approved, stands, take_back};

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
