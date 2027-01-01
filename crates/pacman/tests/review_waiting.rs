//! Which AUR packages have something to do, and where each one stands.

mod common;

use common::{Pc, Route, files};
use deskshell_pacman::review::{
    Approval, Digest, Failure, Files, Member, Ready, ReadyBase, Stand, Waiting, approved, stamp,
    stands, take_back,
};
use deskshell_pacman::{Report, check};

const TOOL: &str = "example-tool";
const GIT: &str = "example-theme-git";

fn report(pc: &Pc) -> Report {
    check(&pc.config).unwrap()
}

/// The stands after a check, and the same from the disk alone.
#[track_caller]
fn list(pc: &Pc) -> Vec<(String, Stand)> {
    let report = report(pc);
    assert_eq!(report.aur_error, None);
    assert_eq!(
        stands(&pc.config, &report.aur).unwrap(),
        report.aur,
        "the disk alone says the same"
    );
    report
        .aur
        .into_iter()
        .map(|waiting| (waiting.base, waiting.stand))
        .collect()
}

#[track_caller]
fn stand(pc: &Pc) -> Option<Stand> {
    let mut list = list(pc);
    assert!(list.len() <= 1, "{list:?}");
    list.pop().map(|(_, stand)| stand)
}

fn aur_updates(report: &Report) -> Vec<(&str, &str, &str)> {
    report
        .updates
        .iter()
        .filter(|update| update.aur)
        .map(|update| {
            (
                update.name.as_str(),
                update.old.as_str(),
                update.new.as_str(),
            )
        })
        .collect()
}

fn approve(pc: &Pc, base: &str, version: &str, modified: i64, files: &Files) -> Digest {
    let digest = files.digest();
    pc.store
        .approve(
            &Approval {
                base: base.to_owned(),
                digest,
                version: version.to_owned(),
                packages: vec![base.to_owned()],
                maintainer: Some(String::from("example")),
                last_modified: modified,
                time: 0,
            },
            files,
        )
        .unwrap();
    digest
}

fn ready(pc: &Pc, base: &str, digest: Digest) {
    pc.store
        .write_ready(&Ready {
            stamp: stamp(&pc.db()).unwrap(),
            bases: vec![ReadyBase { base: base.to_owned(), digest, packages: Vec::new() }],
        })
        .unwrap();
}

#[test]
fn from_the_review_to_the_install() {
    let mut pc = Pc::new("stands");
    pc.installed(TOOL, "1-1", "");
    pc.aur(TOOL, TOOL, "1-1", 1000);
    assert_eq!(
        stand(&pc),
        None,
        "a later date alone is no update for a normal package"
    );
    pc.aur(TOOL, TOOL, "2-1", 2000);
    assert_eq!(stand(&pc), Some(Stand::ToReview));
    assert_eq!(
        report(&pc).aur,
        [Waiting {
            base: String::from(TOOL),
            packages: vec![Member { name: String::from(TOOL), installed: String::from("1-1") }],
            version: String::from("2-1"),
            maintainer: Some(String::from("example")),
            last_modified: 2000,
            url_path: String::from("/snapshot/example-tool.tar.gz"),
            stand: Stand::ToReview,
        }]
    );

    let two = files(&[("PKGBUILD", "2")]);
    let digest = approve(&pc, TOOL, "2-1", 2000, &two);
    assert_eq!(stand(&pc), Some(Stand::Approved));
    assert_eq!(
        aur_updates(&report(&pc)),
        [(TOOL, "1-1", "2-1")],
        "it counts until it is installed"
    );

    let failure = |digest| Failure { digest, error: String::from("no compiler") };
    pc.store
        .set_failed(TOOL, &failure(Digest::of(b"older files")))
        .unwrap();
    assert_eq!(
        stand(&pc),
        Some(Stand::Approved),
        "other files failed"
    );
    pc.store
        .set_failed(TOOL, &failure(digest))
        .unwrap();
    assert_eq!(stand(&pc), Some(Stand::Failed));
    pc.store.clear_failed(TOOL).unwrap();

    ready(&pc, TOOL, Digest::of(b"older files"));
    assert_eq!(stand(&pc), Some(Stand::Approved));
    ready(&pc, TOOL, digest);
    assert_eq!(stand(&pc), Some(Stand::Ready));

    std::thread::sleep(std::time::Duration::from_millis(20));
    pc.installed(TOOL, "2-1", "");
    pc.store
        .set_installed(TOOL, &digest)
        .unwrap();
    assert_eq!(stand(&pc), None);
    assert_eq!(aur_updates(&report(&pc)), []);
    pc.store.drop_ready().unwrap();

    pc.aur(TOOL, TOOL, "3-1", 3000);
    assert_eq!(stand(&pc), Some(Stand::ToReview));
}

/// The AUR still has the files that were installed, so no date and no digest tells it.
#[test]
fn an_older_package_by_hand_brings_the_update_back() {
    let mut pc = Pc::new("went-back");
    pc.aur(TOOL, TOOL, "2-1", 2000);
    let two = files(&[("PKGBUILD", "2")]);
    let digest = approve(&pc, TOOL, "2-1", 2000, &two);
    let install = |pc: &Pc| {
        pc.installed(TOOL, "2-1", "");
        pc.store
            .set_installed(TOOL, &digest)
            .unwrap();
    };
    install(&pc);
    assert_eq!(stand(&pc), None);
    assert!(
        take_back(&pc.config, TOOL).is_err(),
        "it is the installed one"
    );

    pc.installed(TOOL, "2-1.1", "");
    assert_eq!(stand(&pc), None, "a newer one by hand");
    pc.installed(TOOL, "1-1", "");
    assert_eq!(
        stand(&pc),
        Some(Stand::Approved),
        "the files are approved already"
    );
    assert_eq!(aur_updates(&report(&pc)), [(TOOL, "1-1", "2-1")]);
    install(&pc);
    assert_eq!(stand(&pc), None, "it is installed again");

    pc.installed(TOOL, "1-1", "");
    take_back(&pc.config, TOOL).unwrap();
    assert_eq!(stand(&pc), Some(Stand::ToReview));
    assert_eq!(pc.store.approval(TOOL), None);

    approve(&pc, TOOL, "2-1", 2000, &two);
    install(&pc);
    pc.installed(TOOL, "1-1", "");
    pc.aur(TOOL, TOOL, "3-1", 3000);
    assert_eq!(
        stand(&pc),
        Some(Stand::ToReview),
        "a new change comes before the old approval"
    );
}

/// The version on the AUR can be higher than the one that the build gives.
#[test]
fn a_git_package_below_the_version_of_the_aur_is_installed() {
    let mut pc = Pc::new("git-below");
    pc.installed(GIT, "r70.aaa-1", "");
    pc.aur(GIT, GIT, "r75.bbb-1", 400);
    let digest = approve(
        &pc,
        GIT,
        "r75.bbb-1",
        400,
        &files(&[("PKGBUILD", "1")]),
    );
    assert_eq!(stand(&pc), Some(Stand::Approved));
    pc.store
        .set_installed(GIT, &digest)
        .unwrap();
    assert_eq!(stand(&pc), None);
}

#[test]
fn a_change_by_pacman_ends_a_result() {
    let mut pc = Pc::new("stale");
    pc.installed(TOOL, "1-1", "");
    pc.aur(TOOL, TOOL, "2-1", 2000);
    let digest = approve(
        &pc,
        TOOL,
        "2-1",
        2000,
        &files(&[("PKGBUILD", "2")]),
    );
    ready(&pc, TOOL, digest);
    assert_eq!(stand(&pc), Some(Stand::Ready));
    std::thread::sleep(std::time::Duration::from_millis(20));
    pc.installed("bash", "5.2-1", "");
    pc.official(&[("bash", "5.2-1", "")]);
    assert_eq!(stand(&pc), Some(Stand::Approved));
}

#[test]
fn a_new_change_comes_before_the_older_approval() {
    let mut pc = Pc::new("newer");
    pc.installed(TOOL, "1-1", "");
    pc.aur(TOOL, TOOL, "3-1", 3000);
    let digest = approve(
        &pc,
        TOOL,
        "2-1",
        2000,
        &files(&[("PKGBUILD", "2")]),
    );
    assert_eq!(stand(&pc), Some(Stand::ToReview));
    pc.store
        .set_failed(TOOL, &Failure { digest, error: String::new() })
        .unwrap();
    assert_eq!(stand(&pc), Some(Stand::ToReview));
    ready(&pc, TOOL, digest);
    assert_eq!(
        stand(&pc),
        Some(Stand::Ready),
        "what is built can be installed first"
    );
}

#[test]
fn an_update_by_hand_ends_an_approval() {
    let mut pc = Pc::new("by-hand");
    pc.installed(TOOL, "1-1", "");
    pc.aur(TOOL, TOOL, "2-1", 2000);
    approve(
        &pc,
        TOOL,
        "2-1",
        2000,
        &files(&[("PKGBUILD", "2")]),
    );
    assert_eq!(stand(&pc), Some(Stand::Approved));
    pc.installed(TOOL, "2-1", "");
    assert_eq!(stand(&pc), None);
    pc.removed(TOOL);
    assert_eq!(stand(&pc), None);
}

#[test]
fn a_git_package_waits_when_its_files_change() {
    let mut pc = Pc::new("git");
    // The build counted more commits than the AUR did.
    pc.installed(GIT, "r96.abc-1", "");
    pc.aur(GIT, GIT, "r70.aaa-1", 500);
    assert_eq!(
        stand(&pc),
        None,
        "built from these files or from later ones"
    );
    pc.aur(GIT, GIT, "r75.bbb-1", 501);
    assert_eq!(
        stand(&pc),
        Some(Stand::ToReview),
        "later than the build of the installed one"
    );
    assert_eq!(
        aur_updates(&report(&pc)),
        [(GIT, "r96.abc-1", "")],
        "the new version is not known"
    );

    let one = files(&[("PKGBUILD", "1")]);
    let digest = approve(&pc, GIT, "r75.bbb-1", 501, &one);
    assert_eq!(
        stand(&pc),
        Some(Stand::Approved),
        "the approved version is older and still waits"
    );
    assert_eq!(
        aur_updates(&report(&pc)),
        [(GIT, "r96.abc-1", "")]
    );
    pc.store
        .set_failed(GIT, &Failure { digest, error: String::new() })
        .unwrap();
    assert_eq!(stand(&pc), Some(Stand::Failed));
    pc.store.clear_failed(GIT).unwrap();

    // The project has no new commit, so the version stays.
    pc.installed(GIT, "r96.abc-1", "");
    pc.store
        .set_installed(GIT, &digest)
        .unwrap();
    assert_eq!(stand(&pc), None);
    assert_eq!(aur_updates(&report(&pc)), []);

    pc.aur(GIT, GIT, "r75.bbb-1", 900);
    assert_eq!(stand(&pc), Some(Stand::ToReview));
    // The archive was the same again.
    pc.store.seen(GIT, 900).unwrap();
    assert_eq!(stand(&pc), None);

    // The project lost commits, so the AUR counts more than the build of the same files.
    pc.aur(GIT, GIT, "r120.ccc-1", 900);
    assert_eq!(stand(&pc), None);
    assert_eq!(aur_updates(&report(&pc)), []);
    pc.aur(GIT, GIT, "r120.ccc-1", 901);
    assert_eq!(
        aur_updates(&report(&pc)),
        [(GIT, "r96.abc-1", "r120.ccc-1")]
    );
}

#[test]
fn one_entry_for_a_base_with_several_packages() {
    let mut pc = Pc::new("split");
    for name in ["example-b", "example-a", "held-back"] {
        pc.installed(name, "1-1", "");
        pc.aur(name, "example-suite", "2-1", 2000);
    }
    pc.installed("example-c", "2-1", "");
    pc.aur("example-c", "example-suite", "2-1", 2000);
    let report = report(&pc);
    assert_eq!(report.aur.len(), 1);
    let names: Vec<&str> = report.aur[0]
        .packages
        .iter()
        .map(|member| member.name.as_str())
        .collect();
    assert_eq!(
        names,
        ["example-a", "example-b", "example-c"],
        "one that the maintainer holds back stays out"
    );
    assert_eq!(
        aur_updates(&report),
        [("example-a", "1-1", "2-1"), ("example-b", "1-1", "2-1")]
    );
}

#[test]
fn an_approved_package_stays_without_the_aur() {
    let mut pc = Pc::new("gone");
    pc.installed(TOOL, "1-1", "");
    pc.installed("other-tool", "1-1", "");
    pc.aur("other-tool", "other-tool", "2-1", 2000);
    approve(
        &pc,
        TOOL,
        "2-1",
        2000,
        &files(&[("PKGBUILD", "2")]),
    );
    approve(
        &pc,
        "glibc",
        "9-1",
        2000,
        &files(&[("PKGBUILD", "x")]),
    );
    let approved = (String::from(TOOL), Stand::Approved);
    assert_eq!(
        list(&pc),
        [approved.clone(), (String::from("other-tool"), Stand::ToReview)],
        "the AUR does not name it any more, and an official package is none of its business"
    );
    let last = report(&pc);
    assert_eq!(
        aur_updates(&last),
        [(TOOL, "1-1", "2-1"), ("other-tool", "1-1", "2-1")]
    );

    pc.server
        .route("/rpc", Route::Status(502));
    let failed = report(&pc);
    assert!(failed.aur_error.is_some());
    assert_eq!(aur_updates(&failed), []);
    let bases = |list: &[Waiting]| -> Vec<(String, Stand)> {
        list.iter()
            .map(|waiting| (waiting.base.clone(), waiting.stand))
            .collect()
    };
    assert_eq!(bases(&failed.aur), [approved]);
    let kept = |failed: &Report| stands(&pc.config, last.aur.iter().chain(&failed.aur)).unwrap();
    assert_eq!(
        kept(&failed),
        last.aur,
        "the old entries are kept"
    );
    let digest = pc.store.approval(TOOL).unwrap().digest;
    pc.installed(TOOL, "2-1", "");
    pc.store
        .set_installed(TOOL, &digest)
        .unwrap();
    assert_eq!(
        bases(&kept(&report(&pc))),
        [(String::from("other-tool"), Stand::ToReview)],
        "without the one that is installed since"
    );
}

/// A shell that starts between two runs goes on before its first check has an answer.
#[test]
fn the_approvals_alone_say_what_is_left_to_build() {
    let pc = Pc::new("approved");
    pc.installed(TOOL, "1-1", "");
    pc.installed("other-tool", "2-1", "");
    pc.installed(GIT, "r9-1", "");
    let list = || -> Vec<(String, Stand)> {
        approved(&pc.config)
            .unwrap()
            .into_iter()
            .map(|waiting| (waiting.base, waiting.stand))
            .collect()
    };
    assert_eq!(list(), []);
    for (base, version) in [(TOOL, "2-1"), ("other-tool", "2-1"), (GIT, "r7-1"), ("gone", "2-1")] {
        approve(
            &pc,
            base,
            version,
            2000,
            &files(&[("PKGBUILD", base)]),
        );
    }
    let entry = |base: &str, stand| (base.to_owned(), stand);
    assert_eq!(
        list(),
        [entry(GIT, Stand::Approved), entry(TOOL, Stand::Approved)],
        "not the one that is updated already or not installed at all"
    );
    let digest = pc.store.approval(TOOL).unwrap().digest;
    ready(&pc, TOOL, digest);
    assert_eq!(
        list(),
        [entry(GIT, Stand::Approved), entry(TOOL, Stand::Ready)]
    );
    assert_eq!(pc.server.take(), [], "no request");
}

#[test]
fn without_a_package_from_the_aur_nothing_is_read() {
    let pc = Pc::new("no-aur");
    std::fs::remove_dir_all(pc.dir.path.join("db/local")).unwrap();
    assert_eq!(stands(&pc.config, []).unwrap(), []);
    assert_eq!(approved(&pc.config).unwrap(), []);
    approve(
        &pc,
        TOOL,
        "2-1",
        2000,
        &files(&[("PKGBUILD", TOOL)]),
    );
    assert!(
        approved(&pc.config).is_err(),
        "now a read is needed, and it fails"
    );
}

#[test]
fn an_impossible_base_is_left_out() {
    let mut pc = Pc::new("base");
    pc.installed(TOOL, "1-1", "");
    pc.installed("other-tool", "1-1", "");
    pc.aur(TOOL, "../../example", "2-1", 2000);
    pc.aur("other-tool", "other-tool", "2-1", 2000);
    assert_eq!(
        list(&pc),
        [(String::from("other-tool"), Stand::ToReview)]
    );
}
