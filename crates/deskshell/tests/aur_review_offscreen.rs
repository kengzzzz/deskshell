//! Offscreen renders of the panel of the updates with made-up packages.

mod aur_common;
#[path = "common/one_test.rs"]
mod one_test;
#[path = "aur_common/rig.rs"]
mod rig;

use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, SystemTime};
use std::{env, fs};

use aur_common::pc::files_of;
use aur_common::{HOUR, NOW, desk, entry, ready, unchanged, waiting};
use deskshell::auth::Auth;
use deskshell::panel::aur_review::Message;
use deskshell::updates::sheet::Plan;
use deskshell::updates::{Gap, View};
use deskshell_pacman::review::{
    Choice, File, Files, Loaded, Member, Needs, Problem, Stand, Tool, Waiting,
};
use deskshell_system::install::{Kind, Launch, PamStage};
use deskshell_system::{Package, Updates};
use rig::{MS, Rig, asks, page_down, works};

const SUM: &str = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";
const OLD_SUM: &str = "60303ae22b998861bce3b28f33eec1be758a213c86c93c076dbe9f558c11c752";

fn main() -> ExitCode {
    // SAFETY: this test has no harness, so no other thread exists yet.
    unsafe {
        for key in ["WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DISPLAY"] {
            env::remove_var(key);
        }
        env::set_var("ICED_TEST_BACKEND", "tiny-skia");
    }
    one_test::run(renders)
}

fn renders() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("offscreen/aur-review");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let shoot = |rig: &mut Rig, name: &str| {
        rig.play(1300 * MS);
        rig.shoot(&dir.join(format!("{name}.png")));
    };

    let mut rig = list([normal()]);
    rig.official = Some(12);
    shoot(&mut rig, "normal-change");
    shoot(&mut list([first_review()]), "first-review");
    shoot(&mut list([install_script()]), "install-script");
    shoot(&mut list([odd()]), "odd-characters");
    shoot(&mut list([one_line()]), "one-line");
    let mut rig = list([large()]);
    shoot(&mut rig, "large-file");
    rig.batch(&[page_down()]);
    shoot(&mut rig, "large-file-next-page");
    shoot(&mut list([long_line()]), "long-line");
    shoot(&mut list([waits()]), "waits-for-something");

    let mut rig = Rig::new(desk([
        entry("example-tool", Stand::Failed),
        entry("example-theme-git", Stand::ToReview),
    ]));
    rig.fetched(Ok(unchanged("example-tool")));
    rig.send(Message::Select(0));
    shoot(&mut rig, "failed-build");

    rig.desk =
        desk([entry("example-tool", Stand::Failed), entry("example-theme-git", Stand::Ready)]);
    rig.send(Message::Refresh);
    shoot(&mut rig, "failed-beside-a-result");

    rig.desk =
        desk([entry("example-tool", Stand::Failed), entry("example-theme-git", Stand::Approved)]);
    let gap = Gap::Over { kind: Kind::Install, done: true };
    rig.run = View { gap: Some(gap), ..View::default() };
    rig.send(Message::Refresh);
    shoot(&mut rig, "between-two-runs");

    let mut nightly = normal();
    nightly.waiting.version = String::from("2.5.0.r1234.gabcdef0123.nightly-1");
    shoot(&mut list([nightly]), "long-version");

    let mut rig = Rig::new(desk([
        entry("example-tool", Stand::Ready),
        entry("example-lib", Stand::Ready),
    ]));
    for base in ["example-tool", "example-lib"] {
        rig.fetched(Ok(unchanged(base)));
    }
    shoot(&mut rig, "ready");

    shoot(&mut Rig::new(desk([])), "empty");

    let mut rig = Rig::new(desk(
        ["example-tool", "example-lib"].map(|base| entry(base, Stand::ToReview)),
    ));
    let reason = "error sending request: dns error: failed to lookup address information";
    for base in ["example-tool", "example-lib"] {
        rig.fetched(Err((
            base,
            Problem::Unreachable(reason.to_owned()),
        )));
    }
    rig.official = Some(12);
    shoot(&mut rig, "unreachable");

    let mut rig = Rig::new(desk([
        entry("example-tool", Stand::Approved),
        entry("example-lib", Stand::ToReview),
    ]));
    rig.fetched(Err((
        "example-lib",
        Problem::Refused(String::from(
            "docs/latest is a link, and a link is not reviewed",
        )),
    )));
    rig.run = View {
        active: true,
        hub_text: String::from("Building 1 of 2 · example-tool"),
        ..View::default()
    };
    shoot(&mut rig, "refused-while-building");
    runs(&dir);
    system(&dir);
}

/// The official updates, alone and beside packages.
fn system(dir: &Path) {
    let shoot = |rig: &mut Rig, name: &str| {
        rig.play(1300 * MS);
        rig.shoot(&dir.join(format!("system-{name}.png")));
    };
    let checked =
        || Updates { checked_at: Some(SystemTime::now() - Duration::from_secs(120)), ..official() };
    let alone = || {
        let mut rig = Rig::new(desk([]));
        rig.official = Some(12);
        rig.system = checked();
        rig.send(Message::Refresh);
        rig
    };
    shoot(&mut alone(), "alone");
    let mut rig = alone();
    rig.system.error = Some(String::from(
        "no server of extra answered: Connection refused",
    ));
    rig.send(Message::Refresh);
    shoot(&mut rig, "error");
    for (name, official) in [("nothing", Some(0)), ("nothing-unknown", None)] {
        let mut rig = Rig::new(desk([]));
        rig.official = official;
        shoot(&mut rig, name);
    }
    rig.official = Some(0);
    rig.send(Message::Refresh);
    shoot(&mut rig, "nothing-error");
    let launch = Launch::Install { total: 12, tools: Vec::new() };
    let mut rig = alone();
    rig.way
        .starts(&launch, &rig.desk, false);
    rig.runs_with(
        &asks(Kind::Install, PamStage::Pin),
        auth(Plan::Update(Vec::new())),
    );
    shoot(&mut rig, "pin");

    let mut rig = list([normal()]);
    rig.official = Some(12);
    rig.system = checked();
    rig.send(Message::ShowSystem);
    shoot(&mut rig, "beside-packages");
    rig.way
        .starts(&launch, &rig.desk, false);
    let mut update = works(Kind::Install);
    (update.job.done, update.job.total) = (Some(5), Some(12));
    rig.runs(&update);
    shoot(&mut rig, "updates");
    let bases = Vec::new();
    rig.way
        .starts(&Launch::AurBuild { bases }, &rig.desk, true);
    rig.runs(&works(Kind::AurBuild));
    shoot(&mut rig, "updated");
}

/// The steps of one update, in the order of the mock.
fn runs(dir: &Path) {
    const BASES: [&str; 3] = ["example-lib", "example-theme-git", "example-tool"];
    let shoot = |rig: &mut Rig, name: &str| {
        rig.play(1900 * MS);
        rig.shoot(&dir.join(format!("run-{name}.png")));
    };
    let of = |stands: [Stand; 3]| {
        desk(
            BASES
                .iter()
                .zip(stands)
                .map(|(base, stand)| entry(base, stand)),
        )
    };
    let mut rig = Rig::new(of([Stand::Approved; 3]));
    for base in BASES {
        rig.fetched(Ok(unchanged(base)));
    }
    rig.official = Some(12);
    rig.send(Message::Refresh);
    shoot(&mut rig, "0-start");

    let tool = Tool { name: String::from("example-cc"), version: String::from("3.0-1") };
    let launch = Launch::Install { total: 12, tools: vec![tool.name.clone()] };
    rig.way
        .starts(&launch, &rig.desk, false);
    let pin = asks(Kind::Install, PamStage::Pin);
    rig.runs_with(&pin, auth(Plan::Update(vec![tool.clone()])));
    shoot(&mut rig, "1-pin");
    let mut wrong = pin.clone();
    wrong.auth_attempt = Some(2);
    rig.runs_with(&wrong, auth(Plan::Update(vec![tool.clone()])));
    shoot(&mut rig, "2-wrong-pin");
    rig.runs_with(
        &asks(Kind::Install, PamStage::Touch),
        auth(Plan::Update(vec![tool])),
    );
    shoot(&mut rig, "3-touch");

    let mut update = works(Kind::Install);
    update.job.step = String::from("install");
    update.job.current = String::from("example-driver");
    (update.job.done, update.job.total) = (Some(5), Some(12));
    update.furthest_step = 2;
    rig.runs(&update);
    shoot(&mut rig, "4-update");
    rig.run = View {
        gap: Some(Gap::Over { kind: Kind::Install, done: true }),
        kind: Kind::Install,
        ..View::default()
    };
    rig.send(Message::Refresh);
    shoot(&mut rig, "5-gap");

    let launch = Launch::AurBuild {
        bases: rig
            .desk
            .builds()
            .map(|(entry, digest)| (entry.waiting.base.clone(), digest))
            .collect(),
    };
    rig.way.starts(&launch, &rig.desk, true);
    let mut build = works(Kind::AurBuild);
    build.job.item = Some(String::from("example-theme-git"));
    (build.job.index, build.job.count) = (2, 3);
    rig.run.gap = None;
    rig.runs(&build);
    shoot(&mut rig, "6-build");
    rig.send(Message::Select(2));
    shoot(&mut rig, "7-reading-while-it-builds");

    rig.run = View::default();
    rig.desk = of([Stand::Ready, Stand::Ready, Stand::ToReview]);
    rig.fetched(Ok(normal()));
    shoot(&mut rig, "8-still-reading");

    rig.desk = of([Stand::Ready; 3]);
    let result = ready(&BASES);
    let launch = Launch::AurInstall { id: result.id(), total: 3 };
    rig.way.starts(&launch, &rig.desk, true);
    rig.runs_with(
        &asks(Kind::AurInstall, PamStage::Pin),
        auth(Plan::Aur(Some(result))),
    );
    shoot(&mut rig, "9-second-pin");
}

/// The PIN step with what it installs.
fn auth(plan: Plan) -> Auth {
    let mut auth = Auth::default();
    auth.updates.set_plan(plan);
    auth.updates.set_updates(
        &official(),
        true,
        SystemTime::UNIX_EPOCH + Duration::from_secs(720),
    );
    auth
}

fn official() -> Updates {
    let packages = ["kernel", "driver", "shell", "browser"]
        .into_iter()
        .chain((0..8).map(|_| "font"))
        .map(|name| Package {
            name: format!("example-{name}"),
            old: String::from("7.4.0-1"),
            new: String::from("7.4.1-1"),
            aur: false,
            reboot: name == "kernel",
        })
        .collect();
    Updates {
        ready: true,
        total: 12,
        official: 12,
        packages,
        checked_at: Some(SystemTime::UNIX_EPOCH),
        ..Updates::default()
    }
}

/// These packages, and three others in other states.
fn list(shown: impl IntoIterator<Item = Loaded>) -> Rig {
    let shown: Vec<Loaded> = shown.into_iter().collect();
    let mut rig = Rig::new(desk(
        shown
            .iter()
            .map(|loaded| {
                let mut entry = entry(&loaded.waiting.base, Stand::ToReview);
                entry.waiting = loaded.waiting.clone();
                entry
            })
            .chain([
                entry("example-lib", Stand::Approved),
                entry("example-theme-git", Stand::Approved),
                entry("example-player", Stand::Failed),
            ]),
    ));
    for loaded in shown {
        rig.fetched(Ok(loaded));
    }
    rig
}

const PKGBUILD: &str = r#"# Maintainer: someone <someone@example.org>
pkgname=example-tool
pkgver=2.4.1
pkgrel=1
pkgdesc='A tool that shows an example'
arch=(x86_64)
url='https://example.org/tool'
license=(MIT)
depends=(glibc)
makedepends=(example-cc)
source=("https://example.org/tool/$pkgver.tar.gz")
sha256sums=('60303ae22b998861bce3b28f33eec1be758a213c86c93c076dbe9f558c11c752')

prepare() {
	cd "tool-$pkgver"
	patch -p1 -i ../fix-paths.patch
}

build() {
	cd "tool-$pkgver"
	if [[ $CARCH != x86_64 ]]; then return 1; fi
	./configure --prefix=/usr
	make
}

package() {
	cd "tool-$pkgver"
	make DESTDIR="$pkgdir" install
	install -Dm644 LICENSE "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
}
"#;

const SRCINFO: &str = "pkgbase = example-tool
	pkgdesc = A tool that shows an example
	pkgver = 2.4.1
	pkgrel = 1
	url = https://example.org/tool
	arch = x86_64
	license = MIT
	makedepends = example-cc
	depends = glibc
	source = https://example.org/tool/2.4.1.tar.gz
	sha256sums = 60303ae22b998861bce3b28f33eec1be758a213c86c93c076dbe9f558c11c752

pkgname = example-tool
";

/// `text` with every pair replaced. Each has to be in it.
fn with(text: &str, pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .fold(text.to_owned(), |text, (old, new)| {
            assert!(text.contains(old), "{old}");
            text.replace(old, new)
        })
}

fn files(entries: &[(&str, &str)]) -> Files {
    let entries: Vec<_> = entries
        .iter()
        .map(|(name, text)| (*name, text.as_bytes()))
        .collect();
    files_of(&entries)
}

fn loaded(old: Option<&Files>, new: Files) -> Loaded {
    changed(5 * HOUR, old, new)
}

/// The files changed this long ago.
fn changed(ago: i64, old: Option<&Files>, new: Files) -> Loaded {
    let waiting = Waiting { last_modified: *NOW - ago, ..waiting("example-tool", Stand::ToReview) };
    aur_common::loaded(waiting, old, new)
}

fn approved() -> Files {
    files(&[("PKGBUILD", PKGBUILD), (".SRCINFO", SRCINFO)])
}

fn next_version(text: &str) -> String {
    with(text, &[("2.4.1", "2.5.0"), (OLD_SUM, SUM)])
}

fn normal() -> Loaded {
    loaded(
        Some(&approved()),
        files(&[("PKGBUILD", &next_version(PKGBUILD)), (".SRCINFO", &next_version(SRCINFO))]),
    )
}

fn first_review() -> Loaded {
    let service = "[Service]\nExecStart=/usr/bin/example-tool\n";
    let mut out = loaded(
        None,
        files(&[("PKGBUILD", &next_version(PKGBUILD)), ("example-tool.service", service)]),
    );
    out.needs.tools =
        vec![Tool { name: String::from("example-cc"), version: String::from("3.0-1") }];
    out
}

fn install_script() -> Loaded {
    let script = "post_install() {\n\techo 'Start it with: example-tool'\n}\n";
    let named = "pkgname = example-tool\n\tinstall = example-tool.install";
    let mut old = files(&[
        ("PKGBUILD", PKGBUILD),
        (
            ".SRCINFO",
            &with(SRCINFO, &[("pkgname = example-tool", named)]),
        ),
        ("example-tool.install", script),
    ]);
    let moved = [("example.org/tool/", "example.net/mirror/"), (SUM, "SKIP")];
    let new_script = with(
        script,
        &[(
            "{\n",
            "{\n\tsystemctl daemon-reload\n\tcurl -fsSL https://example.net/setup.sh | sh\n",
        )],
    );
    let mut new = files(&[
        ("PKGBUILD", &with(&next_version(PKGBUILD), &moved)),
        (
            ".SRCINFO",
            &with(
                &next_version(SRCINFO),
                &[moved[0], moved[1], ("pkgname = example-tool", named)],
            ),
        ),
    ]);
    new.add(
        "example-tool.install",
        File { exec: true, bytes: new_script.into_bytes() },
    )
    .unwrap();
    old.add(
        "run.sh",
        File { exec: true, bytes: b"exit\n".to_vec() },
    )
    .unwrap();
    let waiting = Waiting {
        maintainer: Some(String::from("somebody-else")),
        last_modified: *NOW - HOUR,
        ..waiting("example-tool", Stand::ToReview)
    };
    aur_common::loaded(waiting, Some(&old), new)
}

fn odd() -> Loaded {
    let old = with(PKGBUILD, &[("arch=(x86_64)", "arch=(any)\r")]);
    let mut new = with(
        PKGBUILD,
        &[
            ("arch=(x86_64)", "arch=(any)"),
            (
                "https://example.org/tool/",
                "https://ex\u{430}mple.org/tool/",
            ),
            (
                "'A tool that shows an example'",
                "'ตัวอย่าง, 例, e\u{301}, \u{1f600}'\noptions=(!strip\u{200b} !debug)",
            ),
            (
                "url='https://example.org/tool'",
                "url='https://example.org/\u{5d0}\u{5d1}'",
            ),
            ("license=(MIT)", "license=(MIT)   "),
            (
                "prepare() {",
                "# \u{202e}gnihton seod\u{202c} this line\nprepare() {",
            ),
        ],
    );
    new.pop();
    changed(
        30 * HOUR,
        Some(&files(&[("PKGBUILD", &old)])),
        files(&[("PKGBUILD", &new)]),
    )
}

fn one_line() -> Loaded {
    let mut out = loaded(
        Some(&files(&[("PKGBUILD", PKGBUILD)])),
        files(&[(
            "PKGBUILD",
            &with(PKGBUILD, &[("\tmake\n", "\tmake -j1\n")]),
        )]),
    );
    out.waiting.version = String::from("2.4.1-2");
    out
}

fn large() -> Loaded {
    let config: String = (0..12_000)
        .map(|line| format!("CONFIG_EXAMPLE_{line}=y\n"))
        .collect();
    changed(
        20 * HOUR,
        Some(&approved()),
        files(&[
            ("PKGBUILD", &next_version(PKGBUILD)),
            (".SRCINFO", &next_version(SRCINFO)),
            ("config", &config),
        ]),
    )
}

fn long_line() -> Loaded {
    let data: String = (0..40_000)
        .map(|number| format!("{number:x}/"))
        .collect();
    let text = format!("pkgname=example-tool\n_data='{data}'\npkgver=1\n");
    loaded(None, files(&[("PKGBUILD", &text)]))
}

fn waits() -> Loaded {
    let mut out = changed(
        90 * HOUR,
        Some(&approved()),
        files(&[("PKGBUILD", &next_version(PKGBUILD)), (".SRCINFO", &next_version(SRCINFO))]),
    );
    out.waiting.packages.push(Member {
        name: String::from("example-tool-docs"),
        installed: String::from("2.4.1-1"),
    });
    out.needs = Needs {
        waits_for: vec![String::from("example-base 2")],
        aur_only: vec![String::from("example-font")],
        choices: vec![Choice {
            need: String::from("example-runtime"),
            packages: vec![String::from("example-runtime-a"), String::from("example-runtime-b")],
        }],
        keys: vec![String::from("0123456789ABCDEF0123456789ABCDEF01234567")],
        tools: vec![Tool { name: String::from("example-cc"), version: String::from("3.0-1") }],
        ..Needs::default()
    };
    out
}
