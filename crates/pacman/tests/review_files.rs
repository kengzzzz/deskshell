//! The files of a package: the archive, its limits, the digest and the folders.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;

use common::{Entry, TempDir, entries_tar, folder, gzip, plain};
use deskshell_pacman::review::{File, Files, SrcInfo};
use tar::EntryType;

/// Made by the real `git archive --prefix=example-tool/ --format=tar.gz`.
const SNAPSHOT: &[u8] = include_bytes!("fixtures/example-tool.tar.gz");

fn unpack(entries: &[Entry<'_>]) -> Result<Files, String> {
    Files::unpack("example-tool", &gzip(&entries_tar(entries)))
        .map_err(|refused| refused.to_string())
}

#[track_caller]
fn refused(entries: &[Entry<'_>], reason: &str) {
    assert_eq!(unpack(entries).unwrap_err(), reason);
}

fn names(files: &Files) -> Vec<(&str, bool)> {
    files
        .iter()
        .map(|(name, file)| (name, file.exec))
        .collect()
}

#[test]
fn a_real_git_archive() {
    let files = Files::unpack("example-tool", SNAPSHOT).unwrap();
    assert_eq!(
        names(&files),
        [
            (".SRCINFO", false),
            ("PKGBUILD", false),
            ("example-tool.install", false),
            ("patches/fix.patch", false),
            ("run.sh", true),
        ],
        "the global header of git is no file"
    );
    assert_eq!(
        files
            .get("patches/fix.patch")
            .unwrap()
            .bytes,
        b"--- a/x\n+++ b/x\n"
    );
    assert_eq!(files.get("pax_global_header"), None);
    let info = SrcInfo::of(&files, "x86_64").unwrap();
    assert_eq!(info.version, "1.2-1");
    assert_eq!(
        info.packages[0].install.as_deref(),
        Some("example-tool.install")
    );
}

#[test]
fn odd_entries_are_refused() {
    let good = plain("example-tool/PKGBUILD", b"x");
    assert!(unpack(&[folder("example-tool/"), good]).is_ok());

    let file = |name| plain(name, b"x");
    refused(
        &[file("/etc/example")],
        "/etc/example is outside of the folder example-tool",
    );
    refused(
        &[file("other/PKGBUILD")],
        "other/PKGBUILD is outside of the folder example-tool",
    );
    refused(
        &[file("example-tool-2/PKGBUILD")],
        "example-tool-2/PKGBUILD is outside of the folder example-tool",
    );
    refused(
        &[file("example-tool")],
        "example-tool is outside of the folder example-tool",
    );
    refused(
        &[file("example-tool/../x")],
        "../x is not a usable file name",
    );
    refused(
        &[folder("example-tool/a/../b/")],
        "a/../b is not a usable file name",
    );
    refused(
        &[file("example-tool/a//b")],
        "a//b is not a usable file name",
    );
    refused(
        &[file("example-tool/./a")],
        "./a is not a usable file name",
    );
    refused(
        &[file("example-tool//etc/x")],
        "/etc/x is not a usable file name",
    );
    refused(
        &[file("example-tool/a/")],
        "a/ is not a usable file name",
    );
    refused(
        &[file("example-tool/a"), file("example-tool/a")],
        "a is in it twice",
    );
    refused(
        &[folder("example-tool/a/"), folder("example-tool/a/")],
        "a is in it twice",
    );
    refused(
        &[folder("example-tool/a/"), file("example-tool/a")],
        "a is in it twice",
    );
    refused(
        &[file("example-tool/a"), file("example-tool/a/b")],
        "a/b is in it twice",
    );
    refused(
        &[file("example-tool/a/b"), file("example-tool/a")],
        "a is in it twice",
    );
    refused(
        &[folder("example-tool/")],
        "The archive has no files",
    );
    for kind in [
        EntryType::Symlink,
        EntryType::Link,
        EntryType::Fifo,
        EntryType::Char,
        EntryType::Block,
        EntryType::Continuous,
        EntryType::new(b'Z'),
    ] {
        refused(
            &[Entry { kind, name: "example-tool/a", mode: 0o644, bytes: b"" }],
            "a is a link or a special file",
        );
    }
    refused(
        &[file("example-tool/a\u{202e}b/../c")],
        "aU+202Eb/../c is not a usable file name",
    );
}

#[test]
fn a_file_beside_a_folder_with_a_longer_name() {
    let files = unpack(&[
        plain("example-tool/a/x", b""),
        plain("example-tool/a.b", b""),
        plain("example-tool/ab", b""),
    ])
    .unwrap();
    assert_eq!(
        names(&files),
        [("a.b", false), ("a/x", false), ("ab", false)]
    );
}

#[test]
fn the_limits() {
    let many: Vec<String> = (0..201)
        .map(|n| format!("example-tool/{n}"))
        .collect();
    let entries: Vec<Entry<'_>> = many
        .iter()
        .map(|name| plain(name, b"x"))
        .collect();
    assert_eq!(
        unpack(&entries[..200])
            .unwrap()
            .iter()
            .count(),
        200
    );
    refused(&entries, "It has more than 200 files");

    let full = vec![b'a'; 4 << 20];
    let half = &full[..2 << 20];
    assert!(unpack(&[plain("example-tool/a", &full)]).is_ok());
    assert!(
        unpack(&[plain("example-tool/a", half), plain("example-tool/b", half)]).is_ok(),
        "the headers do not count"
    );
    refused(
        &[
            plain("example-tool/a", half),
            plain("example-tool/b", half),
            plain("example-tool/c", b"x"),
        ],
        "The files are larger than 4 MiB",
    );
    let folders: Vec<String> = (0..12_000)
        .map(|n| format!("example-tool/{n}/"))
        .collect();
    let entries: Vec<Entry<'_>> = folders
        .iter()
        .map(|name| folder(name))
        .collect();
    refused(
        &entries,
        "The archive cannot be read: more than 5120 KiB unpacked",
    );

    // Trailing bytes that gzip skips over bring the archive to the limit.
    let tar = entries_tar(&[plain("example-tool/a", b"x")]);
    let mut stored = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::none());
    std::io::Write::write_all(&mut stored, &tar).unwrap();
    std::io::Write::write_all(&mut stored, &vec![0; (1 << 20) - 4096]).unwrap();
    let archive = stored.finish().unwrap();
    assert!(archive.len() <= 1 << 20);
    assert!(Files::unpack("example-tool", &archive).is_ok());
    let mut over = archive;
    over.resize((1 << 20) + 1, 0);
    assert_eq!(
        Files::unpack("example-tool", &over)
            .unwrap_err()
            .to_string(),
        "The archive is larger than 1 MiB"
    );
}

#[test]
fn a_damaged_archive_is_refused() {
    let damaged = |archive: &[u8]| {
        let reason = Files::unpack("example-tool", archive)
            .unwrap_err()
            .to_string();
        assert!(
            reason.starts_with("The archive cannot be read: "),
            "{reason}"
        );
    };
    damaged(b"<html>");
    damaged(b"");
    damaged(&SNAPSHOT[..SNAPSHOT.len() / 2]);
    damaged(&SNAPSHOT[..SNAPSHOT.len() - 4]);
    let mut bad = SNAPSHOT.to_vec();
    let at = bad.len() - 8;
    bad[at] ^= 0xff;
    damaged(&bad);
    let mut tar = entries_tar(&[plain("example-tool/a", &[b'a'; 2000])]);
    tar.truncate(1000);
    damaged(&gzip(&tar));
}

#[test]
fn the_digest_covers_path_mode_length_and_content() {
    let files = |entries: &[(&str, bool, &str)]| {
        let mut files = Files::default();
        for (name, exec, text) in entries {
            files
                .add(
                    name,
                    File { exec: *exec, bytes: text.as_bytes().to_vec() },
                )
                .unwrap();
        }
        files
    };
    let base = files(&[("a", false, "xy"), ("b", false, "z")]);
    assert_eq!(
        base.digest(),
        files(&[("b", false, "z"), ("a", false, "xy")]).digest(),
        "the order of the archive does not matter"
    );
    for other in [
        files(&[("a", true, "xy"), ("b", false, "z")]),
        files(&[("a", false, "xz"), ("b", false, "z")]),
        files(&[("a", false, "x"), ("b", false, "yz")]),
        files(&[("c", false, "xy"), ("b", false, "z")]),
        files(&[("a", false, "xy")]),
        files(&[("a", false, "xy"), ("b", false, "z"), ("c", false, "")]),
    ] {
        assert_ne!(base.digest(), other.digest(), "{other:?}");
    }
    assert_eq!(
        files(&[("a", true, "xy")])
            .digest()
            .to_string(),
        // printf 'a\0\1\2\0\0\0\0\0\0\0xy' | sha256sum
        "5b5b0b9add4f3b4b7cfab819602cc4e114a4e5b3b4f7bba46c1c7c43e92421dc",
    );
}

#[test]
fn a_folder_keeps_the_files_and_their_modes() {
    let dir = TempDir::new("folder");
    let files = Files::unpack("example-tool", SNAPSHOT).unwrap();
    let pkg = dir.path.join("pkg");
    files.write_dir(&pkg).unwrap();
    let mode = |name: &str| {
        fs::metadata(pkg.join(name))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(mode("PKGBUILD"), 0o644);
    assert_eq!(mode("run.sh"), 0o755);
    assert_eq!(mode("patches"), 0o755);
    let back = Files::read_dir(&pkg).unwrap();
    assert_eq!(back, files);
    assert_eq!(back.digest(), files.digest());
    assert!(
        files.write_dir(&pkg).is_err(),
        "the folder must be new"
    );

    fs::set_permissions(
        pkg.join("PKGBUILD"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert_ne!(
        Files::read_dir(&pkg).unwrap().digest(),
        files.digest()
    );
    std::os::unix::fs::symlink("PKGBUILD", pkg.join("link")).unwrap();
    assert_eq!(
        Files::read_dir(&pkg)
            .unwrap_err()
            .to_string(),
        "link is a link or a special file"
    );
}

#[test]
fn text_is_utf8_without_nul() {
    let text = |bytes: &[u8]| {
        File { exec: false, bytes: bytes.to_vec() }
            .text()
            .is_some()
    };
    assert!(text(b""));
    assert!(text("é\u{202e}\r\n".as_bytes()));
    assert!(!text(b"a\0b"));
    assert!(!text(b"\x89PNG"));
}
