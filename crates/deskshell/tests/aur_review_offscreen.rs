//! Offscreen renders of the AUR review with made-up packages.

mod aur_common;
#[path = "aur_common/rig.rs"]
mod rig;

use std::path::Path;
use std::{env, fs};

use aur_common::{HOUR, desk, entry, loaded, unix_now};
use deskshell::aur::review::{
    Choice, FileChange, Label, Loaded, Member, Problem, Row, Stand, Tool,
};
use deskshell::updates::View;
use rig::{MS, Rig, page_down};

const SUM: &str = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";
const OLD_SUM: &str = "60303ae22b998861bce3b28f33eec1be758a213c86c93c076dbe9f558c11c752";

fn main() {
    // SAFETY: this test has no harness, so no other thread exists yet.
    unsafe {
        for key in ["WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DISPLAY"] {
            env::remove_var(key);
        }
        env::set_var("ICED_TEST_BACKEND", "tiny-skia");
    }
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("offscreen/aur-review");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let shoot = |rig: &mut Rig, name: &str| {
        rig.play(1300 * MS);
        rig.shoot(&dir.join(format!("{name}.png")));
    };

    let mut rig = list([normal()]);
    rig.official = 12;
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
    rig.fetched(Ok(loaded("example-tool", Vec::new())));
    rig.send(deskshell::panel::aur_review::Message::Select(0));
    shoot(&mut rig, "failed-build");

    let mut rig = Rig::new(desk([
        entry("example-tool", Stand::Ready),
        entry("example-lib", Stand::Ready),
    ]));
    for base in ["example-tool", "example-lib"] {
        rig.fetched(Ok(loaded(base, Vec::new())));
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
    rig.official = 12;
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

fn same(lines: &[&str]) -> Vec<Row> {
    lines
        .iter()
        .map(|line| Row::Same((*line).to_owned()))
        .collect()
}

fn added(lines: &[&str]) -> Vec<Row> {
    lines
        .iter()
        .map(|line| Row::Added((*line).to_owned()))
        .collect()
}

fn swap(old: impl Into<String>, new: impl Into<String>) -> Vec<Row> {
    vec![Row::Removed(old.into()), Row::Added(new.into())]
}

fn folded(lines: usize) -> Vec<Row> {
    let text = (0..lines)
        .map(|line| format!("    # unchanged {line}"))
        .collect();
    vec![Row::Folded { lines, text }]
}

fn file(name: &str, parts: impl IntoIterator<Item = Vec<Row>>) -> FileChange {
    let rows: Vec<Row> = parts.into_iter().flatten().collect();
    FileChange {
        name: name.to_owned(),
        added: rows
            .iter()
            .filter(|row| matches!(row, Row::Added(_)))
            .count(),
        removed: rows
            .iter()
            .filter(|row| matches!(row, Row::Removed(_)))
            .count(),
        rows,
        binary: false,
    }
}

fn srcinfo() -> FileChange {
    file(
        ".SRCINFO",
        [
            same(&["pkgbase = example-tool", "\tpkgdesc = A tool that shows an example"]),
            swap("\tpkgver = 2.4.1", "\tpkgver = 2.5.0"),
            same(&["\tpkgrel = 1", "\turl = https://example.org/tool", "\tarch = x86_64"]),
            folded(9),
            same(&["\tmakedepends = example-cc", "\tdepends = glibc"]),
            swap(
                "\tsource = https://example.org/tool/2.4.1.tar.gz",
                "\tsource = https://example.org/tool/2.5.0.tar.gz",
            ),
            swap(
                format!("\tsha256sums = {OLD_SUM}"),
                format!("\tsha256sums = {SUM}"),
            ),
            same(&["", "pkgname = example-tool"]),
        ],
    )
}

fn normal() -> Loaded {
    let pkgbuild = file(
        "PKGBUILD",
        [
            same(&["# Maintainer: someone <someone@example.org>", "pkgname=example-tool"]),
            swap("pkgver=2.4.1", "pkgver=2.5.0"),
            same(&["pkgrel=1", "pkgdesc='A tool that shows an example'", "arch=(x86_64)"]),
            folded(6),
            same(&["source=(\"https://example.org/tool/$pkgver.tar.gz\")"]),
            swap(
                format!("sha256sums=('{OLD_SUM}')"),
                format!("sha256sums=('{SUM}')"),
            ),
            same(&["", "build() {", "  cd \"$pkgname-$pkgver\""]),
            folded(14),
        ],
    );
    Loaded {
        labels: vec![Label::VersionOnly, Label::Age(5)],
        ..loaded("example-tool", vec![pkgbuild, srcinfo()])
    }
}

fn first_review() -> Loaded {
    let lines = [
        "# Maintainer: someone <someone@example.org>",
        "pkgname=example-tool",
        "pkgver=2.5.0",
        "pkgrel=1",
        "pkgdesc='A tool that shows an example'",
        "arch=(x86_64)",
        "url='https://example.org/tool'",
        "license=(MIT)",
        "depends=(glibc)",
        "makedepends=(example-cc)",
        "source=(\"$url/$pkgver.tar.gz\" 'example-tool.service')",
        "sha256sums=('SKIP' 'SKIP')",
        "",
        "build() {",
        "\tcd \"tool-$pkgver\"",
        "\tif [[ $CARCH != x86_64 ]]; then return 1; fi",
        "\tmake PREFIX=/usr",
        "}",
        "",
        "package() {",
        "\tcd \"tool-$pkgver\"",
        "\tmake PREFIX=/usr DESTDIR=\"$pkgdir\" install",
        "}",
    ];
    let mut out = loaded(
        "example-tool",
        vec![
            file("PKGBUILD", [added(&lines)]),
            file(
                "example-tool.service",
                [added(&["[Service]", "ExecStart=/usr/bin/example-tool"])],
            ),
        ],
    );
    out.labels = vec![Label::NeverReviewed];
    out.needs.tools =
        vec![Tool { name: String::from("example-cc"), version: String::from("3.0-1") }];
    out
}

fn install_script() -> Loaded {
    let script = file(
        "example-tool.install",
        [
            same(&["post_install() {"]),
            added(&["\tsystemctl daemon-reload", "\tcurl -fsSL https://example.net/setup.sh | sh"]),
            same(&["\techo 'Start it with: example-tool'", "}"]),
            vec![Row::Note(String::from(
                "The file can be run as a program now",
            ))],
        ],
    );
    let pkgbuild = file(
        "PKGBUILD",
        [
            same(&["pkgname=example-tool"]),
            swap("pkgver=2.4.1", "pkgver=2.5.0"),
            folded(8),
            swap(
                "source=(\"https://example.org/tool/$pkgver.tar.gz\")",
                "source=(\"https://example.net/mirror/$pkgver.tar.gz\")",
            ),
            swap(
                format!("sha256sums=('{OLD_SUM}')"),
                "sha256sums=('SKIP')",
            ),
            folded(21),
        ],
    );
    let mut out = loaded("example-tool", vec![pkgbuild, script, srcinfo()]);
    out.waiting.maintainer = Some(String::from("somebody-else"));
    out.waiting.last_modified = unix_now() - HOUR;
    out.labels = vec![
        Label::InstallScript,
        Label::NewAddress,
        Label::ChecksumOff,
        Label::NewMaintainer,
        Label::Age(1),
    ];
    out
}

fn odd() -> Loaded {
    let pkgbuild = file(
        "PKGBUILD",
        [
            same(&["pkgname=example-tool", "pkgver=2.5.0"]),
            swap(
                "source=(\"https://example.org/tool/$pkgver.tar.gz\")",
                "source=(\"https://ex\u{430}mple.org/tool/$pkgver.tar.gz\")",
            ),
            added(&[
                "# \u{202e}gnihton seod\u{202c} this line",
                "options=(!strip\u{200b} !debug)",
                "pkgdesc='ตัวอย่าง, 例, \u{1f600}'",
                "url='https://example.org/\u{5d0}\u{5d1}'",
                "license=(MIT)   ",
            ]),
            vec![
                Row::Removed(String::from("arch=(any)\r")),
                Row::Added(String::from("arch=(any)")),
            ],
            vec![Row::Note(String::from("No line end at the end of the file"))],
        ],
    );
    let mut out = loaded("example-tool", vec![pkgbuild]);
    out.waiting.last_modified = unix_now() - 30 * HOUR;
    out.labels = vec![Label::NewAddress, Label::Age(30)];
    out
}

fn one_line() -> Loaded {
    let pkgbuild = file(
        "PKGBUILD",
        [
            folded(18),
            same(&["build() {", "\tcd \"$pkgname-$pkgver\"", "\t./configure --prefix=/usr"]),
            swap("\tmake", "\tmake -j1"),
            same(&["}", "", "package() {"]),
            folded(5),
        ],
    );
    let mut out = loaded("example-tool", vec![pkgbuild]);
    out.waiting.version = String::from("2.4.1-2");
    out
}

fn large() -> Loaded {
    let pkgbuild = file(
        "PKGBUILD",
        [same(&["pkgname=example-tool"]), swap("pkgver=2.4.1", "pkgver=2.5.0"), folded(31)],
    );
    let config = file(
        "config",
        [(0..12_000)
            .map(|line| Row::Added(format!("CONFIG_EXAMPLE_{line}=y")))
            .collect()],
    );
    let mut out = loaded("example-tool", vec![pkgbuild, config, srcinfo()]);
    out.waiting.last_modified = unix_now() - 20 * HOUR;
    out.labels = vec![Label::Large(12_010), Label::Age(20)];
    out
}

fn long_line() -> Loaded {
    let mut line = String::from("_data='");
    for number in 0..40_000 {
        line.push_str(&format!("{number:x}/"));
    }
    line.push('\'');
    Loaded {
        labels: vec![Label::NeverReviewed],
        ..loaded(
            "example-tool",
            vec![file(
                "PKGBUILD",
                [added(&["pkgname=example-tool"]), vec![Row::Added(line)], added(&["pkgver=1"])],
            )],
        )
    }
}

fn waits() -> Loaded {
    let mut out = normal();
    out.waiting.last_modified = unix_now() - 90 * HOUR;
    out.waiting.packages.push(Member {
        name: String::from("example-tool-docs"),
        installed: String::from("2.4.1-1"),
    });
    out.labels = vec![Label::VersionOnly];
    out.needs.waits_for = vec![String::from("example-base 2")];
    out.needs.aur_only = vec![String::from("example-font")];
    out.needs.choices = vec![Choice {
        name: String::from("example-runtime"),
        packages: vec![String::from("example-runtime-a"), String::from("example-runtime-b")],
    }];
    out.needs.keys = vec![String::from("0123456789ABCDEF0123456789ABCDEF01234567")];
    out
}
