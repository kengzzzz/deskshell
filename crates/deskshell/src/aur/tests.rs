//! Where packages stand, the step after each run and the notifications, with made-up packages.

use std::path::PathBuf;

use deskshell_notify::Post;
use deskshell_pacman::Config;

use super::Inputs;
use super::desk::{Desk, Entry};
use super::review::{
    Approval, Digest, Failure, File, Files, Member, Needs, Ready, ReadyBase, ReadyPackage, Stand,
    Store, Tool, Waiting,
};
use super::runs::{Ended, Kind, Launch, Outcome};
use super::step::{self, Said, Step, after};

pub(crate) fn files(text: &str) -> Files {
    let file = File { exec: false, bytes: text.as_bytes().to_vec() };
    Files::new([(String::from("PKGBUILD"), file)])
}

fn digest(text: &str) -> Digest {
    files(text).digest()
}

pub(crate) fn waiting(base: &str) -> Waiting {
    Waiting {
        base: base.to_owned(),
        packages: vec![Member { name: base.to_owned(), installed: String::from("2.4.1-1") }],
        version: String::from("2.5.0-1"),
        maintainer: Some(String::from("someone")),
        last_modified: 1_000,
        url_path: format!("/cgit/aur.git/snapshot/{base}.tar.gz"),
        stand: Stand::ToReview,
    }
}

pub(crate) fn approval(base: &str) -> Approval {
    Approval {
        base: base.to_owned(),
        digest: digest(base),
        version: String::from("2.5.0-1"),
        packages: vec![base.to_owned()],
        maintainer: Some(String::from("someone")),
        last_modified: 1_000,
        time: 2_000,
    }
}

pub(crate) fn entry(base: &str, stand: Stand) -> Entry {
    Entry {
        waiting: Waiting { stand, ..waiting(base) },
        approval: (stand != Stand::ToReview).then(|| approval(base)),
        needs: Needs::default(),
        error: (stand == Stand::Failed).then(|| String::from("cc: a < b & c")),
    }
}

pub(crate) fn ready(bases: &[&str]) -> Ready {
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
                    file: format!("/made-up/{base}/out/{base}-2.5.0-1-any.pkg.tar.zst").into(),
                    sha256: digest(base),
                }],
            })
            .collect(),
    }
}

fn needing(mut entry: Entry, tools: &[&str]) -> Entry {
    entry.needs.tools = tools
        .iter()
        .map(|name| Tool { name: (*name).to_owned(), version: String::from("1-1") })
        .collect();
    entry
}

fn desk(entries: impl IntoIterator<Item = Entry>, ready: Option<Ready>) -> Desk {
    Desk { entries: entries.into_iter().collect(), ready }
}

fn inputs(desk: &Desk, official: u32) -> Inputs<'_> {
    Inputs { desk, official, config: None }
}

fn button(desk: &Desk, official: u32) -> Option<String> {
    let inputs = inputs(desk, official);
    step::next(inputs).map(|next| step::label(next, inputs))
}

#[test]
fn the_main_button_of_each_state() {
    use Stand::{Approved, Failed, ToReview};

    let two = || [entry("example-tool", Approved), entry("example-lib", Approved)];
    assert_eq!(button(&Desk::default(), 12), None);
    assert_eq!(
        button(&desk([entry("example-tool", ToReview)], None), 12),
        None,
        "nothing is approved"
    );
    assert_eq!(
        button(&desk([entry("example-tool", Failed)], None), 0),
        None,
        "a failed build does not start again by itself"
    );
    assert_eq!(
        button(&desk(two(), None), 12).as_deref(),
        Some("Update system, then build 2")
    );
    assert_eq!(
        button(&desk(two(), None), 0).as_deref(),
        Some("Build and install 2")
    );
    let [tool, lib] = two();
    let missing = desk([needing(tool, &["example-cc"]), lib], None);
    assert_eq!(
        button(&missing, 0).as_deref(),
        Some("Install example-cc, then build 2")
    );
    assert_eq!(
        button(&missing, 3).as_deref(),
        Some("Update system, then build 2")
    );
    let [tool, lib] = two();
    let several = desk(
        [
            needing(tool, &["example-cc", "example-ld"]),
            needing(lib, &["example-cc", "example-make"]),
        ],
        None,
    );
    assert_eq!(
        button(&several, 0).as_deref(),
        Some("Install 3 build tools, then build 2"),
        "each tool counts once"
    );
    let built = desk(
        [entry("example-tool", Stand::Ready), entry("example-lib", Stand::Ready)],
        Some(ready(&["example-tool", "example-lib"])),
    );
    assert_eq!(button(&built, 12).as_deref(), Some("Install 2"));
}

#[test]
fn a_package_that_waits_for_another_is_not_built() {
    let mut blocked = entry("example-tool", Stand::Approved);
    blocked.needs.waits_for = vec![String::from("example-lib 2")];
    let desk = desk(
        [blocked, entry("example-lib", Stand::Approved)],
        None,
    );
    assert_eq!(
        step::launch(Step::Build, inputs(&desk, 0)),
        Some(Launch::AurBuild {
            bases: vec![(String::from("example-lib"), digest("example-lib"))]
        })
    );
    assert_eq!(
        button(&desk, 0).as_deref(),
        Some("Build and install 1")
    );
}

#[test]
fn what_each_step_launches() {
    let empty = Desk::default();
    assert_eq!(
        step::launch(Step::Update, inputs(&empty, 12)),
        Some(Launch::Install { total: 12, tools: Vec::new() })
    );
    assert_eq!(step::launch(Step::Build, inputs(&empty, 0)), None);
    assert_eq!(
        step::launch(Step::Install, inputs(&empty, 0)),
        None
    );
    let one = desk(
        [needing(
            entry("example-tool", Stand::Approved),
            &["example-cc"],
        )],
        None,
    );
    assert_eq!(
        step::launch(Step::Update, inputs(&one, 0)),
        Some(Launch::Install { total: 0, tools: vec![String::from("example-cc")] })
    );
    let result = ready(&["example-tool"]);
    let id = result.id();
    let built = desk(
        [entry("example-tool", Stand::Ready)],
        Some(result),
    );
    assert_eq!(
        step::launch(Step::Install, inputs(&built, 0)),
        Some(Launch::AurInstall { id, total: 1 })
    );
}

fn ended(kind: Kind, outcome: Outcome) -> Ended {
    Ended { run_id: String::from("1"), kind, outcome, unit_gone: true }
}

fn keys(post: &Post) -> Vec<&str> {
    post.actions
        .iter()
        .map(|(key, _)| key.as_str())
        .collect()
}

#[test]
fn the_build_follows_only_a_finished_install() {
    let approved = desk([entry("example-tool", Stand::Approved)], None);
    let next = |ended: &Ended, desk: &Desk| after(ended, Said::default(), desk, true);
    let done = ended(Kind::Install, Outcome::Done);
    assert_eq!(next(&done, &approved).step, Some(Step::Build));
    for outcome in [Outcome::Failed, Outcome::Cancelled] {
        let next = next(&ended(Kind::Install, outcome), &approved);
        assert_eq!(
            (next.step, next.post),
            (None, None),
            "{outcome:?}"
        );
    }
    let failed = desk([entry("example-tool", Stand::Failed)], None);
    assert_eq!(next(&done, &failed).step, None);
    let late = next(&Ended { unit_gone: false, ..done }, &approved);
    assert_eq!(late.step, None, "a start before that fails");
    let post = late.post.unwrap();
    assert_eq!(post.summary, "1 AUR package is not built yet");
    assert_eq!(keys(&post), ["aur-build"]);
}

#[test]
fn the_sheet_opens_by_itself_only_over_the_open_review() {
    let built = desk(
        [entry("example-tool", Stand::Ready)],
        Some(ready(&["example-tool"])),
    );
    let done = ended(Kind::AurBuild, Outcome::Done);
    let open = after(&done, Said::default(), &built, true);
    assert_eq!(
        (open.step, open.post),
        (Some(Step::Install), None)
    );
    let closed = after(&done, Said::default(), &built, false);
    assert_eq!(closed.step, None);
    let post = closed.post.unwrap();
    assert_eq!(post.summary, "1 AUR package is ready");
    assert_eq!(post.body, "example-tool.");
    assert_eq!(keys(&post), ["aur-install"]);
    let late = Ended { unit_gone: false, ..done };
    let late = after(&late, Said::default(), &built, true);
    assert_eq!(late.step, None);
    assert_eq!(keys(&late.post.unwrap()), ["aur-install"]);
}

#[test]
fn the_toasts_of_a_build() {
    let bases = |names: &[&str]| -> Vec<(String, Digest)> {
        names
            .iter()
            .map(|name| ((*name).to_owned(), digest(name)))
            .collect()
    };
    let post = |desk: &Desk, error, built: &[(String, Digest)], open| {
        let said = Said { done: 0, error, built: Some(built) };
        after(
            &ended(Kind::AurBuild, Outcome::Done),
            said,
            desk,
            open,
        )
        .post
        .unwrap()
    };
    let both = bases(&["example-tool", "example-lib"]);
    let part = desk(
        [entry("example-tool", Stand::Ready), entry("example-lib", Stand::Failed)],
        Some(ready(&["example-tool"])),
    );
    let shown = post(&part, "", &both, false);
    assert_eq!(shown.summary, "1 AUR package is ready");
    assert_eq!(
        shown.body,
        "example-tool. example-lib did not build."
    );
    assert_eq!(
        keys(&shown),
        ["aur-install", "log:aur-build-example-lib.log"]
    );
    let over = post(&part, "", &both, true);
    assert_eq!(over.summary, "example-lib did not build");
    assert_eq!(
        over.body, "cc: a &lt; b &amp; c",
        "a log line is no markup"
    );
    assert_eq!(keys(&over), ["log:aur-build-example-lib.log"]);

    let old = desk([entry("example-lib", Stand::Failed)], None);
    let stopped = post(
        &old,
        "the runner died",
        &bases(&["example-tool"]),
        false,
    );
    assert_eq!(stopped.summary, "The AUR build stopped");
    assert_eq!(
        stopped.body, "the runner died. The packages stay approved.",
        "a failure of an older run is not this one's"
    );
    assert_eq!(keys(&stopped), ["review"]);

    let missing = desk(
        [
            needing(
                entry("example-tool", Stand::Failed),
                &["example-cc"],
            ),
            entry("example-lib", Stand::Failed),
        ],
        None,
    );
    let shown = post(&missing, "", &both, false);
    assert_eq!(shown.summary, "2 AUR packages did not build");
    assert_eq!(
        shown.body,
        "example-tool, example-lib. example-cc is not installed."
    );
}

#[test]
fn the_toasts_of_an_aur_install() {
    let result = |outcome, desk: &Desk, error| {
        let said = Said { done: 2, error, built: None };
        after(
            &ended(Kind::AurInstall, outcome),
            said,
            desk,
            true,
        )
    };
    let done = result(Outcome::Done, &Desk::default(), "");
    assert_eq!(done.step, None);
    assert_eq!(
        done.post.unwrap().summary,
        "2 AUR packages updated"
    );
    assert_eq!(
        result(Outcome::Cancelled, &Desk::default(), "").post,
        None
    );

    let built = |names: &[&str]| {
        desk(
            names
                .iter()
                .map(|name| entry(name, Stand::Ready)),
            Some(ready(names)),
        )
    };
    let failed = |desk: &Desk, error| {
        result(Outcome::Failed, desk, error)
            .post
            .unwrap()
    };
    let one = failed(
        &built(&["example-tool"]),
        "error: example-tool and <b> are in conflict",
    );
    assert_eq!(one.summary, "The AUR packages were not installed");
    assert_eq!(
        one.body,
        "error: example-tool and &lt;b&gt; are in conflict. \
         The built packages stay in /made-up/example-tool/out."
    );
    assert_eq!(keys(&one), ["log:aur-install.log"]);
    assert_eq!(
        failed(&built(&["example-tool", "example-lib"]), "").body,
        "pacman stopped with an error. The built packages stay in /made-up."
    );
    assert_eq!(
        failed(&Desk::default(), "The system changed").body,
        "The system changed. The packages stay approved."
    );
}

#[test]
fn no_toast_of_an_aur_run_offers_a_terminal() {
    let desks = [
        Desk::default(),
        desk([entry("example-tool", Stand::Approved)], None),
        desk([entry("example-tool", Stand::Failed)], None),
        desk(
            [entry("example-tool", Stand::Ready), entry("example-lib", Stand::Failed)],
            Some(ready(&["example-tool"])),
        ),
    ];
    let mut posts = 0;
    for desk in &desks {
        for kind in [Kind::AurBuild, Kind::AurInstall] {
            for outcome in [Outcome::Done, Outcome::Failed, Outcome::Cancelled] {
                for (gone, open) in [(true, true), (true, false), (false, true), (false, false)] {
                    let ended = Ended { unit_gone: gone, ..ended(kind, outcome) };
                    let next = after(&ended, Said::default(), desk, open);
                    if let Some(post) = next.post {
                        posts += 1;
                        assert!(!keys(&post).contains(&"terminal"), "{post:?}");
                    }
                }
            }
        }
    }
    assert!(posts > 20);
}

/// Neither this system nor the AUR.
pub(crate) fn config() -> Config {
    Config {
        conf: PathBuf::from("/nonexistent/pacman.conf"),
        aur: String::from("http://127.0.0.1:1"),
        ..Config::system(&PathBuf::from("/nonexistent"))
    }
}

fn stands(store: &Store, waiting: &[Waiting]) -> Vec<Stand> {
    Desk::read(&config(), store, waiting)
        .entries
        .iter()
        .map(Entry::stand)
        .collect()
}

#[test]
fn where_a_package_stands_comes_from_the_store() {
    let store = Store::new(PathBuf::new());
    let all = [waiting("example-tool")];
    assert_eq!(stands(&store, &all), [Stand::ToReview]);
    store
        .approve(&approval("example-tool"), &files("example-tool"))
        .unwrap();
    assert_eq!(stands(&store, &all), [Stand::Approved]);
    let failure = Failure { digest: digest("example-tool"), error: String::from("no") };
    store
        .set_failed("example-tool", &failure)
        .unwrap();
    assert_eq!(stands(&store, &all), [Stand::Failed]);
    store
        .clear_failed("example-tool")
        .unwrap();
    store
        .write_ready(&ready(&["example-tool"]))
        .unwrap();
    assert_eq!(stands(&store, &all), [Stand::Ready]);
    store.take_back("example-tool").unwrap();
    assert_eq!(stands(&store, &all), [Stand::ToReview]);
    assert_eq!(
        Desk::read(&config(), &store, &all).ready,
        None,
        "a result without its approval counts for nothing"
    );
    store
        .approve(&approval("example-tool"), &files("example-tool"))
        .unwrap();
    store
        .set_installed("example-tool", &digest("example-tool"))
        .unwrap();
    assert_eq!(
        stands(&store, &all),
        [],
        "the approved files are installed"
    );
}

#[test]
fn a_result_of_older_files_is_dropped_as_a_whole() {
    let store = Store::new(PathBuf::new());
    for base in ["example-tool", "example-lib"] {
        store
            .approve(&approval(base), &files(base))
            .unwrap();
    }
    store
        .write_ready(&ready(&["example-tool", "example-lib"]))
        .unwrap();
    let all = [waiting("example-tool"), waiting("example-lib")];
    assert_eq!(stands(&store, &all), [Stand::Ready, Stand::Ready]);
    let newer = files("example-tool, newer");
    store
        .approve(
            &Approval { digest: newer.digest(), ..approval("example-tool") },
            &newer,
        )
        .unwrap();
    assert_eq!(
        stands(&store, &all),
        [Stand::Approved, Stand::Approved],
        "the install run would refuse it"
    );
}
