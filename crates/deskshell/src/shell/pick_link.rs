//! The shell's side of the color pick: the held call, the lock check, the copy and its notices.

use deskshell_core::screenshot::pixels::{self, Rgb};
use deskshell_ipc::{Reply, Request};
use deskshell_notify::Command as NotifyCommand;
use iced::Task;
use tokio::sync::oneshot;
use tracing::{debug, info, warn};

use super::clipboard_link::{self, CopyError};
use super::screenshot_link::locked;
use super::{Message, Shell};
use crate::panel;
use crate::screenshot::flow::Frames;
use crate::screenshot::notice;

pub const CANCELLED: &str = "cancelled";
pub const LOCKED: &str = "locked";
pub const BUSY: &str = "busy";

/// The clicked frame pixel. Its color is read only once the lock check passed.
#[derive(Debug)]
pub struct Spot {
    frames: Frames,
    index: usize,
    at: (u32, u32),
}

impl Spot {
    fn rgb(&self) -> Option<Rgb> {
        let frame = self.frames.get(self.index)?;
        pixels::Frame::new(
            frame.width,
            frame.height,
            frame.stride as usize,
            &frame.pixels,
        )?
        .rgb(self.at.0, self.at.1)
    }
}

#[derive(Debug)]
enum Stage {
    /// The run is in the flow: its lock reads, the capture or the selector.
    Running,
    /// Clicked, and the lock is read once more before anything is read or published.
    Checking(Spot),
    /// The owner is starting. Dropping the sender aborts it until it answers ready.
    Copying { _abort: oneshot::Sender<()> },
}

/// The run of a pick and its caller, held from the moment the run is reserved until its copy
/// ends. The launcher's pick has no caller.
#[derive(Debug)]
pub struct Pick {
    run: u64,
    caller: Option<Request>,
    stage: Stage,
}

impl Pick {
    fn answer(self, text: &str) {
        if let Some(caller) = self.caller {
            caller.reply(Reply::Text(text.to_owned()));
        }
    }

    fn caller_gone(&self) -> bool {
        self.caller
            .as_ref()
            .is_some_and(Request::is_cancelled)
    }
}

#[derive(Debug)]
pub enum Event {
    Hangup(u64),
    /// A lock read outside the screenshot flow saw the session locked.
    LockSeen,
    Checked {
        run: u64,
        locked: bool,
    },
    Copied {
        run: u64,
        rgb: Rgb,
        result: Result<(), CopyError>,
    },
}

impl Shell {
    /// After the flow reserved `run`, so the sweep already answered an older pick.
    pub(super) fn pick_reserved(
        &mut self,
        run: u64,
        mut request: Option<Request>,
    ) -> Task<Message> {
        let hangup = request
            .as_mut()
            .and_then(Request::take_hangup);
        info!(run, held = request.is_some(), "color pick");
        self.shots.pick = Some(Pick { run, caller: request, stage: Stage::Running });
        match hangup {
            Some(hangup) => Task::future(async move {
                hangup.await;
                Message::Pick(Event::Hangup(run))
            }),
            None => Task::none(),
        }
    }

    /// An explicit answer for `run`, given before the sweep could call it a cancel.
    pub(super) fn pick_answer(&mut self, run: u64, answer: &str) {
        if let Some(pick) = self
            .shots
            .pick
            .take_if(|pick| pick.run == run)
        {
            info!(run, answer, "the color pick ends");
            pick.answer(answer);
        }
    }

    /// Answers a pick whose run left the flow or was replaced by a newer run.
    pub(super) fn pick_sweep(&mut self) {
        let flow = &self.shots.flow;
        let ended = self
            .shots
            .pick
            .as_ref()
            .is_some_and(|pick| match pick.stage {
                Stage::Running => flow.current() != pick.run || !flow.is_active(),
                Stage::Checking(_) | Stage::Copying { .. } => flow.current() != pick.run,
            });
        if !ended {
            return;
        }
        if let Some(pick) = self.shots.pick.take() {
            info!(
                run = pick.run,
                "the color pick ends without a color"
            );
            pick.answer(CANCELLED);
        }
    }

    pub(super) fn pick_event(&mut self, event: Event) -> Task<Message> {
        match event {
            Event::Hangup(run) => self.pick_hangup(run),
            Event::LockSeen => {
                self.pick_lock_seen("a lock read saw the session locked");
                Task::none()
            }
            Event::Checked { run, locked } => self.pick_checked(run, locked),
            Event::Copied { run, rgb, result } => {
                self.pick_copied(run, rgb, result);
                Task::none()
            }
        }
    }

    /// The server ends the hangup future on a reply, a hangup or its deadline. Only a caller
    /// that can no longer be answered cancels its own run, whatever its stage.
    fn pick_hangup(&mut self, run: u64) -> Task<Message> {
        if self
            .shots
            .copying
            .take_if(|pick| pick.run == run && pick.caller_gone())
            .is_some()
        {
            info!(
                run,
                "the caller hung up, the color copy is aborted"
            );
            return Task::none();
        }
        let gone = self
            .shots
            .pick
            .as_ref()
            .is_some_and(|pick| pick.run == run && pick.caller_gone());
        if gone { self.pick_cancel_run(CANCELLED, "the caller hung up") } else { Task::none() }
    }

    pub(super) fn pick_picked(
        &mut self,
        run: u64,
        frames: Frames,
        index: usize,
        at: (u32, u32),
    ) -> Task<Message> {
        let Some(pick) = self
            .shots
            .pick
            .as_mut()
            .filter(|pick| pick.run == run)
        else {
            debug!(run, "a pixel without its pick is dropped");
            return Task::none();
        };
        pick.stage = Stage::Checking(Spot { frames, index, at });
        let systemd = self.systemd.clone();
        Task::future(async move {
            let locked = locked(systemd).await;
            Message::Pick(Event::Checked { run, locked })
        })
    }

    fn pick_checked(&mut self, run: u64, locked: bool) -> Task<Message> {
        let Some(mut pick) = self
            .shots
            .pick
            .take_if(|pick| pick.run == run && matches!(pick.stage, Stage::Checking(_)))
        else {
            debug!(
                run,
                "a stale lock read of a color pick is dropped"
            );
            return Task::none();
        };
        if locked {
            info!(
                run,
                "the session is locked or unknown, the color is not read"
            );
            pick.answer(LOCKED);
            self.pick_stop_copy(LOCKED, "the session is locked");
            return Task::none();
        }
        if pick.caller_gone() {
            info!(run, "the caller is gone, the color is not read");
            return Task::none();
        }
        let (abort, aborted) = oneshot::channel();
        let Stage::Checking(spot) =
            std::mem::replace(&mut pick.stage, Stage::Copying { _abort: abort })
        else {
            return Task::none();
        };
        let Some(rgb) = spot.rgb() else {
            warn!(run, "the picked pixel cannot be read");
            self.send_notify(NotifyCommand::Post(notice::pick_failed(
                "the pixel cannot be read",
            )));
            pick.answer(CANCELLED);
            return Task::none();
        };
        drop(spot);
        info!(run, %rgb, "color picked");
        self.pick_stop_copy(CANCELLED, "a newer color copy starts");
        self.shots.copying = Some(pick);
        #[cfg(test)]
        let owner = self.shots.owner.clone();
        #[cfg(not(test))]
        let owner: Option<Vec<String>> = None;
        let forced_env = self.forced_env.clone();
        let cancel = self
            .clipboard_link
            .requested
            .subscribe();
        let started = *cancel.borrow();
        Task::future(async move {
            let serve = [panel::binary(), "clipboard", "serve"];
            let fake: Vec<&str>;
            let argv: &[&str] = match &owner {
                Some(owner) => {
                    fake = owner
                        .iter()
                        .map(String::as_str)
                        .collect();
                    &fake
                }
                None => &serve,
            };
            let offers = clipboard_link::text_offers(rgb.to_string());
            let aborted = async move {
                let _ = aborted.await;
            };
            let result = clipboard_link::copy_until(
                argv,
                offers,
                &forced_env,
                started,
                cancel,
                aborted,
            )
            .await
            .map(drop);
            Message::Pick(Event::Copied { run, rgb, result })
        })
    }

    fn pick_copied(&mut self, run: u64, rgb: Rgb, result: Result<(), CopyError>) {
        let Some(pick) = self
            .shots
            .copying
            .take_if(|pick| pick.run == run)
        else {
            info!(
                run,
                copied = result.is_ok(),
                "the copy of a cancelled color pick ended, nothing is posted"
            );
            return;
        };
        let hex = rgb.to_string();
        let answer = match result {
            Ok(()) => {
                info!(%rgb, "color copied");
                self.send_notify(NotifyCommand::Post(notice::color(&hex, true)));
                hex
            }
            Err(CopyError::Cancelled) => {
                info!("a clipboard clear cancelled the color copy");
                CANCELLED.to_owned()
            }
            Err(CopyError::Failed(reason)) => {
                warn!(reason, %rgb, "the color was not copied");
                self.send_notify(NotifyCommand::Post(notice::color(&hex, false)));
                hex
            }
        };
        pick.answer(&answer);
    }

    /// `lock lock` and the shell's exit end the pick in any stage, and abort a copy whose owner
    /// has not answered yet.
    pub(super) fn pick_cancel(&mut self, answer: &str, why: &str) -> Task<Message> {
        self.pick_stop_copy(answer, why);
        self.pick_cancel_run(answer, why)
    }

    /// Aborts a copy whose owner has not answered yet. A newer copy calls it with `cancelled`,
    /// so an older pick never takes the selection after it.
    pub(super) fn pick_stop_copy(&mut self, answer: &str, why: &str) {
        if let Some(pick) = self.shots.copying.take() {
            info!(
                run = pick.run,
                why, answer, "the color copy is aborted"
            );
            pick.answer(answer);
        }
    }

    /// Any lock read that saw the session locked stops the copy. A click still in its own lock
    /// check ends too, because that read may predate the lock.
    pub(super) fn pick_lock_seen(&mut self, why: &str) {
        self.pick_stop_copy(LOCKED, why);
        if let Some(pick) = self
            .shots
            .pick
            .take_if(|pick| matches!(pick.stage, Stage::Checking(_)))
        {
            info!(
                run = pick.run,
                why, "the clicked color is not read"
            );
            pick.answer(LOCKED);
        }
    }

    fn pick_cancel_run(&mut self, answer: &str, why: &str) -> Task<Message> {
        let Some(pick) = self.shots.pick.take() else {
            return Task::none();
        };
        let run = pick.run;
        info!(run, why, answer, "the color pick is cancelled");
        pick.answer(answer);
        let flow = &mut self.shots.flow;
        if flow.current() != run || !flow.is_active() {
            return Task::none();
        }
        flow.cancel();
        let mut requests = std::mem::take(&mut self.shot_requests);
        self.selector.cancel(&mut requests);
        let task = self.shot_requests(&mut requests);
        self.shot_requests = requests;
        task
    }

    /// A panel took the screen while the pick waited for the clearance or its capture.
    pub(super) fn pick_cancel_waiting(&mut self, why: &str) -> Task<Message> {
        let waiting = self
            .shots
            .pick
            .as_ref()
            .is_some_and(|pick| {
                matches!(pick.stage, Stage::Running) && self.shots.flow.waiting(pick.run)
            });
        if waiting { self.pick_cancel_run(CANCELLED, why) } else { Task::none() }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use deskshell_ipc::{self as ipc, Command};
    use deskshell_notify::Post;
    use deskshell_wl::shot;
    use iced::futures::StreamExt;
    use iced::window;
    use iced_test::runtime::Action;
    use iced_test::runtime::task::into_stream;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;
    use tokio::sync::mpsc;
    use tokio::task::JoinHandle;

    use super::*;
    use crate::panels::{Op, Panel};
    use crate::screenshot::flow::Mode;
    use crate::screenshot::{self, frame};
    use crate::shell::screenshot_link::{Event as Shot, Saved};
    use crate::shell::{Boot, Output};

    const LIMIT: Duration = Duration::from_secs(5);
    const ORANGE: &str = "#E5753D";

    type Client = JoinHandle<Result<Reply, ipc::ClientError>>;

    fn shell() -> (Shell, mpsc::UnboundedReceiver<NotifyCommand>) {
        let mut shell = Shell::new(Boot::inert());
        let (commands, posts) = mpsc::unbounded_channel();
        shell.notify = Some(commands);
        for (id, name) in [(7, "TEST-1"), (8, "TEST-2")] {
            shell
                .outputs
                .push(Output { id, name: Some(String::from(name)), logical: None });
        }
        (shell, posts)
    }

    /// Orange left of x 32, blue from it on, at 64 x 36.
    fn painted(output: &str) -> shot::Frame {
        let mut pixels = Vec::with_capacity(64 * 36 * 4);
        for _ in 0..36 {
            for x in 0..64 {
                let bgr = if x < 32 { [0x3d, 0x75, 0xe5] } else { [0xd0, 0x60, 0x20] };
                pixels.extend_from_slice(&bgr);
                pixels.push(0);
            }
        }
        shot::Frame {
            output: output.to_owned(),
            width: 64,
            height: 36,
            stride: 64 * 4,
            format: shot::Format::Xrgb8888,
            pixels,
        }
    }

    fn frames() -> Vec<shot::Frame> {
        vec![painted("TEST-1"), painted("TEST-2")]
    }

    struct Ipc {
        dir: PathBuf,
        socket: PathBuf,
        requests: mpsc::Receiver<Request>,
    }

    impl Ipc {
        fn start(name: &str) -> Self {
            Self::with_timeout(name, LIMIT)
        }

        fn with_timeout(name: &str, handler_timeout: Duration) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "deskshell-pick-{name}-{}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let socket = dir.join("ipc.sock");
            let server = ipc::Server::bind(&socket).unwrap();
            Self { dir, socket, requests: server.spawn(handler_timeout) }
        }

        async fn call(
            &mut self,
            target: &'static str,
            function: &'static str,
        ) -> (Client, Request) {
            let socket = self.socket.clone();
            let command = Command::parse(target, function, &[]).unwrap();
            let timeout = crate::cli::default_timeout(&command).min(Duration::from_secs(10));
            let client = tokio::task::spawn_blocking(move || {
                ipc::call(&socket, target, function, &[], timeout)
            });
            (client, self.request().await)
        }

        async fn pick(&mut self, shell: &mut Shell) -> Client {
            let (client, request) = self.call("screenshot", "pick").await;
            let _ = shell.update(Message::Ipc(request));
            client
        }

        async fn request(&mut self) -> Request {
            tokio::time::timeout(LIMIT, self.requests.recv())
                .await
                .unwrap()
                .unwrap()
        }
    }

    impl Drop for Ipc {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    async fn answer(client: Client) -> String {
        match tokio::time::timeout(LIMIT, client)
            .await
            .expect("an answer in time")
            .unwrap()
        {
            Ok(Reply::Text(line)) => line,
            other => format!("{other:?}"),
        }
    }

    async fn outputs(task: Task<Message>) -> Vec<Message> {
        let mut messages = Vec::new();
        if let Some(mut stream) = into_stream(task) {
            while let Some(action) = stream.next().await {
                if let Action::Output(message) = action {
                    messages.push(message);
                }
            }
        }
        messages
    }

    fn summary(command: NotifyCommand) -> (String, String) {
        match command {
            NotifyCommand::Post(Post { summary, body, .. }) => (summary, body),
            other => panic!("{other:?}"),
        }
    }

    /// The test shell has no systemd, so each lock read is fed by hand.
    fn to_capture(shell: &mut Shell) -> u64 {
        let run = shell.shots.flow.current();
        let _ = shell.update(Message::Screenshot(Shot::Trigger {
            run,
            request: None,
            locked: false,
        }));
        assert!(shell.shots.flow.capturing(run));
        run
    }

    fn to_selector(shell: &mut Shell) -> u64 {
        let run = to_capture(shell);
        for event in [
            Shot::Check { run, locked: false },
            Shot::Captured { run, result: Ok(frames()), locked: false },
        ] {
            let _ = shell.update(Message::Screenshot(event));
        }
        assert!(shell.selector.is_pending());
        run
    }

    /// Each selector surface gets its frame, which queues its creation.
    #[expect(
        clippy::needless_collect,
        reason = "the shell changes while its surfaces are walked"
    )]
    fn decode(shell: &mut Shell) -> Vec<(window::Id, Task<Message>)> {
        let generation = shell.selector.generation();
        let surfaces: Vec<window::Id> = shell
            .selector
            .surfaces()
            .filter(|(_, _, opened)| !opened)
            .map(|(id, _, _)| id)
            .collect();
        surfaces
            .into_iter()
            .map(|surface| {
                let frame = frame::image(&painted("TEST-1"));
                let task = shell.update(Message::Shots(screenshot::Message::Decoded {
                    generation,
                    surface,
                    frame,
                }));
                (surface, task)
            })
            .collect()
    }

    fn first_surface(shell: &mut Shell) -> window::Id {
        decode(shell)[0].0
    }

    /// Hover, then click, at frame pixel (x, 4) of a 64 x 36 surface.
    fn click(shell: &mut Shell, id: window::Id, x: f32) {
        for message in [
            screenshot::Message::Resized(64.0, 36.0),
            screenshot::Message::Hover(x, 4.5),
            screenshot::Message::Press(x, 4.5),
        ] {
            let _ = shell.update(Message::Shot(id, message));
        }
    }

    fn owner(name: &str, script: &str) -> (PathBuf, Vec<String>) {
        let dir = std::env::temp_dir().join(format!(
            "dsh-pick-owner-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("owner.sh");
        std::fs::write(&path, script).unwrap();
        let argv = vec![String::from("sh"), path.to_string_lossy().into_owned()];
        (path, argv)
    }

    fn remove_owner(path: &Path) {
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// The lock reads unlocked after the click, and the copy runs against `owner`.
    async fn publish(shell: &mut Shell, run: u64, owner: Vec<String>) {
        shell.shots.owner = Some(owner);
        let task = shell.update(Message::Pick(Event::Checked {
            run,
            locked: false,
        }));
        for message in outputs(task).await {
            let _ = shell.update(message);
        }
    }

    fn raw_pick() -> Vec<u8> {
        fn put(buf: &mut Vec<u8>, text: &str) {
            buf.extend_from_slice(
                &u32::try_from(text.len())
                    .unwrap()
                    .to_le_bytes(),
            );
            buf.extend_from_slice(text.as_bytes());
        }
        let mut payload = vec![1];
        put(&mut payload, "screenshot");
        put(&mut payload, "pick");
        payload.extend_from_slice(&0u32.to_le_bytes());
        let mut frame = u32::try_from(payload.len())
            .unwrap()
            .to_le_bytes()
            .to_vec();
        frame.extend_from_slice(&payload);
        frame
    }

    #[tokio::test]
    async fn a_pick_held_past_three_seconds_answers_the_color_after_the_copy() {
        let mut ipc = Ipc::with_timeout("held", ipc::DEFAULT_HANDLER_TIMEOUT);
        let (mut shell, mut posts) = shell();
        let client = ipc.pick(&mut shell).await;
        let run = to_selector(&mut shell);
        let id = first_surface(&mut shell);
        tokio::time::sleep(Duration::from_millis(3200)).await;
        assert!(!client.is_finished(), "still held");
        click(&mut shell, id, 31.5);
        assert!(
            !shell.selector.is_pending(),
            "the selector closed"
        );
        assert!(
            posts.try_recv().is_err(),
            "nothing is published before the lock check"
        );
        let (path, argv) = owner("held", "cat > \"$0.input\"\necho ok\n");
        publish(&mut shell, run, argv).await;
        assert_eq!(answer(client).await, ORANGE);
        let (title, body) = summary(posts.try_recv().unwrap());
        assert_eq!(
            (title.as_str(), body.as_str()),
            ("Color copied", ORANGE)
        );
        let input = std::fs::read(format!("{}.input", path.display())).unwrap();
        assert!(
            input
                .windows(ORANGE.len())
                .any(|window| window == ORANGE.as_bytes()),
            "the owner got the text"
        );
        assert!(shell.shots.pick.is_none());
        remove_owner(&path);
    }

    #[tokio::test]
    async fn the_neighbor_across_the_boundary_is_blue() {
        let mut ipc = Ipc::start("neighbor");
        let (mut shell, _posts) = shell();
        let client = ipc.pick(&mut shell).await;
        let run = to_selector(&mut shell);
        let id = first_surface(&mut shell);
        click(&mut shell, id, 32.0);
        let (path, argv) = owner("neighbor", "cat > /dev/null\necho ok\n");
        publish(&mut shell, run, argv).await;
        assert_eq!(answer(client).await, "#2060D0");
        remove_owner(&path);
    }

    #[tokio::test]
    async fn escape_and_a_right_click_answer_cancelled() {
        let mut ipc = Ipc::start("escape");
        let (mut shell, mut posts) = shell();
        for cancel in [None, Some(screenshot::Message::RightPress)] {
            let client = ipc.pick(&mut shell).await;
            to_selector(&mut shell);
            let id = first_surface(&mut shell);
            let message = match cancel.clone() {
                Some(message) => Message::Shot(id, message),
                None => Message::Escape(id),
            };
            let _ = shell.update(message);
            assert_eq!(answer(client).await, CANCELLED, "{cancel:?}");
            assert!(!shell.selector.is_pending());
            assert!(shell.shots.pick.is_none());
        }
        assert!(posts.try_recv().is_err(), "no notice");
    }

    #[tokio::test]
    async fn an_auth_prompt_answers_busy_and_posts_the_picker_notice() {
        let mut ipc = Ipc::start("busy");
        let (mut shell, mut posts) = shell();
        shell.hold_auth_keyboard();
        let client = ipc.pick(&mut shell).await;
        assert_eq!(answer(client).await, BUSY);
        assert!(!shell.shots.flow.is_active());
        assert_eq!(shell.shots.held_reads, 1);
        let _ = shell.update(Message::Screenshot(Shot::Held {
            locked: false,
            mode: Mode::Pick,
        }));
        let (title, body) = summary(posts.try_recv().unwrap());
        assert_eq!(title, "Color picker unavailable");
        assert_eq!(body, "An authentication prompt is open");

        let (mut shell, _posts) = self::shell();
        let client = ipc.pick(&mut shell).await;
        to_selector(&mut shell);
        decode(&mut shell);
        let _ = shell.screenshot_yield();
        assert_eq!(
            answer(client).await,
            BUSY,
            "a sheet that opens over the selector"
        );
        assert!(!shell.selector.is_pending());
        assert_eq!(shell.shots.held_reads, 1);
    }

    #[tokio::test]
    async fn a_locked_session_answers_locked_at_each_lock_read() {
        let mut ipc = Ipc::start("locked");
        let (mut shell, mut posts) = shell();

        let client = ipc.pick(&mut shell).await;
        let run = shell.shots.flow.current();
        let _ = shell.update(Message::Screenshot(Shot::Trigger {
            run,
            request: None,
            locked: true,
        }));
        assert_eq!(answer(client).await, LOCKED, "at the trigger");

        let client = ipc.pick(&mut shell).await;
        let run = to_capture(&mut shell);
        let _ = shell.update(Message::Screenshot(Shot::Check {
            run,
            locked: true,
        }));
        assert_eq!(answer(client).await, LOCKED, "before the capture");

        let client = ipc.pick(&mut shell).await;
        let run = to_capture(&mut shell);
        let _ = shell.update(Message::Screenshot(Shot::Check {
            run,
            locked: false,
        }));
        let _ = shell.update(Message::Screenshot(Shot::Captured {
            run,
            result: Ok(frames()),
            locked: true,
        }));
        assert_eq!(answer(client).await, LOCKED, "after the capture");

        let client = ipc.pick(&mut shell).await;
        let run = to_selector(&mut shell);
        let _ = shell.update(Message::Screenshot(Shot::Locked {
            run,
            why: "before a selector surface maps",
        }));
        assert_eq!(
            answer(client).await,
            LOCKED,
            "before a surface maps"
        );
        assert!(!shell.selector.is_pending());
        assert!(posts.try_recv().is_err(), "no notice");
    }

    #[tokio::test]
    async fn the_lock_check_after_the_click_publishes_nothing_when_locked() {
        let mut ipc = Ipc::start("check");
        let (mut shell, mut posts) = shell();
        let client = ipc.pick(&mut shell).await;
        let run = to_selector(&mut shell);
        let id = first_surface(&mut shell);
        click(&mut shell, id, 2.0);
        shell.shots.owner = Some(vec![String::from("/nonexistent/owner")]);
        let task = shell.update(Message::Pick(Event::Checked {
            run,
            locked: true,
        }));
        assert!(outputs(task).await.is_empty(), "no copy");
        assert_eq!(answer(client).await, LOCKED);
        assert!(posts.try_recv().is_err(), "no notice");

        let client = ipc.pick(&mut shell).await;
        let stale = to_selector(&mut shell);
        let id = first_surface(&mut shell);
        click(&mut shell, id, 2.0);
        let _ = shell.screenshot_trigger(Mode::Area, None);
        assert_eq!(
            answer(client).await,
            CANCELLED,
            "a newer screenshot during the check"
        );
        let task = shell.update(Message::Pick(Event::Checked {
            run: stale,
            locked: false,
        }));
        assert!(
            outputs(task).await.is_empty(),
            "the stale check is dropped"
        );
        assert!(posts.try_recv().is_err());
    }

    #[tokio::test]
    async fn the_reply_waits_for_the_owner_to_be_ready() {
        let mut ipc = Ipc::start("ready");
        let (mut shell, mut posts) = shell();
        let client = ipc.pick(&mut shell).await;
        let run = to_selector(&mut shell);
        let id = first_surface(&mut shell);
        click(&mut shell, id, 2.0);
        let (path, argv) = owner("ready", "cat > /dev/null\nsleep 0.5\necho ok\n");
        shell.shots.owner = Some(argv);
        let started = Instant::now();
        let task = shell.update(Message::Pick(Event::Checked {
            run,
            locked: false,
        }));
        let messages = outputs(task).await;
        assert!(
            started.elapsed() >= Duration::from_millis(450),
            "the copy waited for ok"
        );
        assert!(
            !client.is_finished(),
            "no answer before the owner is ready"
        );
        assert!(
            posts.try_recv().is_err(),
            "no notice before the owner is ready"
        );
        for message in messages {
            let _ = shell.update(message);
        }
        assert_eq!(answer(client).await, ORANGE);
        assert_eq!(
            summary(posts.try_recv().unwrap()).0,
            "Color copied"
        );
        remove_owner(&path);
    }

    #[tokio::test]
    async fn a_failed_owner_still_answers_the_color() {
        let mut ipc = Ipc::start("failed-owner");
        let (mut shell, mut posts) = shell();
        let client = ipc.pick(&mut shell).await;
        let run = to_selector(&mut shell);
        let id = first_surface(&mut shell);
        click(&mut shell, id, 2.0);
        publish(
            &mut shell,
            run,
            vec![String::from("/nonexistent/owner")],
        )
        .await;
        assert_eq!(answer(client).await, ORANGE);
        let (title, body) = summary(posts.try_recv().unwrap());
        assert_eq!(
            (title.as_str(), body.as_str()),
            ("Color not copied", ORANGE)
        );
    }

    #[tokio::test]
    async fn a_clear_during_the_handshake_answers_cancelled() {
        let mut ipc = Ipc::start("clear");
        let (mut shell, mut posts) = shell();
        let client = ipc.pick(&mut shell).await;
        let run = to_selector(&mut shell);
        let id = first_surface(&mut shell);
        click(&mut shell, id, 2.0);
        let (path, argv) = owner("clear", "cat > /dev/null\nexec sleep 30\n");
        shell.shots.owner = Some(argv);
        let task = shell.update(Message::Pick(Event::Checked {
            run,
            locked: false,
        }));
        let requested = &shell.clipboard_link.requested;
        let (messages, ()) = tokio::join!(outputs(task), async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            requested.send_replace(1);
        });
        for message in messages {
            let _ = shell.update(message);
        }
        assert_eq!(answer(client).await, CANCELLED);
        assert!(posts.try_recv().is_err(), "no notice");
        remove_owner(&path);
    }

    #[tokio::test]
    async fn a_hangup_cancels_only_its_own_run() {
        let ipc = Ipc::start("hangup");
        let mut ipc = ipc;
        let (mut shell, _posts) = shell();
        let mut older = UnixStream::connect(&ipc.socket)
            .await
            .unwrap();
        older
            .write_all(&raw_pick())
            .await
            .unwrap();
        let mut request = ipc.request().await;
        drop(request.take_hangup());
        let _ = shell.update(Message::Ipc(request));
        let first = shell.shots.flow.current();

        let mut newer = UnixStream::connect(&ipc.socket)
            .await
            .unwrap();
        newer
            .write_all(&raw_pick())
            .await
            .unwrap();
        let mut request = ipc.request().await;
        let hangup = request.take_hangup().unwrap();
        let _ = shell.update(Message::Ipc(request));
        let second = to_selector(&mut shell);
        assert_ne!(first, second);

        drop(older);
        let _ = shell.update(Message::Pick(Event::Hangup(first)));
        assert!(
            shell.selector.is_pending(),
            "an older run's hangup leaves the newer one"
        );
        let _ = shell.update(Message::Pick(Event::Hangup(second)));
        assert!(
            shell.selector.is_pending(),
            "the caller still waits"
        );

        drop(newer);
        tokio::time::timeout(LIMIT, hangup)
            .await
            .unwrap();
        let _ = shell.update(Message::Pick(Event::Hangup(second)));
        assert!(
            !shell.selector.is_pending(),
            "its own hangup ends the pick"
        );
        assert!(!shell.shots.flow.is_active());
        assert!(shell.shots.pick.is_none());
    }

    #[tokio::test]
    async fn each_screenshot_mode_replaces_a_pick() {
        let mut ipc = Ipc::start("replace");
        let (mut shell, _posts) = shell();
        for mode in [Mode::Area, Mode::Full, Mode::Region, Mode::Pick] {
            let client = ipc.pick(&mut shell).await;
            to_selector(&mut shell);
            decode(&mut shell);
            let newer = if mode == Mode::Pick {
                Some(ipc.pick(&mut shell).await)
            } else {
                let _ = shell.screenshot_trigger(mode, None);
                None
            };
            assert_eq!(answer(client).await, CANCELLED, "{mode:?}");
            assert!(!shell.selector.is_pending(), "{mode:?}");
            assert_eq!(shell.shots.flow.mode(), Some(mode));
            if let Some(newer) = newer {
                let _ = shell.pick_cancel(CANCELLED, "the test ends");
                assert_eq!(answer(newer).await, CANCELLED);
            }
            shell.shots.flow.cancel();
        }
    }

    #[tokio::test]
    async fn lock_lock_cancels_a_pending_or_open_pick() {
        let mut ipc = Ipc::start("lock");
        let (mut shell, _posts) = shell();
        let client = ipc.pick(&mut shell).await;
        assert!(
            shell.shots.flow.is_active(),
            "the pick waits for its lock read"
        );
        let (lock, request) = ipc.call("lock", "lock").await;
        let _ = shell.update(Message::Ipc(request));
        assert_eq!(answer(client).await, LOCKED);
        assert!(!shell.shots.flow.is_active());
        assert!(
            lock.await.unwrap().is_err(),
            "the test shell has no systemd to lock with"
        );

        let client = ipc.pick(&mut shell).await;
        to_selector(&mut shell);
        decode(&mut shell);
        let (_lock, request) = ipc.call("lock", "lock").await;
        let _ = shell.update(Message::Ipc(request));
        assert_eq!(answer(client).await, LOCKED, "an open pick");
        assert!(!shell.selector.is_pending());
    }

    #[tokio::test]
    async fn a_panel_during_the_fade_wait_cancels_a_pick_and_leaves_an_area_alone() {
        let mut ipc = Ipc::start("panel");
        let (mut shell, _posts) = shell();
        let client = ipc.pick(&mut shell).await;
        let run = to_capture(&mut shell);
        let _ = shell.panel_command(Panel::Keybindings, Op::Show);
        assert_eq!(answer(client).await, CANCELLED);
        assert!(!shell.shots.flow.capturing(run));
        let _ = shell.panel_command(Panel::Keybindings, Op::Hide);

        let _ = shell.screenshot_trigger(Mode::Area, None);
        let run = to_capture(&mut shell);
        let _ = shell.panel_command(Panel::Keybindings, Op::Show);
        assert!(
            shell.shots.flow.capturing(run),
            "an area keeps waiting"
        );
    }

    #[tokio::test]
    async fn a_failed_capture_answers_cancelled_with_the_pick_notice() {
        let mut ipc = Ipc::start("capture");
        let (mut shell, mut posts) = shell();
        let client = ipc.pick(&mut shell).await;
        let run = to_capture(&mut shell);
        let _ = shell.update(Message::Screenshot(Shot::Check {
            run,
            locked: false,
        }));
        let _ = shell.update(Message::Screenshot(Shot::Captured {
            run,
            result: Err(shot::Error::Timeout),
            locked: false,
        }));
        assert_eq!(answer(client).await, CANCELLED);
        let (title, body) = summary(posts.try_recv().unwrap());
        assert_eq!(title, "Color pick failed");
        assert!(!body.is_empty());
    }

    #[tokio::test]
    async fn the_last_output_gone_cancels_in_either_order() {
        let mut ipc = Ipc::start("outputs");
        for closed_first in [false, true] {
            let (mut shell, _posts) = shell();
            let client = ipc.pick(&mut shell).await;
            to_selector(&mut shell);
            let surfaces: Vec<window::Id> = decode(&mut shell)
                .into_iter()
                .map(|(id, _)| id)
                .collect();
            let _ = shell.output_removed(8);
            let _ = shell.update(Message::Closed(surfaces[1]));
            assert!(
                shell.selector.is_pending(),
                "one of two outputs is left"
            );
            assert!(!client.is_finished());
            if closed_first {
                let _ = shell.update(Message::Closed(surfaces[0]));
                let _ = shell.output_removed(7);
            } else {
                let _ = shell.output_removed(7);
                let _ = shell.update(Message::Closed(surfaces[0]));
            }
            assert_eq!(
                answer(client).await,
                CANCELLED,
                "closed first: {closed_first}"
            );
            assert!(!shell.shots.flow.is_active());
        }
    }

    #[tokio::test]
    async fn the_launcher_pick_has_no_caller_and_still_publishes() {
        let (mut shell, mut posts) = shell();
        let _ = shell.screenshot_trigger(Mode::Pick, None);
        let run = to_selector(&mut shell);
        let id = first_surface(&mut shell);
        click(&mut shell, id, 2.0);
        let (path, argv) = owner("launcher", "cat > /dev/null\necho ok\n");
        publish(&mut shell, run, argv).await;
        assert_eq!(
            summary(posts.try_recv().unwrap()),
            (String::from("Color copied"), ORANGE.to_owned())
        );
        remove_owner(&path);
    }

    #[tokio::test]
    async fn one_answer_per_caller() {
        let mut ipc = Ipc::start("once");
        let (mut shell, mut posts) = shell();
        let client = ipc.pick(&mut shell).await;
        let run = to_selector(&mut shell);
        let id = first_surface(&mut shell);
        let _ = shell.update(Message::Escape(id));
        assert_eq!(answer(client).await, CANCELLED);
        for message in [
            Message::Escape(id),
            Message::Pick(Event::Hangup(run)),
            Message::Pick(Event::Checked { run, locked: false }),
            Message::Screenshot(Shot::Locked { run, why: "test" }),
        ] {
            let _ = shell.update(message);
        }
        let _ = shell.pick_cancel(LOCKED, "the test ends");
        assert!(shell.shots.pick.is_none());
        assert!(posts.try_recv().is_err());
    }

    /// The owner answers after 0.6 s and leaves `.late` beside its script if it ever gets there.
    const SLOW_OWNER: &str = "cat > /dev/null\nsleep 0.6\ntouch \"$0.late\"\necho ok\n";

    fn answered_late(path: &Path) -> bool {
        Path::new(&format!("{}.late", path.display())).exists()
    }

    /// A pick over a raw connection, so the test can hang up. The hangup future is the test's.
    async fn raw_pick_call(ipc: &mut Ipc, shell: &mut Shell) -> (UnixStream, ipc::Hangup) {
        let mut stream = UnixStream::connect(&ipc.socket)
            .await
            .unwrap();
        stream
            .write_all(&raw_pick())
            .await
            .unwrap();
        let mut request = ipc.request().await;
        let hangup = request.take_hangup().unwrap();
        let _ = shell.update(Message::Ipc(request));
        (stream, hangup)
    }

    #[tokio::test]
    async fn lock_lock_during_the_copy_aborts_the_owner_and_answers_locked() {
        let mut ipc = Ipc::start("copy-lock");
        let (mut shell, mut posts) = shell();
        let client = ipc.pick(&mut shell).await;
        let run = to_selector(&mut shell);
        let id = first_surface(&mut shell);
        click(&mut shell, id, 2.0);
        let (path, argv) = owner("copy-lock", SLOW_OWNER);
        shell.shots.owner = Some(argv);
        let task = shell.update(Message::Pick(Event::Checked {
            run,
            locked: false,
        }));
        assert!(
            shell.shots.copying.is_some(),
            "the copy holds the caller"
        );
        let shell_ref = &mut shell;
        let ipc_ref = &mut ipc;
        let (messages, ()) = tokio::join!(outputs(task), async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let (_lock, request) = ipc_ref.call("lock", "lock").await;
            let _ = shell_ref.update(Message::Ipc(request));
        });
        assert_eq!(answer(client).await, LOCKED);
        for message in messages {
            let _ = shell.update(message);
        }
        assert!(shell.shots.copying.is_none());
        assert!(
            posts.try_recv().is_err(),
            "no Color copied notice"
        );
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(
            !answered_late(&path),
            "the owner was killed before it set the selection"
        );
        remove_owner(&path);
    }

    #[tokio::test]
    async fn a_caller_gone_before_the_copy_gets_no_copy() {
        let mut ipc = Ipc::start("gone");
        let (mut shell, mut posts) = shell();
        let (stream, hangup) = raw_pick_call(&mut ipc, &mut shell).await;
        let run = to_selector(&mut shell);
        let id = first_surface(&mut shell);
        click(&mut shell, id, 2.0);
        drop(stream);
        tokio::time::timeout(LIMIT, hangup)
            .await
            .unwrap();
        shell.shots.owner = Some(vec![String::from("/nonexistent/owner")]);
        let task = shell.update(Message::Pick(Event::Checked {
            run,
            locked: false,
        }));
        assert!(outputs(task).await.is_empty(), "no copy");
        assert!(posts.try_recv().is_err(), "no notice");
        assert!(shell.shots.pick.is_none() && shell.shots.copying.is_none());

        let task = shell.screenshot_trigger(Mode::Pick, None);
        drop(task);
        let run = to_selector(&mut shell);
        let id = first_surface(&mut shell);
        click(&mut shell, id, 2.0);
        let (path, argv) = owner("gone-launcher", "cat > /dev/null\necho ok\n");
        publish(&mut shell, run, argv).await;
        assert_eq!(
            summary(posts.try_recv().unwrap()).0,
            "Color copied",
            "the launcher's pick has no caller to lose"
        );
        remove_owner(&path);
    }

    #[tokio::test]
    async fn a_hangup_during_the_copy_aborts_the_owner() {
        let mut ipc = Ipc::start("copy-hangup");
        let (mut shell, mut posts) = shell();
        let (stream, hangup) = raw_pick_call(&mut ipc, &mut shell).await;
        let run = to_selector(&mut shell);
        let id = first_surface(&mut shell);
        click(&mut shell, id, 2.0);
        let (path, argv) = owner("copy-hangup", SLOW_OWNER);
        shell.shots.owner = Some(argv);
        let task = shell.update(Message::Pick(Event::Checked {
            run,
            locked: false,
        }));
        let shell_ref = &mut shell;
        let (messages, ()) = tokio::join!(outputs(task), async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            drop(stream);
            tokio::time::timeout(LIMIT, hangup)
                .await
                .unwrap();
            let _ = shell_ref.update(Message::Pick(Event::Hangup(run)));
        });
        for message in messages {
            let _ = shell.update(message);
        }
        assert!(shell.shots.copying.is_none());
        assert!(posts.try_recv().is_err(), "no notice");
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(!answered_late(&path), "the owner was killed");
        remove_owner(&path);
    }

    #[tokio::test]
    async fn a_newer_pick_leaves_a_running_copy_alone() {
        let mut ipc = Ipc::start("copy-newer");
        let (mut shell, mut posts) = shell();
        let client = ipc.pick(&mut shell).await;
        let run = to_selector(&mut shell);
        let id = first_surface(&mut shell);
        click(&mut shell, id, 2.0);
        let (path, argv) = owner(
            "copy-newer",
            "cat > /dev/null\nsleep 0.3\necho ok\n",
        );
        shell.shots.owner = Some(argv);
        let task = shell.update(Message::Pick(Event::Checked {
            run,
            locked: false,
        }));
        let newer = ipc.pick(&mut shell).await;
        assert!(
            shell.shots.copying.is_some(),
            "the newer run did not touch the copy"
        );
        for message in outputs(task).await {
            let _ = shell.update(message);
        }
        assert_eq!(answer(client).await, ORANGE);
        assert_eq!(
            summary(posts.try_recv().unwrap()).0,
            "Color copied"
        );
        let _ = shell.pick_cancel(CANCELLED, "the test ends");
        assert_eq!(answer(newer).await, CANCELLED);
        remove_owner(&path);
    }

    #[tokio::test]
    async fn a_pixel_that_cannot_be_read_after_the_check_fails_the_pick() {
        let mut ipc = Ipc::start("unreadable");
        let (mut shell, mut posts) = shell();
        let client = ipc.pick(&mut shell).await;
        let run = to_selector(&mut shell);
        let mut short = painted("TEST-1");
        short.pixels.truncate(16);
        let frames: Frames = std::sync::Arc::from(vec![short]);
        let _ = shell.pick_picked(run, frames, 0, (2, 4));
        shell.shots.owner = Some(vec![String::from("/nonexistent/owner")]);
        let task = shell.update(Message::Pick(Event::Checked {
            run,
            locked: false,
        }));
        assert!(outputs(task).await.is_empty(), "no copy");
        assert_eq!(answer(client).await, CANCELLED);
        assert_eq!(
            summary(posts.try_recv().unwrap()).0,
            "Color pick failed"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_server_deadline_closes_the_pick() {
        let mut ipc = Ipc::start("deadline");
        let (mut shell, _posts) = shell();
        let mut stream = UnixStream::connect(&ipc.socket)
            .await
            .unwrap();
        stream
            .write_all(&raw_pick())
            .await
            .unwrap();
        let request = ipc.request().await;
        let task = shell.update(Message::Ipc(request));
        to_selector(&mut shell);
        decode(&mut shell);
        let waited = tokio::time::Instant::now();
        let messages = tokio::time::timeout(Duration::from_secs(400), outputs(task))
            .await
            .expect("the server ends the call at its deadline");
        assert!(waited.elapsed() >= ipc::SHARE_PICK_HANDLER_TIMEOUT);
        let mut reply = Vec::new();
        stream
            .read_to_end(&mut reply)
            .await
            .unwrap();
        assert!(
            String::from_utf8_lossy(&reply).contains("did not answer within"),
            "the caller gets the server's deadline error"
        );
        // The test shell has no systemd. Its lock read answers locked, so the hand-fed one stands.
        for message in messages {
            if matches!(message, Message::Pick(_)) {
                let _ = shell.update(message);
            }
        }
        assert!(
            !shell.selector.is_pending(),
            "the selector closes"
        );
        assert!(!shell.shots.flow.is_active(), "the run ends");
        assert!(shell.shots.pick.is_none());
    }

    /// A pick whose slow owner is about to start, with its caller.
    async fn slow_copy(
        ipc: &mut Ipc,
        shell: &mut Shell,
        name: &str,
    ) -> (Client, PathBuf, Task<Message>) {
        let client = ipc.pick(shell).await;
        let run = to_selector(shell);
        let id = first_surface(shell);
        click(shell, id, 2.0);
        let (path, argv) = owner(name, SLOW_OWNER);
        shell.shots.owner = Some(argv);
        let task = shell.update(Message::Pick(Event::Checked {
            run,
            locked: false,
        }));
        assert!(shell.shots.copying.is_some());
        (client, path, task)
    }

    /// Runs the copy, and `then` once its owner is in the handshake.
    async fn during(shell: &mut Shell, task: Task<Message>, then: impl FnOnce(&mut Shell)) {
        let shell_ref = &mut *shell;
        let (messages, ()) = tokio::join!(outputs(task), async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            then(shell_ref);
        });
        for message in messages {
            let _ = shell.update(message);
        }
    }

    #[tokio::test]
    async fn every_lock_read_that_sees_the_lock_aborts_the_copy() {
        let mut ipc = Ipc::start("lock-seen");
        let (mut shell, mut posts) = shell();
        let mut owners = Vec::with_capacity(4);
        for source in ["conversion", "held", "is-locked", "touch"] {
            let (client, path, task) = slow_copy(&mut ipc, &mut shell, source).await;
            let run = shell.shots.flow.current();
            let seen = match source {
                "conversion" => {
                    Message::Screenshot(Shot::Locked { run, why: "before a selector surface maps" })
                }
                "held" => Message::Screenshot(Shot::Held { locked: true, mode: Mode::Area }),
                "is-locked" => Message::Pick(Event::LockSeen),
                _ => Message::AuthEvent(crate::auth::Event::SessionLocked {
                    generation: 1,
                    locked: true,
                }),
            };
            during(&mut shell, task, |shell| {
                let _ = shell.update(seen);
            })
            .await;
            assert_eq!(answer(client).await, LOCKED, "{source}");
            assert!(shell.shots.copying.is_none(), "{source}");
            owners.push(path);
        }
        assert!(posts.try_recv().is_err(), "no notice");

        let client = ipc.pick(&mut shell).await;
        let run = to_selector(&mut shell);
        let id = first_surface(&mut shell);
        click(&mut shell, id, 2.0);
        let _ = shell.update(Message::Screenshot(Shot::Held {
            locked: true,
            mode: Mode::Area,
        }));
        assert_eq!(
            answer(client).await,
            LOCKED,
            "a click whose own lock read may predate the lock"
        );
        shell.shots.owner = Some(vec![String::from("/nonexistent/owner")]);
        let task = shell.update(Message::Pick(Event::Checked {
            run,
            locked: false,
        }));
        assert!(outputs(task).await.is_empty(), "no copy");
        assert!(posts.try_recv().is_err());

        tokio::time::sleep(Duration::from_millis(700)).await;
        for path in owners {
            assert!(!answered_late(&path), "{}", path.display());
            remove_owner(&path);
        }
    }

    #[tokio::test]
    async fn a_newer_copy_aborts_a_pick_still_in_its_handshake() {
        let mut ipc = Ipc::start("newer-copy");
        let (mut shell, mut posts) = shell();
        let mut owners = Vec::with_capacity(3);

        let (older, path, task) = slow_copy(&mut ipc, &mut shell, "newer-pick").await;
        owners.push(path);
        let (quick, argv) = owner("newer-quick", "cat > /dev/null\necho ok\n");
        let shell_ref = &mut shell;
        let ipc_ref = &mut ipc;
        let (messages, (newer, newer_task)) = tokio::join!(outputs(task), async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let newer = ipc_ref.pick(shell_ref).await;
            let run = to_selector(shell_ref);
            let id = first_surface(shell_ref);
            click(shell_ref, id, 40.0);
            shell_ref.shots.owner = Some(argv);
            let task = shell_ref.update(Message::Pick(Event::Checked {
                run,
                locked: false,
            }));
            (newer, task)
        });
        assert_eq!(
            answer(older).await,
            CANCELLED,
            "a newer pick's copy"
        );
        for message in messages {
            let _ = shell.update(message);
        }
        for message in outputs(newer_task).await {
            let _ = shell.update(message);
        }
        assert_eq!(answer(newer).await, "#2060D0");
        assert_eq!(
            summary(posts.try_recv().unwrap()).0,
            "Color copied"
        );
        assert!(
            posts.try_recv().is_err(),
            "one notice, for the newer pick"
        );
        remove_owner(&quick);

        for source in ["screenshot", "panel"] {
            let (older, path, task) = slow_copy(&mut ipc, &mut shell, source).await;
            let saved =
                Saved { path: PathBuf::from("/nonexistent/shot.png"), png: Vec::new(), bmp: None };
            during(&mut shell, task, |shell| {
                // The newer copy's own task is dropped, so no owner starts for it.
                let _ = match source {
                    "screenshot" => shell.update(Message::Screenshot(Shot::Saved(Ok(saved)))),
                    _ => shell.clipboard_request(
                        window::Id::unique(),
                        panel::clipboard::Request::CopyText(String::from("made-up")),
                    ),
                };
            })
            .await;
            assert_eq!(answer(older).await, CANCELLED, "{source}");
            assert!(shell.shots.copying.is_none(), "{source}");
            owners.push(path);
        }
        assert!(
            posts.try_recv().is_err(),
            "no notice for an aborted pick"
        );

        tokio::time::sleep(Duration::from_millis(700)).await;
        for path in owners {
            assert!(!answered_late(&path), "{}", path.display());
            remove_owner(&path);
        }
    }

    #[tokio::test]
    async fn a_clear_before_the_copy_task_runs_counts() {
        let mut ipc = Ipc::start("clear-early");
        let (mut shell, mut posts) = shell();
        let client = ipc.pick(&mut shell).await;
        let run = to_selector(&mut shell);
        let id = first_surface(&mut shell);
        click(&mut shell, id, 2.0);
        let (path, argv) = owner("clear-early", "cat > /dev/null\necho ok\n");
        shell.shots.owner = Some(argv);
        let task = shell.update(Message::Pick(Event::Checked {
            run,
            locked: false,
        }));
        shell
            .clipboard_link
            .requested
            .send_replace(1);
        for message in outputs(task).await {
            let _ = shell.update(message);
        }
        assert_eq!(answer(client).await, CANCELLED);
        assert!(posts.try_recv().is_err(), "no notice");
        remove_owner(&path);
    }
}
