//! Temp dirs, made-up databases and a local HTTP server that plays the mirrors and the AUR.

#![allow(
    dead_code,
    reason = "each test binary uses a different part of this shared module"
)]

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use deskshell_pacman::Config;
use deskshell_pacman::review::{File, Files, Store};
use jiff::Timestamp;
use jiff::fmt::rfc2822;

pub struct TempDir {
    pub path: PathBuf,
}

impl TempDir {
    pub fn new(name: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "deskshell-pacman-{name}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub type Pkg<'a> = (&'a str, &'a str, &'a [&'a str]);

pub fn desc(name: &str, version: &str, groups: &[&str]) -> String {
    let mut text = format!(
        "%FILENAME%\n{name}-{version}-x86_64.pkg.tar.zst\n\n%NAME%\n{name}\n\n%BASE%\n{name}\n\n\
         %VERSION%\n{version}\n\n%DESC%\nA made-up package, 100% fake\n\n"
    );
    if !groups.is_empty() {
        text.push_str("%GROUPS%\n");
        for group in groups {
            text.push_str(group);
            text.push('\n');
        }
        text.push('\n');
    }
    text.push_str("%DEPENDS%\nglibc\n\n");
    text
}

pub fn db_tar(packages: &[Pkg<'_>]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for &(name, version, groups) in packages {
        let dir = format!("{name}-{version}/");
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Directory);
        header.set_size(0);
        header.set_mode(0o755);
        header.set_cksum();
        builder
            .append_data(&mut header, &dir, std::io::empty())
            .expect("dir");
        let text = desc(name, version, groups);
        let mut header = tar::Header::new_gnu();
        header.set_size(text.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, format!("{dir}desc"), text.as_bytes())
            .expect("desc");
    }
    builder.into_inner().expect("tar")
}

pub fn raw_tar(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (path, contents) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, path, *contents)
            .expect("file");
    }
    builder.into_inner().expect("tar")
}

pub fn gzip(data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).expect("gzip");
    encoder.finish().expect("gzip")
}

pub fn zstd(data: &[u8]) -> Vec<u8> {
    ruzstd::encoding::compress_to_vec(data, ruzstd::encoding::CompressionLevel::Fastest)
}

pub fn local(db: &Path, packages: &[Pkg<'_>]) {
    fs::create_dir_all(db.join("local")).expect("local dir");
    for &(name, version, groups) in packages {
        let dir = db
            .join("local")
            .join(format!("{name}-{version}"));
        fs::create_dir_all(&dir).expect("local dir");
        fs::write(dir.join("desc"), desc(name, version, groups)).expect("local desc");
    }
    fs::write(db.join("local/ALPM_DB_VERSION"), "9\n").expect("db version");
}

pub fn http_date(at: Timestamp) -> String {
    rfc2822::DateTimePrinter::new()
        .timestamp_to_rfc9110_string(&at)
        .expect("date")
}

#[derive(Debug, Clone)]
pub enum Route {
    File {
        body: Vec<u8>,
        modified: Timestamp,
    },
    /// Counts how many requests for such files are open at once.
    Watched {
        body: Vec<u8>,
        modified: Timestamp,
        open: &'static AtomicUsize,
        most: &'static AtomicUsize,
    },
    Status(u16),
    /// Takes the request and never answers.
    Stall,
    Redirect(String),
    /// Versions by name, each package its own base.
    Aur(HashMap<String, String>),
    /// The answer for each name as JSON.
    Infos(HashMap<String, String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub target: String,
    pub if_modified_since: Option<String>,
    pub status: u16,
}

#[derive(Default)]
struct Shared {
    routes: Mutex<HashMap<String, Route>>,
    seen: Mutex<Vec<Seen>>,
    stop: AtomicBool,
}

pub struct Server {
    pub base: String,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    port: u16,
}

impl Server {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener
            .local_addr()
            .expect("addr")
            .port();
        let shared = Arc::new(Shared::default());
        let thread = {
            let shared = Arc::clone(&shared);
            thread::spawn(move || {
                for stream in listener.incoming() {
                    if shared.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    let shared = Arc::clone(&shared);
                    thread::spawn(move || serve(&stream, &shared));
                }
            })
        };
        Self { base: format!("http://127.0.0.1:{port}"), shared, thread: Some(thread), port }
    }

    pub fn route(&self, path: &str, route: Route) {
        self.shared
            .routes
            .lock()
            .unwrap()
            .insert(path.to_owned(), route);
    }

    pub fn take(&self) -> Vec<Seen> {
        std::mem::take(&mut *self.shared.seen.lock().unwrap())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared
            .stop
            .store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(stream: &TcpStream, shared: &Shared) {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let target = line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .to_owned();
    let mut if_modified_since = None;
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':')
            && key.eq_ignore_ascii_case("if-modified-since")
        {
            if_modified_since = Some(value.trim().to_owned());
        }
    }
    let (path, query) = target
        .split_once('?')
        .unwrap_or((target.as_str(), ""));
    let route = shared
        .routes
        .lock()
        .unwrap()
        .get(path)
        .cloned();
    let (status, headers, body) = match route {
        None => (404, String::new(), Vec::new()),
        Some(Route::Watched { body, modified, open, most }) => {
            most.fetch_max(
                open.fetch_add(1, Ordering::SeqCst) + 1,
                Ordering::SeqCst,
            );
            thread::sleep(std::time::Duration::from_millis(30));
            open.fetch_sub(1, Ordering::SeqCst);
            (
                200,
                format!("Last-Modified: {}\r\n", http_date(modified)),
                body,
            )
        }
        Some(Route::Status(status)) => (status, String::new(), Vec::new()),
        Some(Route::Redirect(location)) => (
            302,
            format!("Location: {location}\r\n"),
            Vec::new(),
        ),
        Some(Route::Stall) => {
            thread::sleep(std::time::Duration::from_secs(20));
            return;
        }
        Some(Route::File { body, modified }) => {
            let since = if_modified_since
                .as_deref()
                .and_then(|since| {
                    rfc2822::DateTimeParser::new()
                        .parse_timestamp(since)
                        .ok()
                });
            if since.is_some_and(|since| since >= modified) {
                (304, String::new(), Vec::new())
            } else {
                (
                    200,
                    format!("Last-Modified: {}\r\n", http_date(modified)),
                    body,
                )
            }
        }
        Some(Route::Aur(known)) => infos(query, |name| {
            let version = known.get(name)?;
            Some(info(name, name, version, 0))
        }),
        Some(Route::Infos(known)) => infos(query, |name| known.get(name).cloned()),
    };
    shared
        .seen
        .lock()
        .unwrap()
        .push(Seen { target: target.clone(), if_modified_since, status });
    let mut stream = stream;
    let _ = write!(
        stream,
        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n",
        body.len()
    );
    let _ = stream.write_all(&body);
    // A firewall can reject what a closed socket still sends, so the client closes first.
    let _ = stream.shutdown(Shutdown::Write);
    let _ = std::io::copy(&mut stream, &mut std::io::sink());
}

/// One package of an RPC answer. The AUR writes the package and not the base into `URLPath`.
pub fn info(name: &str, base: &str, version: &str, modified: i64) -> String {
    format!(
        r#"{{"Name":"{name}","PackageBase":"{base}","Version":"{version}","Description":"x",
        "Maintainer":"example","LastModified":{modified},"URLPath":"/snapshot/{name}.tar.gz"}}"#
    )
}

fn infos(query: &str, known: impl Fn(&str) -> Option<String>) -> (u16, String, Vec<u8>) {
    let results: Vec<String> = query
        .split('&')
        .filter_map(|pair| pair.strip_prefix("arg%5B%5D="))
        .map(decode)
        .filter_map(|name| known(&name))
        .collect();
    let body = format!(
        r#"{{"resultcount":{},"results":[{}],"type":"multiinfo","version":5}}"#,
        results.len(),
        results.join(",")
    );
    (
        200,
        String::from("Content-Type: application/json\r\n"),
        body.into_bytes(),
    )
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = text.get(i + 1..i + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).expect("utf-8")
}

/// One tar entry with its name written as it is, so the bad ones can be made too.
pub struct Entry<'a> {
    pub kind: tar::EntryType,
    pub name: &'a str,
    pub mode: u32,
    pub bytes: &'a [u8],
}

pub fn plain<'a>(name: &'a str, bytes: &'a [u8]) -> Entry<'a> {
    Entry { kind: tar::EntryType::Regular, name, mode: 0o644, bytes }
}

pub fn folder(name: &str) -> Entry<'_> {
    Entry { kind: tar::EntryType::Directory, name, mode: 0o755, bytes: b"" }
}

pub fn entries_tar(entries: &[Entry<'_>]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for entry in entries {
        let mut header = tar::Header::new_ustar();
        header.as_old_mut().name[..entry.name.len()].copy_from_slice(entry.name.as_bytes());
        header.set_entry_type(entry.kind);
        header.set_size(entry.bytes.len() as u64);
        header.set_mode(entry.mode);
        header.set_uid(0);
        header.set_gid(0);
        header.set_cksum();
        builder
            .append(&header, entry.bytes)
            .expect("entry");
    }
    builder.into_inner().expect("tar")
}

/// The archive of a package base with these files, as the AUR sends it.
pub fn snapshot(base: &str, files: &[(&str, &str)]) -> Vec<u8> {
    let names: Vec<String> = files
        .iter()
        .map(|(name, _)| format!("{base}/{name}"))
        .collect();
    let top = format!("{base}/");
    let mut entries = vec![folder(&top)];
    entries.extend(
        names
            .iter()
            .zip(files)
            .map(|(name, (_, text))| plain(name, text.as_bytes())),
    );
    gzip(&entries_tar(&entries))
}

pub fn srcinfo(base: &str, version: &str, lines: &str) -> String {
    let (pkgver, pkgrel) = version
        .rsplit_once('-')
        .expect("a release");
    format!(
        "pkgbase = {base}\n\tpkgver = {pkgver}\n\tpkgrel = {pkgrel}\n{lines}\npkgname = {base}\n"
    )
}

/// A made-up PC: one official repo, installed packages, an empty store and a fake AUR.
pub struct Pc {
    pub dir: TempDir,
    pub server: Server,
    pub config: Config,
    pub store: Store,
    infos: HashMap<String, String>,
}

impl Pc {
    pub fn new(name: &str) -> Self {
        let dir = TempDir::new(name);
        let server = Server::start();
        fs::write(
            dir.path.join("pacman.conf"),
            format!(
                "[options]\nDBPath = {}/db/\nIgnorePkg = held-back\n[core]\nServer = {}/core\n",
                dir.path.display(),
                server.base
            ),
        )
        .expect("conf");
        fs::create_dir_all(dir.path.join("db/local")).expect("local");
        let config = Config {
            conf: dir.path.join("pacman.conf"),
            aur: format!("{}/rpc", server.base),
            gpg: dir.path.join("gpg"),
            env_proxy: false,
            ..Config::system(&dir.path, &dir.path)
        };
        let store = Store::new(config.state.clone());
        let pc = Self { dir, server, config, store, infos: HashMap::new() };
        pc.official(&[]);
        pc.installed("glibc", "2.40-1", "");
        pc
    }

    /// The official packages, each with more lines for its `desc`. They are downloaded at
    /// once, as the last check did.
    pub fn official(&self, packages: &[(&str, &str, &str)]) {
        let glibc = [("glibc", "2.40-1", "")];
        let files: Vec<(String, String)> = packages
            .iter()
            .chain(&glibc)
            .map(|(name, version, more)| {
                (
                    format!("{name}-{version}/desc"),
                    format!("%NAME%\n{name}\n\n%VERSION%\n{version}\n\n{more}"),
                )
            })
            .collect();
        let entries: Vec<Entry<'_>> = files
            .iter()
            .map(|(name, text)| plain(name, text.as_bytes()))
            .collect();
        let body = gzip(&entries_tar(&entries));
        fs::create_dir_all(&self.config.sync_dir).expect("sync dir");
        fs::write(self.config.sync_dir.join("core.db"), &body).expect("core.db");
        self.server.route(
            "/core/core.db",
            Route::File { body, modified: Timestamp::from_second(1_700_000_000).expect("time") },
        );
    }

    /// Installs or upgrades. `more` is for the `desc`, such as `%PROVIDES%`.
    pub fn installed(&self, name: &str, version: &str, more: &str) {
        self.removed(name);
        let dir = self
            .dir
            .path
            .join("db/local")
            .join(format!("{name}-{version}"));
        fs::create_dir(&dir).expect("package dir");
        fs::write(
            dir.join("desc"),
            format!("%NAME%\n{name}\n\n%VERSION%\n{version}\n\n%BUILDDATE%\n500\n\n{more}"),
        )
        .expect("desc");
    }

    pub fn removed(&self, name: &str) {
        for entry in fs::read_dir(self.dir.path.join("db/local"))
            .expect("local")
            .flatten()
        {
            let dir = entry
                .file_name()
                .into_string()
                .expect("name");
            if dir
                .rsplitn(3, '-')
                .nth(2)
                .is_some_and(|own| own == name)
            {
                fs::remove_dir_all(entry.path()).expect("remove");
            }
        }
    }

    pub fn aur(&mut self, name: &str, base: &str, version: &str, modified: i64) {
        self.infos.insert(
            name.to_owned(),
            info(name, base, version, modified),
        );
        self.server
            .route("/rpc", Route::Infos(self.infos.clone()));
    }

    pub fn archive(&self, base: &str, files: &[(&str, &str)]) {
        self.archive_bytes(base, snapshot(base, files));
    }

    pub fn archive_bytes(&self, base: &str, body: Vec<u8>) {
        self.server.route(
            &format!("/snapshot/{base}.tar.gz"),
            Route::File { body, modified: Timestamp::from_second(1_700_000_000).expect("time") },
        );
    }

    pub fn db(&self) -> PathBuf {
        self.dir.path.join("db")
    }
}

pub fn files(entries: &[(&str, &str)]) -> Files {
    let mut files = Files::default();
    for (name, text) in entries {
        files
            .add(
                name,
                File { exec: false, bytes: text.as_bytes().to_vec() },
            )
            .expect("a good name");
    }
    files
}
