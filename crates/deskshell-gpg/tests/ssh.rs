//! The proxy in process in front of a fake ssh-agent socket, beside a fake gpg-agent.

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use deskshell_gpg::install::{self, FileId, Names, Restored};
use deskshell_gpg::{Exit, Paths, Timing, sys};
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, MutexGuard, oneshot};
use tokio::task::JoinHandle;
use tokio::time::timeout;

const fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

const TIMING: Timing = Timing { delay: ms(100), retry: ms(50), check: ms(50), probe: ms(200) };

const SIGN_REQUEST: u8 = 13;
const SIGN_RESPONSE: u8 = 14;

/// A throwaway P-384 key and the keygrip libgcrypt gives it.
const CARD_BLOB: &str = "\
    0000001365636473612d736861322d6e69737470333834000000086e697374703338340000006104\
    4400b5cd1188a712da15889def4b88a7854a43da04858325422873e6acef70228d65fef6633d8583\
    addad0d2be050abf29a94624545a1339f439eb07b54491afabd76df91ddfb5db75d513d8141596ef\
    fba2b101982bd56e5825d77618e63118";
const CARD_GRIP: &str = "871A129D043CC651B5CB3A6BE1B3A4B802A09B2F";
/// A throwaway Ed25519 key with no file in the home.
const OTHER_BLOB: &str = "\
    0000000b7373682d6564323535313900000020bb432bd7b0e6b359540643073b3d7be7123c7ea129\
    ab98d156826acea7161c25";

/// One test at a time, so a test's fork never holds another test's lock.
async fn serial() -> MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::const_new(());
    SERIAL.lock().await
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

fn string(value: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(value.len())
        .unwrap()
        .to_be_bytes()
        .to_vec();
    out.extend_from_slice(value);
    out
}

fn message(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(body.len() + 1)
        .unwrap()
        .to_be_bytes()
        .to_vec();
    out.push(kind);
    out.extend_from_slice(body);
    out
}

fn sign_request(blob: &str) -> Vec<u8> {
    let mut body = string(&hex(blob));
    body.extend(string(b"session data to sign"));
    body.extend(0u32.to_be_bytes());
    message(SIGN_REQUEST, &body)
}

async fn read_message(stream: &mut UnixStream) -> Option<(u8, Vec<u8>)> {
    let mut len = [0; 4];
    stream.read_exact(&mut len).await.ok()?;
    let mut body = vec![0; u32::from_be_bytes(len) as usize];
    stream
        .read_exact(&mut body)
        .await
        .ok()?;
    let kind = *body.first()?;
    Some((kind, body.split_off(1)))
}

/// Enough of gpg-agent's ssh-agent server: signatures take `delay`.
struct FakeSshAgent {
    task: JoinHandle<()>,
    id: FileId,
}

impl FakeSshAgent {
    fn bind(path: &Path, delay: Duration) -> Self {
        let listener = UnixListener::bind(path).unwrap();
        let id = FileId::of(path).unwrap();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve_ssh(stream, delay));
            }
        });
        Self { task, id }
    }
}

impl Drop for FakeSshAgent {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve_ssh(mut stream: UnixStream, delay: Duration) {
    while let Some((kind, _)) = read_message(&mut stream).await {
        let reply = match kind {
            11 => message(12, &0u32.to_be_bytes()),
            SIGN_REQUEST => {
                tokio::time::sleep(delay).await;
                message(SIGN_RESPONSE, &string(b"signature"))
            }
            _ => message(5, b""),
        };
        if stream.write_all(&reply).await.is_err() {
            return;
        }
    }
}

struct SshClient(UnixStream);

impl SshClient {
    async fn connect(path: &Path) -> Self {
        Self(
            timeout(WAIT, UnixStream::connect(path))
                .await
                .unwrap()
                .unwrap(),
        )
    }

    async fn send(&mut self, bytes: &[u8]) {
        self.0.write_all(bytes).await.unwrap();
    }

    async fn reply(&mut self) -> u8 {
        timeout(WAIT, read_message(&mut self.0))
            .await
            .expect("a reply in time")
            .expect("a reply before EOF")
            .0
    }
}

fn add_card_key(s: &Session) {
    fs::write(
        s.home
            .join("private-keys-v1.d")
            .join(format!("{CARD_GRIP}.key")),
        "Key: (shadowed-private-key (ecc (curve \"NIST P-384\")))\n",
    )
    .unwrap();
}

struct Running {
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<Exit>,
}

fn start(paths: Paths) -> Running {
    let (stop, stopped) = oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        let shutdown = async {
            let _ = stopped.await;
        };
        deskshell_gpg::run(&paths, TIMING, shutdown).await
    });
    Running { stop: Some(stop), task }
}

impl Running {
    async fn stop(mut self) -> Exit {
        let _ = self.stop.take().unwrap().send(());
        timeout(WAIT, &mut self.task)
            .await
            .unwrap()
            .unwrap()
    }

    async fn crash(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

fn with_ssh(s: &Session) -> Paths {
    Paths { ssh: true, ..s.paths() }
}

async fn installed(names: &Names, agent: FileId) {
    until("the proxy to take over", || {
        FileId::of(&names.backend) == Some(agent)
            && FileId::of(&names.public).is_some_and(|id| id != agent)
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn card_signatures_through_the_ssh_socket_are_waits() {
    let _serial = serial().await;
    let s = Session::new("ssh-sign");
    add_card_key(&s);
    let ssh = Names::ssh(&s.names.public);
    let mut watch = DeleteWatch::new(s.gnupg_dir());
    let agent = FakeAgent::bind(&s.names.public, Script::default());
    let ssh_agent = FakeSshAgent::bind(&ssh.public, ms(400));
    let proxy = start(with_ssh(&s));
    installed(&s.names, agent.id).await;
    installed(&ssh, ssh_agent.id).await;
    let mode = fs::metadata(&ssh.public)
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let mut state = StateClient::connect(&s.state_socket).await;
    assert_eq!(&state.frame().await, b"GPG_0");

    let mut client = SshClient::connect(&ssh.public).await;
    client
        .send(&message(27, &string(b"session-bind@openssh.com")))
        .await;
    assert_eq!(client.reply().await, 5);
    client.send(&message(11, b"")).await;
    assert_eq!(client.reply().await, 12);
    client
        .send(&sign_request(OTHER_BLOB))
        .await;
    state.none_within(ms(300)).await;
    assert_eq!(client.reply().await, SIGN_RESPONSE);
    state.none_within(ms(150)).await;

    client
        .send(&sign_request(CARD_BLOB))
        .await;
    assert_eq!(&state.frame().await, b"GPG_1");
    assert_eq!(client.reply().await, SIGN_RESPONSE);
    assert_eq!(&state.frame().await, b"GPG_0");

    client
        .send(&sign_request(CARD_BLOB))
        .await;
    assert_eq!(&state.frame().await, b"GPG_1");
    drop(client);
    assert_eq!(
        &state.frame().await,
        b"GPG_0",
        "a client that leaves ends its wait"
    );

    assert_eq!(proxy.stop().await, Exit::Stopped);
    assert_eq!(FileId::of(&s.names.public), Some(agent.id));
    assert_eq!(FileId::of(&ssh.public), Some(ssh_agent.id));
    assert!(!exists(&ssh.backend));
    assert!(!exists(&ssh.new));
    assert!(!exists(&ssh.link));
    watch.assert_agent_would_live();
    watch.assert_kept("S.gpg-agent.ssh");
}

#[tokio::test(flavor = "current_thread")]
async fn the_ssh_socket_may_come_later_and_a_restore_covers_it() {
    let _serial = serial().await;
    let s = Session::new("ssh-later");
    add_card_key(&s);
    let ssh = Names::ssh(&s.names.public);
    let mut watch = DeleteWatch::new(s.gnupg_dir());
    let agent = FakeAgent::bind(&s.names.public, Script::default());
    let proxy = start(with_ssh(&s));
    installed(&s.names, agent.id).await;
    let mut client = AgentClient::connect(&s.names.public).await;
    client.send("GETINFO pid\n").await;
    assert_eq!(client.line().await, format!("D {AGENT_PID}"));
    drop(client);

    let ssh_agent = FakeSshAgent::bind(&ssh.public, ms(0));
    installed(&ssh, ssh_agent.id).await;
    let mut client = SshClient::connect(&ssh.public).await;
    client.send(&message(11, b"")).await;
    assert_eq!(client.reply().await, 12);
    drop(client);

    proxy.crash().await;
    assert_eq!(
        install::restore(&s.names.public, TIMING.probe)
            .await
            .unwrap(),
        Restored::Done
    );
    assert_eq!(FileId::of(&s.names.public), Some(agent.id));
    assert_eq!(FileId::of(&ssh.public), Some(ssh_agent.id));
    assert!(!exists(&ssh.backend));
    watch.assert_agent_would_live();
    watch.assert_kept("S.gpg-agent.ssh");
}

#[tokio::test(flavor = "current_thread")]
async fn a_pinentry_holds_an_ssh_signature_off_until_it_exits() {
    let _serial = serial().await;
    let s = Session::new("ssh-pinentry");
    add_card_key(&s);
    let ssh = Names::ssh(&s.names.public);
    let agent = FakeAgent::bind(&s.names.public, Script::default());
    let ssh_agent = FakeSshAgent::bind(&ssh.public, ms(1600));
    let paths = with_ssh(&s);
    let uid = sys::uid();
    let agent_dir = paths.proc_dir.join("4242");
    fs::create_dir_all(agent_dir.join("task/4242")).unwrap();
    fs::write(agent_dir.join("comm"), "gpg-agent\n").unwrap();
    fs::write(
        agent_dir.join("status"),
        format!("Name:\tgpg-agent\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n"),
    )
    .unwrap();
    let children = agent_dir.join("task/4242/children");
    fs::write(&children, "").unwrap();
    let proxy = start(paths.clone());
    installed(&s.names, agent.id).await;
    installed(&ssh, ssh_agent.id).await;
    let mut state = StateClient::connect(&s.state_socket).await;
    assert_eq!(&state.frame().await, b"GPG_0");

    let mut pinentry = Command::new("sleep")
        .arg("1")
        .spawn()
        .unwrap();
    let pid = pinentry.id();
    let pinentry_dir = paths.proc_dir.join(pid.to_string());
    fs::create_dir_all(&pinentry_dir).unwrap();
    fs::write(pinentry_dir.join("comm"), "pinentry-gnome3\n").unwrap();
    fs::write(&children, format!("{pid} ")).unwrap();

    let mut client = SshClient::connect(&ssh.public).await;
    client
        .send(&sign_request(CARD_BLOB))
        .await;
    state.none_within(ms(600)).await;
    until("the pinentry to exit", || {
        pinentry.try_wait().unwrap().is_some()
    })
    .await;
    assert_eq!(&state.frame().await, b"GPG_1");
    assert_eq!(client.reply().await, SIGN_RESPONSE);
    assert_eq!(&state.frame().await, b"GPG_0");

    assert_eq!(proxy.stop().await, Exit::Stopped);
}

#[tokio::test(flavor = "current_thread")]
async fn a_restart_of_the_ssh_proxy_leaves_a_gpg_wait_on() {
    let _serial = serial().await;
    let s = Session::new("ssh-restart");
    let ssh = Names::ssh(&s.names.public);
    let script = Script { op_delay: ms(1500), pinentry: None };
    let agent = FakeAgent::bind(&s.names.public, script);
    let ssh_agent = FakeSshAgent::bind(&ssh.public, ms(0));
    let proxy = start(with_ssh(&s));
    installed(&s.names, agent.id).await;
    installed(&ssh, ssh_agent.id).await;
    let mut state = StateClient::connect(&s.state_socket).await;
    assert_eq!(&state.frame().await, b"GPG_0");

    let mut client = AgentClient::connect(&s.names.public).await;
    client
        .send(&format!("SIGKEY {CARD}\n"))
        .await;
    assert_eq!(client.line().await, "OK");
    client.send("PKSIGN\n").await;
    assert_eq!(&state.frame().await, b"GPG_1");

    let other = s.gnupg_dir().join("other");
    let _other = std::os::unix::net::UnixListener::bind(&other).unwrap();
    fs::rename(&other, &ssh.public).unwrap();
    state.none_within(ms(500)).await;
    assert_eq!(client.line().await, "D (7:sig-val)");
    assert_eq!(client.line().await, "OK");
    assert_eq!(&state.frame().await, b"GPG_0");

    assert_eq!(proxy.stop().await, Exit::Stopped);
}
