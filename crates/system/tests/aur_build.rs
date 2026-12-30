//! The AUR build run with a fake systemd on a private bus and a shell script in place of makepkg.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::os::fd::AsFd as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use common::{PrivateBus, tar, write_script};
use deskshell_pacman::review::{Approval, Digest, Failure, File, Files, ReadyBase, Store, stamp};
use deskshell_system::install::aur::{Places, planned};
use deskshell_system::install::closed::UNIT;
use deskshell_system::install::fake::Scenario;
use deskshell_system::install::protocol::{FromRunner, LineReader, Report, cancel_line, pin_line};
use deskshell_system::install::runner::{self, Bus, ChildScript};
use deskshell_system::install::{Job, Kind, LAST_FILE, Launch, Notice, Phase};
use deskshell_system::systemd::unit_path;
use tokio::io::AsyncWriteExt as _;
use tokio::net::UnixStream;
use tokio::task::JoinHandle;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, ObjectPath, OwnedObjectPath, OwnedVariant, Variant, fdo, interface};

const WAIT: Duration = Duration::from_secs(20);
const RUN_ID: &str = "1763000000000";
const MAKEPKG: &str = "/usr/bin/makepkg";

type AuxUnit = (String, Vec<(String, OwnedVariant)>);

#[derive(Debug)]
struct Loaded {
    state: &'static str,
    /// The process group that plays the unit's processes.
    group: Option<u32>,
    referenced: bool,
    result: String,
    code: i32,
    status: i32,
}

#[derive(Debug, Default)]
struct Units {
    unit: Option<Loaded>,
    /// `start`, `stop` and `unref`, in the order that they came.
    calls: Vec<&'static str>,
    properties: Vec<BTreeMap<String, OwnedVariant>>,
    refuse: Option<&'static str>,
    lose_reply: bool,
    job_delay: Duration,
    stop_delay: Duration,
    /// `StopUnit` ends nothing.
    stubborn: bool,
    unref_delay: Duration,
    /// The state of the runner's own unit and the id of its job, which is 0 without one.
    runner: Option<(&'static str, u32)>,
    /// How the unit ends in place of what its process says.
    ends_as: Option<(&'static str, i32, i32)>,
}

impl Units {
    fn left_over(state: &'static str, stop_delay: Duration) -> Self {
        Self {
            unit: Some(Loaded {
                state,
                group: None,
                referenced: false,
                result: String::from("success"),
                code: 0,
                status: 0,
            }),
            stop_delay,
            ..Self::default()
        }
    }

    fn kill(&self) {
        if let Some(group) = self
            .unit
            .as_ref()
            .and_then(|unit| unit.group)
        {
            let _ = Command::new("/bin/sh")
                .args(["-c", "kill -KILL -- \"-$1\"", "sh"])
                .arg(group.to_string())
                .stderr(Stdio::null())
                .status();
        }
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop")]
enum Refusal {
    #[zbus(error)]
    ZBus(zbus::Error),
    #[zbus(name = "systemd1.NoSuchUnit")]
    NoSuchUnit(String),
    #[zbus(name = "systemd1.UnitExists")]
    UnitExists(String),
    #[zbus(name = "systemd1.NotReferenced")]
    NotReferenced(String),
    #[zbus(name = "DBus.Error.InvalidArgs")]
    InvalidArgs(String),
    #[zbus(name = "DBus.Error.NoReply")]
    NoReply(String),
}

struct Manager {
    units: Arc<Mutex<Units>>,
    next_job: AtomicU32,
}

fn no_unit() -> Refusal {
    Refusal::NoSuchUnit(format!("Unit {UNIT} not loaded."))
}

/// Runs what `ExecStart` names, with the build folder in place of its place in the unit and a
/// shell in place of makepkg. The approved PKGBUILD is the script.
fn start_makepkg(properties: &BTreeMap<String, OwnedVariant>) -> Child {
    let binds: Vec<(String, String, bool, u64)> = properties["BindPaths"]
        .try_clone()
        .unwrap()
        .try_into()
        .unwrap();
    let (outside, inside, _, _) = &binds[0];
    let map = |text: &str| text.replace(inside.as_str(), outside);
    let exec: Vec<(String, Vec<String>, bool)> = properties["ExecStart"]
        .try_clone()
        .unwrap()
        .try_into()
        .unwrap();
    let (program, argv, _) = &exec[0];
    let folder = String::try_from(
        properties["WorkingDirectory"]
            .try_clone()
            .unwrap(),
    )
    .unwrap();
    let output = |name: &str| {
        let Variant::Fd(fd) = &*properties[name] else {
            panic!("{name} is no descriptor");
        };
        Stdio::from(fd.as_fd().try_clone_to_owned().unwrap())
    };
    let mut command = Command::new(program);
    for arg in &argv[1..] {
        if arg == MAKEPKG {
            command.args(["/bin/sh", "PKGBUILD"]);
        } else {
            command.arg(map(arg));
        }
    }
    command
        .env("DESKSHELL_TEST_SESSION", "leaks")
        .current_dir(map(&folder))
        .stdin(Stdio::null())
        .stdout(output("StandardOutputFileDescriptor"))
        .stderr(output("StandardErrorFileDescriptor"))
        .process_group(0)
        .spawn()
        .unwrap()
}

async fn end_unit(units: &Mutex<Units>, conn: &Connection, end: Option<(&str, i32, i32)>) {
    {
        let mut units = units.lock().unwrap();
        let ends_as = units.ends_as;
        let Some(unit) = &mut units.unit else { return };
        let (result, code, status) = ends_as
            .or(end)
            .unwrap_or(("success", 0, 0));
        unit.state = if result == "success" { "inactive" } else { "failed" };
        unit.group = None;
        unit.result = result.to_owned();
        unit.code = code;
        unit.status = status;
        if !unit.referenced {
            units.unit = None;
        }
    }
    let unit = conn
        .object_server()
        .interface::<_, Unit>(unit_path(UNIT))
        .await
        .unwrap();
    let _ = unit
        .get()
        .await
        .active_state_changed(unit.signal_emitter())
        .await;
}

#[interface(name = "org.freedesktop.systemd1.Manager")]
impl Manager {
    fn subscribe(&self) {}

    #[zbus(signal)]
    async fn job_removed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        job: ObjectPath<'_>,
        unit: &str,
        result: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn unit_removed(
        emitter: &SignalEmitter<'_>,
        id: &str,
        unit: ObjectPath<'_>,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn reloading(emitter: &SignalEmitter<'_>, active: bool) -> zbus::Result<()>;

    fn get_unit(&self, name: &str) -> Result<OwnedObjectPath, Refusal> {
        let units = self.units.lock().unwrap();
        let loaded = match name {
            UNIT => units.unit.is_some(),
            runner::UNIT => units.runner.is_some(),
            _ => panic!("a run asks only for its own units"),
        };
        if !loaded {
            return Err(no_unit());
        }
        Ok(OwnedObjectPath::try_from(unit_path(name)).unwrap())
    }

    async fn unref_unit(&self, name: &str) -> Result<(), Refusal> {
        assert_eq!(name, UNIT);
        let delay = {
            let mut units = self.units.lock().unwrap();
            let unit = units
                .unit
                .as_mut()
                .ok_or_else(no_unit)?;
            if !unit.referenced {
                return Err(Refusal::NotReferenced(String::from(
                    "Unit has not been referenced yet.",
                )));
            }
            unit.referenced = false;
            let ended = unit.state != "active";
            if ended {
                units.unit = None;
            }
            units.calls.push("unref");
            units.unref_delay
        };
        tokio::time::sleep(delay).await;
        Ok(())
    }

    fn stop_unit(
        &self,
        name: &str,
        _mode: &str,
        #[zbus(connection)] conn: &Connection,
    ) -> Result<OwnedObjectPath, Refusal> {
        assert_eq!(name, UNIT);
        let mut units = self.units.lock().unwrap();
        units
            .unit
            .as_ref()
            .ok_or_else(no_unit)?;
        units.calls.push("stop");
        if !units.stubborn {
            units.kill();
            if units
                .unit
                .as_ref()
                .unwrap()
                .group
                .is_none()
            {
                let (units, conn, delay) = (
                    Arc::clone(&self.units),
                    conn.clone(),
                    units.stop_delay,
                );
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    end_unit(&units, &conn, None).await;
                });
            }
        }
        Ok(OwnedObjectPath::try_from("/org/freedesktop/systemd1/job/1").unwrap())
    }

    async fn start_transient_unit(
        &self,
        name: String,
        mode: String,
        properties: Vec<(String, OwnedVariant)>,
        aux: Vec<AuxUnit>,
        #[zbus(connection)] conn: &Connection,
    ) -> Result<OwnedObjectPath, Refusal> {
        assert_eq!((name.as_str(), mode.as_str()), (UNIT, "fail"));
        assert!(aux.is_empty());
        let count = properties.len();
        let properties: BTreeMap<String, OwnedVariant> = properties.into_iter().collect();
        assert_eq!(properties.len(), count, "a property came twice");
        let (mut child, lose_reply, delay) = {
            let mut units = self.units.lock().unwrap();
            units.calls.push("start");
            if units.unit.is_some() {
                return Err(Refusal::UnitExists(format!(
                    "Unit {UNIT} was already loaded."
                )));
            }
            if let Some(refused) = units.refuse {
                assert!(properties.contains_key(refused));
                return Err(Refusal::InvalidArgs(format!(
                    "Cannot set property {refused}, or unknown property."
                )));
            }
            let child = start_makepkg(&properties);
            units.unit = Some(Loaded {
                state: "active",
                group: Some(child.id()),
                referenced: bool::try_from(&*properties["AddRef"]).unwrap(),
                result: String::new(),
                code: 0,
                status: 0,
            });
            // As systemd does, the manager keeps no end of the pipe once the unit runs.
            let mut properties = properties;
            for name in ["StandardOutputFileDescriptor", "StandardErrorFileDescriptor"] {
                properties.remove(name);
            }
            units.properties.push(properties);
            (child, units.lose_reply, units.job_delay)
        };
        let (units, watched) = (Arc::clone(&self.units), conn.clone());
        tokio::spawn(async move {
            let status = loop {
                match child.try_wait().unwrap() {
                    Some(status) => break status,
                    None => tokio::time::sleep(Duration::from_millis(5)).await,
                }
            };
            let end = match (status.code(), status.signal()) {
                (Some(0), _) => ("success", 1, 0),
                (Some(code), _) => ("exit-code", 1, code),
                (None, signal) => ("signal", 2, signal.unwrap_or(0)),
            };
            end_unit(&units, &watched, Some(end)).await;
        });
        if lose_reply {
            return Err(Refusal::NoReply(String::from(
                "Message recipient disconnected from message bus without replying",
            )));
        }
        let id = self
            .next_job
            .fetch_add(1, Ordering::Relaxed);
        let job = OwnedObjectPath::try_from(format!("/org/freedesktop/systemd1/job/{id}")).unwrap();
        let (conn, path) = (conn.clone(), job.clone());
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let emitter = SignalEmitter::new(&conn, "/org/freedesktop/systemd1").unwrap();
            let _ = Self::job_removed(&emitter, id, path.as_ref(), UNIT, "done").await;
        });
        Ok(job)
    }
}

struct Unit(Arc<Mutex<Units>>);

#[interface(name = "org.freedesktop.systemd1.Unit")]
impl Unit {
    #[zbus(property)]
    fn active_state(&self) -> &str {
        self.0
            .lock()
            .unwrap()
            .unit
            .as_ref()
            .map_or("inactive", |unit| unit.state)
    }

    #[zbus(property, name = "InvocationID")]
    fn invocation_id(&self) -> Vec<u8> {
        vec![7; 16]
    }
}

struct RunnerUnit(Arc<Mutex<Units>>);

#[interface(name = "org.freedesktop.systemd1.Unit")]
impl RunnerUnit {
    #[zbus(property)]
    fn active_state(&self) -> &str {
        self.0
            .lock()
            .unwrap()
            .runner
            .map_or("inactive", |(state, _)| state)
    }

    #[zbus(property)]
    fn job(&self) -> (u32, OwnedObjectPath) {
        let id = self
            .0
            .lock()
            .unwrap()
            .runner
            .map_or(0, |(_, job)| job);
        let path =
            if id == 0 { String::from("/") } else { format!("/org/freedesktop/systemd1/job/{id}") };
        (id, OwnedObjectPath::try_from(path).unwrap())
    }
}

struct ServiceUnit(Arc<Mutex<Units>>);

impl ServiceUnit {
    fn read<T>(&self, read: impl FnOnce(&Loaded) -> T) -> fdo::Result<T> {
        self.0
            .lock()
            .unwrap()
            .unit
            .as_ref()
            .map(read)
            .ok_or_else(|| fdo::Error::UnknownObject(String::from("gone")))
    }
}

#[interface(name = "org.freedesktop.systemd1.Service")]
impl ServiceUnit {
    #[zbus(property)]
    fn result(&self) -> fdo::Result<String> {
        self.read(|unit| unit.result.clone())
    }

    #[zbus(property)]
    fn exec_main_code(&self) -> fdo::Result<i32> {
        self.read(|unit| unit.code)
    }

    #[zbus(property)]
    fn exec_main_status(&self) -> fdo::Result<i32> {
        self.read(|unit| unit.status)
    }
}

struct World {
    /// Short, as the socket's path must fit `sun_path`.
    root: PathBuf,
    places: Places,
    units: Arc<Mutex<Units>>,
    bus: PrivateBus,
    _server: Connection,
}

impl Drop for World {
    fn drop(&mut self) {
        self.units
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .kill();
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl World {
    async fn new(units: Units) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = PathBuf::from(format!(
            "/tmp/dsa-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("db/local")).unwrap();
        fs::create_dir_all(root.join("made")).unwrap();
        let places = Places {
            state: root.join("state/aur"),
            builds: root.join("cache/aur-build"),
            db: root.join("db"),
            pacman: root.join("pacman"),
            gpg: root.join("gpg"),
        };
        write_script(
            &places.pacman,
            &format!(
                "#!/bin/sh
cd '{0}' || exit 9
echo \"$*\" >> pacman.log
flag=$1; shift 2
case $flag in
-Q) while [ -e hold-query ]; do sleep 0.02; done
    grep \"^$1 \" installed ;;
-U) if [ -e plan ]; then . ./plan; exit; fi
    while [ \"$1\" != -- ]; do shift; done
    shift
    for file; do
        file=${{file##*/}}
        name=${{file%-*-*-any.pkg.tar}}
        version=${{file#\"$name-\"}}
        echo \"$name ${{version%-any.pkg.tar}}\"
    done ;;
*) exit 9 ;;
esac
",
                root.display()
            ),
        );
        write_script(
            &places.gpg,
            &format!(
                "#!/bin/sh
echo \"$*\" >> '{0}/gpg.log'
while [ -e '{0}/hold-gpg' ]; do sleep 0.02; done
printf 'public keys'
",
                root.display()
            ),
        );
        fs::write(root.join("installed"), "").unwrap();
        let units = Arc::new(Mutex::new(units));
        let bus = PrivateBus::start();
        let server = bus.connect().await;
        let objects = server.object_server();
        let manager = Manager { units: Arc::clone(&units), next_job: AtomicU32::new(1) };
        objects
            .at("/org/freedesktop/systemd1", manager)
            .await
            .unwrap();
        objects
            .at(unit_path(UNIT), Unit(Arc::clone(&units)))
            .await
            .unwrap();
        objects
            .at(
                unit_path(runner::UNIT),
                RunnerUnit(Arc::clone(&units)),
            )
            .await
            .unwrap();
        objects
            .at(unit_path(UNIT), ServiceUnit(Arc::clone(&units)))
            .await
            .unwrap();
        server
            .request_name("org.freedesktop.systemd1")
            .await
            .unwrap();
        Self { root, places, units, bus, _server: server }
    }

    fn store(&self) -> Store {
        self.places.store()
    }

    fn folder(&self, base: &str) -> PathBuf {
        self.places.folder(base)
    }

    fn append(&self, file: &str, line: &str) {
        let path = self.root.join(file);
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, format!("{text}{line}\n")).unwrap();
    }

    fn made(&self, name: &str, version: &str, info: &str, script: Option<&str>) -> PathBuf {
        let info = format!("pkgname = {name}\npkgver = {version}\n{info}");
        let mut files = vec![(".PKGINFO", info.as_str())];
        files.extend(script.map(|script| (".INSTALL", script)));
        let path = self
            .root
            .join("made")
            .join(format!("{name}-{version}-any.pkg.tar"));
        fs::write(&path, tar(&files)).unwrap();
        path
    }

    /// Approves `base`, whose version 1-1 is installed and whose PKGBUILD is this script.
    fn approve(&self, base: &str, pkgbuild: &str, srcinfo: &str) -> Digest {
        let text = format!(
            "pkgbase = {base}\n\tpkgver = 2\n\tpkgrel = 1\n{srcinfo}\npkgname = {base}\n\npkgname = {base}-docs\n"
        );
        let mut files = Files::default();
        for (name, exec, bytes) in [
            (".SRCINFO", false, text.as_str()),
            ("PKGBUILD", false, pkgbuild),
            ("fix.sh", true, ""),
        ] {
            files
                .add(
                    name,
                    File { exec, bytes: bytes.as_bytes().to_vec() },
                )
                .unwrap();
        }
        let approval = Approval {
            base: base.to_owned(),
            digest: files.digest(),
            version: String::from("2-1"),
            packages: vec![base.to_owned()],
            maintainer: None,
            last_modified: 1,
            time: 2,
        };
        self.store()
            .approve(&approval, &files)
            .unwrap();
        self.append("installed", &format!("{base} 1-1"));
        approval.digest
    }

    /// The same with a build that makes the package.
    fn good(&self, base: &str) -> (String, Digest) {
        let made = self.made(base, "2-1", "", None);
        let script = format!(
            "echo '==> Making package: {base} 2-1'\ncp '{}' \"$PKGDEST\"\n",
            made.display()
        );
        (base.to_owned(), self.approve(base, &script, ""))
    }

    fn config(&self, launch: Launch) -> runner::Config {
        runner::Config {
            run_id: RUN_ID.to_owned(),
            launch,
            child: ChildScript::Fake(Scenario::Ok),
            dir: self.root.join("run/update"),
            logs: self.root.join("logs"),
            bus: Bus::At(self.bus.address.clone()),
            places: self.places.clone(),
            pin_timeout: Duration::from_millis(150),
            linger: Duration::ZERO,
            modules: self.root.join("modules"),
        }
    }

    fn spawn(&self, launch: Launch) -> JoinHandle<u8> {
        tokio::spawn(runner::run(self.config(launch)))
    }

    fn last(&self) -> Job {
        let text = fs::read_to_string(
            self.root
                .join("run/update")
                .join(LAST_FILE),
        )
        .unwrap();
        Job::parse(&text).unwrap()
    }

    async fn run(&self, launch: Launch) -> (u8, Job) {
        let code = tokio::time::timeout(WAIT * 3, self.spawn(launch))
            .await
            .expect("the run ends")
            .unwrap();
        (code, self.last())
    }

    async fn build(&self, bases: &[(String, Digest)]) -> (u8, Job) {
        let end = self
            .run(Launch::AurBuild { bases: bases.to_vec() })
            .await;
        assert!(
            self.units
                .lock()
                .unwrap()
                .unit
                .is_none(),
            "a build unit is left"
        );
        end
    }

    /// `change` comes while the sheet asks for the PIN.
    async fn install(&self, id: Digest, change: impl FnOnce(&Self)) -> u8 {
        let mut config = self.config(Launch::AurInstall { id, total: 2 });
        config.pin_timeout = WAIT;
        let task = tokio::spawn(runner::run(config));
        let mut shell = self.shell().await;
        shell
            .until(|report| report.auth.prompt == Some(1))
            .await;
        change(self);
        shell
            .send(&pin_line(RUN_ID, 1, b"123456"))
            .await;
        task.await.unwrap()
    }

    async fn shell(&self) -> Shell {
        let socket = self
            .root
            .join("run/update")
            .join(format!("{RUN_ID}.sock"));
        let wait = async {
            loop {
                if let Ok(stream) = UnixStream::connect(&socket).await {
                    return stream;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let stream = tokio::time::timeout(WAIT, wait)
            .await
            .expect("the runner listens");
        Shell { stream, lines: LineReader::new() }
    }

    fn log(&self, name: &str) -> String {
        fs::read_to_string(self.root.join("logs").join(name)).unwrap_or_default()
    }

    fn hold(&self, name: &str) {
        fs::write(self.root.join(name), "").unwrap();
    }

    fn release(&self, name: &str) {
        fs::remove_file(self.root.join(name)).unwrap();
    }

    async fn until(&self, what: &str, done: impl Fn(&Self) -> bool) {
        let end = Instant::now() + WAIT;
        while !done(self) {
            assert!(
                Instant::now() < end,
                "timed out waiting for {what}"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn calls(&self) -> Vec<&'static str> {
        self.units.lock().unwrap().calls.clone()
    }

    /// Nothing of a build is on the disk, and the package still counts as approved.
    #[track_caller]
    fn assert_only_approved(&self, base: &str, digest: Digest) {
        let store = self.store();
        assert_eq!(store.approval(base).unwrap().digest, digest);
        assert_eq!(store.failed(base), None);
        assert!(store.ready().is_none_or(|ready| {
            ready
                .bases
                .iter()
                .all(|ready| ready.base != base)
        }));
        assert!(!self.folder(base).exists());
    }
}

struct Shell {
    stream: UnixStream,
    lines: LineReader,
}

impl Shell {
    async fn next(&mut self) -> Option<FromRunner> {
        let line = tokio::time::timeout(WAIT, self.lines.next(&mut self.stream))
            .await
            .expect("a line in time")
            .ok()??;
        Some(FromRunner::parse(line).expect("a message"))
    }

    async fn until(&mut self, done: impl Fn(&Report) -> bool) -> Report {
        loop {
            match self
                .next()
                .await
                .expect("the runner still runs")
            {
                FromRunner::State(report) if done(&report) => return *report,
                _ => {}
            }
        }
    }

    async fn send(&mut self, line: &[u8]) {
        self.stream
            .write_all(line)
            .await
            .unwrap();
    }

    async fn ask(&mut self, line: &[u8]) -> FromRunner {
        self.send(line).await;
        loop {
            match self.next().await.expect("an answer") {
                FromRunner::State(_) => {}
                answer => return answer,
            }
        }
    }

    async fn cancel(&mut self) -> FromRunner {
        self.ask(cancel_line(RUN_ID).as_bytes())
            .await
    }
}

fn names(path: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(path)
        .unwrap()
        .map(|entry| {
            entry
                .unwrap()
                .file_name()
                .into_string()
                .unwrap()
        })
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn a_build_leaves_the_checked_package_and_ready_json() {
    let world = World::new(Units::default()).await;
    let base = world.good("example-tool");
    let (code, job) = world
        .build(std::slice::from_ref(&base))
        .await;
    assert_eq!((code, job.phase), (0, Some(Phase::Done)));
    assert_eq!(job.kind, Kind::AurBuild);
    assert_eq!(job.done, Some(1));
    assert!(job.failed.is_empty() && job.error.is_empty());
    assert_eq!(world.calls(), ["start", "unref"]);

    let ready = world.store().ready().unwrap();
    assert_eq!(ready.stamp, stamp(&world.places.db).unwrap());
    assert_eq!(ready.bases.len(), 1);
    assert_eq!(
        (&ready.bases[0].base, ready.bases[0].digest),
        (&base.0, base.1)
    );
    let package = &ready.bases[0].packages[0];
    let file = world
        .folder("example-tool")
        .join("out/example-tool-2-1-any.pkg.tar");
    assert_eq!(package.file, file);
    assert_eq!(
        (
            package.name.as_str(),
            package.old.as_str(),
            package.version.as_str()
        ),
        ("example-tool", "1-1", "2-1")
    );
    assert_eq!(
        package.sha256,
        Digest::of(&fs::read(&file).unwrap())
    );
    assert_eq!(
        names(&world.folder("example-tool")),
        ["out"],
        "only the finished package stays"
    );
    assert_eq!(
        world.log("aur-build-example-tool.log"),
        "==> Making package: example-tool 2-1\n"
    );
}

/// Each setting of the spec, with the type that systemd wants for it. The two descriptors are not
/// in the list, but the fake writes the output there.
#[tokio::test]
async fn the_unit_has_every_setting() {
    let world = World::new(Units::default()).await;
    let base = world.good("example-tool");
    world.build(&[base]).await;
    let folder = world.folder("example-tool");
    let bind = format!(
        "[(\"{}\", \"/tmp/build\", false, uint64 16384)]",
        folder.display()
    );
    let units = world.units.lock().unwrap();
    let got: Vec<(&str, String, String)> = units.properties[0]
        .iter()
        .map(|(name, value)| {
            (
                name.as_str(),
                value.value_signature().to_string(),
                value.to_string(),
            )
        })
        .collect();
    let expected = [
        ("AddRef", "b", "true"),
        ("After", "as", "[\"system-update.service\"]"),
        ("BindPaths", "a(ssbt)", &bind),
        (
            "BindReadOnlyPaths",
            "a(ssbt)",
            "[(\"/usr\", \"/usr\", false, uint64 16384), (\"/etc\", \"/etc\", false, 16384), \
             (\"/opt\", \"/opt\", false, 16384), (\"/lib\", \"/lib\", false, 16384), \
             (\"/lib64\", \"/lib64\", false, 16384), (\"/bin\", \"/bin\", false, 16384), \
             (\"/sbin\", \"/sbin\", false, 16384), \
             (\"/var/lib/pacman\", \"/var/lib/pacman\", false, 16384), \
             (\"/run/systemd/resolve/resolv.conf\", \"/run/systemd/resolve/resolv.conf\", true, 16384), \
             (\"/run/systemd/resolve/stub-resolv.conf\", \"/run/systemd/resolve/stub-resolv.conf\", true, 16384)]",
        ),
        ("BindsTo", "as", "[\"system-update.service\"]"),
        ("CollectMode", "s", "\"inactive-or-failed\""),
        ("Description", "s", "\"AUR build of example-tool\""),
        (
            "ExecStart",
            "a(sasb)",
            "[(\"/usr/bin/env\", [\"/usr/bin/env\", \"-i\", \
             \"PATH=/usr/bin:/usr/bin/core_perl\", \"LANG=C.UTF-8\", \"HOME=/tmp/build/home\", \
             \"TMPDIR=/tmp/build/tmp\", \"GNUPGHOME=/tmp/build/gnupg\", \
             \"BUILDDIR=/tmp/build/work\", \"PKGDEST=/tmp/build/out\", \
             \"SRCDEST=/tmp/build/src\", \"FAKEROOTDONTTRYCHOWN=1\", \"/usr/bin/makepkg\", \
             \"--nocolor\", \"--noconfirm\"], false)]",
        ),
        ("InaccessiblePaths", "as", "[\"/dev/pts\"]"),
        ("KeyringMode", "s", "\"private\""),
        ("LimitCORE", "t", "uint64 0"),
        ("LimitCORESoft", "t", "uint64 0"),
        ("NoNewPrivileges", "b", "true"),
        ("PrivateDevices", "b", "true"),
        ("PrivateIPC", "b", "true"),
        ("PrivatePIDs", "s", "\"yes\""),
        ("PrivateUsers", "b", "true"),
        ("ProtectControlGroups", "b", "true"),
        (
            "RestrictAddressFamilies",
            "(bas)",
            "(true, [\"AF_INET\", \"AF_INET6\", \"AF_NETLINK\"])",
        ),
        ("RuntimeMaxUSec", "t", "uint64 10800000000"),
        ("Slice", "s", "\"app.slice\""),
        ("SystemCallArchitectures", "as", "[\"native\"]"),
        (
            "SystemCallFilter",
            "(bas)",
            "(false, [\"io_uring_setup:EPERM\"])",
        ),
        ("TasksMax", "t", "uint64 8192"),
        (
            "TemporaryFileSystem",
            "a(ss)",
            "[(\"/\", \"ro\"), (\"/tmp\", \"\"), (\"/home\", \"\"), (\"/run\", \"\"), \
             (\"/dev/shm\", \"\")]",
        ),
        ("TimeoutStopUSec", "t", "uint64 5000000"),
        ("Type", "s", "\"exec\""),
        ("WorkingDirectory", "s", "\"/tmp/build/pkg\""),
    ]
    .map(|(name, signature, value)| (name, signature.to_owned(), value.to_owned()));
    assert_eq!(got, expected);
}

#[tokio::test]
async fn a_build_has_its_folders_and_variables_and_nothing_of_the_session() {
    let world = World::new(Units::default()).await;
    let digest = world.approve(
        "example-tool",
        "echo \"args $*\"
echo \"in ${PWD##*/}\"
env | grep -v -e '^PWD=' -e '^_=' -e '^SHLVL=' -e '^OLDPWD=' | sort
stat -c '%a %n' ../* * .SRCINFO
exit 1
",
        "",
    );
    let (_, job) = world
        .build(&[(String::from("example-tool"), digest)])
        .await;
    assert_eq!(job.error, "makepkg exited with status 1");
    let folder = world.folder("example-tool");
    let folder = folder.display();
    assert_eq!(
        world.log("aur-build-example-tool.log"),
        format!(
            "args --nocolor --noconfirm
in pkg
BUILDDIR={folder}/work
FAKEROOTDONTTRYCHOWN=1
GNUPGHOME={folder}/gnupg
HOME={folder}/home
LANG=C.UTF-8
PATH=/usr/bin:/usr/bin/core_perl
PKGDEST={folder}/out
SRCDEST={folder}/src
TMPDIR={folder}/tmp
700 ../gnupg
700 ../home
700 ../out
755 ../pkg
700 ../src
700 ../tmp
700 ../work
644 PKGBUILD
755 fix.sh
644 .SRCINFO
==> deskshell: makepkg exited with status 1
"
        )
    );
}

/// The build never runs with fewer settings, so there is no second try either.
#[tokio::test]
async fn a_refused_setting_fails_the_build() {
    let world = World::new(Units::default()).await;
    let base = world.good("example-tool");
    for refused in [
        "NoNewPrivileges",
        "PrivateUsers",
        "PrivateIPC",
        "PrivatePIDs",
        "PrivateDevices",
        "InaccessiblePaths",
        "ProtectControlGroups",
        "KeyringMode",
        "TemporaryFileSystem",
        "BindReadOnlyPaths",
        "BindPaths",
        "RestrictAddressFamilies",
        "SystemCallArchitectures",
        "SystemCallFilter",
        "BindsTo",
        "AddRef",
        "LimitCORE",
        "TasksMax",
        "Slice",
    ] {
        {
            let mut units = world.units.lock().unwrap();
            units.refuse = Some(refused);
            units.calls.clear();
        }
        let (code, job) = world
            .build(std::slice::from_ref(&base))
            .await;
        assert_eq!((code, job.phase), (1, Some(Phase::Failed)));
        assert_eq!(job.failed, ["example-tool"]);
        assert!(
            job.error
                .contains(&format!("Cannot set property {refused}")),
            "{}",
            job.error
        );
        assert_eq!(world.calls(), ["start"]);
    }
    let failed = world
        .store()
        .failed("example-tool")
        .unwrap();
    assert_eq!(failed.digest, base.1);
    assert_eq!(world.store().ready(), None);
}

#[tokio::test]
async fn a_lost_reply_is_a_failed_build() {
    let world = World::new(Units { lose_reply: true, ..Units::default() }).await;
    let digest = world.approve("example-tool", "exec sleep 60\n", "");
    let started = Instant::now();
    let (_, job) = world
        .build(&[(String::from("example-tool"), digest)])
        .await;
    assert!(started.elapsed() < WAIT);
    assert_eq!(job.phase, Some(Phase::Failed));
    assert!(
        job.error
            .starts_with("The closed build did not start"),
        "{}",
        job.error
    );
    assert_eq!(world.calls(), ["start", "unref", "stop"]);
}

/// In this order, since the last one takes what the build made.
const LAUNCHES: [fn(&World) -> Launch; 3] = [
    |_| Launch::Install { total: 1, tools: Vec::new() },
    |world| Launch::AurBuild { bases: vec![world.good("example-tool")] },
    |world| Launch::AurInstall { id: world.store().ready().unwrap().id(), total: 1 },
];

/// A build of a runner that died is over before a prompt shows or another build starts.
#[tokio::test]
async fn every_run_first_ends_an_old_build() {
    let world = World::new(Units::default()).await;
    for launch in LAUNCHES {
        let launch = launch(&world);
        *world.units.lock().unwrap() = Units::left_over("active", Duration::from_millis(400));
        let kind = launch.kind();
        let task = world.spawn(launch);
        let mut shell = world.shell().await;
        assert!(
            world
                .units
                .lock()
                .unwrap()
                .unit
                .is_some()
        );
        let first = shell.until(|_| true).await;
        assert!(
            world
                .units
                .lock()
                .unwrap()
                .unit
                .as_ref()
                .is_none_or(|unit| unit.referenced),
            "{kind:?} went on beside the old build"
        );
        assert_eq!(first.job.kind, kind);
        assert_eq!(world.calls()[0], "stop");
        if kind.asks_pin() {
            assert_eq!(first.auth.prompt, Some(1));
            shell.cancel().await;
        }
        task.await.unwrap();
    }
}

#[tokio::test]
async fn no_run_goes_on_beside_a_build_that_stays() {
    let world = World::new(Units::default()).await;
    let [install, build] = [LAUNCHES[0], LAUNCHES[1]].map(|launch| launch(&world));
    let stays = || Units { stubborn: true, ..Units::left_over("active", Duration::ZERO) };
    let other = World::new(stays()).await;
    *world.units.lock().unwrap() = stays();
    let watch = async {
        let task = other.spawn(install);
        let mut shell = other.shell().await;
        let first = shell.until(|_| true).await;
        assert_eq!(first.auth.prompt, None, "a prompt beside a build");
        assert_eq!(first.job.phase, Some(Phase::Failed));
        assert_eq!(task.await.unwrap(), 1);
        assert_eq!(
            other.log("system-update.log"),
            format!("{}\n", first.job.error)
        );
        let notice = Notice::finish(&first.job).unwrap();
        assert_eq!(notice.summary, "The update did not start");
        assert_eq!(
            notice.body,
            "An AUR build still runs and could not be stopped."
        );
        assert_eq!(notice.actions, [("log", "Open log")]);
        first.job.error
    };
    let (error, (code, job)) = tokio::join!(watch, world.run(build));
    assert_eq!(code, 1);
    assert_eq!(job.phase, Some(Phase::Failed));
    for error in [error, job.error] {
        assert_eq!(
            error,
            "An AUR build still runs and could not be stopped"
        );
    }
    assert_eq!(world.calls(), ["stop"]);
}

#[tokio::test]
async fn nothing_builds_beside_a_unit_that_does_not_end() {
    let units = Units { lose_reply: true, stubborn: true, ..Units::default() };
    let world = World::new(units).await;
    let digest = world.approve("example-tool", "exec sleep 60\n", "");
    let bases = vec![(String::from("example-tool"), digest), world.good("example-other")];
    let (code, job) = world
        .run(Launch::AurBuild { bases })
        .await;
    assert_eq!(code, 1);
    assert_eq!(job.failed, ["example-tool"]);
    assert_eq!(job.error, "systemd did not end the build");
    assert_eq!(world.calls(), ["start", "unref", "stop"]);
    assert_eq!(world.store().ready(), None);
}

/// Nobody can then say that no build runs.
#[tokio::test]
async fn a_run_that_cannot_ask_systemd_shows_no_prompt() {
    let world = World::new(Units::default()).await;
    let mut config = world.config(Launch::Install { total: 1, tools: Vec::new() });
    config.bus = Bus::At(format!(
        "unix:path={}",
        world.root.join("no-bus").display()
    ));
    let code = tokio::time::timeout(WAIT, runner::run(config))
        .await
        .unwrap();
    assert_eq!(code, 1);
    let job = world.last();
    assert_eq!(job.phase, Some(Phase::Failed));
    assert_eq!(
        job.error,
        "systemd did not say whether an AUR build still runs"
    );
    let notice = Notice::finish(&job).unwrap();
    assert_eq!(notice.actions, [("log", "Open log")]);
}

#[tokio::test]
async fn only_the_named_public_keys_go_into_the_build_folder() {
    let world = World::new(Units::default()).await;
    let made = world.made("example-tool", "2-1", "", None);
    let script = format!(
        "stat -c %a \"$GNUPGHOME/pubring.gpg\"\ncat \"$GNUPGHOME/pubring.gpg\"\ncp '{}' \"$PKGDEST\"\n",
        made.display()
    );
    let key = "0123456789ABCDEF0123456789ABCDEF01234567";
    let digest = world.approve(
        "example-tool",
        &script,
        &format!(
            "\tvalidpgpkeys = {key}\n\tvalidpgpkeys = --export-secret-keys\n\tvalidpgpkeys = DEADBEEF"
        ),
    );
    let (_, job) = world
        .build(&[(String::from("example-tool"), digest)])
        .await;
    assert_eq!(job.phase, Some(Phase::Done));
    assert_eq!(
        fs::read_to_string(world.root.join("gpg.log")).unwrap(),
        format!("--batch --export -- {key}\n")
    );
    assert_eq!(
        world.log("aur-build-example-tool.log"),
        "600\npublic keys\n"
    );

    let world = World::new(Units::default()).await;
    let base = world.good("example-tool");
    world.build(&[base]).await;
    assert!(!world.root.join("gpg.log").exists());
}

/// The state names the package, and the run takes no PIN and outlives the limit for one.
#[tokio::test]
async fn a_build_has_no_pin_and_no_pin_limit() {
    let world = World::new(Units::default()).await;
    let made = world.made("example-tool", "2-1", "", None);
    let digest = world.approve(
        "example-tool",
        &format!(
            "sleep 0.6\ncp '{}' \"$PKGDEST\"\n",
            made.display()
        ),
        "",
    );
    let bases = vec![(String::from("example-tool"), digest)];
    let task = world.spawn(Launch::AurBuild { bases });
    let mut shell = world.shell().await;
    let report = shell
        .until(|report| report.job.item.is_some())
        .await;
    assert_eq!(report.job.kind, Kind::AurBuild);
    assert_eq!(report.job.phase, Some(Phase::Running));
    assert_eq!(
        (
            report.job.item.as_deref(),
            report.job.index,
            report.job.count
        ),
        (Some("example-tool"), 1, 1)
    );
    assert_eq!(report.auth.prompt, None);
    assert!(report.auth.can_stop);
    assert_eq!(
        shell
            .ask(&pin_line(RUN_ID, 1, b"123456"))
            .await,
        FromRunner::Refused(String::from("the run asks for no PIN"))
    );
    let done = shell
        .until(|report| report.job.phase == Some(Phase::Done))
        .await;
    assert!(!done.auth.can_stop);
    assert_eq!(task.await.unwrap(), 0);
}

#[tokio::test]
async fn a_cancel_in_each_step_leaves_only_the_approval() {
    let key = "\tvalidpgpkeys = 0123456789ABCDEF0123456789ABCDEF01234567";
    for step in ["keys", "start", "build", "check", "second"] {
        let world = World::new(Units::default()).await;
        let made = world.made("example-b", "2-1", "", None);
        let copy = format!("cp '{}' \"$PKGDEST\"\n", made.display());
        let (script, srcinfo) = match step {
            "keys" => (copy.as_str(), key),
            "build" | "second" => ("trap '' TERM\necho started\nsleep 60\n", ""),
            _ => (copy.as_str(), ""),
        };
        let digest = world.approve("example-b", script, srcinfo);
        let mut bases = vec![(String::from("example-b"), digest)];
        match step {
            "keys" => world.hold("hold-gpg"),
            "start" => world.units.lock().unwrap().job_delay = Duration::from_secs(20),
            "check" => world.hold("hold-query"),
            "second" => bases.insert(0, world.good("example-a")),
            _ => {}
        }
        let task = world.spawn(Launch::AurBuild { bases });
        let mut shell = world.shell().await;
        world
            .until(step, |world| match step {
                "keys" => world.root.join("gpg.log").exists(),
                "start" => world.calls() == ["start"],
                "check" => world.root.join("pacman.log").exists(),
                _ => world.log("aur-build-example-b.log") == "started\n",
            })
            .await;
        assert_eq!(
            shell
                .ask(cancel_line("1").as_bytes())
                .await,
            FromRunner::Refused(String::from("another run"))
        );
        assert_eq!(shell.cancel().await, FromRunner::Ok, "{step}");
        if step == "check" {
            assert_eq!(
                shell.cancel().await,
                FromRunner::Refused(String::from("the run was cancelled"))
            );
            world.release("hold-query");
        }
        let end = shell
            .until(|report| !report.auth.can_stop && report.job.phase == Some(Phase::Cancelled))
            .await;
        assert_eq!(end.job.kind, Kind::AurBuild);
        assert_eq!(task.await.unwrap(), 2, "{step}");
        assert_eq!(world.last().phase, Some(Phase::Cancelled));
        assert!(
            world
                .units
                .lock()
                .unwrap()
                .unit
                .is_none(),
            "{step} left a unit"
        );
        world.assert_only_approved("example-b", digest);
        assert!(!world.folder("example-a").exists());
        if step == "keys" {
            assert!(world.calls().is_empty());
            world.release("hold-gpg");
        }
    }
}

/// systemd ends the build before it tells the runner, for example at a reboot.
#[tokio::test]
async fn a_build_that_ends_with_its_runner_did_not_fail() {
    for (runner, cancelled) in [
        (Some(("active", 0)), false),
        (Some(("active", 7)), true),
        (Some(("deactivating", 0)), true),
        (None, false),
    ] {
        let world = World::new(Units { runner, ..Units::default() }).await;
        let failing = world.approve("example-b", "exit 1\n", "");
        let bases = [world.good("example-a"), (String::from("example-b"), failing)];
        let (code, job) = world.build(&bases).await;
        let failed = world.store().failed("example-b");
        if cancelled {
            assert_eq!(
                (code, job.phase),
                (2, Some(Phase::Cancelled)),
                "{runner:?}"
            );
            assert!(job.failed.is_empty());
            for (base, digest) in bases {
                world.assert_only_approved(&base, digest);
            }
        } else {
            assert_eq!((code, job.phase), (0, Some(Phase::Done)));
            assert_eq!(job.failed, ["example-b"], "{runner:?}");
            assert!(failed.is_some());
        }
    }
}

#[tokio::test]
async fn a_cancel_just_after_a_failed_build_is_a_cancel() {
    let units = Units { unref_delay: Duration::from_millis(400), ..Units::default() };
    let world = World::new(units).await;
    let digest = world.approve("example-tool", "exit 1\n", "");
    let bases = vec![(String::from("example-tool"), digest)];
    let task = world.spawn(Launch::AurBuild { bases });
    let mut shell = world.shell().await;
    world
        .until("the end of the unit", |world| {
            world.calls() == ["start", "unref"]
        })
        .await;
    assert_eq!(shell.cancel().await, FromRunner::Ok);
    assert_eq!(task.await.unwrap(), 2);
    world.assert_only_approved("example-tool", digest);
}

/// What a runner that was killed left, and the folder of an approval that is gone.
#[tokio::test]
async fn a_build_first_removes_folders_that_nothing_names() {
    let world = World::new(Units::default()).await;
    let ready = world.good("example-ready");
    world.build(&[ready]).await;
    let elsewhere = world.root.join("made");
    std::os::unix::fs::symlink(&elsewhere, world.folder("a-link")).unwrap();
    let left = world.folder("example-left");
    fs::create_dir_all(left.join("work/module")).unwrap();
    let locked = fs::Permissions::from_mode(0o500);
    fs::set_permissions(left.join("work/module"), locked).unwrap();
    let digest = world.approve(
        "example-tool",
        &format!("ls '{}'\nexit 1\n", world.places.builds.display()),
        "",
    );
    world
        .build(&[(String::from("example-tool"), digest)])
        .await;
    assert_eq!(
        world.log("aur-build-example-tool.log"),
        "a-link\nexample-ready\nexample-tool\n==> deskshell: makepkg exited with status 1\n"
    );
    assert!(elsewhere.exists());
    assert_eq!(
        names(
            &world
                .folder("example-ready")
                .join("out")
        ),
        ["example-ready-2-1-any.pkg.tar"]
    );

    world.store().drop_ready().unwrap();
    world
        .build(&[(String::from("example-tool"), digest)])
        .await;
    assert_eq!(names(&world.places.builds), ["a-link"]);
}

#[tokio::test]
async fn one_failed_package_does_not_stop_the_others() {
    let world = World::new(Units::default()).await;
    let first = world.good("example-a");
    let failing = world.approve(
        "example-b",
        "echo '==> Starting build()...'\necho '==> ERROR: A failure occurred in build().' >&2\necho '    Aborting...' >&2\nexit 4\n",
        "",
    );
    let last = world.good("example-c");
    let bases = vec![first, (String::from("example-b"), failing), last];
    let task = world.spawn(Launch::AurBuild { bases });
    let mut shell = world.shell().await;
    let third = shell
        .until(|report| report.job.index == 3)
        .await
        .job;
    assert_eq!(third.item.as_deref(), Some("example-c"));
    assert_eq!((third.done, third.count), (Some(1), 3));
    assert_eq!(third.failed, ["example-b"]);
    assert_eq!(task.await.unwrap(), 0);

    let job = world.last();
    assert_eq!(
        (job.phase, job.done),
        (Some(Phase::Done), Some(2))
    );
    assert_eq!(job.failed, ["example-b"]);
    assert_eq!(job.error, "A failure occurred in build().");
    assert_eq!(
        job.log,
        Some(
            world
                .root
                .join("logs/aur-build-example-b.log")
        ),
        "the log is the one of the failed package"
    );
    let bases: Vec<String> = world
        .store()
        .ready()
        .unwrap()
        .bases
        .into_iter()
        .map(|base| base.base)
        .collect();
    assert_eq!(bases, ["example-a", "example-c"]);
    let failed = world
        .store()
        .failed("example-b")
        .unwrap();
    assert_eq!(
        (failed.digest, failed.error.as_str()),
        (failing, "A failure occurred in build().")
    );
    assert!(!world.folder("example-b").exists());
    assert_eq!(
        names(&world.root.join("logs")),
        ["aur-build-example-a.log", "aur-build-example-b.log", "aur-build-example-c.log"]
    );
    assert!(
        world
            .log("aur-build-example-b.log")
            .contains("A failure occurred")
    );
    assert!(
        !world
            .log("aur-build-example-c.log")
            .contains("A failure occurred")
    );
}

#[tokio::test]
async fn a_failure_counts_until_the_next_build_of_its_package_starts() {
    let key = "\tvalidpgpkeys = 0123456789ABCDEF0123456789ABCDEF01234567";
    for cancelled in [false, true] {
        let world = World::new(Units::default()).await;
        let made = world.made("example-a", "2-1", "", None);
        let copy = format!("cp '{}' \"$PKGDEST\"\n", made.display());
        let first = world.approve("example-a", &copy, key);
        let bases = vec![(String::from("example-a"), first), world.good("example-b")];
        for (base, digest) in &bases {
            let failure = Failure { digest: *digest, error: String::from("cc") };
            world
                .store()
                .set_failed(base, &failure)
                .unwrap();
        }
        let failed = |world: &World| {
            ["example-a", "example-b"].map(|base| world.store().failed(base).is_some())
        };
        world.hold("hold-gpg");
        let task = world.spawn(Launch::AurBuild { bases });
        let mut shell = world.shell().await;
        shell
            .until(|report| report.job.index == 1)
            .await;
        assert_eq!(
            failed(&world),
            [false, true],
            "the shell reads it when it hears of the build"
        );
        world
            .until("the first build", |world| {
                world.root.join("gpg.log").exists()
            })
            .await;
        if cancelled {
            shell.cancel().await;
        }
        world.release("hold-gpg");
        task.await.unwrap();
        assert_eq!(failed(&world), [false, cancelled]);
    }
}

#[tokio::test]
async fn why_a_build_failed() {
    let world = World::new(Units::default()).await;
    let digest = world.approve(
        "example-tool",
        "echo '==> Checking runtime dependencies...'
echo '==> Installing missing dependencies...'
echo '==> Missing dependencies:'
echo '  -> example-make'
echo '  -> example-cc>=2'
echo '==> ERROR: Could not resolve all dependencies.'
exit 8
",
        "",
    );
    let base = [(String::from("example-tool"), digest)];
    let (_, job) = world.build(&base).await;
    assert_eq!(
        job.error,
        "Missing dependencies: example-make, example-cc>=2"
    );

    let quiet = world.approve("example-tool", "exit 3\n", "");
    let base = [(String::from("example-tool"), quiet)];
    for (ends_as, error) in [
        (None, "makepkg exited with status 3"),
        (
            Some(("timeout", 2, 15)),
            "The build took longer than 3 hours",
        ),
        (
            Some(("timeout", 1, 3)),
            "The build took longer than 3 hours",
        ),
        (
            Some(("oom-kill", 2, 9)),
            "The build ran out of memory",
        ),
        (
            Some(("signal", 2, 9)),
            "The build ended with signal",
        ),
    ] {
        world.units.lock().unwrap().ends_as = ends_as;
        let (code, job) = world.build(&base).await;
        assert_eq!((code, job.error.as_str()), (1, error));
    }

    // systemd had to end a process that a good build left behind.
    let world = World::new(Units { ends_as: Some(("timeout", 1, 0)), ..Units::default() }).await;
    let base = world.good("example-tool");
    let (code, _) = world.build(&[base]).await;
    assert_eq!(code, 0);
}

/// Each rule of the check, at the place where it holds a package back from the PIN.
#[tokio::test]
async fn a_package_that_is_not_the_approved_one_fails() {
    let world = World::new(Units::default()).await;
    let put = |name: &str, version: &str, info: &str, script| {
        let made = world.made(name, version, info, script);
        let digest = Digest::of(&fs::read(&made).unwrap());
        let folder = world.root.join(digest.to_string());
        fs::create_dir(&folder).unwrap();
        let path = folder.join(made.file_name().unwrap());
        fs::rename(made, &path).unwrap();
        path
    };
    let script = |path: &Path| format!("cp '{}' \"$PKGDEST\"\n", path.display());
    for (path, error) in [
        (
            put("example-tool-docs", "2-1", "", None),
            "example-tool was not built",
        ),
        (
            put("example-tool", "3-1", "", None),
            "example-tool has the version 3-1 in place of 2-1",
        ),
        (
            put(
                "example-tool",
                "2-1",
                "",
                Some("post_install() { :; }\n"),
            ),
            "The install script of example-tool is not the approved one",
        ),
        (
            put(
                "example-tool",
                "2-1",
                "depend = example-lib\n",
                None,
            ),
            "It needs example-lib, which is not installed",
        ),
    ] {
        let digest = world.approve("example-tool", &script(&path), "");
        let (code, job) = world
            .build(&[(String::from("example-tool"), digest)])
            .await;
        assert_eq!((code, job.error.as_str()), (1, error));
        assert_eq!(
            world
                .store()
                .failed("example-tool")
                .unwrap()
                .digest,
            digest
        );
        assert_eq!(world.store().ready(), None);
        assert!(!world.folder("example-tool").exists());
    }
}

#[tokio::test]
async fn a_package_that_the_approval_does_not_name_is_thrown_away() {
    let world = World::new(Units::default()).await;
    let tool = world.made("example-tool", "2-1", "", None);
    let docs = world.made("example-tool-docs", "2-1", "", None);
    let digest = world.approve(
        "example-tool",
        &format!(
            "cp '{}' '{}' \"$PKGDEST\"\n",
            tool.display(),
            docs.display()
        ),
        "",
    );
    world
        .build(&[(String::from("example-tool"), digest)])
        .await;
    let ready = world.store().ready().unwrap();
    assert_eq!(ready.bases[0].packages.len(), 1);
    assert_eq!(
        names(&world.folder("example-tool").join("out")),
        ["example-tool-2-1-any.pkg.tar"]
    );
}

#[tokio::test]
async fn the_packages_of_a_base_are_counted_one_by_one() {
    let world = World::new(Units::default()).await;
    let mut copy = String::new();
    for name in ["example-tool", "example-tool-docs"] {
        let made = world.made(name, "2-1", "", None);
        copy.push_str(&format!("cp '{}' \"$PKGDEST\"\n", made.display()));
    }
    let digest = world.approve("example-tool", &copy, "");
    let store = world.store();
    let mut approval = store.approval("example-tool").unwrap();
    approval
        .packages
        .push(String::from("example-tool-docs"));
    let files = store
        .files("example-tool", &digest)
        .unwrap();
    store
        .approve(&approval, &files)
        .unwrap();
    world.append("installed", "example-tool-docs 1-1");

    let split = (String::from("example-tool"), digest);
    let (_, job) = world.build(&[split]).await;
    assert_eq!(job.done, Some(2));
    let other = world.good("example-other");
    let (_, job) = world.build(&[other]).await;
    assert_eq!(
        job.done,
        Some(3),
        "with the ones of the run before"
    );
}

/// Only files with the approved digest reach a build unit.
#[tokio::test]
async fn files_that_are_not_approved_are_not_built() {
    let world = World::new(Units::default()).await;
    let (name, digest) = world.good("example-tool");
    let (code, job) = world
        .build(&[(name.clone(), Digest::of(b"another"))])
        .await;
    assert_eq!(code, 1);
    assert_eq!(job.error, "These files are not approved any more");
    assert_eq!(world.store().failed(&name), None);

    let stored = world
        .places
        .state
        .join(&name)
        .join(digest.to_string())
        .join("PKGBUILD");
    fs::write(&stored, "echo changed\n").unwrap();
    let (code, job) = world.build(&[(name, digest)]).await;
    assert_eq!(code, 1);
    assert_eq!(
        job.error,
        "The approved files cannot be read: the approved files of example-tool have changed"
    );
    assert!(world.calls().is_empty(), "nothing was started");
}

#[tokio::test]
async fn an_approval_that_changes_during_the_build_drops_the_result() {
    let world = World::new(Units::default()).await;
    let made = world.made("example-tool", "2-1", "", None);
    let script = format!(
        "echo started\nwhile [ ! -e '{}/go' ]; do sleep 0.02; done\ncp '{}' \"$PKGDEST\"\n",
        world.root.display(),
        made.display()
    );
    let old = world.approve("example-tool", &script, "");
    let other = world.good("example-other");
    let bases = vec![(String::from("example-tool"), old), other];
    let task = world.spawn(Launch::AurBuild { bases });
    world
        .until("the build", |world| {
            world.log("aur-build-example-tool.log") == "started\n"
        })
        .await;
    let new = world.approve("example-tool", "exit 1\n", "");
    world.hold("go");
    assert_eq!(task.await.unwrap(), 0);
    let job = world.last();
    assert_eq!(job.failed, ["example-tool"]);
    assert_eq!(
        job.error,
        "example-tool was approved again or taken back during its build"
    );
    assert_eq!(
        job.log,
        Some(
            world
                .root
                .join("logs/aur-build-example-tool.log")
        ),
        "not the log of the package after it"
    );
    world.assert_only_approved("example-tool", new);
    let ready = world.store().ready().unwrap();
    assert_eq!(ready.bases.len(), 1);
    assert_eq!(ready.bases[0].base, "example-other");
}

fn pacman_runs(world: &World) {
    // The change time has the grain of the kernel's clock tick.
    std::thread::sleep(Duration::from_millis(20));
    fs::create_dir(
        world
            .root
            .join("db/local/example-new-1-1"),
    )
    .unwrap();
}

#[tokio::test]
async fn a_system_that_changes_during_the_build_drops_the_result() {
    let world = World::new(Units::default()).await;
    let earlier = world.good("example-earlier");
    world.build(&[earlier]).await;
    let (name, digest) = world.good("example-tool");
    world.hold("hold-query");
    let bases = vec![(name, digest)];
    let task = world.spawn(Launch::AurBuild { bases });
    world
        .until("the check", |world| {
            fs::read_to_string(world.root.join("pacman.log"))
                .is_ok_and(|log| log.contains("-Q -- example-tool"))
        })
        .await;
    pacman_runs(&world);
    world.release("hold-query");
    assert_eq!(task.await.unwrap(), 1);
    let job = world.last();
    assert_eq!(job.phase, Some(Phase::Failed));
    assert_eq!(
        job.error,
        "The system changed during the build. Build the packages again"
    );
    world.assert_only_approved("example-tool", digest);
    assert_eq!(world.store().ready(), None);
    assert!(!world.folder("example-earlier").exists());
}

#[tokio::test]
async fn packages_of_an_earlier_run_stay_ready_until_the_system_changes() {
    let world = World::new(Units::default()).await;
    let first = world.good("example-a");
    world
        .build(std::slice::from_ref(&first))
        .await;
    let failing = (
        String::from("example-b"),
        world.approve("example-b", "exit 1\n", ""),
    );
    let (code, job) = world.build(&[failing]).await;
    assert_eq!((code, job.done), (1, Some(0)));
    assert_eq!(
        world.store().ready().unwrap().bases[0].base,
        "example-a"
    );

    let third = world.good("example-c");
    let (code, job) = world
        .build(std::slice::from_ref(&third))
        .await;
    assert_eq!(
        (code, job.done),
        (0, Some(2)),
        "both are ready now"
    );
    let count = |world: &World| {
        world
            .store()
            .ready()
            .map(|ready| ready.bases.len())
    };
    assert_eq!(count(&world), Some(2));

    // Building it again replaces it.
    let (_, job) = world.build(&[third]).await;
    assert_eq!((job.done, count(&world)), (Some(2), Some(2)));

    pacman_runs(&world);
    let last = world.good("example-d");
    world.build(&[last]).await;
    assert_eq!(count(&world), Some(1));
    assert!(!world.folder("example-a").exists());
}

/// A module cache is read only, and the folder of a package must still go.
#[tokio::test]
async fn read_only_folders_are_removed() {
    let world = World::new(Units::default()).await;
    let made = world.made("example-tool", "2-1", "", None);
    let lock = "mkdir -p \"$BUILDDIR/cache/module\"\necho x > \"$BUILDDIR/cache/module/file\"\nchmod -R a-w \"$BUILDDIR/cache\"\n";
    let digest = world.approve(
        "example-tool",
        &format!("{lock}cp '{}' \"$PKGDEST\"\n", made.display()),
        "",
    );
    let base = [(String::from("example-tool"), digest)];
    let (code, _) = world.build(&base).await;
    assert_eq!(code, 0);
    assert_eq!(names(&world.folder("example-tool")), ["out"]);

    let digest = world.approve("example-tool", &format!("{lock}exit 1\n"), "");
    world
        .build(&[(String::from("example-tool"), digest)])
        .await;
    assert!(!world.folder("example-tool").exists());
}

#[tokio::test]
async fn folders_that_others_could_read_become_private() {
    let world = World::new(Units::default()).await;
    let ours = [world.places.builds.clone(), world.root.join("logs")];
    for folder in &ours {
        fs::create_dir_all(folder).unwrap();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let base = world.good("example-tool");
    world.build(&[base]).await;
    let modes = ours.map(|folder| {
        fs::metadata(folder)
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    });
    assert_eq!(modes, [0o700, 0o700]);
}

/// What the run deletes and offers must be in the build folder itself.
#[tokio::test]
async fn an_output_folder_that_is_a_link_is_refused() {
    let world = World::new(Units::default()).await;
    let made = world.made("example-tool", "2-1", "", None);
    let elsewhere = world.root.join("made");
    fs::write(elsewhere.join("other"), "x").unwrap();
    let digest = world.approve(
        "example-tool",
        &format!(
            "rmdir \"$PKGDEST\"\nln -s '{}' \"$PKGDEST\"\n",
            elsewhere.display()
        ),
        "",
    );
    let (code, job) = world
        .build(&[(String::from("example-tool"), digest)])
        .await;
    assert_eq!(code, 1);
    assert_eq!(job.error, "The build replaced its output folder");
    assert!(made.exists() && elsewhere.join("other").exists());
}

#[tokio::test]
async fn the_log_has_plain_lines_of_both_outputs() {
    let world = World::new(Units::default()).await;
    let digest = world.approve(
        "example-tool",
        "printf '\\033[1;32m==>\\033[0m one\\n'
printf 'load 10%%\\rload 50%%\\rload 100%%\\n' >&2
printf 'no line end'
exit 1
",
        "",
    );
    world
        .build(&[(String::from("example-tool"), digest)])
        .await;
    assert_eq!(
        world.log("aur-build-example-tool.log"),
        "==> one\nload 100%\nno line end\n==> deskshell: makepkg exited with status 1\n"
    );
}

/// The log is shown in a terminal, and the shell draws the error.
#[tokio::test]
async fn no_control_character_of_a_build_gets_into_a_text() {
    let world = World::new(Units::default()).await;
    let digest = world.approve(
        "example-tool",
        "printf '\\033[\\033]0;title\\007one\\302\\233 \\001\\177\\ttwo \\233\\n'
echo x > \"$PKGDEST/$(printf 'a\\033]0;title\\007\\302\\235').pkg.tar\"
",
        "",
    );
    let (code, job) = world
        .build(&[(String::from("example-tool"), digest)])
        .await;
    assert_eq!(code, 1);
    let error = job.error;
    let name = "a\u{fffd}]0;title\u{fffd}\u{fffd}.pkg.tar cannot be read: ";
    assert!(error.starts_with(name), "{error:?}");
    let failed = world
        .store()
        .failed("example-tool")
        .unwrap();
    assert_eq!(failed.error, error);
    assert_eq!(
        world.log("aur-build-example-tool.log"),
        format!("one\u{fffd} \u{fffd}\u{fffd}\ttwo \u{fffd}\n==> deskshell: {error}\n")
    );
}

#[tokio::test]
async fn a_build_of_nothing_or_of_the_same_twice_does_not_run() {
    let world = World::new(Units::default()).await;
    let base = world.good("example-tool");
    for bases in
        [Vec::new(), vec![base.clone(), base], vec![(String::from("../x"), Digest::of(b""))]]
    {
        let code = runner::run(world.config(Launch::AurBuild { bases })).await;
        assert_eq!(code, 1);
        assert!(!world.root.join("run").exists());
    }
}

type Change = fn(&World);
type Edit = fn(&mut ReadyBase);

/// Leaves the entry in `ready.json`, as an approval from between two reads would.
fn approve_again(world: &World) {
    let ready = world.store().ready().unwrap();
    world.approve("example-a", "exit 1\n", "");
    world
        .store()
        .write_ready(&ready)
        .unwrap();
}

fn edit_ready(world: &World, edit: impl FnOnce(&mut ReadyBase)) {
    let mut ready = world.store().ready().unwrap();
    edit(&mut ready.bases[0]);
    world
        .store()
        .write_ready(&ready)
        .unwrap();
}

fn built_file(world: &World) -> PathBuf {
    world.store().ready().unwrap().bases[0].packages[0]
        .file
        .clone()
}

/// The bases that are still ready, and have their packages.
fn still_ready(world: &World) -> Vec<String> {
    let ready = world.store().ready();
    let bases: Vec<String> = ready
        .into_iter()
        .flat_map(|ready| ready.bases)
        .map(|base| base.base)
        .collect();
    for base in ["example-a", "example-b"] {
        assert_eq!(
            world.folder(base).exists(),
            bases.iter().any(|ready| ready == base),
            "{base}"
        );
    }
    bases
}

async fn two_ready() -> (World, Digest) {
    let world = World::new(Units::default()).await;
    let bases = [world.good("example-a"), world.good("example-b")];
    world.build(&bases).await;
    let id = world.store().ready().unwrap().id();
    (world, id)
}

const REFUSED: [(&str, &[&str], Change); 3] = [
    (
        "The system changed since the build. Build the packages again",
        &[],
        pacman_runs,
    ),
    (
        "The approval of example-a changed since the build",
        &["example-b"],
        approve_again,
    ),
    (
        "The built packages changed since the question",
        &["example-a", "example-b"],
        |world| {
            edit_ready(world, |base| {
                base.packages[0].old = String::from("1-0")
            })
        },
    ),
];

#[track_caller]
fn assert_not_installed(world: &World, error: &str, stays: &[&str]) {
    let job = world.last();
    assert_eq!(job.kind, Kind::AurInstall);
    assert_eq!(
        (job.phase, job.error.as_str()),
        (Some(Phase::Failed), error)
    );
    assert_eq!(still_ready(world), stays, "{error}");
    assert_eq!(world.store().installed("example-a"), None);
    // The fake child would leave its folder.
    assert!(
        !world
            .root
            .join("run/update-fake")
            .exists(),
        "sudo was started"
    );
    assert_eq!(world.log("aur-install.log"), format!("{error}\n"));
}

#[tokio::test]
async fn a_result_that_cannot_be_installed_asks_for_no_pin() {
    for (error, stays, change) in REFUSED {
        let (world, id) = two_ready().await;
        change(&world);
        // A run that asks ends as cancelled when no PIN comes.
        world
            .run(Launch::AurInstall { id, total: 2 })
            .await;
        assert_not_installed(&world, error, stays);
    }

    let world = World::new(Units::default()).await;
    let (code, job) = world
        .run(Launch::AurInstall { id: Digest::of(b""), total: 1 })
        .await;
    assert_eq!(code, 1);
    assert_eq!(job.error, "No built packages are there");
}

/// After the PIN and before sudo.
/// The run is over before the shell connects, and a start fails until the unit is gone.
#[tokio::test]
async fn a_shell_that_comes_after_the_end_does_not_wait_for_the_linger() {
    let (world, _) = two_ready().await;
    let mut config = world.config(Launch::AurInstall { id: Digest::of(b"other"), total: 2 });
    config.linger = WAIT * 10;
    let task = tokio::spawn(runner::run(config));
    let last = world
        .root
        .join("run/update")
        .join(LAST_FILE);
    let ended = async {
        while !last.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(WAIT, ended)
        .await
        .expect("the run ends");
    assert!(!task.is_finished(), "it waits for a shell");
    let mut shell = world.shell().await;
    shell
        .until(|report| report.job.phase == Some(Phase::Failed))
        .await;
    let code = tokio::time::timeout(WAIT, task)
        .await
        .expect("the runner goes once a shell has the end")
        .unwrap();
    assert_eq!(code, 1);
}

#[tokio::test]
async fn an_aur_install_takes_only_what_the_sheet_showed() {
    let changed = "The built package example-a changed";
    let files: [(&str, &[&str], Change); 2] = [
        (changed, &[], |world| {
            fs::write(built_file(world), "x").unwrap();
        }),
        (changed, &[], |world| {
            let file = built_file(world);
            let copy = world.root.join("copy");
            fs::rename(&file, &copy).unwrap();
            std::os::unix::fs::symlink(&copy, &file).unwrap();
        }),
    ];
    for (error, stays, change) in REFUSED.into_iter().chain(files) {
        let (world, id) = two_ready().await;
        assert_eq!(world.install(id, change).await, 1);
        assert_not_installed(&world, error, stays);
        // pacman reads only files that were checked first.
        assert_eq!(asked(&world), 1);
    }
}

/// The sheet showed what `ready.json` says, so that has to be true.
#[tokio::test]
async fn an_aur_install_trusts_only_the_packages_themselves() {
    let edits: [Edit; 4] = [
        |base| base.packages[0].old = String::from("1-0"),
        |base| base.packages[0].sha256 = Digest::of(b""),
        |base| base.packages.clear(),
        |base| {
            base.packages
                .push(base.packages[0].clone())
        },
    ];
    for (index, edit) in edits.into_iter().enumerate() {
        let (world, _) = two_ready().await;
        edit_ready(&world, edit);
        let id = world.store().ready().unwrap().id();
        assert_eq!(world.install(id, |_| {}).await, 1, "edit {index}");
        assert_not_installed(&world, "The built package example-a changed", &[]);
    }
}

/// How often pacman was asked what it would install.
fn asked(world: &World) -> usize {
    fs::read_to_string(world.root.join("pacman.log"))
        .unwrap()
        .lines()
        .filter(|line| line.starts_with("-U "))
        .count()
}

fn plan(world: &World, script: &str) {
    fs::write(world.root.join("plan"), script).unwrap();
}

#[tokio::test]
async fn an_aur_install_brings_only_the_built_packages() {
    let plans = [
        (
            "echo 'example-a 2-1'; echo 'example-lib 5-1'; echo 'example-b 2-1'",
            "pacman would also install example-lib. Install it by hand, then build again",
        ),
        (
            "echo 'example-lib 5-1'; echo 'example-lib32 1:5-1'; echo 'example-a 2-1'",
            "pacman would also install example-lib, example-lib32. Install them by hand, then build again",
        ),
        (
            "echo 'example-a 2-1'",
            "pacman would not install example-b",
        ),
        (
            "echo 'example-b 2-1'; echo 'example-a 2-2'",
            "pacman would install example-a 2-2 in place of 2-1",
        ),
        ("true", "pacman would not install example-a"),
    ];
    for (script, error) in plans {
        let (world, id) = two_ready().await;
        plan(&world, script);
        let (code, job) = world
            .run(Launch::AurInstall { id, total: 2 })
            .await;
        assert_eq!(code, 1, "{error}");
        assert_not_installed(&world, error, &["example-a", "example-b"]);
        assert_eq!(job.folder.as_ref(), Some(&world.places.builds));
        assert_eq!(asked(&world), 1);

        let (world, id) = two_ready().await;
        let code = world
            .install(id, |world| plan(world, script))
            .await;
        assert_eq!(code, 1, "{error}");
        assert_not_installed(&world, error, &["example-a", "example-b"]);
        assert_eq!(
            world.last().folder.as_ref(),
            Some(&world.places.builds)
        );
        assert_eq!(asked(&world), 2);
    }
}

/// `ready.json` is only believed as far as pacman reads the same from the files.
#[tokio::test]
async fn a_wrong_name_or_version_in_ready_json_asks_for_no_pin() {
    let edits: [(Edit, &str); 2] = [
        (
            |base| base.packages[0].version = String::from("3-1"),
            "pacman would install example-a 2-1 in place of 3-1",
        ),
        (
            |base| base.packages[0].name = String::from("example-other"),
            "pacman would also install example-a. Install it by hand, then build again",
        ),
    ];
    for (edit, error) in edits {
        let (world, _) = two_ready().await;
        edit_ready(&world, edit);
        let id = world.store().ready().unwrap().id();
        world
            .run(Launch::AurInstall { id, total: 2 })
            .await;
        assert_not_installed(&world, error, &["example-a", "example-b"]);
    }
}

fn sudo_started(world: &World) -> bool {
    world
        .root
        .join("run/update-fake")
        .exists()
}

/// `pacman -U` then ends with the same error, or does what it can.
#[tokio::test]
async fn an_aur_install_goes_on_when_pacman_has_no_plan() {
    for (script, output) in [
        (
            "echo ':: unable to satisfy a dependency'; printf 'error: failed\\033[1m to prepare\\n' >&2; exit 1",
            "==> deskshell: pacman did not say what it would install (exit status: 1)\n\
             :: unable to satisfy a dependency\nerror: failed\u{fffd}[1m to prepare\n",
        ),
        (
            "echo 'example-a 2-1'; echo 'no package at all'",
            "==> deskshell: pacman did not say what it would install (exit status: 0)\n\
             example-a 2-1\nno package at all\n",
        ),
        (
            "kill -9 $$",
            "==> deskshell: pacman did not say what it would install (signal: 9 (SIGKILL))\n",
        ),
    ] {
        let (world, id) = two_ready().await;
        plan(&world, script);
        world.install(id, |_| {}).await;
        assert!(sudo_started(&world), "{script}");
        assert_eq!(asked(&world), 2);
        let log = world.log("aur-install.log");
        assert!(log.starts_with(output), "{log}");
        assert_eq!(log.matches("==> deskshell").count(), 1, "{log}");
    }
}

#[tokio::test]
async fn an_aur_install_reads_only_the_plan_of_pacman() {
    let (world, id) = two_ready().await;
    // The extra line says that the call had an input or the language of the session.
    plan(
        &world,
        "echo 'warning: example-a-2-1 is up to date -- reinstalling' >&2
echo 'example-b 2-1'
echo 'example-a 2-1'
if [ \"$LC_ALL\" != C ] || read -r _; then echo 'example-extra 1-1'; fi
",
    );
    world.install(id, |_| {}).await;
    assert!(sudo_started(&world), "{}", world.last().error);
    let log = world.log("aur-install.log");
    assert!(
        !log.contains("reinstalling") && !log.contains("==> deskshell"),
        "{log}"
    );
    let calls = fs::read_to_string(world.root.join("pacman.log")).unwrap();
    let files = ["example-a", "example-b"].map(|base| {
        world
            .folder(base)
            .join(format!("out/{base}-2-1-any.pkg.tar"))
            .display()
            .to_string()
    });
    let call = format!(
        "-U --print --print-format %n %v --noconfirm --color never -- {}",
        files.join(" ")
    );
    assert_eq!(
        calls
            .lines()
            .filter(|line| *line == call)
            .count(),
        2,
        "{calls}"
    );
}

#[tokio::test]
async fn an_aur_install_does_not_wait_for_a_plan_forever() {
    let (world, _) = two_ready().await;
    plan(&world, "exec sleep 60");
    let ready = world.store().ready().unwrap();
    let started = Instant::now();
    let limit = Duration::from_millis(200);
    assert_eq!(
        planned(&world.places, &ready, limit).await,
        Ok(vec![String::from(
            "==> deskshell: pacman did not say what it would install (no answer in time)"
        )])
    );
    assert!(started.elapsed() < WAIT);
}

/// The built packages wait for the next try.
#[tokio::test]
async fn an_aur_install_without_a_pin_in_time_keeps_the_packages() {
    let world = World::new(Units::default()).await;
    let base = world.good("example-tool");
    world.build(&[base]).await;
    let ready = world.store().ready().unwrap();
    let (code, job) = world
        .run(Launch::AurInstall { id: ready.id(), total: 1 })
        .await;
    assert_eq!((code, job.phase), (2, Some(Phase::Cancelled)));
    assert_eq!(world.store().ready(), Some(ready));
}
