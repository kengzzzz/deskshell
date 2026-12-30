//! A pacman root, an approval store and an AUR on this machine, all made up.
#![allow(dead_code, reason = "each test file uses other parts of it")]

use std::fs;
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{Shutdown, TcpListener};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread;
use std::time::Duration;

use deskshell_pacman::Config;
use deskshell_pacman::review::{File, Files, Store, stamp};

/// An address on this machine that ends every connection. A port without a listener would do, but
/// a firewall can make each try wait for its timeout.
static DEAD: LazyLock<String> = LazyLock::new(|| {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || listener.incoming().for_each(drop));
    url
});

pub struct Pc {
    pub dir: PathBuf,
    pub config: Config,
    pub store: Store,
}

impl Drop for Pc {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Pc {
    pub fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "deskshell-aur-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("db/local")).unwrap();
        let config = Config {
            conf: dir.join("pacman.conf"),
            aur: DEAD.clone(),
            gpg: dir.join("no-gpg"),
            env_proxy: false,
            ..Config::system(&dir.join("cache"), &dir.join("state"))
        };
        fs::write(
            &config.conf,
            format!(
                "[options]\nDBPath = {}/db/\n[core]\nServer = {}/core\n",
                dir.display(),
                *DEAD
            ),
        )
        .unwrap();
        let pc = Self { dir, store: Store::new(config.state.clone()), config };
        pc.official(&[]);
        pc
    }

    pub fn stamp(&self) -> String {
        stamp(&self.dir.join("db")).unwrap()
    }

    /// Installs or upgrades, and the stamp is another one after it.
    pub fn installed(&self, name: &str, version: &str) {
        let before = self.stamp();
        let local = self.dir.join("db/local");
        for old in fs::read_dir(&local).unwrap().flatten() {
            let old_name = old.file_name().into_string().unwrap();
            if old_name.rsplitn(3, '-').nth(2) == Some(name) {
                fs::remove_dir_all(old.path()).unwrap();
            }
        }
        let own = local.join(format!("{name}-{version}"));
        while {
            fs::create_dir(&own).unwrap();
            self.stamp() == before
        } {
            fs::remove_dir(&own).unwrap();
            thread::sleep(Duration::from_millis(2));
        }
        fs::write(
            own.join("desc"),
            format!("%NAME%\n{name}\n\n%VERSION%\n{version}\n\n%BUILDDATE%\n500\n\n"),
        )
        .unwrap();
    }

    /// The packages of the official repo, each as `3.0-1`.
    pub fn official(&self, names: &[&str]) {
        let mut tar = Vec::new();
        for name in names {
            let desc = format!("%NAME%\n{name}\n\n%VERSION%\n3.0-1\n\n");
            tar_entry(&format!("{name}-3.0-1/desc"), &desc, &mut tar);
        }
        tar_entry("end", "", &mut tar);
        tar.resize(tar.len() + 1024, 0);
        fs::create_dir_all(&self.config.sync_dir).unwrap();
        fs::write(self.config.sync_dir.join("core.db"), tar).unwrap();
    }
}

fn tar_entry(name: &str, text: &str, out: &mut Vec<u8>) {
    let start = out.len();
    out.resize(start + 512, 0);
    let mut put = |at: usize, text: &str| {
        out[start + at..start + at + text.len()].copy_from_slice(text.as_bytes());
    };
    put(0, name);
    put(100, "0000644");
    put(124, &format!("{:011o}", text.len()));
    put(148, "        ");
    put(156, "0");
    put(257, "ustar\x0000");
    let sum: u32 = out[start..]
        .iter()
        .copied()
        .map(u32::from)
        .sum();
    out[start + 148..start + 155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
    out.extend_from_slice(text.as_bytes());
    out.resize(out.len().next_multiple_of(512), 0);
}

pub fn files_of(entries: &[(&str, &[u8])]) -> Files {
    let mut files = Files::default();
    for (name, bytes) in entries {
        files
            .add(name, File { exec: false, bytes: bytes.to_vec() })
            .unwrap();
    }
    files
}

/// Version 2.5.0-1 of a package, with more lines for its `.SRCINFO`.
pub fn files_with(base: &str, more: &str) -> Files {
    let pkgbuild = format!("pkgname={base}\npkgver=2.5.0\npkgrel=1\n");
    let srcinfo =
        format!("pkgbase = {base}\n\tpkgver = 2.5.0\n\tpkgrel = 1\n{more}\npkgname = {base}\n");
    files_of(&[("PKGBUILD", pkgbuild.as_bytes()), (".SRCINFO", srcinfo.as_bytes())])
}

pub fn files(base: &str) -> Files {
    files_with(base, "")
}

/// Has version 1.2-1 of `example-tool`.
pub struct Aur {
    pub url: String,
    modified: Arc<Mutex<i64>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Aur {
    /// Its thread ends with the test.
    pub fn start(modified: i64) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let aur = Self {
            url: format!("http://{}/rpc", listener.local_addr().unwrap()),
            modified: Arc::new(Mutex::new(modified)),
            asked: Arc::default(),
        };
        let (modified, asked) = (Arc::clone(&aur.modified), Arc::clone(&aur.asked));
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut lines = BufReader::new(&stream).lines();
                let first = lines.next().unwrap().unwrap();
                while lines
                    .next()
                    .is_some_and(|line| line.is_ok_and(|line| !line.is_empty()))
                {}
                let target = first.split(' ').nth(1).unwrap();
                let what = target.split('?').next().unwrap();
                asked
                    .lock()
                    .unwrap()
                    .push(what.to_owned());
                let body = if what == "/rpc" {
                    let modified = *modified.lock().unwrap();
                    format!(
                        r#"{{"resultcount":1,"type":"multiinfo","version":5,"results":[{{
                        "Name":"example-tool","PackageBase":"example-tool","Version":"1.2-1",
                        "Maintainer":"someone","LastModified":{modified},
                        "URLPath":"/example-tool.tar.gz"}}]}}"#
                    )
                    .into_bytes()
                } else {
                    include_bytes!("../../../pacman/tests/fixtures/example-tool.tar.gz").to_vec()
                };
                let head = format!(
                    "HTTP/1.1 200 X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.shutdown(Shutdown::Write);
            }
        });
        aur
    }

    pub fn change(&self, modified: i64) {
        *self.modified.lock().unwrap() = modified;
    }

    /// The paths that were asked for since the last call.
    pub fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
}
