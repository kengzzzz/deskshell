//! Where packages stand, the step after each run and the notifications, with made-up packages.

use std::path::PathBuf;
use std::sync::LazyLock;

use deskshell_notify::Post;
use deskshell_pacman::review::{
    Approval, Digest, Failure, Member, Needs, Ready, ReadyBase, ReadyPackage, Stand, Tool, Waiting,
};
use deskshell_system::Updates;
use deskshell_system::install::{Ended, Job, Kind, Launch, Outcome};

use self::pc::{Pc, files, files_with};
use super::Inputs;
use super::desk::{Desk, Entry};
use super::step::{self, Step, Watch, Way, after};
use crate::updates::{Gap, View};

#[path = "../../tests/aur_common/pc.rs"]
pub(crate) mod pc;

fn digest(base: &str) -> Digest {
    files(base).digest()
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
        error: (stand == Stand::Failed).then(|| String::from("cc")),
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
    static UNCHECKED: LazyLock<Updates> = LazyLock::new(Updates::default);
    Inputs { desk, official: Some(official), system: &UNCHECKED, config: None, way: Way::NONE }
}

fn button(desk: &Desk, official: u32) -> Option<String> {
    let inputs = inputs(desk, official);
    step::next(inputs).map(|next| step::label(next, inputs))
}

#[test]
fn the_main_button_of_each_state() {
    use Stand::{Approved, Failed, ToReview};

    let two = || [entry("example-tool", Approved), entry("example-lib", Approved)];
    assert_eq!(button(&Desk::default(), 0), None);
    let waits = desk([entry("example-tool", ToReview)], None);
    assert_eq!(button(&waits, 0), None, "nothing is approved");
    for desk in [&Desk::default(), &waits] {
        assert_eq!(
            button(desk, 12).as_deref(),
            Some("Update system"),
            "the system waits for no review"
        );
    }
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
fn the_text_in_place_of_the_main_button() {
    use Stand::{Approved, Failed, ToReview};

    let blocked = |mut entry: Entry| {
        entry.needs.unknown = Some(String::from("no .SRCINFO"));
        entry
    };
    for (entries, wanted) in [
        (
            vec![entry("example-tool", ToReview)],
            "Nothing is approved to build yet",
        ),
        (
            vec![entry("example-lib", ToReview), entry("example-tool", Failed)],
            "Build again starts a failed package",
        ),
        (
            vec![entry("example-lib", ToReview), blocked(entry("example-tool", Failed))],
            "An approved package cannot be built yet",
        ),
        (
            vec![blocked(entry("example-tool", Approved))],
            "An approved package cannot be built yet",
        ),
    ] {
        let desk = desk(entries, None);
        assert_eq!(button(&desk, 0), None);
        assert_eq!(step::idle(&desk), wanted);
    }
}

#[test]
fn a_run_goes_on_until_the_next_step_is_known() {
    let desk = desk([entry("example-tool", Stand::Approved)], None);
    let nothing = Desk::default();
    let between = |gap, desk| step::between(&View { gap, ..View::default() }, desk);
    assert_eq!(between(None, &desk), None);
    for (kind, starts, over) in [
        (
            Kind::Install,
            "Starting the update",
            "Finishing the update",
        ),
        (
            Kind::AurBuild,
            "Starting the build",
            "Finishing the build",
        ),
        (
            Kind::AurInstall,
            "Starting the install",
            "Finishing the install",
        ),
    ] {
        assert_eq!(
            between(Some(Gap::Starts(kind)), &desk),
            Some(starts)
        );
        for done in [false, true] {
            assert_eq!(
                between(Some(Gap::Over { kind, done }), &nothing),
                Some(over)
            );
        }
    }
    let over = |done| Some(Gap::Over { kind: Kind::Install, done });
    assert_eq!(
        between(over(true), &desk),
        Some("Starting the build")
    );
    assert_eq!(
        between(over(false), &desk),
        Some("Finishing the update"),
        "a stopped update builds nothing"
    );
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
    let job = Box::new(Job { kind, ..Job::default() });
    Ended { run_id: String::from("1"), kind, outcome, unit_gone: true, job }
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
    let next = |ended: &Ended, desk: &Desk| after(ended, desk, Watch::Run);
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
fn the_second_pin_comes_by_itself_only_in_place_of_the_run() {
    let built = desk(
        [entry("example-tool", Stand::Ready)],
        Some(ready(&["example-tool"])),
    );
    let done = ended(Kind::AurBuild, Outcome::Done);
    let open = after(&done, &built, Watch::Run);
    assert_eq!(
        (open.step, open.post),
        (Some(Step::Install), None)
    );
    let reads = after(&done, &built, Watch::Package);
    assert_eq!(
        (reads.step, reads.post),
        (None, None),
        "the button under the list offers it"
    );
    let closed = after(&done, &built, Watch::Away);
    assert_eq!(closed.step, None);
    let post = closed.post.unwrap();
    assert_eq!(post.summary, "1 AUR package is ready");
    assert_eq!(post.body, "example-tool.");
    let install = format!("aur-install:{}", ready(&["example-tool"]).id());
    assert_eq!(keys(&post), [install.as_str()]);
    let late = Ended { unit_gone: false, ..done };
    for watch in [Watch::Run, Watch::Package] {
        let late = after(&late, &built, watch);
        assert_eq!(late.step, None);
        assert_eq!(keys(&late.post.unwrap()), [install.as_str()]);
    }
}

#[test]
fn the_row_of_steps_follows_one_press() {
    let mut tool = entry("example-tool", Stand::Approved);
    tool.waiting
        .packages
        .push(Member { name: String::from("example-docs"), installed: String::from("1-1") });
    let desk = desk(
        [tool, entry("example-lib", Stand::Approved)],
        None,
    );
    let build = |bases: &[&str]| Launch::AurBuild {
        bases: bases
            .iter()
            .map(|base| ((*base).to_owned(), digest(base)))
            .collect(),
    };
    let update = |total, tools: &[&str]| Launch::Install {
        total,
        tools: tools
            .iter()
            .map(|tool| (*tool).to_owned())
            .collect(),
    };
    let install = |total| Launch::AurInstall { id: digest("example-tool"), total };
    let labels = |way: &Way| {
        way.steps
            .iter()
            .map(|(_, label)| label.clone())
            .collect::<Vec<_>>()
    };

    let mut way = Way::default();
    way.starts(&update(12, &["example-cc"]), &desk, false);
    assert_eq!(
        labels(&way),
        ["Update system", "Build 2", "Install 3"]
    );
    way.starts(
        &build(&["example-tool", "example-lib"]),
        &desk,
        true,
    );
    assert_eq!(
        labels(&way),
        ["Update system", "Build 2", "Install 3"]
    );
    assert_eq!(
        way.builds,
        ["example-tool", "example-lib"].map(|base| (base.to_owned(), digest(base)))
    );
    way.starts(&install(2), &desk, true);
    assert_eq!(
        labels(&way),
        ["Update system", "Build 2", "Install 2"],
        "one package was not built"
    );

    way.starts(&install(2), &desk, false);
    assert_eq!(labels(&way), ["Install 2"]);
    way.starts(&build(&["example-lib"]), &desk, false);
    assert_eq!(labels(&way), ["Build 1", "Install 1"]);
    way.starts(
        &update(0, &["example-cc"]),
        &Desk::default(),
        false,
    );
    assert_eq!(labels(&way), ["Install build tools"]);
    way.starts(&update(0, &[]), &Desk::default(), false);
    assert_eq!(labels(&way), ["Update system"]);
}

#[test]
fn the_run_that_goes_on() {
    use Kind::{AurBuild, AurInstall, Install};
    let over = |kind, done| View { gap: Some(Gap::Over { kind, done }), ..View::default() };
    assert_eq!(step::now(&View::default()), None);
    let active = View { active: true, kind: AurBuild, ..View::default() };
    assert_eq!(step::now(&active), Some(AurBuild));
    let starts = View { gap: Some(Gap::Starts(AurInstall)), ..View::default() };
    assert_eq!(step::now(&starts), Some(AurInstall));
    for kind in [Install, AurBuild, AurInstall] {
        assert_eq!(step::now(&over(kind, true)), Some(kind));
    }
    assert_eq!(
        step::now(&over(AurBuild, false)),
        Some(AurBuild),
        "the other packages can be ready"
    );
    for kind in [Install, AurInstall] {
        assert_eq!(step::now(&over(kind, false)), None, "{kind:?}");
    }
}

#[test]
fn the_toasts_of_a_build() {
    let post = |desk: &Desk, failed: &[&str], error: &str, watch| {
        let mut ended = ended(Kind::AurBuild, Outcome::Done);
        ended.job.error = error.to_owned();
        ended.job.failed = failed
            .iter()
            .map(|base| (*base).to_owned())
            .collect();
        ended.job.log = failed
            .first()
            .map(|base| PathBuf::from(format!("/logs/aur-build-{base}.log")));
        after(&ended, desk, watch).post.unwrap()
    };
    let part = desk(
        [entry("example-tool", Stand::Ready), entry("example-lib", Stand::Failed)],
        Some(ready(&["example-tool"])),
    );
    let failed = ["example-lib"];
    let shown = post(&part, &failed, "cc", Watch::Away);
    assert_eq!(shown.summary, "1 AUR package is ready");
    assert_eq!(
        shown.body,
        "example-tool. example-lib did not build."
    );
    let log = "log:/logs/aur-build-example-lib.log";
    let install = format!("aur-install:{}", ready(&["example-tool"]).id());
    assert_eq!(keys(&shown), [install.as_str(), log]);
    let over = post(&part, &failed, "cc: a < b & c", Watch::Run);
    assert_eq!(over.summary, "example-lib did not build");
    assert_eq!(
        over.body, "cc: a &lt; b &amp; c.",
        "a log line is no markup"
    );
    assert_eq!(keys(&over), [log]);
    let error = "One or more PGP signatures could not be verified!";
    assert_eq!(
        post(&part, &failed, error, Watch::Package).body,
        error
    );

    let old = desk([entry("example-lib", Stand::Failed)], None);
    let stopped = post(&old, &[], "The build stopped", Watch::Away);
    assert_eq!(stopped.summary, "The AUR build stopped");
    assert_eq!(
        stopped.body, "The build stopped. The packages stay approved.",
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
    let shown = post(
        &missing,
        &["example-tool", "example-lib"],
        "cc",
        Watch::Away,
    );
    assert_eq!(shown.summary, "2 AUR packages did not build");
    assert_eq!(
        shown.body,
        "example-tool, example-lib. example-cc is not installed."
    );
}

#[test]
fn the_toasts_of_an_aur_install() {
    let result = |outcome, job: Job| {
        let ended = Ended { job: Box::new(job), ..ended(Kind::AurInstall, outcome) };
        after(&ended, &Desk::default(), Watch::Run)
    };
    let done = result(
        Outcome::Done,
        Job { done: Some(2), ..Job::default() },
    );
    assert_eq!(done.step, None);
    let post = done.post.unwrap();
    assert_eq!(post.summary, "2 AUR packages updated");
    assert!(post.body.is_empty() && post.actions.is_empty());
    let reboot =
        Job { done: Some(1), reboot: vec![String::from("example-kernel")], ..Job::default() };
    let post = result(Outcome::Done, reboot)
        .post
        .unwrap();
    assert_eq!(post.summary, "1 AUR package updated");
    assert_eq!(
        post.body,
        "example-kernel changed. Reboot to finish."
    );
    assert_eq!(keys(&post), ["reboot"]);
    assert_eq!(
        result(Outcome::Cancelled, Job::default()).post,
        None
    );

    let failed = |error: &str, folder: Option<&str>| {
        let job = Job {
            error: error.to_owned(),
            folder: folder.map(PathBuf::from),
            log: Some(PathBuf::from("/logs/aur-install.log")),
            ..Job::default()
        };
        result(Outcome::Failed, job)
            .post
            .unwrap()
    };
    let one = failed(
        "error: example-tool and <b> are in conflict",
        Some("/made-up/example-tool/out"),
    );
    assert_eq!(one.summary, "The AUR packages were not installed");
    assert_eq!(
        one.body,
        "error: example-tool and &lt;b&gt; are in conflict. \
         The built packages stay in /made-up/example-tool/out."
    );
    assert_eq!(keys(&one), ["log:/logs/aur-install.log"]);
    assert_eq!(
        failed("The system changed", None).body,
        "The system changed. The packages stay approved."
    );
    assert_eq!(
        failed("No space left!", None).body,
        "No space left! The packages stay approved."
    );
    assert_eq!(
        failed("", Some("/made-up")).body,
        "pacman stopped with an error. The built packages stay in /made-up."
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
                for gone in [true, false] {
                    for watch in [Watch::Run, Watch::Package, Watch::Away] {
                        let ended = Ended { unit_gone: gone, ..ended(kind, outcome) };
                        let next = after(&ended, desk, watch);
                        if let Some(post) = next.post {
                            posts += 1;
                            assert!(!keys(&post).contains(&"terminal"), "{post:?}");
                        }
                    }
                }
            }
        }
    }
    assert!(posts > 20);
}

impl Pc {
    /// With these installed AUR packages, which the last check found an update for.
    pub fn with(bases: &[&str]) -> Self {
        let pc = Self::new();
        for base in bases {
            pc.installed(base, "2.4.1-1");
        }
        pc
    }

    pub fn approve(&self, base: &str) {
        self.approve_with(base, "");
    }

    pub fn approve_with(&self, base: &str, more: &str) {
        let files = files_with(base, more);
        let approval = Approval { digest: files.digest(), ..approval(base) };
        self.store
            .approve(&approval, &files)
            .unwrap();
    }

    /// What a build of the approved files leaves.
    pub fn build(&self, bases: &[&str]) -> Ready {
        let mut ready = Ready { stamp: self.stamp(), ..ready(bases) };
        for built in &mut ready.bases {
            built.digest = self
                .store
                .approval(&built.base)
                .unwrap()
                .digest;
        }
        self.store.write_ready(&ready).unwrap();
        ready
    }

    fn desk(&self, last: &[Waiting]) -> Desk {
        Desk::read(&self.config, &[], Some(last)).unwrap()
    }

    fn stands(&self, last: &[Waiting]) -> Vec<Stand> {
        self.desk(last)
            .entries
            .iter()
            .map(Entry::stand)
            .collect()
    }
}

#[test]
fn where_a_package_stands_comes_from_the_disk() {
    let pc = Pc::with(&["example-tool"]);
    let all = [waiting("example-tool")];
    assert_eq!(pc.stands(&all), [Stand::ToReview]);
    pc.approve("example-tool");
    assert_eq!(pc.stands(&all), [Stand::Approved]);
    let failure = Failure { digest: digest("example-tool"), error: String::from("no") };
    pc.store
        .set_failed("example-tool", &failure)
        .unwrap();
    let failed = pc.desk(&all);
    assert_eq!(failed.entries[0].stand(), Stand::Failed);
    assert_eq!(failed.entries[0].error.as_deref(), Some("no"));
    pc.store
        .clear_failed("example-tool")
        .unwrap();
    pc.build(&["example-tool"]);
    assert_eq!(pc.stands(&all), [Stand::Ready]);
    pc.store
        .take_back("example-tool", |_| Ok(false))
        .unwrap();
    assert_eq!(pc.stands(&all), [Stand::ToReview]);
    assert_eq!(
        pc.desk(&all).ready,
        None,
        "a result without its approval counts for nothing"
    );
    pc.approve("example-tool");
    assert_eq!(
        pc.stands(&all),
        [Stand::Approved],
        "the result went with the approval"
    );
    pc.build(&["example-tool"]);
    assert_eq!(pc.stands(&all), [Stand::Ready]);
    pc.installed("glibc", "2.40-1");
    assert_eq!(
        pc.stands(&all),
        [Stand::Approved],
        "the system changed since the build"
    );
    pc.installed("example-tool", "2.5.0-1");
    assert_eq!(pc.stands(&all), []);
}

#[test]
fn a_result_of_older_files_is_dropped_as_a_whole() {
    let pc = Pc::with(&["example-tool", "example-lib"]);
    pc.approve("example-tool");
    pc.approve("example-lib");
    let old = pc.build(&["example-tool", "example-lib"]);
    let all = [waiting("example-tool"), waiting("example-lib")];
    assert_eq!(pc.stands(&all), [Stand::Ready, Stand::Ready]);
    pc.approve_with("example-tool", "\turl = https://example.org\n");
    assert_eq!(
        pc.stands(&all),
        [Stand::Ready, Stand::Approved],
        "an approval takes only its own result away"
    );
    // As a build run writes it that did not see the new approval.
    pc.store.write_ready(&old).unwrap();
    assert_eq!(
        pc.stands(&all),
        [Stand::Approved, Stand::Approved],
        "the install run would refuse it"
    );
}

#[test]
fn the_approvals_count_alone_until_a_check_answers() {
    let pc = Pc::with(&["example-tool", "example-lib"]);
    pc.approve("example-tool");
    let bases = |desk: &Desk| -> Vec<(String, Stand)> {
        desk.entries
            .iter()
            .map(|entry| (entry.waiting.base.clone(), entry.stand()))
            .collect()
    };
    let before = Desk::read(&pc.config, &[], None).unwrap();
    assert_eq!(
        bases(&before),
        [(String::from("example-tool"), Stand::Approved)]
    );
    let answered = Desk::read(&pc.config, &[], Some(&[])).unwrap();
    assert_eq!(bases(&answered), []);
}

#[test]
fn what_the_panel_heard_later_goes_before_the_last_check() {
    let pc = Pc::with(&["example-tool"]);
    pc.approve("example-tool");
    let last = [waiting("example-tool")];
    let later = Waiting {
        version: String::from("2.6.0-1"),
        last_modified: 2_000,
        ..waiting("example-tool")
    };
    let desk = Desk::read(&pc.config, &[later], Some(&last)).unwrap();
    assert_eq!(desk.entries.len(), 1);
    assert_eq!(desk.entries[0].waiting.version, "2.6.0-1");
    assert_eq!(desk.entries[0].stand(), Stand::ToReview);
}

#[test]
fn the_missing_tools_come_from_the_approved_files() {
    let pc = Pc::with(&["example-tool"]);
    pc.official(&["example-cc"]);
    pc.approve_with("example-tool", "\tmakedepends = example-cc\n");
    let all = [waiting("example-tool")];
    let tools = |desk: &Desk| -> Vec<String> {
        desk.tools()
            .iter()
            .map(|tool| tool.name.clone())
            .collect()
    };
    assert_eq!(tools(&pc.desk(&all)), ["example-cc"]);
    pc.installed("example-cc", "3.0-1");
    assert!(tools(&pc.desk(&all)).is_empty());
}

#[test]
fn without_the_data_of_pacman_there_is_no_desk() {
    let pc = Pc::with(&["example-tool"]);
    std::fs::remove_dir_all(pc.dir.join("db")).unwrap();
    let last = [waiting("example-tool")];
    assert!(Desk::read(&pc.config, &[], Some(&last)).is_err());
    assert_eq!(
        Desk::read(&pc.config, &[], Some(&[])).unwrap(),
        Desk::default(),
        "nothing waits, so nothing is read"
    );
}
