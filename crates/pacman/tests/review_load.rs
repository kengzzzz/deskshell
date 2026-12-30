//! One package from the AUR to what the panel shows.

mod common;

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::{Pc, Route, Server, snapshot, srcinfo};
use deskshell_pacman::review::{
    self, Failure, Label, Loaded, Problem, Row, Stand, Waiting, stands,
};
use deskshell_pacman::{Config, check};
use jiff::Timestamp;

const TOOL: &str = "example-tool";
const GIT: &str = "example-theme-git";

/// The dates of these tests are long ago, apart from the ones that use [`load_at`].
fn load(config: &Config, waiting: &Waiting, kept: Option<&Loaded>) -> Result<Loaded, Problem> {
    review::load(config, waiting, kept, SystemTime::now())
}

fn load_at(pc: &Pc, waiting: &Waiting, kept: Option<&Loaded>, now: i64) -> Result<Loaded, Problem> {
    let now = UNIX_EPOCH + Duration::from_secs(now.unsigned_abs());
    review::load(&pc.config, waiting, kept, now)
}

fn waiting(pc: &Pc) -> Waiting {
    let mut aur = check(&pc.config).unwrap().aur;
    assert_eq!(aur.len(), 1, "{aur:?}");
    aur.pop().unwrap()
}

fn publish(pc: &mut Pc, base: &str, version: &str, modified: i64, recipe: &str) {
    pc.aur(base, base, version, modified);
    pc.archive(
        base,
        &[("PKGBUILD", recipe), (".SRCINFO", &srcinfo(base, version, ""))],
    );
}

fn setup(name: &str) -> Pc {
    let mut pc = Pc::new(name);
    pc.installed(TOOL, "1-1", "");
    publish(&mut pc, TOOL, "2-1", 2000, "pkgver=2\npkgrel=1\n");
    pc
}

fn names(loaded: &Loaded) -> Vec<&str> {
    loaded
        .changes
        .iter()
        .map(|change| change.name.as_str())
        .collect()
}

#[test]
fn a_package_with_another_name_than_its_base() {
    let mut pc = Pc::new("split");
    pc.installed("example-font", "1-1", "");
    pc.aur("example-font", TOOL, "2-1", 2000);
    let srcinfo = srcinfo(TOOL, "2-1", "") + "pkgname = example-font\n";
    pc.archive(TOOL, &[("PKGBUILD", "x"), (".SRCINFO", &srcinfo)]);
    let loaded = load(&pc.config, &waiting(&pc), None).unwrap();
    assert_eq!(loaded.waiting.base, TOOL);
    assert_eq!(loaded.waiting.packages[0].name, "example-font");
}

#[test]
fn a_first_review_and_the_next_one() {
    let mut pc = setup("load");
    let loaded = load(&pc.config, &waiting(&pc), None).unwrap();
    assert_eq!(names(&loaded), ["PKGBUILD", ".SRCINFO"]);
    assert_eq!(loaded.labels, [Label::NeverReviewed]);
    assert_eq!(loaded.waiting, waiting(&pc));
    assert_eq!(loaded.digest, loaded.files.digest());
    assert!(!loaded.needs.blocks());
    assert!(
        !pc.dir
            .path
            .join("deskshell/aur")
            .exists(),
        "nothing is kept before an approval"
    );
    pc.store
        .approve(&loaded.approval(), &loaded.files)
        .unwrap();
    assert_eq!(waiting(&pc).stand, Stand::Approved);

    let again = load(&pc.config, &waiting(&pc), None).unwrap();
    assert_eq!(again.changes, []);
    assert_eq!(again.waiting.stand, Stand::Approved);

    publish(&mut pc, TOOL, "3-1", 3000, "pkgver=3\npkgrel=1\n");
    assert_eq!(waiting(&pc).stand, Stand::ToReview);
    let loaded = load(&pc.config, &waiting(&pc), None).unwrap();
    assert_eq!(loaded.labels, [Label::VersionOnly]);
    let texts: Vec<String> = loaded.changes[0]
        .rows
        .iter()
        .map(|row| match row {
            Row::Removed(line) => format!("-{}", line.text()),
            Row::Added(line) => format!("+{}", line.text()),
            Row::Same(line) => format!(" {}", line.text()),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(
        texts,
        ["-pkgver=2", "+pkgver=3", " pkgrel=1"],
        "against the approved files"
    );
}

#[test]
fn the_date_and_the_maintainer_belong_to_the_files_on_the_screen() {
    let mut pc = setup("fresh");
    let old = waiting(&pc);
    publish(&mut pc, TOOL, "3-1", 3000, "pkgver=3\n");
    let loaded = load(&pc.config, &old, None).unwrap();
    assert_eq!(loaded.waiting.version, "3-1");
    assert_eq!(loaded.approval().last_modified, 3000);
    assert_eq!(loaded.approval().version, "3-1");
}

/// The AUR packs an archive on demand, which can take seconds.
#[test]
fn kept_files_are_taken_again_until_the_date_changes() {
    let mut pc = setup("kept");
    let last = waiting(&pc);
    let first = load(&pc.config, &last, None).unwrap();
    let downloads = |pc: &Pc| {
        pc.server
            .take()
            .iter()
            .filter(|seen| seen.target.starts_with("/snapshot/"))
            .count()
    };
    assert_eq!(downloads(&pc), 1);

    // The approval, the owner and the installed packages can be other ones by now.
    pc.store
        .approve(&first.approval(), &first.files)
        .unwrap();
    let again = load(&pc.config, &last, Some(&first)).unwrap();
    assert_eq!(
        pc.server.take().len(),
        1,
        "the AUR is asked for the date"
    );
    assert_eq!(again.files, first.files);
    assert_eq!(again.waiting.stand, Stand::Approved);
    assert_eq!(again.changes, []);

    publish(&mut pc, TOOL, "3-1", 3000, "pkgver=3\npkgrel=1\n");
    let next = load(&pc.config, &last, Some(&again)).unwrap();
    assert_eq!(downloads(&pc), 1);
    assert_eq!(names(&next), ["PKGBUILD", ".SRCINFO"]);
    assert_eq!(next.waiting.last_modified, 3000);

    let mut other = next.clone();
    other.waiting.base = String::from("example-lib");
    other.files = first.files;
    let own = load(&pc.config, &last, Some(&other)).unwrap();
    assert_eq!(
        own.files, next.files,
        "never the files of another package"
    );
}

#[test]
fn a_late_archive() {
    let mut pc = setup("late");
    pc.aur(TOOL, TOOL, "3-1", 3000);
    let problem = load(&pc.config, &waiting(&pc), None).unwrap_err();
    assert_eq!(problem, Problem::NotPublished);
    assert_eq!(
        problem.to_string(),
        "The AUR has not published the files yet"
    );
    publish(&mut pc, TOOL, "3-1", 3000, "pkgver=3\n");
    let loaded = load(&pc.config, &waiting(&pc), None).unwrap();
    pc.store
        .approve(&loaded.approval(), &loaded.files)
        .unwrap();
    // A server that is behind answers with the files from before the approval.
    let approved = waiting(&pc);
    publish(&mut pc, TOOL, "2-1", 2000, "pkgver=2\n");
    assert_eq!(
        load(&pc.config, &approved, None).unwrap_err(),
        Problem::NotPublished
    );
    assert_eq!(
        pc.store
            .approval(TOOL)
            .unwrap()
            .last_modified,
        3000
    );
}

#[test]
fn the_same_archive_again_is_no_review() {
    let mut pc = Pc::new("same");
    pc.installed(GIT, "r96.abc-1", "");
    publish(&mut pc, GIT, "r75.bbb-1", 900, "x\n");
    let loaded = load(&pc.config, &waiting(&pc), None).unwrap();
    pc.store
        .approve(&loaded.approval(), &loaded.files)
        .unwrap();
    let failure = Failure { digest: loaded.digest, error: String::from("no network") };
    pc.store
        .set_failed(GIT, &failure)
        .unwrap();
    pc.aur(GIT, GIT, "r75.bbb-1", 1000);
    assert_eq!(waiting(&pc).stand, Stand::ToReview);
    let loaded = load(&pc.config, &waiting(&pc), None).unwrap();
    assert_eq!(loaded.changes, []);
    assert_eq!(loaded.waiting.stand, Stand::Failed);
    assert_eq!(waiting(&pc).stand, Stand::Failed);

    pc.store.clear_failed(GIT).unwrap();
    pc.store
        .set_installed(GIT, &loaded.digest)
        .unwrap();
    pc.aur(GIT, GIT, "r75.bbb-1", 1100);
    let last = waiting(&pc);
    assert_eq!(last.stand, Stand::ToReview);
    assert_eq!(
        load(&pc.config, &last, None).unwrap_err(),
        Problem::Done,
        "no review and no build"
    );
    assert_eq!(stands(&pc.config, [&last]).unwrap(), []);
    assert_eq!(
        pc.store
            .approval(GIT)
            .unwrap()
            .last_modified,
        1100
    );
}

/// The server sent the old archive under the new date once, and that was approved.
#[test]
fn other_files_under_the_approved_date() {
    let mut pc = Pc::new("other");
    pc.installed(GIT, "r96.abc-1", "");
    publish(&mut pc, GIT, "r75.bbb-1", 900, "old\n");
    let loaded = load(&pc.config, &waiting(&pc), None).unwrap();
    pc.store
        .approve(&loaded.approval(), &loaded.files)
        .unwrap();
    publish(&mut pc, GIT, "r75.bbb-1", 900, "new\n");
    assert_eq!(waiting(&pc).stand, Stand::Approved);
    let loaded = load(&pc.config, &waiting(&pc), None).unwrap();
    assert_eq!(names(&loaded), ["PKGBUILD"]);
    assert_eq!(loaded.waiting.stand, Stand::ToReview);
    assert_eq!(waiting(&pc).stand, Stand::ToReview);
}

const NEW: i64 = 10_000;
/// The server can send older files until then.
const SURE: i64 = NEW + 15 * 60;

fn stored(pc: &Pc) -> i64 {
    pc.store
        .approval(GIT)
        .unwrap()
        .last_modified
}

/// A theme with files from long ago that are approved and installed.
fn theme(name: &str) -> Pc {
    let mut pc = Pc::new(name);
    pc.installed(GIT, "r96.abc-1", "");
    publish(&mut pc, GIT, "r75.bbb-1", 900, "old\n");
    let loaded = load(&pc.config, &waiting(&pc), None).unwrap();
    pc.store
        .approve(&loaded.approval(), &loaded.files)
        .unwrap();
    pc.store
        .set_installed(GIT, &loaded.digest)
        .unwrap();
    assert_eq!(check(&pc.config).unwrap().aur, []);
    pc
}

#[test]
fn the_old_archive_under_a_new_date() {
    let mut pc = theme("cached");
    pc.aur(GIT, GIT, "r75.bbb-1", NEW);
    for now in [NEW - 100, NEW, NEW + 60, SURE - 1] {
        assert_eq!(
            load_at(&pc, &waiting(&pc), None, now).unwrap_err(),
            Problem::NotPublished,
            "{now}"
        );
        assert_eq!(stored(&pc), 900);
        assert_eq!(waiting(&pc).stand, Stand::ToReview);
    }
    let last = waiting(&pc);
    publish(&mut pc, GIT, "r75.bbb-1", NEW, "new\n");
    let loaded = load_at(&pc, &last, None, NEW + 60).unwrap();
    assert_eq!(
        names(&loaded),
        ["PKGBUILD"],
        "new files wait for nothing"
    );

    publish(&mut pc, GIT, "r75.bbb-1", NEW, "old\n");
    assert_eq!(
        load_at(&pc, &last, None, SURE).unwrap_err(),
        Problem::Done
    );
    assert_eq!(stored(&pc), NEW);
    assert_eq!(check(&pc.config).unwrap().aur, []);
}

#[test]
fn an_approval_that_can_be_of_the_old_archive() {
    let mut pc = theme("early");
    publish(&mut pc, GIT, "r75.bbb-1", NEW, "between\n");
    let first = load_at(&pc, &waiting(&pc), None, SURE - 1).unwrap();
    assert_eq!(first.approval().last_modified, NEW - 1);
    pc.store
        .approve(&first.approval(), &first.files)
        .unwrap();
    assert_eq!(
        waiting(&pc).stand,
        Stand::Approved,
        "it is built at once"
    );
    for kept in [None, Some(&first)] {
        let again = load_at(&pc, &waiting(&pc), kept, SURE - 1).unwrap();
        assert_eq!(again.changes, []);
        assert_eq!(again.waiting.stand, Stand::Approved);
        assert_eq!(stored(&pc), NEW - 1);
    }

    pc.store
        .set_installed(GIT, &first.digest)
        .unwrap();
    let last = waiting(&pc);
    assert_eq!(
        last.stand,
        Stand::ToReview,
        "it is asked for again"
    );
    assert_eq!(
        load_at(&pc, &last, Some(&first), SURE - 1).unwrap_err(),
        Problem::NotPublished
    );
    publish(&mut pc, GIT, "r75.bbb-1", NEW, "new\n");
    let next = load_at(&pc, &last, Some(&first), SURE).unwrap();
    assert_eq!(
        names(&next),
        ["PKGBUILD"],
        "files from before that time are not taken again"
    );
    assert_eq!(next.approval().last_modified, NEW);
    publish(&mut pc, GIT, "r75.bbb-1", NEW, "between\n");
    assert_eq!(
        load_at(&pc, &last, None, SURE).unwrap_err(),
        Problem::Done
    );
    assert_eq!(check(&pc.config).unwrap().aur, []);
}

#[test]
fn the_new_files_after_an_early_approval() {
    let mut pc = theme("corrected");
    publish(&mut pc, GIT, "r75.bbb-1", NEW, "between\n");
    let first = load_at(&pc, &waiting(&pc), None, NEW + 60).unwrap();
    pc.store
        .approve(&first.approval(), &first.files)
        .unwrap();
    publish(&mut pc, GIT, "r75.bbb-1", NEW, "new\n");
    let next = load_at(&pc, &waiting(&pc), Some(&first), NEW + 90).unwrap();
    assert_eq!(names(&next), ["PKGBUILD"]);
    assert_eq!(next.waiting.stand, Stand::ToReview);
    assert_eq!(waiting(&pc).stand, Stand::ToReview);
}

/// Its version says that it is done, so the date is not needed.
#[test]
fn an_early_approval_of_a_package_with_a_version() {
    let mut pc = setup("version");
    publish(&mut pc, TOOL, "3-1", NEW, "pkgver=3\npkgrel=1\n");
    let loaded = load_at(&pc, &waiting(&pc), None, NEW + 60).unwrap();
    pc.store
        .approve(&loaded.approval(), &loaded.files)
        .unwrap();
    assert_eq!(waiting(&pc).stand, Stand::Approved);
    pc.store
        .set_installed(TOOL, &loaded.digest)
        .unwrap();
    pc.installed(TOOL, "3-1", "");
    assert_eq!(check(&pc.config).unwrap().aur, []);
}

#[test]
fn damaged_approved_files_are_no_base_for_a_diff() {
    let pc = setup("damaged");
    let loaded = load(&pc.config, &waiting(&pc), None).unwrap();
    pc.store
        .approve(&loaded.approval(), &loaded.files)
        .unwrap();
    fs::write(
        pc.config
            .state
            .join(TOOL)
            .join(loaded.digest.to_string())
            .join("PKGBUILD"),
        "changed",
    )
    .unwrap();
    let loaded = load(&pc.config, &waiting(&pc), None).unwrap();
    assert_eq!(names(&loaded), ["PKGBUILD", ".SRCINFO"]);
    assert_eq!(loaded.labels, [Label::NeverReviewed]);
}

#[test]
fn an_update_by_hand_while_the_panel_is_open() {
    let pc = setup("by-hand");
    let last = waiting(&pc);
    pc.installed(TOOL, "2-1", "");
    assert_eq!(
        load(&pc.config, &last, None).unwrap_err(),
        Problem::Done
    );
}

#[track_caller]
fn refused(pc: &Pc, reason: &str) {
    assert_eq!(
        load(&pc.config, &waiting(pc), None).unwrap_err(),
        Problem::Refused(reason.to_owned())
    );
}

#[test]
fn files_that_cannot_be_reviewed() {
    let mut pc = setup("refused");
    let info = srcinfo(TOOL, "2-1", "");
    pc.archive(TOOL, &[(".SRCINFO", &info)]);
    refused(&pc, "PKGBUILD is missing");
    pc.archive(TOOL, &[("PKGBUILD", "x")]);
    refused(&pc, ".SRCINFO is missing");
    pc.archive(TOOL, &[("PKGBUILD", "x"), (".SRCINFO", "x\n")]);
    refused(&pc, ".SRCINFO: line 1 has no value");
    let other = srcinfo("other-tool", "2-1", "");
    pc.archive(TOOL, &[("PKGBUILD", "x"), (".SRCINFO", &other)]);
    refused(&pc, ".SRCINFO names another package");
    pc.archive_bytes(TOOL, snapshot("other-tool", &[("PKGBUILD", "x")]));
    refused(
        &pc,
        "other-tool/ is outside of the folder example-tool",
    );
    pc.archive_bytes(TOOL, vec![0; (1 << 20) + 1]);
    refused(&pc, "The archive is larger than 1 MiB");
    let last = waiting(&pc);
    pc.aur(TOOL, "other-tool", "2-1", 2000);
    assert_eq!(
        load(&pc.config, &last, None).unwrap_err(),
        Problem::Refused(String::from(
            "The AUR does not have this package any more"
        ))
    );
}

/// An address that starts with no slash could name another host.
#[test]
fn the_archive_comes_from_the_same_host() {
    let pc = setup("host");
    let other = Server::start();
    let json = format!(
        r#"{{"Name":"{TOOL}","PackageBase":"{TOOL}","Version":"2-1","Maintainer":null,
        "LastModified":2000,"URLPath":"@{}/x.tar.gz"}}"#,
        other.base.trim_start_matches("http://")
    );
    pc.server.route(
        "/rpc",
        Route::Infos([(TOOL.to_owned(), json)].into()),
    );
    refused(&pc, "The AUR names no archive");
    assert_eq!(other.take(), []);
}

#[test]
fn an_aur_that_does_not_answer() {
    let mut pc = setup("offline");
    let last = waiting(&pc);
    pc.server.route(
        "/snapshot/example-tool.tar.gz",
        Route::Status(503),
    );
    let problem = load(&pc.config, &last, None).unwrap_err();
    assert_eq!(
        problem,
        Problem::Unreachable(String::from(
            "The AUR did not answer: HTTP 503 Service Unavailable"
        ))
    );
    publish(&mut pc, TOOL, "2-1", 2000, "x\n");
    pc.server
        .route("/rpc", Route::Status(502));
    let problem = load(&pc.config, &last, None).unwrap_err();
    assert_eq!(
        problem.to_string(),
        "The AUR did not answer: HTTP 502 Bad Gateway"
    );
}

#[test]
fn one_download_at_a_time() {
    static OPEN: AtomicUsize = AtomicUsize::new(0);
    static MOST: AtomicUsize = AtomicUsize::new(0);
    let mut pc = Pc::new("queue");
    let names: Vec<String> = (0..4)
        .map(|n| format!("example-{n}"))
        .collect();
    for name in &names {
        pc.installed(name, "1-1", "");
        pc.aur(name, name, "2-1", 2000);
        let files = [("PKGBUILD", "x"), (".SRCINFO", &srcinfo(name, "2-1", "")[..])];
        pc.server.route(
            &format!("/snapshot/{name}.tar.gz"),
            Route::Watched {
                body: snapshot(name, &files),
                modified: Timestamp::from_second(1_700_000_000).unwrap(),
                open: &OPEN,
                most: &MOST,
            },
        );
    }
    let list = check(&pc.config).unwrap().aur;
    assert_eq!(list.len(), 4);
    let started = Instant::now();
    thread::scope(|scope| {
        for waiting in &list {
            let config = &pc.config;
            scope.spawn(move || load(config, waiting, None).unwrap());
        }
    });
    assert_eq!(MOST.load(Ordering::SeqCst), 1);
    assert!(started.elapsed() >= Duration::from_millis(4 * 30));
}
