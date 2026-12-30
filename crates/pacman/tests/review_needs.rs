//! What a package needs first, from the installed packages and the databases of the last check.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;

use common::{Pc, Route, srcinfo};
use deskshell_pacman::review::{Choice, Needs, SrcInfo, Tool, needs};

const TOOL: &str = "example-tool";
const KEY: &str = "0123456789ABCDEF0123456789ABCDEF01234567";
const OTHER_KEY: &str = "FEDCBA9876543210FEDCBA9876543210FEDCBA98";

fn ask(pc: &Pc, lines: &str) -> Needs {
    let info = SrcInfo::parse(&srcinfo(TOOL, "2.0-1", lines), "x86_64").unwrap();
    needs(&pc.config, &info, &[String::from(TOOL)])
}

fn tool(name: &str, version: &str) -> Tool {
    Tool { name: name.to_owned(), version: version.to_owned() }
}

#[track_caller]
fn waits(needs: &Needs) {
    assert!(needs.blocks(), "{needs:?}");
}

#[test]
fn nothing_is_missing() {
    let pc = Pc::new("nothing");
    pc.installed(
        "example-lib",
        "2.1-1",
        "%PROVIDES%\nlibexample.so=2-64\nexample-api=5\n\n",
    );
    // Without a missing one no database is read.
    fs::remove_file(pc.config.sync_dir.join("core.db")).unwrap();
    let needs = ask(
        &pc,
        "\tdepends = glibc\n\tdepends = example-lib>=2\n\tmakedepends = libexample.so=2-64\n\
         \tcheckdepends = example-api>4",
    );
    assert_eq!(needs, Needs::default());
    assert!(!needs.blocks());
}

#[test]
fn one_official_package_fits() {
    let pc = Pc::new("one");
    pc.official(&[
        ("sassc", "3.6-1", ""),
        (
            "example-compiler",
            "2-1",
            "%PROVIDES%\nexample-cc=2\nexample-ld\n\n",
        ),
        (
            "old-compiler",
            "1-1",
            "%PROVIDES%\nexample-cc=1\n\n",
        ),
        ("nasm", "1-1", ""),
    ]);
    let needs = ask(
        &pc,
        "\tmakedepends = sassc\n\tmakedepends = sassc>3\n\tmakedepends_x86_64 = example-cc>=2\n\
         \tcheckdepends = example-ld\n\tmakedepends_aarch64 = nasm",
    );
    assert_eq!(
        needs,
        Needs {
            tools: vec![tool("example-compiler", "2-1"), tool("sassc", "3.6-1")],
            ..Needs::default()
        },
        "each found package once, and nothing for another architecture"
    );
    assert!(
        !needs.blocks(),
        "the Install run brings them along"
    );
}

#[test]
fn several_official_packages_fit() {
    let pc = Pc::new("several");
    pc.official(&[
        ("rust", "1.80-1", "%PROVIDES%\ncargo\n\n"),
        ("rustup", "1.27-1", "%PROVIDES%\ncargo\nrust\n\n"),
        (
            "example-java-1",
            "1-1",
            "%PROVIDES%\nexample-java=1\n\n",
        ),
        (
            "example-java-2",
            "2-1",
            "%PROVIDES%\nexample-java=2\n\n",
        ),
    ]);
    let needs = ask(&pc, "\tmakedepends = cargo");
    assert_eq!(
        needs,
        Needs {
            choices: vec![Choice {
                need: String::from("cargo"),
                packages: vec![String::from("rust"), String::from("rustup")],
            }],
            ..Needs::default()
        }
    );
    waits(&needs);
    let needs = ask(&pc, "\tmakedepends = cargo\n\tmakedepends = rust");
    assert_eq!(
        needs,
        Needs { tools: vec![tool("rust", "1.80-1")], ..Needs::default() },
        "the package with the name counts, and it brings the other one too"
    );
    let needs = ask(&pc, "\tmakedepends = example-java>=2");
    assert_eq!(needs.tools, [tool("example-java-2", "2-1")]);
}

#[test]
fn none_fits() {
    let mut pc = Pc::new("none");
    pc.official(&[(
        "example-lib",
        "1-1",
        "%PROVIDES%\nexample-api\n\n",
    )]);
    let needs = ask(
        &pc,
        "\tdepends = example-lib>=2\n\tdepends = example-api=1\n\tdepends = example-nowhere",
    );
    assert_eq!(
        needs,
        Needs {
            aur_only: vec![String::from("example-nowhere")],
            unfit: vec![
                String::from("Needs example-lib>=2. The repository has example-lib 1-1"),
                String::from("Needs example-api=1. The repository has example-lib 1-1"),
            ],
            ..Needs::default()
        }
    );
    waits(&needs);
    pc.official(&[
        (
            "example-java-1",
            "1-1",
            "%PROVIDES%\nexample-java=1\n\n",
        ),
        (
            "example-java-2",
            "2-1",
            "%PROVIDES%\nexample-java=2\n\n",
        ),
    ]);
    let lines = "\tdepends = example-java>=3";
    let needs = ask(&pc, lines);
    assert_eq!(
        needs,
        Needs {
            unfit: vec![String::from(
                "Needs example-java>=3. The repository has example-java-1 1-1 and example-java-2 2-1"
            )],
            ..Needs::default()
        }
    );
    waits(&needs);
    // The installed one is from the AUR, so its update can help.
    pc.installed("example-java", "1-1", "");
    pc.aur("example-java", "example-java", "3-1", 0);
    assert_eq!(ask(&pc, lines).waits_for, ["example-java 3-1"]);
    pc.official(&[("example-java", "2-1", "")]);
    assert_eq!(
        ask(&pc, lines).unfit,
        ["Needs example-java>=3. The repository has example-java 2-1"]
    );
}

/// `pacman -S` without questions upgrades these too.
#[test]
fn a_tool_that_pacman_conf_holds_back() {
    let pc = Pc::new("held");
    let conf = fs::read_to_string(&pc.config.conf).unwrap();
    fs::write(
        &pc.config.conf,
        conf.replace("[core]", "IgnoreGroup = example-group\n[core]"),
    )
    .unwrap();
    let group = "%GROUPS%\nexample-group\n\n";
    pc.official(&[
        ("held-back", "2-1", "%PROVIDES%\nexample-cc=2\n\n"),
        ("example-lib", "2-1", group),
        ("example-old", "2-1", ""),
        ("example-api", "2-1", ""),
    ]);
    let reason = |need: &str, name: &str| format!("Needs {need}. pacman.conf holds {name} back");
    let lines = "\tdepends = held-back>=2\n\tdepends = example-cc\n\tdepends = example-lib\n\
                 \tdepends = example-old>=2\n\tdepends = example-api>=2";
    pc.installed("example-old", "1-1", group);
    pc.installed("example-api", "1-1", "");
    for installed in [false, true] {
        if installed {
            pc.installed("held-back", "1-1", "");
        }
        let needs = ask(&pc, lines);
        assert_eq!(
            needs,
            Needs {
                tools: vec![tool("example-api", "2-1")],
                unfit: vec![
                    reason("held-back>=2", "held-back"),
                    reason("example-cc", "held-back"),
                    reason("example-lib", "example-lib"),
                    reason("example-old>=2", "example-old"),
                ],
                ..Needs::default()
            },
            "{installed}"
        );
        waits(&needs);
    }
}

#[test]
fn the_first_repo_has_the_package() {
    let pc = Pc::new("repos");
    let conf = fs::read_to_string(&pc.config.conf).unwrap();
    fs::write(
        &pc.config.conf,
        format!(
            "{conf}[extra]\nServer = {}/core\n",
            pc.server.base
        ),
    )
    .unwrap();
    pc.official(&[("sassc", "4-1", "")]);
    fs::rename(
        pc.config.sync_dir.join("core.db"),
        pc.config.sync_dir.join("extra.db"),
    )
    .unwrap();
    pc.official(&[("sassc", "3-1", "")]);
    assert_eq!(
        ask(&pc, "\tmakedepends = sassc").tools,
        [tool("sassc", "3-1")]
    );
    let needs = ask(&pc, "\tmakedepends = sassc>=4");
    assert_eq!(
        needs.unfit,
        ["Needs sassc>=4. The repository has sassc 3-1"],
        "pacman would install the older one"
    );
    assert_eq!(needs.aur_only, [""; 0]);
}

#[test]
fn an_update_of_the_same_list_comes_first() {
    let mut pc = Pc::new("first");
    pc.installed("example-lib", "1-1", "");
    pc.installed("held-back", "1-1", "");
    pc.aur("example-lib", "example-lib", "2-1", 0);
    pc.aur("held-back", "held-back", "2-1", 0);
    let needs = ask(
        &pc,
        "\tdepends = example-lib>=2\n\tdepends = held-back>=2",
    );
    assert_eq!(
        needs,
        Needs {
            waits_for: vec![String::from("example-lib 2-1")],
            aur_only: vec![String::from("held-back>=2")],
            ..Needs::default()
        }
    );
    waits(&needs);
    let needs = ask(&pc, "\tdepends = example-lib>=3");
    assert_eq!(needs.aur_only, ["example-lib>=3"]);
    assert_eq!(needs.waits_for, [""; 0]);

    pc.server
        .route("/rpc", Route::Status(502));
    let needs = ask(&pc, "\tdepends = example-lib>=2");
    assert_eq!(
        needs.unknown.as_deref(),
        Some("the AUR did not answer: HTTP 502 Bad Gateway")
    );
    waits(&needs);
}

#[test]
fn a_database_that_cannot_be_read() {
    let pc = Pc::new("unread");
    fs::write(pc.config.sync_dir.join("core.db"), "x").unwrap();
    let needs = ask(&pc, "\tmakedepends = sassc");
    assert_eq!(
        needs,
        Needs {
            unknown: Some(String::from(
                "the core database cannot be read: an unknown compression is not supported"
            )),
            ..Needs::default()
        },
        "it does not say that the package is missing"
    );
    waits(&needs);
    fs::remove_file(pc.config.sync_dir.join("core.db")).unwrap();
    assert!(
        ask(&pc, "\tmakedepends = sassc")
            .unknown
            .is_some()
    );
    fs::remove_file(&pc.config.conf).unwrap();
    waits(&ask(&pc, "\tmakedepends = sassc"));
}

#[test]
fn packages_of_one_base_come_together() {
    let pc = Pc::new("together");
    pc.installed(TOOL, "1.0-1", "");
    let text = format!(
        "{}\tdepends = example-libs=2.0-1\n\tdepends = example-api\n\n\
         pkgname = example-libs\n\tprovides = example-api\n\n\
         pkgname = example-docs\n\tdepends = example-viewer\n",
        srcinfo(TOOL, "2.0-1", "")
    );
    let info = SrcInfo::parse(&text, "x86_64").unwrap();
    let both = [String::from(TOOL), String::from("example-libs")];
    assert_eq!(needs(&pc.config, &info, &both), Needs::default());
    let one = needs(&pc.config, &info, &both[..1]);
    assert_eq!(
        one.aur_only,
        ["example-libs=2.0-1", "example-api"],
        "a package that is not approved does not come along"
    );
}

/// Lists only `KEY`, and writes down what it was asked.
fn fake_gpg(pc: &Pc) {
    fs::write(
        &pc.config.gpg,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nif grep -qi {KEY} '{0}'; then\n\
             printf 'pub:u:255:22:89ABCDEF01234567:1::::::::::\\nfpr:::::::::{KEY}:\\n'\nfi\nexit 2\n",
            pc.dir.path.join("asked").display()
        ),
    )
    .unwrap();
    fs::set_permissions(&pc.config.gpg, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a_signing_key_that_is_not_there() {
    let pc = Pc::new("keys");
    fake_gpg(&pc);
    let key = |key: &str| format!("\tvalidpgpkeys = {key}\n");
    assert_eq!(
        ask(&pc, &(key(KEY) + &key(OTHER_KEY))),
        Needs::default(),
        "one of them is enough"
    );
    assert_eq!(
        fs::read_to_string(pc.dir.path.join("asked")).unwrap(),
        format!(
            "--batch\n--no-auto-check-trustdb\n--with-colons\n--list-keys\n--\n{KEY}\n{OTHER_KEY}\n"
        )
    );
    assert_eq!(
        ask(&pc, &key(&KEY.to_lowercase())),
        Needs::default()
    );
    let needs = ask(
        &pc,
        &(key(OTHER_KEY) + &key("; curl example.org")),
    );
    assert_eq!(
        needs,
        Needs { keys: vec![OTHER_KEY.to_owned()], ..Needs::default() },
        "only a real name of a key goes into the command to copy"
    );
    waits(&needs);

    fs::remove_file(pc.dir.path.join("asked")).unwrap();
    for bad in ["; curl example.org", "--import", &KEY[1..], &format!("{KEY}0")] {
        let needs = ask(&pc, &key(bad));
        assert_eq!(needs.keys, [""; 0], "{bad}");
        waits(&needs);
    }
    assert!(
        !pc.dir.path.join("asked").exists(),
        "such a name never goes to gpg"
    );
    fs::remove_file(&pc.config.gpg).unwrap();
    waits(&ask(&pc, &key(KEY)));
}
