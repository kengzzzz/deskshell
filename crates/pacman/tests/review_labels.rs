//! The labels of a change and the order of its files.

mod common;

use common::files;
use deskshell_pacman::review::{
    Approval, File, Files, Label, Loaded, Member, Needs, Note, Row, SrcInfo, Stand, Waiting,
};

const NOW: i64 = 1_800_000_000;
const DAY: i64 = 24 * 3600;
const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const C: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

/// The PKGBUILD of the tests at version 1.2. The changes replace parts of it.
fn recipe() -> String {
    format!(
        "# Maintainer: Someone's name <example@example.org>\n\
         pkgname=example-tool\n\
         pkgver=1.2\n\
         pkgrel=3\n\
         pkgdesc=\"It's a made-up tool\"\n\
         source=(\"https://example.org/example/tool/v$pkgver.tar.gz\"\n\
         \x20       'local.patch')\n\
         sha256sums=('{A}'\n\
         \x20           '{B}')\n\
         \n\
         package() {{\n\
         \x20   cat > note <<EOF\n\
         pkgver=1.2\n\
         EOF\n\
         }}\n"
    )
}

fn info() -> String {
    format!(
        "pkgbase = example-tool\n\
         \tpkgver = 1.2\n\
         \tpkgrel = 3\n\
         \tinstall = setup.sh\n\
         \tsource = https://example.org/example/tool/v1.2.tar.gz\n\
         \tsource = local.patch\n\
         \tsha256sums = {A}\n\
         \tsha256sums = {B}\n\
         \n\
         pkgname = example-tool\n\
         \tprovides = tool=1.2-3\n"
    )
}

fn old() -> Files {
    files(&[("PKGBUILD", &recipe()), (".SRCINFO", &info()), ("local.patch", "x\n")])
}

struct Change {
    files: Files,
    before: Option<Files>,
    maintainer: Option<&'static str>,
    modified: i64,
}

impl Change {
    fn new(before: Option<Files>, files: Files) -> Self {
        Self { files, before, maintainer: Some("example"), modified: NOW - 30 * DAY }
    }

    fn load(self) -> Loaded {
        let srcinfo = SrcInfo::of(&self.files, "x86_64").unwrap();
        let approval = self
            .before
            .as_ref()
            .map(|before| Approval {
                base: String::from("example-tool"),
                digest: before.digest(),
                version: String::from("1.2-3"),
                packages: vec![String::from("example-tool")],
                maintainer: Some(String::from("example")),
                last_modified: 0,
                time: 0,
            });
        let waiting = Waiting {
            base: String::from("example-tool"),
            packages: vec![Member {
                name: String::from("example-tool"),
                installed: String::from("1.2-3"),
            }],
            version: srcinfo.version.clone(),
            maintainer: self.maintainer.map(str::to_owned),
            last_modified: self.modified,
            url_path: String::new(),
            stand: Stand::ToReview,
        };
        Loaded::new(
            waiting,
            self.files,
            srcinfo,
            approval
                .as_ref()
                .zip(self.before.as_ref()),
            Needs::default(),
            NOW,
        )
    }

    fn labels(self) -> Vec<Label> {
        self.load().labels
    }
}

/// The labels after replacing `from` by `to` in the two files.
#[track_caller]
fn changed(recipe_change: (&str, &str), info_changes: &[(&str, &str)]) -> Vec<Label> {
    let replaced = |text: String, (from, to): (&str, &str)| {
        assert!(from.is_empty() || text.contains(from), "{from:?}");
        if from.is_empty() { text } else { text.replacen(from, to, 1) }
    };
    let new_info = info_changes
        .iter()
        .fold(info(), |text, change| replaced(text, *change));
    let new = files(&[
        ("PKGBUILD", &replaced(recipe(), recipe_change)),
        (".SRCINFO", &new_info),
        ("local.patch", "x\n"),
    ]);
    Change::new(Some(old()), new).labels()
}

const NEW_INFO: [(&str, &str); 5] = [
    ("pkgver = 1.2", "pkgver = 1.3"),
    ("pkgrel = 3", "pkgrel = 1"),
    ("v1.2.tar.gz", "v1.3.tar.gz"),
    ("tool=1.2-3", "tool=1.3-1"),
    (A, C),
];

#[test]
fn a_new_version_with_its_checksum() {
    let recipe_lines = format!(
        "pkgver=1.3\npkgrel=1\npkgdesc=\"It's a made-up tool\"\n\
         source=(\"https://example.org/example/tool/v$pkgver.tar.gz\"\n\
         \x20       'local.patch')\n\
         sha256sums=('{C}'"
    );
    let from = format!(
        "pkgver=1.2\npkgrel=3\npkgdesc=\"It's a made-up tool\"\n\
         source=(\"https://example.org/example/tool/v$pkgver.tar.gz\"\n\
         \x20       'local.patch')\n\
         sha256sums=('{A}'"
    );
    assert_eq!(
        changed((&from, &recipe_lines), &NEW_INFO),
        [Label::VersionOnly]
    );
}

#[test]
fn the_forms_of_a_version_line() {
    for line in [
        "pkgver=1.3",
        "pkgver='1.3'",
        "pkgver=\"1.3\"",
        "pkgver=r75.0a1b2c3",
        "pkgver=1:2.0+3~rc1_x",
        "pkgrel=1.1",
        "epoch=1",
    ] {
        assert_eq!(
            changed(("pkgver=1.2", line), &[]),
            [Label::VersionOnly],
            "{line}"
        );
    }
    for line in [
        "pkgver=1.3;curl example.org",
        "pkgver=1.3 curl",
        "pkgver=1.3 # new",
        "pkgver=1.3#new",
        "pkgver=$(date)",
        "pkgver=`date`",
        "pkgver=1.3&",
        "pkgver=1.3 ",
        "pkgver=1.3\r",
        "pkgver=1.3\\",
        "pkgver=''1.3''",
        "pkgver='1.3\"",
        "pkgver='1.3",
        "pkgver=",
        "pkgver=é",
        " pkgver=1.3",
        "\tpkgver=1.3",
        "pkgver =1.3",
        "pkgver+=1.3",
        "_pkgver=1.3",
        "pkgver[0]=1.3",
        "export pkgver=1.3",
        "pkgver=1.3\ncurl",
    ] {
        assert_eq!(changed(("pkgver=1.2", line), &[]), [], "{line:?}");
    }
}

#[test]
fn the_forms_of_checksums() {
    let old = format!("sha256sums=('{A}'\n            '{B}')");
    for new in [
        format!("sha256sums=('{C}'\n            '{B}')"),
        format!("sha256sums=('{A}'\n            '{C}')"),
        format!("sha256sums=('{C}'\n            '{A}')"),
        format!("sha256sums=(\"{C}\" {B})"),
        format!("sha256sums=(\n'{C}'\n\t'{B}'\n)"),
        format!("sha256sums=(\n'{C}'\n\t'{B}'\n)\nb2sums=('{C}{C}' 'SKIP')"),
        format!("sha256sums=('{A}'\n            '{B}')\nmd5sums_x86_64=('0123abcd')"),
    ] {
        assert_eq!(
            changed((&old, &new), &[]),
            [Label::VersionOnly],
            "{new}"
        );
    }
    for new in [
        format!("sha256sums=('{C}' # new\n            '{B}')"),
        format!("sha256sums=('{C}'\n            '{B}'); curl"),
        format!("sha256sums=('{C}'\n            '{B}'))"),
        format!("sha256sums=('{C}'\n            '{B}' curl)"),
        format!("sha256sums=('{C}'\n            $(curl) '{B}')"),
        format!("sha256sums=('{C}'\n            '{B}'\n            '0123abc')"),
        format!("sha256sums=('{C}'\n            '{B}{C}{A}')"),
        format!("sha256sums=('{C}'\n\n            '{B}')"),
        format!("sha256sums=('{C}''{A}'\n            '{B}')"),
        format!("sha256sums+=('{C}'\n            '{B}')"),
        format!("sha999sums=('{C}'\n            '{B}')"),
        format!("othersums=('{C}'\n            '{B}')"),
        format!("sha256sums=('{A}'\n            '{B}')\n{C}"),
        format!("sha256sums=('{A}'\n            '{B}')\n)"),
        format!("run=(\n{C}\n)\nsha256sums=('{A}'\n            '{B}')"),
    ] {
        assert_eq!(changed((&old, &new), &[]), [], "{new}");
    }
}

/// Each form that counts as harmless, with a command at every place.
#[test]
fn a_command_beside_a_harmless_form() {
    let sums = format!("sha256sums=('{A}'\n            '{B}')");
    let one = format!("sha256sums=('{C}'");
    for (old, new) in [
        ("pkgver=1.2", "pkgver=1.3"),
        ("pkgver=1.2", "pkgver='1.3'"),
        ("pkgver=1.2", "pkgver=\"1.3\""),
        ("pkgrel=3", "pkgrel=1"),
        ("pkgrel=3", "pkgrel=3\nepoch=1"),
        (&sums, &format!("{one})")),
        (&sums, &format!("{one}\n'{B}')")),
        (&sums, &format!("sha256sums=(\n'{C}'\n{B}\n)")),
        (&sums, &format!("{sums}\nb2sums_x86_64=(SKIP)")),
    ] {
        assert_eq!(
            changed((old, new), &[]),
            [Label::VersionOnly],
            "{new}"
        );
        // At every end of a line and every sign that parts the words of the form.
        let places = (0..=new.len()).filter(|at| {
            *at == 0
                || *at == new.len()
                || b"=()'\" \n".contains(&new.as_bytes()[*at])
                || b"=()'\" \n_".contains(&new.as_bytes()[*at - 1])
        });
        for at in places {
            for command in [
                "curl;",
                ";curl;",
                "curl ",
                " curl ",
                " curl",
                "$(curl)",
                "`curl`",
                "&curl&",
                "|curl|",
                "\ncurl\n",
                "\n(curl)\n",
                "[$(curl)]",
                "=1; curl; sha256sums",
                "=1;curl;sha256sums=(",
                "x=1; curl; pkgver",
            ] {
                let new = format!("{}{command}{}", &new[..at], &new[at..]);
                assert_eq!(changed((old, &new), &[]), [], "{new}");
            }
        }
    }
    for name in [
        "sha256sums_x=1; curl; sha256sums",
        "sha256sums_x; curl; b2sums",
        "sha256sums_$(curl)",
        "sha256sums_x[$(curl)]",
        "sha256sums_x+",
        "sha256sums_x ",
        "sha256sums_x-y",
        "sha256sums_\u{e9}",
        "sha256sumsx",
        " sha256sums",
        "export sha256sums",
    ] {
        let new = format!("{sums}\n{name}=('{C}')");
        assert_eq!(changed((&sums, &new), &[]), [], "{name}");
    }
}

/// The command is an unchanged line, and only what stands around it changed.
#[test]
fn a_command_that_leaves_an_array() {
    let text = |open: &str, close: &str| {
        files(&[
            (
                "PKGBUILD",
                &format!("pkgver=1\nsha256sums=({open}\ncurl\n{close})\n"),
            ),
            (".SRCINFO", &info()),
        ])
    };
    for (old, new) in [
        (("", ""), (")", "sha256sums=(\n")),
        (("SKIP", ""), ("SKIP)", "sha256sums=(")),
        (
            ("\nSKIP", "SKIP\n"),
            ("\nSKIP)", "sha256sums=(\nSKIP\n"),
        ),
    ] {
        let (old, new) = (text(old.0, old.1), text(new.0, new.1));
        for (before, after) in [(old.clone(), new.clone()), (new, old)] {
            assert_eq!(Change::new(Some(before), after).labels(), []);
        }
    }
}

/// The text between the quotes looks like a version and an array, and is neither.
#[test]
fn quoted_text_that_looks_like_an_array() {
    let text = |open: &str, sum: &str, close: &str| {
        files(&[
            (
                "PKGBUILD",
                &format!("{open}\nsha256sums=(\n{sum}\n)\npkgver=1\n{close}\n"),
            ),
            (".SRCINFO", &info()),
        ])
    };
    for (open, close) in [
        ("_script='", "'"),
        ("_script=\"", "\""),
        ("_script=\"a \\\" b", "\""),
        ("_script=$'it\\'s", "'"),
        ("# it's a comment\n_script='", "'"),
        ("sh <<EOF", "EOF"),
        ("sh <<-'EOF'", "EOF"),
        ("echo \"#\" '", "'"),
        ("echo a#'", "'"),
    ] {
        assert_eq!(
            Change::new(Some(text(open, A, close)), text(open, B, close)).labels(),
            [],
            "{open}"
        );
        let line = |version: &str| {
            files(&[
                (
                    "PKGBUILD",
                    &format!("{open}\npkgver={version}\n{close}\n"),
                ),
                (".SRCINFO", &info()),
            ])
        };
        assert_eq!(
            Change::new(Some(line("1")), line("2")).labels(),
            [],
            "{open}"
        );
    }
    for (open, close) in [
        ("_script='x'", ""),
        ("# it's a comment", ""),
        ("_script=\"it's\"", ""),
        ("_script=it\\'s", ""),
        ("_script=$'it\\'s'", ""),
        ("read a <<< 'x'", ""),
    ] {
        assert_eq!(
            Change::new(Some(text(open, A, close)), text(open, B, close)).labels(),
            [Label::VersionOnly],
            "{open}"
        );
    }
    let continued = |version: &str| {
        files(&[("PKGBUILD", &format!("run \\\npkgver={version}\n")), (".SRCINFO", &info())])
    };
    assert_eq!(
        Change::new(Some(continued("1")), continued("2")).labels(),
        []
    );
}

#[test]
fn a_change_of_srcinfo_must_follow_the_version() {
    let recipe_change = ("pkgver=1.2", "pkgver=1.3");
    assert_eq!(
        changed(recipe_change, &NEW_INFO),
        [Label::VersionOnly]
    );
    for change in [
        ("source = local.patch", "source = other.patch"),
        (
            "pkgname = example-tool",
            "pkgname = example-tool\n\tdepends = example-lib",
        ),
        ("\tpkgver = 1.2", "\tpkgver = 1.3; curl"),
        ("tool=1.2-3", "tool=1.4-1"),
        ("tool=1.2-3", "other=1.3-1"),
    ] {
        assert_eq!(
            changed(recipe_change, &[change]),
            [],
            "{change:?}"
        );
    }
}

#[test]
fn a_command_beside_a_harmless_line_of_srcinfo() {
    let recipe_change = ("pkgver=1.2", "pkgver=1.3");
    for (old, new) in [
        ("\tpkgver = 1.2", "\tpkgver = 1.3".to_owned()),
        ("\tpkgrel = 3", "\tpkgrel = 1".to_owned()),
        (
            "\tpkgrel = 3",
            "\tpkgrel = 3\n\tepoch = 1".to_owned(),
        ),
        (
            &*format!("\tsha256sums = {A}"),
            format!("\tsha256sums = {C}"),
        ),
        (
            &*format!("\tsha256sums = {B}"),
            format!("\tsha256sums = {B}\n\tb2sums_x86_64 = SKIP"),
        ),
    ] {
        assert_eq!(
            changed(recipe_change, &[(old, &new)]),
            [Label::VersionOnly],
            "{new}"
        );
        let from = new.rfind('\t').unwrap() + 1;
        let equals = new.rfind(" = ").unwrap();
        for at in [from, equals - 1, equals, equals + 3, new.len()] {
            for command in ["curl; ", "; curl", "_; curl; ", " curl ", "$(curl)", "_x; curl = SKIP"]
            {
                let line = format!("{}{command}{}", &new[..at], &new[at..]);
                let info = info().replacen(old, &line, 1);
                if SrcInfo::parse(&info, "x86_64").is_err() {
                    // The panel refuses it.
                    continue;
                }
                let recipe = recipe().replacen("pkgver=1.2", "pkgver=1.3", 1);
                let new =
                    files(&[("PKGBUILD", &recipe), (".SRCINFO", &info), ("local.patch", "x\n")]);
                assert!(
                    !Change::new(Some(self::old()), new)
                        .labels()
                        .contains(&Label::VersionOnly),
                    "{line}"
                );
            }
        }
    }
    // The other lines may follow the version only when it is one.
    let version = |version: &str| {
        files(&[
            ("PKGBUILD", "x"),
            (
                ".SRCINFO",
                &info().replace("pkgver = 1.2", &format!("pkgver = {version}")),
            ),
        ])
    };
    assert_eq!(
        Change::new(Some(version("1 2")), version("1; curl")).labels(),
        []
    );
}

#[test]
fn another_file_or_mode_is_more_than_a_version() {
    let mut new = files(&[
        ("PKGBUILD", &recipe().replacen("1.2", "1.3", 1)),
        (".SRCINFO", &info()),
        ("local.patch", "y\n"),
    ]);
    assert_eq!(Change::new(Some(old()), new.clone()).labels(), []);
    new = files(&[(".SRCINFO", &info()), ("local.patch", "x\n")]);
    new.add(
        "PKGBUILD",
        File {
            exec: true,
            bytes: recipe()
                .replacen("1.2", "1.3", 1)
                .into_bytes(),
        },
    )
    .unwrap();
    assert_eq!(Change::new(Some(old()), new).labels(), []);
    assert_eq!(
        Change::new(Some(old()), old()).labels(),
        [],
        "nothing changed at all"
    );
}

#[test]
fn an_install_script_or_a_hook() {
    for (name, label) in [
        ("example-tool.install", true),
        ("hooks/example.hook", true),
        // `.SRCINFO` names it.
        ("setup.sh", true),
        ("install.sh", false),
        ("example.hook.txt", false),
    ] {
        let mut new = old();
        new.add(name, File { exec: false, bytes: b"x\n".to_vec() })
            .unwrap();
        for (before, after) in [(old(), new.clone()), (new.clone(), old())] {
            let labels = Change::new(Some(before), after).labels();
            assert_eq!(
                labels,
                if label { vec![Label::InstallScript] } else { vec![] },
                "{name}"
            );
        }
        let first = Change::new(None, new).labels();
        assert_eq!(
            first.contains(&Label::InstallScript),
            label,
            "{name}"
        );
    }
}

fn sources(entries: &[(&str, &str)]) -> Files {
    let mut text = String::from("pkgbase = example-tool\n\tpkgver = 1.2\n\tpkgrel = 1\n");
    for (source, sum) in entries {
        text.push_str(&format!(
            "\tsource = {source}\n\tsha256sums = {sum}\n"
        ));
    }
    text.push_str("\npkgname = example-tool\n");
    files(&[("PKGBUILD", "x"), (".SRCINFO", &text)])
}

/// Without the label for versions and checksums, which is not what these tests are about.
fn source_labels(old: &[(&str, &str)], new: &[(&str, &str)]) -> Vec<Label> {
    let mut labels = Change::new(Some(sources(old)), sources(new)).labels();
    labels.retain(|label| *label != Label::VersionOnly);
    labels
}

/// The same at another version, so a path can follow it.
fn moved_labels(old: &[(&str, &str)], new: &[(&str, &str)]) -> Vec<Label> {
    let mut new_files = files(&[("PKGBUILD", "x")]);
    let text = sources(new)
        .get(".SRCINFO")
        .and_then(File::text)
        .unwrap()
        .replace("pkgver = 1.2", "pkgver = 1.3");
    new_files
        .add(
            ".SRCINFO",
            File { exec: false, bytes: text.into_bytes() },
        )
        .unwrap();
    let mut labels = Change::new(Some(sources(old)), new_files).labels();
    labels.retain(|label| *label != Label::VersionOnly);
    labels
}

#[test]
fn a_new_download_address() {
    let old = [("https://example.org/example/tool/v1.2.tar.gz", A)];
    for source in [
        "https://example.net/example/tool/v1.2.tar.gz",
        "https://example.org/other/tool/v1.2.tar.gz",
        "https://example.org/example/other/v1.2.tar.gz",
        "https://example.org/example",
        "https://example.org:8443/example/tool/v1.2.tar.gz",
        "https://example.org@example.net/example/tool/v1.2.tar.gz",
        "https://\u{435}xample.org/example/tool/v1.2.tar.gz",
        "tool.tar.gz::https://example.net/example/tool/v1.2.tar.gz",
        "tool::git+https://example.net/example/tool.git#tag=v1.2",
        "tool::bzr+lp:tool",
    ] {
        assert_eq!(
            source_labels(&old, &[(source, A)]),
            [Label::NewAddress],
            "{source}"
        );
    }
    for source in [
        "https://example.org/example/tool/archive/other.zip",
        "https://EXAMPLE.org/example/tool/v1.2.tar.gz",
        "renamed.tar.gz::https://example.org/example/tool/v1.2.tar.gz",
        "tool::git+https://example.org/example/tool#tag=v1.2",
        "http://example.org//example/tool/?x=/other",
        "local.patch",
    ] {
        assert_eq!(
            source_labels(&old, &[(source, A)]),
            [],
            "{source}"
        );
    }
    assert_eq!(
        Change::new(None, sources(&old)).labels(),
        [Label::NeverReviewed],
        "in a first review every address is new"
    );
}

#[test]
fn a_path_that_follows_the_version_is_not_new() {
    let labels = |old: &str, new: &str| {
        moved_labels(
            &[(&format!("https://example.org/{old}"), A)],
            &[(&format!("https://example.org/{new}"), A)],
        )
    };
    assert_eq!(labels("tool-1.2.tar.gz", "tool-1.3.tar.gz"), []);
    assert_eq!(labels("releases/v1.2/x", "releases/v1.3/x"), []);
    assert_eq!(labels("1.2/x", "1.3/x"), []);
    for (old, new) in [
        ("tool-1.2.tar.gz", "tool-1.4.tar.gz"),
        ("tool1.2/x", "tool1.3/x"),
        ("rev1.2/x", "rev1.3/x"),
        ("a-1.23/x", "a-1.33/x"),
    ] {
        assert_eq!(labels(old, new), [Label::NewAddress], "{new}");
    }
    assert_eq!(
        moved_labels(
            &[("https://a-1.2.example.org/x", A)],
            &[("https://a-1.3.example.org/x", A)]
        ),
        [Label::NewAddress],
        "a host is always compared as it is"
    );
}

#[test]
fn a_checksum_that_is_turned_off() {
    let tar = "https://example.org/example/tool/v1.2.tar.gz";
    let next = "https://example.org/example/tool/v1.3.tar.gz";
    let git = "git+https://example.org/example/tool";
    let off = [Label::ChecksumOff];
    assert_eq!(source_labels(&[(tar, A)], &[(tar, "SKIP")]), off);
    assert_eq!(moved_labels(&[(tar, A)], &[(next, "SKIP")]), off);
    assert_eq!(
        source_labels(&[(tar, A)], &[(git, "SKIP")]),
        off,
        "it stands in the place of the one with a sum"
    );
    assert_eq!(
        source_labels(&[("a", A), ("b", B)], &[("b", "SKIP"), ("a", A)]),
        off
    );

    assert_eq!(
        Change::new(
            Some(sources(&[(tar, A)])),
            sources(&[(tar, "SKIP")])
        )
        .labels(),
        [Label::ChecksumOff, Label::VersionOnly],
        "the list of packages shows the first one"
    );

    assert_eq!(
        source_labels(&[(tar, "SKIP")], &[(tar, "SKIP"), ("a", A)]),
        [],
        "it had none before"
    );
    assert_eq!(moved_labels(&[(tar, A)], &[(next, B)]), []);
    assert_eq!(
        source_labels(&[(tar, A)], &[(git, "SKIP"), (tar, A)]),
        [],
        "a new source in front of the old one"
    );
    assert_eq!(
        source_labels(&[(tar, A)], &[(tar, A), (git, "SKIP")]),
        []
    );
}

#[test]
fn a_new_maintainer() {
    for (name, label) in [(Some("example"), false), (Some("somebody"), true), (None, true)] {
        let labels = Change { maintainer: name, ..Change::new(Some(old()), old()) }.labels();
        assert_eq!(
            labels == [Label::NewMaintainer],
            label,
            "{name:?}"
        );
    }
}

#[test]
fn the_age() {
    let labels = |modified| Change { modified, ..Change::new(Some(old()), old()) }.labels();
    assert_eq!(labels(NOW - 3 * DAY), []);
    assert_eq!(labels(NOW - 3 * DAY + 1), [Label::Age(71)]);
    assert_eq!(labels(NOW - 3600), [Label::Age(1)]);
    assert_eq!(labels(NOW + 60), [Label::Age(0)]);
    assert_eq!(Label::Age(71).to_string(), "71 hours old");
    assert_eq!(Label::Age(1).to_string(), "1 hour old");
    assert_eq!(Label::Age(0).to_string(), "Less than 1 hour old");
}

#[test]
fn a_large_change() {
    let with = |lines: usize| {
        let mut files = old();
        files
            .add(
                "config",
                File { exec: false, bytes: "x\n".repeat(lines).into_bytes() },
            )
            .unwrap();
        files
    };
    assert_eq!(Change::new(Some(old()), with(1000)).labels(), []);
    assert_eq!(
        Change::new(Some(old()), with(1001)).labels(),
        [Label::Large(1001)]
    );
    assert_eq!(
        Change::new(Some(with(1001)), old()).labels(),
        [Label::Large(1001)]
    );
    for (lines, text) in [
        (1001, "Large change, 1,001 lines"),
        (12_431, "Large change, 12,431 lines"),
        (1_234_567, "Large change, 1,234,567 lines"),
    ] {
        assert_eq!(Label::Large(lines).to_string(), text);
    }
}

#[test]
fn a_small_change_stands_before_a_large_file() {
    let mut new = files(&[
        ("PKGBUILD", &recipe().replacen("1.2", "1.3", 1)),
        (".SRCINFO", &info().replacen("1.2", "1.3", 1)),
        ("a.config", &"x\n".repeat(12_000)),
        ("z.hook", "x\n"),
        ("b.install", "x\n"),
        ("setup.sh", "x\n"),
        ("local.patch", "x\ny\n"),
    ]);
    new.add("empty", File { exec: false, bytes: Vec::new() })
        .unwrap();
    let loaded = Change::new(Some(old()), new).load();
    let order: Vec<(&str, usize, usize)> = loaded
        .changes
        .iter()
        .map(|change| (change.name.as_str(), change.added, change.removed))
        .collect();
    assert_eq!(
        order,
        [
            ("PKGBUILD", 1, 1),
            ("b.install", 1, 0),
            ("setup.sh", 1, 0),
            ("z.hook", 1, 0),
            ("empty", 0, 0),
            ("local.patch", 1, 0),
            ("a.config", 12_000, 0),
            (".SRCINFO", 1, 1),
        ]
    );
    assert!(loaded.approvable());
    assert_eq!(
        loaded.labels,
        [Label::InstallScript, Label::Large(12_008)]
    );
}

#[test]
fn a_first_review_shows_everything() {
    let loaded = Change::new(None, old()).load();
    let names: Vec<&str> = loaded
        .changes
        .iter()
        .map(|change| change.name.as_str())
        .collect();
    assert_eq!(names, ["PKGBUILD", "local.patch", ".SRCINFO"]);
    for change in &loaded.changes {
        assert_eq!(change.rows[0], Row::Note(Note::NewFile));
        let text: String = change.rows[1..]
            .iter()
            .map(|row| match row {
                Row::Added(line) => format!("{}\n", line.text()),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            Some(text.as_str()),
            loaded
                .files
                .get(&change.name)
                .unwrap()
                .text()
        );
    }
    let approval = loaded.approval();
    assert_eq!(approval.base, "example-tool");
    assert_eq!(approval.digest, loaded.files.digest());
    assert_eq!(approval.version, "1.2-3");
    assert_eq!(approval.packages, ["example-tool"]);
    assert_eq!(approval.last_modified, NOW - 30 * DAY);
}

fn one(before: Option<(bool, &str)>, after: Option<(bool, &str)>) -> Vec<Row> {
    let with = |file: Option<(bool, &str)>| {
        let mut files = old();
        if let Some((exec, text)) = file {
            files
                .add(
                    "run",
                    File { exec, bytes: text.as_bytes().to_vec() },
                )
                .unwrap();
        }
        files
    };
    let loaded = Change::new(Some(with(before)), with(after)).load();
    assert_eq!(loaded.changes.len(), 1);
    assert!(loaded.approvable());
    loaded
        .changes
        .into_iter()
        .next()
        .unwrap()
        .rows
}

#[test]
fn a_tiny_change_has_a_row() {
    let rows = one(
        Some((false, "a\nb\nc\n")),
        Some((true, "a\nb\nc\n")),
    );
    assert_eq!(rows[0], Row::Note(Note::Executable));
    assert!(
        matches!(&rows[1..], [Row::Folded { lines: 3, .. }]),
        "{rows:?}"
    );
    let rows = one(Some((true, "")), Some((false, "")));
    assert_eq!(rows, [Row::Note(Note::NotExecutable)]);
    assert_eq!(
        one(None, Some((false, ""))),
        [Row::Note(Note::NewEmptyFile)]
    );
    assert_eq!(
        one(None, Some((true, ""))),
        [Row::Note(Note::NewEmptyFile), Row::Note(Note::Executable)]
    );
    assert_eq!(
        one(Some((true, "")), None),
        [Row::Note(Note::RemovedFile)]
    );
    let rows = one(Some((false, "a\n")), None);
    assert!(
        matches!(
            &rows[..],
            [Row::Note(Note::RemovedFile), Row::Removed(_)]
        ),
        "{rows:?}"
    );
    let rows = one(Some((false, "a\n")), Some((false, "a")));
    assert!(
        matches!(
            &rows[..],
            [Row::Removed(_), Row::Added(_), Row::Note(Note::NoLineEnd)]
        ),
        "{rows:?}"
    );
    let rows = one(Some((false, "a\n")), Some((false, "a\r\n")));
    let Row::Added(line) = &rows[1] else { panic!("{rows:?}") };
    assert_eq!(line.text(), "a\r");
}

#[test]
fn a_file_that_cannot_be_shown_stops_the_approval() {
    for bytes in [&b"\x89PNG\r\n"[..], b"a\0b"] {
        let mut new = old();
        new.add(
            "icon.png",
            File { exec: false, bytes: bytes.to_vec() },
        )
        .unwrap();
        let loaded = Change::new(Some(old()), new.clone()).load();
        assert!(!loaded.approvable());
        assert!(
            !Change::new(None, new)
                .load()
                .approvable()
        );
        let change = &loaded.changes[0];
        assert_eq!(change.name, "icon.png");
        assert_eq!((change.added, change.removed), (0, 0));
        assert_eq!(change.rows[0], Row::Note(Note::NewFile));
        let Row::Note(note) = &change.rows[1] else { panic!("{:?}", change.rows) };
        assert!(
            note.to_string().starts_with(&format!(
                "Not a text file, {} bytes, SHA-256 ",
                bytes.len()
            )),
            "{note}"
        );
    }
}

#[test]
fn one_line_of_4_mib() {
    let long = "a".repeat((4 << 20) - 4096);
    let mut new = old();
    new.add(
        "long",
        File { exec: false, bytes: long.clone().into_bytes() },
    )
    .unwrap();
    let loaded = Change::new(Some(old()), new).load();
    let rows = &loaded.changes[0].rows;
    let Row::Added(line) = &rows[1] else { panic!("no line") };
    assert_eq!(line.text().len(), long.len());
    assert_eq!(rows[2], Row::Note(Note::NoLineEnd));
}

#[test]
fn two_hundred_files() {
    let mut new = Files::default();
    for n in 0..198 {
        new.add(
            &format!("f{n:03}"),
            File { exec: false, bytes: b"x\n".to_vec() },
        )
        .unwrap();
    }
    for (name, text) in [("PKGBUILD", recipe()), (".SRCINFO", info())] {
        new.add(
            name,
            File { exec: false, bytes: text.into_bytes() },
        )
        .unwrap();
    }
    let changes = Change::new(None, new).load().changes;
    assert_eq!(changes.len(), 200);
    assert_eq!(changes[0].name, "PKGBUILD");
    assert_eq!(changes[199].name, ".SRCINFO");
}
