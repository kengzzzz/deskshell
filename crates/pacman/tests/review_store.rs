//! The approvals and the results of a build on the disk.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use common::{TempDir, local};
use deskshell_pacman::review::{
    Approval, Digest, Failure, File, Files, Ready, ReadyBase, ReadyPackage, Store, stamp,
    valid_name,
};

fn files(text: &str) -> Files {
    let mut files = Files::default();
    files
        .add(
            "PKGBUILD",
            File { exec: false, bytes: text.as_bytes().to_vec() },
        )
        .unwrap();
    files
        .add(
            "sub/run.sh",
            File { exec: true, bytes: b"x".to_vec() },
        )
        .unwrap();
    files
}

fn approval(base: &str, files: &Files) -> Approval {
    Approval {
        base: base.to_owned(),
        digest: files.digest(),
        version: String::from("1.2-1"),
        packages: vec![base.to_owned()],
        maintainer: Some(String::from("example")),
        last_modified: 100,
        time: 200,
    }
}

fn folders(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_type().unwrap().is_dir())
        .map(|entry| entry.file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777
}

#[test]
fn an_approval_comes_back_after_a_new_start() {
    let dir = TempDir::new("approve");
    let root = dir.path.join("state/aur");
    let store = Store::new(root.clone());
    assert_eq!(store.approval("example-tool"), None);
    assert_eq!(store.approvals(), []);
    let first = files("one");
    let approved = approval("example-tool", &first);
    store
        .approve(&approved, &first)
        .unwrap();

    let store = Store::new(root.clone());
    assert_eq!(
        store.approval("example-tool"),
        Some(approved.clone())
    );
    assert_eq!(
        store
            .files("example-tool", &approved.digest)
            .unwrap(),
        first
    );
    let base = root.join("example-tool");
    let own = base.join(approved.digest.to_string());
    assert_eq!(mode(&root), 0o700);
    assert_eq!(mode(&base), 0o700);
    assert_eq!(mode(&own), 0o700);
    assert_eq!(mode(&own.join("sub")), 0o700);
    assert_eq!(mode(&own.join("PKGBUILD")), 0o600);
    assert_eq!(mode(&own.join("sub/run.sh")), 0o700);
    assert_eq!(mode(&base.join("approval.json")), 0o600);

    let second = files("two");
    let newer = approval("example-tool", &second);
    store.approve(&newer, &second).unwrap();
    assert_eq!(
        folders(&base),
        [newer.digest.to_string()],
        "the older files are removed"
    );
    assert!(
        store
            .files("example-tool", &approved.digest)
            .is_err()
    );
    let other = approval("another-tool", &first);
    store.approve(&other, &first).unwrap();
    assert_eq!(store.approvals(), [other, newer]);
}

#[test]
fn a_folder_that_others_can_read_becomes_private() {
    let dir = TempDir::new("private");
    let root = dir.path.join("aur");
    let base = root.join("example-tool");
    fs::create_dir_all(&base).unwrap();
    let store = Store::new(root.clone());
    let files = files("one");
    let approved = approval("example-tool", &files);
    let calls: [(&str, &dyn Fn()); 2] = [
        ("approve", &|| {
            store
                .approve(&approved, &files)
                .unwrap()
        }),
        ("installed", &|| {
            store
                .set_installed("example-tool", &approved.digest)
                .unwrap();
        }),
    ];
    for (name, call) in calls {
        for folder in [&dir.path, &root, &base] {
            fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
        }
        call();
        assert_eq!(mode(&root), 0o700, "{name}");
        assert_eq!(mode(&base), 0o700, "{name}");
        assert_eq!(
            mode(&dir.path),
            0o755,
            "{name}: not a folder of the store"
        );
    }
}

#[test]
fn a_crash_leaves_the_old_approval_or_the_new_one() {
    let dir = TempDir::new("crash");
    let store = Store::new(dir.path.clone());
    let first = files("one");
    let old = approval("example-tool", &first);
    store.approve(&old, &first).unwrap();

    // The files are there and the approval is not.
    let second = files("two");
    let new = approval("example-tool", &second);
    let base = dir.path.join("example-tool");
    second
        .write_dir(&base.join(new.digest.to_string()))
        .unwrap();
    second
        .write_dir(&base.join(".half"))
        .unwrap();
    fs::remove_file(base.join(".half/PKGBUILD")).unwrap();
    fs::write(base.join(".approval.json.1"), "{\"ba").unwrap();
    assert_eq!(store.approval("example-tool"), Some(old.clone()));
    assert_eq!(
        store
            .files("example-tool", &old.digest)
            .unwrap(),
        first
    );

    store.approve(&new, &second).unwrap();
    assert_eq!(store.approval("example-tool"), Some(new.clone()));
    assert_eq!(folders(&base), [new.digest.to_string()]);

    // Half a folder under the right name is written again.
    fs::remove_file(
        base.join(new.digest.to_string())
            .join("PKGBUILD"),
    )
    .unwrap();
    assert!(
        store
            .files("example-tool", &new.digest)
            .is_err()
    );
    store.approve(&new, &second).unwrap();
    assert_eq!(
        store
            .files("example-tool", &new.digest)
            .unwrap(),
        second
    );
}

#[test]
fn changed_files_are_an_error() {
    let dir = TempDir::new("changed");
    let store = Store::new(dir.path.clone());
    let first = files("one");
    let approved = approval("example-tool", &first);
    store
        .approve(&approved, &first)
        .unwrap();
    let own = dir
        .path
        .join("example-tool")
        .join(approved.digest.to_string());
    fs::write(own.join("PKGBUILD"), "two").unwrap();
    assert_eq!(
        store
            .files("example-tool", &approved.digest)
            .unwrap_err()
            .to_string(),
        "the approved files of example-tool have changed"
    );
    fs::write(own.join("PKGBUILD"), "one").unwrap();
    fs::write(own.join("extra"), "").unwrap();
    assert!(
        store
            .files("example-tool", &approved.digest)
            .is_err()
    );

    let text = fs::read_to_string(
        dir.path
            .join("example-tool/approval.json"),
    )
    .unwrap();
    fs::create_dir(dir.path.join("another-tool")).unwrap();
    fs::write(
        dir.path
            .join("another-tool/approval.json"),
        text,
    )
    .unwrap();
    assert_eq!(
        store.approval("another-tool"),
        None,
        "an approval belongs to its own base"
    );
    fs::write(
        dir.path
            .join("example-tool/approval.json"),
        "{",
    )
    .unwrap();
    assert_eq!(store.approval("example-tool"), None);
}

#[test]
fn an_approval_that_cannot_be_right_is_refused() {
    let dir = TempDir::new("wrong");
    let store = Store::new(dir.path.join("aur"));
    let first = files("one");
    assert!(
        store
            .approve(&approval("example-tool", &files("two")), &first)
            .is_err(),
        "another digest"
    );
    let mut binary = files("one");
    binary
        .add(
            "icon.png",
            File { exec: false, bytes: b"\x89PNG\0".to_vec() },
        )
        .unwrap();
    assert!(
        store
            .approve(&approval("example-tool", &binary), &binary)
            .is_err(),
        "nobody saw that file"
    );
    for base in ["", ".", "..", "../x", "a/b", "/etc", "-x", ".x", "a b", "a\n"] {
        assert!(!valid_name(base), "{base}");
        assert!(
            store
                .approve(&approval(base, &first), &first)
                .is_err(),
            "{base}"
        );
        assert!(
            store
                .set_installed(base, &first.digest())
                .is_err()
        );
        assert!(store.take_back(base, kept).is_err());
        assert_eq!(store.approval(base), None);
    }
    assert!(valid_name("lib32-example_tool+2.0@x-git"));
    assert!(!dir.path.join("aur").exists());
    assert!(!dir.path.join("x").exists());
}

/// The installed packages are still the ones of the record.
fn kept(_: &Approval) -> std::io::Result<bool> {
    Ok(false)
}

#[test]
fn an_approval_is_taken_back_until_it_is_installed() {
    let dir = TempDir::new("back");
    let store = Store::new(dir.path.clone());
    let first = files("one");
    let approved = approval("example-tool", &first);
    store
        .approve(&approved, &first)
        .unwrap();
    store
        .take_back("example-tool", kept)
        .unwrap();
    assert_eq!(store.approval("example-tool"), None);
    assert!(folders(&dir.path.join("example-tool")).is_empty());
    store
        .take_back("example-tool", kept)
        .unwrap();
    store
        .take_back("never-there", kept)
        .unwrap();

    store
        .approve(&approved, &first)
        .unwrap();
    store
        .set_installed("example-tool", &approved.digest)
        .unwrap();
    assert!(
        store
            .take_back("example-tool", kept)
            .is_err()
    );
    assert_eq!(store.approval("example-tool"), Some(approved));
}

#[test]
fn the_installed_approval_comes_back() {
    let dir = TempDir::new("again");
    let store = Store::new(dir.path.clone());
    let base = dir.path.join("example-tool");
    let [one, two, three] = ["one", "two", "three"].map(files);
    let first = Approval {
        version: String::from("1.1-1"),
        maintainer: Some(String::from("before")),
        last_modified: 50,
        ..approval("example-tool", &one)
    };
    store.approve(&first, &one).unwrap();
    store
        .set_installed("example-tool", &first.digest)
        .unwrap();
    for files in [&two, &three] {
        store
            .approve(&approval("example-tool", files), files)
            .unwrap();
        let mut named = [first.digest, files.digest()].map(|digest| digest.to_string());
        named.sort();
        assert_eq!(folders(&base), named);
        assert_eq!(
            store.installed("example-tool"),
            Some(first.digest)
        );
    }

    store
        .take_back("example-tool", kept)
        .unwrap();
    assert_eq!(
        store.approval("example-tool"),
        Some(first.clone())
    );
    assert_eq!(
        store
            .files("example-tool", &first.digest)
            .unwrap(),
        one
    );
    assert_eq!(folders(&base), [first.digest.to_string()]);
    assert!(
        store
            .take_back("example-tool", kept)
            .is_err(),
        "it is installed"
    );

    let second = approval("example-tool", &two);
    store.approve(&second, &two).unwrap();
    store
        .set_installed("example-tool", &second.digest)
        .unwrap();
    assert_eq!(
        store.installed("example-tool"),
        Some(second.digest)
    );
    assert_eq!(
        folders(&base),
        [second.digest.to_string()],
        "nothing names the first files any more"
    );
}

#[test]
fn an_approval_of_packages_that_are_gone_is_taken_back() {
    let dir = TempDir::new("gone");
    let store = Store::new(dir.path.clone());
    let one = files("one");
    let approved = approval("example-tool", &one);
    store.approve(&approved, &one).unwrap();
    store
        .set_installed("example-tool", &approved.digest)
        .unwrap();
    let unread = |_: &Approval| Err(std::io::Error::other("no packages"));
    assert!(
        store
            .take_back("example-tool", unread)
            .is_err()
    );
    assert_eq!(
        store.approval("example-tool"),
        Some(approved.clone())
    );
    store
        .take_back("example-tool", |approval| {
            assert_eq!(*approval, approved);
            Ok(true)
        })
        .unwrap();
    assert_eq!(store.approval("example-tool"), None);
    assert_eq!(store.installed("example-tool"), None);
    assert!(folders(&dir.path.join("example-tool")).is_empty());
}

/// The end of a second install of the same files looks like the end of the first.
#[test]
fn a_record_that_an_install_writes_meanwhile_stays() {
    let dir = TempDir::new("meanwhile");
    let store = Store::new(dir.path.clone());
    let one = files("one");
    let approved = approval("example-tool", &one);
    store.approve(&approved, &one).unwrap();
    let installs = || {
        store
            .set_installed("example-tool", &approved.digest)
            .unwrap();
    };
    installs();
    std::thread::scope(|scope| {
        store
            .take_back("example-tool", |_| {
                let install = scope.spawn(installs);
                std::thread::sleep(std::time::Duration::from_millis(30));
                assert!(!install.is_finished());
                Ok(true)
            })
            .unwrap();
    });
    assert_eq!(
        store.installed("example-tool"),
        Some(approved.digest)
    );
}

/// The approval changed while pacman ran, so the installed files are gone.
#[test]
fn an_installed_digest_without_its_approval() {
    let dir = TempDir::new("raced");
    let store = Store::new(dir.path.clone());
    let base = dir.path.join("example-tool");
    let [one, two] = ["one", "two"].map(files);
    let second = approval("example-tool", &two);
    store.approve(&second, &two).unwrap();
    store
        .set_installed("example-tool", &one.digest())
        .unwrap();
    assert_eq!(
        store.installed("example-tool"),
        Some(one.digest())
    );
    assert_eq!(
        store.approval("example-tool"),
        Some(second.clone())
    );
    assert_eq!(folders(&base), [second.digest.to_string()]);
    store
        .take_back("example-tool", kept)
        .unwrap();
    assert_eq!(store.approval("example-tool"), None);
    assert!(folders(&base).is_empty());

    store
        .approve(&approval("example-tool", &one), &one)
        .unwrap();
    store
        .set_installed("example-tool", &one.digest())
        .unwrap();
    store.approve(&second, &two).unwrap();
    fs::remove_dir_all(base.join(one.digest().to_string())).unwrap();
    store
        .take_back("example-tool", kept)
        .unwrap();
    assert_eq!(
        store.approval("example-tool"),
        None,
        "an approval without its files cannot come back"
    );
}

/// The shell and the update runner are two processes, so the lock is on the folder.
#[test]
fn a_change_waits_for_another_process() {
    let dir = TempDir::new("lock");
    let store = Store::new(dir.path.clone());
    let one = files("one");
    let approved = approval("example-tool", &one);
    let result = ready(&[("example-tool", one.digest())]);
    let changes: [&(dyn Fn() -> std::io::Result<()> + Sync); 6] = [
        &|| store.approve(&approved, &one),
        &|| store.seen("example-tool", 500),
        &|| store.write_ready(&result),
        &|| store.take_back("example-tool", kept),
        &|| store.drop_ready(),
        &|| store.set_installed("example-tool", &one.digest()),
    ];
    for (at, change) in changes.into_iter().enumerate() {
        let other = fs::File::open(&dir.path).unwrap();
        other.lock().unwrap();
        std::thread::scope(|scope| {
            let waits = scope.spawn(change);
            std::thread::sleep(std::time::Duration::from_millis(30));
            assert!(!waits.is_finished(), "change {at}");
            other.unlock().unwrap();
            waits.join().unwrap().unwrap();
        });
    }
}

fn ready(bases: &[(&str, Digest)]) -> Ready {
    Ready {
        stamp: String::from("1.2"),
        bases: bases
            .iter()
            .map(|(base, digest)| ReadyBase {
                base: (*base).to_owned(),
                digest: *digest,
                packages: vec![ReadyPackage {
                    name: (*base).to_owned(),
                    old: String::from("1-1"),
                    version: String::from("2-1"),
                    file: Path::new("/made-up").join(base),
                    sha256: Digest::of(base.as_bytes()),
                }],
            })
            .collect(),
    }
}

#[test]
fn another_approval_takes_only_its_base_out_of_the_result() {
    let dir = TempDir::new("cut");
    let store = Store::new(dir.path.clone());
    let path = dir.path.join("ready.json");
    let [one, two] = ["one", "two"].map(files);
    let approve = |base: &str, files: &Files| {
        store
            .approve(&approval(base, files), files)
            .unwrap();
    };
    let whole = [("example-a", one.digest()), ("example-b", one.digest())];
    for (base, _) in whole {
        approve(base, &one);
    }
    // Written by hand, so writing it again would change its bytes.
    let spaced = serde_json::to_string_pretty(&ready(&whole)).unwrap();
    fs::write(&path, &spaced).unwrap();
    approve("example-a", &one);
    approve("example-c", &one);
    store
        .take_back("example-c", kept)
        .unwrap();
    store
        .take_back("never-there", kept)
        .unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        spaced,
        "nothing of it changed"
    );

    approve("example-a", &two);
    assert_eq!(store.ready(), Some(ready(&whole[1..])));
    assert_eq!(mode(&path), 0o600);
    store
        .take_back("example-b", kept)
        .unwrap();
    assert!(!path.exists(), "no base is left");

    store
        .write_ready(&ready(&whole))
        .unwrap();
    store
        .take_back("example-a", kept)
        .unwrap();
    assert_eq!(store.ready(), Some(ready(&whole[1..])));

    approve("example-b", &one);
    store
        .set_installed("example-b", &one.digest())
        .unwrap();
    assert!(
        store
            .take_back("example-b", kept)
            .is_err()
    );
    assert_eq!(
        store.ready(),
        Some(ready(&whole[1..])),
        "a refused step changes nothing"
    );
}

#[test]
fn the_date_only_moves_forward() {
    let dir = TempDir::new("seen");
    let store = Store::new(dir.path.clone());
    store.seen("example-tool", 5).unwrap();
    assert_eq!(store.approval("example-tool"), None);
    let first = files("one");
    let approved = approval("example-tool", &first);
    store
        .approve(&approved, &first)
        .unwrap();
    store.seen("example-tool", 50).unwrap();
    assert_eq!(
        store.approval("example-tool"),
        Some(approved.clone())
    );
    store.seen("example-tool", 150).unwrap();
    assert_eq!(
        store.approval("example-tool"),
        Some(Approval { last_modified: 150, ..approved.clone() })
    );
    assert_eq!(
        store
            .files("example-tool", &approved.digest)
            .unwrap(),
        first
    );
}

#[test]
fn a_failure_ends_with_another_approval() {
    let dir = TempDir::new("failed");
    let store = Store::new(dir.path.clone());
    let (first, second) = (files("one"), files("two"));
    let failure = Failure { digest: first.digest(), error: String::from("no compiler") };
    store
        .approve(&approval("example-tool", &first), &first)
        .unwrap();
    store
        .set_failed("example-tool", &failure)
        .unwrap();
    store
        .approve(&approval("example-tool", &first), &first)
        .unwrap();
    assert_eq!(
        store.failed("example-tool"),
        Some(failure.clone())
    );
    store
        .approve(&approval("example-tool", &second), &second)
        .unwrap();
    assert_eq!(store.failed("example-tool"), None);

    store
        .set_failed("example-tool", &failure)
        .unwrap();
    store
        .clear_failed("example-tool")
        .unwrap();
    store
        .clear_failed("example-tool")
        .unwrap();
    assert_eq!(store.failed("example-tool"), None);
}

#[test]
fn the_id_of_a_result_is_the_digest_of_its_file() {
    let dir = TempDir::new("ready");
    let store = Store::new(dir.path.join("aur"));
    assert_eq!(store.ready(), None);
    let ready = Ready {
        stamp: String::from("1.2"),
        bases: vec![ReadyBase {
            base: String::from("example-tool"),
            digest: Digest::of(b"files"),
            packages: vec![ReadyPackage {
                name: String::from("example-tool"),
                old: String::from("1-1"),
                version: String::from("2-1"),
                file: dir
                    .path
                    .join("example-tool.pkg.tar.zst"),
                sha256: Digest::of(b"package"),
            }],
        }],
    };
    store.write_ready(&ready).unwrap();
    let path = dir.path.join("aur/ready.json");
    assert_eq!(mode(&path), 0o600);
    assert_eq!(ready.id(), Digest::of(&fs::read(&path).unwrap()));
    let back = store.ready().unwrap();
    assert_eq!(back, ready);
    assert_eq!(back.id(), ready.id());
    let mut other = ready.clone();
    other.bases[0].packages[0].version = String::from("3-1");
    assert_ne!(other.id(), ready.id());
    store.drop_ready().unwrap();
    store.drop_ready().unwrap();
    assert_eq!(store.ready(), None);
}

#[test]
fn the_stamp_changes_with_the_installed_packages() {
    let dir = TempDir::new("stamp");
    assert!(stamp(&dir.path).is_err());
    local(&dir.path, &[("glibc", "2.40-1", &[])]);
    let first = stamp(&dir.path).unwrap();
    assert_eq!(stamp(&dir.path).unwrap(), first);
    let pause = || std::thread::sleep(std::time::Duration::from_millis(20));
    pause();
    local(&dir.path, &[("bash", "5.2-1", &[])]);
    let second = stamp(&dir.path).unwrap();
    assert_ne!(second, first, "an install");
    pause();
    fs::rename(
        dir.path.join("local/bash-5.2-1"),
        dir.path.join("local/bash-5.3-1"),
    )
    .unwrap();
    let third = stamp(&dir.path).unwrap();
    assert_ne!(third, second, "an upgrade");
    pause();
    fs::remove_dir_all(dir.path.join("local/bash-5.3-1")).unwrap();
    assert_ne!(stamp(&dir.path).unwrap(), third, "a removal");
}
