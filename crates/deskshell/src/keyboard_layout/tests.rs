use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use deskshell_hypr::Paths as Sockets;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

use super::*;

const A: Address = Address(0xa);
const B: Address = Address(0xb);

type Hook = Box<dyn FnOnce(&mut Hyprland) + Send>;

#[derive(Default)]
struct Hyprland {
    locked: bool,
    window: Option<Address>,
    open: Vec<Address>,
    list: &'static str,
    /// Name, address and layout. The first one is the main one.
    keyboards: Vec<(&'static str, u64, u32)>,
    requests: usize,
    /// Drops this many requests without a reply.
    fail: usize,
    /// Drops the request with this number.
    fail_at: Option<usize>,
    /// Runs once a look was answered, so before the module acts on it.
    after_look: Option<Hook>,
    /// Answers `device not found` for this keyboard.
    gone: Option<&'static str>,
    looks: usize,
    switches: Vec<String>,
}

impl Hyprland {
    fn answer(&mut self, command: &str) -> Option<String> {
        if let Some(switch) = command.strip_prefix("/switchxkblayout ") {
            let (name, layout) = switch.split_once(' ')?;
            if self.gone == Some(name) {
                return Some(String::from("device not found"));
            }
            self.switches.push(switch.to_owned());
            let keyboard = self
                .keyboards
                .iter_mut()
                .find(|(known, ..)| *known == name)?;
            keyboard.2 = layout.parse().ok()?;
            return Some(String::from("ok"));
        }
        Some(match command {
            "j/locked" => {
                self.looks += 1;
                format!("{{\"locked\": {}}}", self.locked)
            }
            "j/activewindow" => self
                .window
                .map_or(String::from("{}"), |window| {
                    format!("{{\"address\": \"{window}\"}}")
                }),
            "j/clients" => {
                let open: Vec<String> = self
                    .open
                    .iter()
                    .map(|window| format!("{{\"address\": \"{window}\"}}"))
                    .collect();
                format!("[{}]", open.join(","))
            }
            "j/devices" => {
                let list = self.list;
                let keyboards: Vec<String> = self
                    .keyboards
                    .iter()
                    .enumerate()
                    .map(|(index, (name, address, layout))| {
                        let main = index == 0;
                        format!(
                            "{{\"address\":\"0x{address:x}\",\"name\":\"{name}\",\"layout\":\"{list}\",\
                             \"active_layout_index\":{layout},\"active_keymap\":\"\",\"main\":{main}}}"
                        )
                    })
                    .collect();
                format!("{{\"keyboards\":[{}]}}", keyboards.join(","))
            }
            _ => String::from("unknown request"),
        })
    }
}

const STEP: Duration = Duration::from_millis(10);

async fn yields() {
    for _ in 0..200 {
        tokio::task::yield_now().await;
    }
}

struct Rig {
    dir: PathBuf,
    hyprland: Arc<Mutex<Hyprland>>,
    notices: broadcast::Sender<Notice>,
    link: Link,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn serve(dir: &Path, hyprland: Arc<Mutex<Hyprland>>) {
    let listener = UnixListener::bind(dir.join(".socket.sock")).unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = String::new();
            let _ = stream
                .read_to_string(&mut request)
                .await;
            let replies: Option<Vec<String>> = {
                let mut hyprland = hyprland.lock().unwrap();
                hyprland.requests += 1;
                let failed = hyprland.fail > 0 || hyprland.fail_at == Some(hyprland.requests);
                hyprland.fail = hyprland.fail.saturating_sub(1);
                let replies = (!failed)
                    .then(|| {
                        request
                            .trim_start_matches("[[BATCH]]")
                            .split(';')
                            .map(|command| hyprland.answer(command))
                            .collect()
                    })
                    .flatten();
                if !failed
                    && request.contains("j/devices")
                    && let Some(hook) = hyprland.after_look.take()
                {
                    hook(&mut hyprland);
                }
                replies
            };
            if let Some(replies) = replies {
                let _ = stream
                    .write_all(replies.join("\n\n\n").as_bytes())
                    .await;
            }
            // Another test's child process can hold a copy of the socket until it execs, and then
            // closing alone does not end the reply.
            let _ = stream.shutdown().await;
        }
    });
}

impl Rig {
    async fn new(hyprland: Hyprland) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = PathBuf::from(format!(
            "/tmp/dsh-layout-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let hyprland = Arc::new(Mutex::new(hyprland));
        serve(&dir, Arc::clone(&hyprland));
        let (notices, link) = Self::link(&dir);
        let rig = Self { dir, hyprland, notices, link };
        rig.tell([Notice::Synced]).await;
        rig
    }

    fn link(dir: &Path) -> (broadcast::Sender<Notice>, Link) {
        let (notices, receiver) = broadcast::channel(8);
        let paths = Paths {
            file: Some(dir.join("run/layouts.json")),
            lock_marker: Some(dir.join(LOCK_LAYOUT_MARKER)),
        };
        let client = Client::new(Sockets::in_dir(dir));
        (notices, start(client, receiver, paths))
    }

    async fn restart(&mut self) {
        (self.notices, self.link) = Self::link(&self.dir);
        self.tell([Notice::Synced]).await;
    }

    fn hyprland(&self) -> MutexGuard<'_, Hyprland> {
        self.hyprland.lock().unwrap()
    }

    async fn settle(&self) {
        self.pass(STEP).await;
    }

    /// Paused time jumps to the next timer whenever a task waits for the socket. So the socket work
    /// is done in yields, which stop the clock, and time moves in steps between them.
    async fn pass(&self, time: Duration) {
        yields().await;
        for _ in 0..time.as_millis() / STEP.as_millis() {
            sleep(STEP).await;
            yields().await;
        }
    }

    async fn tell<const N: usize>(&self, notices: [Notice; N]) {
        for notice in notices {
            self.notices.send(notice).unwrap();
        }
        self.settle().await;
    }

    async fn hold(&self, holder: Holder) {
        self.link.hold(holder);
        self.settle().await;
    }

    async fn focus(&self, window: Address) {
        self.hyprland().window = Some(window);
        self.tell([Notice::Focus]).await;
    }

    async fn press(&self, layout: u32) {
        let name = {
            let mut hyprland = self.hyprland();
            hyprland.keyboards[0].2 = layout;
            hyprland.keyboards[0].0
        };
        self.tell([Notice::Layout(name.to_owned())])
            .await;
    }

    fn set(&self, layout: u32) {
        for keyboard in &mut self.hyprland().keyboards {
            keyboard.2 = layout;
        }
    }

    fn layouts(&self) -> Vec<u32> {
        self.hyprland()
            .keyboards
            .iter()
            .map(|keyboard| keyboard.2)
            .collect()
    }

    fn marker(&self) -> PathBuf {
        self.dir.join(LOCK_LAYOUT_MARKER)
    }

    fn write_marker(&self, age: Duration) {
        fs::write(self.marker(), "1\n").unwrap();
        fs::File::options()
            .write(true)
            .open(self.marker())
            .unwrap()
            .set_modified(SystemTime::now() - age)
            .unwrap();
    }
}

fn two_keyboards() -> Hyprland {
    Hyprland {
        window: Some(A),
        open: vec![A, B],
        list: "us,th",
        keyboards: vec![("first", 1, 0), ("second", 2, 0)],
        ..Hyprland::default()
    }
}

#[tokio::test(start_paused = true)]
async fn windows_and_panels_switch_over_ipc() {
    let rig = Rig::new(two_keyboards()).await;
    rig.hyprland().switches.clear();
    rig.press(1).await;
    assert_eq!(rig.layouts(), [1, 1]);
    rig.focus(B).await;
    assert_eq!(rig.layouts(), [0, 0]);
    rig.focus(A).await;
    rig.hold(Holder::Typing(Panel::Launcher))
        .await;
    assert_eq!(rig.layouts(), [0, 0]);
    rig.hold(Holder::Window).await;
    assert_eq!(rig.layouts(), [1, 1]);
    assert_eq!(
        rig.hyprland().switches[..3],
        ["second 1", "second 0", "first 0"]
    );
}

#[tokio::test(start_paused = true)]
async fn notices_about_other_things_ask_nothing() {
    let rig = Rig::new(two_keyboards()).await;
    let before = rig.hyprland().looks;
    rig.tell([
        Notice::OpenLayer(String::from("deskshell-bar")),
        Notice::CloseLayer(String::from("deskshell-bar")),
        Notice::WindowClosed(B),
    ])
    .await;
    rig.hold(Holder::Window).await;
    assert_eq!(rig.hyprland().looks, before);

    rig.hyprland().locked = true;
    rig.link.lock_changed();
    rig.settle().await;
    let before = rig.hyprland().looks;
    rig.tell([Notice::OpenLayer(String::from("deskshell-bar")), Notice::WindowClosed(B)])
        .await;
    assert_eq!(rig.hyprland().looks, before, "nor under the lock");
}

#[tokio::test(start_paused = true)]
async fn a_lag_under_a_pin_sheet_still_ends_in_the_first_layout() {
    let rig = Rig::new(two_keyboards()).await;
    rig.hold(Holder::Pin).await;
    rig.set(1);
    for _ in 0..20 {
        rig.notices
            .send(Notice::Custom(String::from("noise")))
            .unwrap();
    }
    rig.settle().await;
    assert_eq!(rig.layouts(), [0, 0]);
}

#[tokio::test(start_paused = true)]
async fn a_failed_switch_is_not_taken_for_the_user() {
    let rig = Rig::new(two_keyboards()).await;
    rig.press(1).await;
    rig.hyprland().after_look = Some(Box::new(|hyprland| hyprland.fail = 1));
    rig.focus(B).await;
    assert_eq!(rig.layouts(), [1, 1], "nothing was switched");
    rig.pass(RETRY[0]).await;
    assert_eq!(rig.layouts(), [0, 0], "no event was needed");
    rig.focus(A).await;
    assert_eq!(rig.layouts(), [1, 1]);
}

#[tokio::test(start_paused = true)]
async fn a_pin_sheet_gets_its_layout_once_hyprland_answers_again() {
    let rig = Rig::new(two_keyboards()).await;
    rig.press(1).await;
    rig.hyprland().fail = 3;
    rig.hold(Holder::Pin).await;
    assert_eq!(rig.layouts(), [1, 1]);
    rig.pass(RETRY[0] * 8).await;
    assert_eq!(rig.layouts(), [0, 0]);
    let looks = rig.hyprland().looks;
    rig.pass(RETRY[1] * 2).await;
    assert_eq!(
        rig.hyprland().looks,
        looks,
        "and then it is quiet"
    );
}

#[tokio::test(start_paused = true)]
async fn a_pin_sheet_is_noticed_together_with_another_event() {
    let rig = Rig::new(two_keyboards()).await;
    rig.press(1).await;
    // Which of the two wakes the task is random.
    for _ in 0..20 {
        rig.link.hold(Holder::Pin);
        rig.tell([Notice::OpenLayer(String::from("deskshell-polkit"))])
            .await;
        assert_eq!(rig.layouts(), [0, 0]);
        rig.hold(Holder::Window).await;
        assert_eq!(rig.layouts(), [1, 1]);
    }
}

#[tokio::test(start_paused = true)]
async fn a_panel_that_opens_during_a_look_keeps_its_switch_from_the_window() {
    let rig = Rig::new(two_keyboards()).await;
    let link = Link(rig.link.0.clone());
    rig.hyprland().after_look = Some(Box::new(move |_| {
        link.hold(Holder::Typing(Panel::Launcher));
    }));
    rig.press(1).await;
    rig.hold(Holder::Window).await;
    assert_eq!(
        rig.layouts(),
        [0, 0],
        "the window was never switched"
    );
}

#[tokio::test(start_paused = true)]
async fn a_switch_in_a_window_that_is_left_at_once_is_not_the_next_ones() {
    let rig = Rig::new(two_keyboards()).await;
    rig.hyprland().keyboards[0].2 = 1;
    rig.tell([Notice::Focus, Notice::Layout(String::from("first")), Notice::Focus])
        .await;
    assert_eq!(rig.layouts(), [0, 0], "A was never switched");
}

#[tokio::test(start_paused = true)]
async fn a_lock_that_comes_between_a_look_and_its_switch_ends_in_the_first_layout() {
    let rig = Rig::new(two_keyboards()).await;
    rig.press(1).await;
    rig.focus(B).await;
    rig.hyprland().after_look = Some(Box::new(|hyprland| hyprland.locked = true));
    rig.focus(A).await;
    assert!(
        rig.hyprland()
            .switches
            .ends_with(&["second 1", "first 1", "second 0", "first 0"].map(String::from))
    );
    assert_eq!(rig.layouts(), [0, 0], "no Thai under the lock");
    rig.hyprland().locked = false;
    rig.link.lock_changed();
    rig.settle().await;
    assert_eq!(rig.layouts(), [1, 1]);
}

#[tokio::test(start_paused = true)]
async fn the_locks_restore_during_a_look_is_not_saved() {
    let rig = Rig::new(two_keyboards()).await;
    rig.hyprland().locked = true;
    rig.link.lock_changed();
    rig.settle().await;
    rig.write_marker(Duration::from_secs(600));
    rig.hyprland().locked = false;
    let marker = rig.marker();
    rig.hyprland().after_look = Some(Box::new(move |hyprland| {
        for keyboard in &mut hyprland.keyboards {
            keyboard.2 = 1;
        }
        fs::remove_file(marker).unwrap();
    }));
    rig.link.lock_changed();
    rig.settle().await;
    rig.tell([Notice::Layout(String::from("first"))])
        .await;
    rig.pass(LOCK_POLL * 2).await;
    assert_eq!(rig.layouts(), [0, 0], "A was never switched");
}

#[tokio::test(start_paused = true)]
async fn a_lock_that_comes_while_the_layout_is_sent_again_is_noticed() {
    let rig = Rig::new(two_keyboards()).await;
    rig.press(1).await;
    rig.hyprland().after_look = Some(Box::new(|hyprland| hyprland.locked = true));
    rig.tell([Notice::Synced]).await;
    assert_eq!(rig.layouts(), [0, 0], "no Thai under the lock");
}

#[tokio::test(start_paused = true)]
async fn the_way_back_to_the_first_layout_under_the_lock_is_tried_again() {
    let rig = Rig::new(two_keyboards()).await;
    rig.press(1).await;
    rig.focus(B).await;
    rig.hyprland().after_look = Some(Box::new(|hyprland| {
        hyprland.locked = true;
        // The switch is next, and then the way back.
        hyprland.fail_at = Some(hyprland.requests + 2);
    }));
    rig.focus(A).await;
    assert_eq!(rig.layouts(), [0, 0]);
}

#[tokio::test(start_paused = true)]
async fn a_focus_round_trip_during_a_look_saves_nothing() {
    let rig = Rig::new(two_keyboards()).await;
    let notices = rig.notices.clone();
    rig.hyprland().after_look = Some(Box::new(move |_| {
        for _ in 0..2 {
            notices.send(Notice::Focus).unwrap();
        }
    }));
    rig.press(1).await;
    assert_eq!(
        rig.layouts(),
        [0, 0],
        "the switch was for the window between"
    );
}

#[tokio::test(start_paused = true)]
async fn a_switch_right_after_a_look_is_not_lost() {
    let rig = Rig::new(two_keyboards()).await;
    let notices = rig.notices.clone();
    rig.hyprland().after_look = Some(Box::new(move |hyprland| {
        hyprland.keyboards[0].2 = 1;
        notices
            .send(Notice::Layout(String::from("first")))
            .unwrap();
    }));
    rig.press(0).await;
    assert_eq!(rig.layouts(), [1, 1]);
    rig.focus(B).await;
    rig.focus(A).await;
    assert_eq!(rig.layouts(), [1, 1]);
}

#[tokio::test(start_paused = true)]
async fn a_password_field_that_was_left_starts_over() {
    let rig = Rig::new(two_keyboards()).await;
    let password = Holder::Password(Prompt::Wifi(1));
    rig.hold(password).await;
    rig.press(1).await;
    assert_eq!(rig.layouts(), [1, 1]);
    rig.link
        .hold(Holder::Typing(Panel::Hub));
    rig.hold(password).await;
    assert_eq!(rig.layouts(), [0, 0], "another tab and back");
    rig.press(1).await;
    rig.link.lock_changed();
    rig.link.lock_changed();
    rig.settle().await;
    assert_eq!(rig.layouts(), [0, 0], "a lock that no look saw");
}

#[tokio::test(start_paused = true)]
async fn after_a_reconnect_the_layout_is_sent_again_but_not_after_a_lag() {
    let rig = Rig::new(two_keyboards()).await;
    rig.press(1).await;
    rig.hyprland().switches.clear();
    rig.tell([Notice::Synced]).await;
    assert_eq!(
        rig.hyprland().switches,
        ["second 0", "first 0", "second 1", "first 1"]
    );
    rig.hyprland().switches.clear();
    for _ in 0..20 {
        rig.notices
            .send(Notice::Custom(String::from("noise")))
            .unwrap();
    }
    rig.settle().await;
    assert!(rig.hyprland().switches.is_empty());
}

#[tokio::test(start_paused = true)]
async fn only_events_that_matter_ask_again_early() {
    let rig = Rig::new(two_keyboards()).await;
    rig.press(1).await;
    rig.hyprland().fail = 100;
    let before = rig.hyprland().requests;
    rig.hold(Holder::Pin).await;
    for _ in 0..5 {
        rig.tell([Notice::OpenLayer(String::from("deskshell-bar"))])
            .await;
    }
    assert_eq!(rig.hyprland().requests, before + 1);
    rig.tell([Notice::Focus]).await;
    assert_eq!(rig.hyprland().requests, before + 2);
    rig.hyprland().fail = 0;
    rig.pass(RETRY[0] + STEP).await;
    assert_eq!(rig.layouts(), [0, 0]);
}

#[tokio::test(start_paused = true)]
async fn with_one_layout_a_focus_asks_nothing() {
    let mut hyprland = two_keyboards();
    hyprland.list = "us";
    let rig = Rig::new(hyprland).await;
    let before = rig.hyprland().requests;
    rig.focus(B).await;
    rig.hold(Holder::Pin).await;
    rig.pass(RETRY[1]).await;
    assert_eq!(rig.hyprland().requests, before);
    rig.hyprland().list = "us,th";
    rig.press(1).await;
    assert_eq!(
        rig.layouts(),
        [0, 0],
        "a new keyboard with two, under a PIN"
    );
}

#[tokio::test(start_paused = true)]
async fn a_window_that_closes_during_a_look_changes_nothing_for_the_next_one() {
    let rig = Rig::new(two_keyboards()).await;
    rig.press(1).await;
    rig.focus(B).await;
    rig.press(1).await;
    rig.focus(A).await;
    rig.hyprland().switches.clear();
    let notices = rig.notices.clone();
    rig.hyprland().after_look = Some(Box::new(move |hyprland| {
        hyprland.window = Some(B);
        notices
            .send(Notice::WindowClosed(A))
            .unwrap();
    }));
    rig.tell([Notice::Layout(String::from("first"))])
        .await;
    rig.tell([Notice::Focus]).await;
    assert!(
        rig.hyprland().switches.is_empty(),
        "both were in Thai"
    );
}

#[tokio::test(start_paused = true)]
async fn the_layout_is_sent_again_in_one_request() {
    let rig = Rig::new(two_keyboards()).await;
    rig.press(1).await;
    let before = rig.hyprland().requests;
    rig.tell([Notice::Synced]).await;
    assert_eq!(
        rig.hyprland().requests,
        before + 2,
        "a look and a switch"
    );
    assert_eq!(rig.layouts(), [1, 1]);
}

#[tokio::test(start_paused = true)]
async fn a_password_starts_over_after_the_lock() {
    let rig = Rig::new(two_keyboards()).await;
    rig.hold(Holder::Password(Prompt::Keyring(1)))
        .await;
    rig.press(1).await;
    assert_eq!(rig.layouts(), [1, 1]);
    rig.hyprland().locked = true;
    rig.link.lock_changed();
    rig.settle().await;
    rig.hyprland().locked = false;
    rig.link.lock_changed();
    rig.settle().await;
    assert_eq!(rig.layouts(), [0, 0]);
}

#[tokio::test(start_paused = true)]
async fn a_second_layout_added_under_the_lock_is_found_after_it() {
    let mut hyprland = two_keyboards();
    hyprland.list = "us";
    let rig = Rig::new(hyprland).await;
    rig.hyprland().locked = true;
    rig.link.lock_changed();
    rig.settle().await;
    rig.hyprland().list = "us,th";
    rig.tell([Notice::ConfigReloaded]).await;
    rig.pass(RELOAD_SETTLE).await;
    rig.hyprland().locked = false;
    rig.link.lock_changed();
    rig.settle().await;
    rig.press(1).await;
    assert_eq!(rig.layouts(), [1, 1]);
    rig.focus(B).await;
    assert_eq!(rig.layouts(), [0, 0]);
}

#[tokio::test(start_paused = true)]
async fn a_refused_keyboard_does_not_undo_the_users_switch() {
    let mut hyprland = two_keyboards();
    hyprland.gone = Some("second");
    let rig = Rig::new(hyprland).await;
    rig.press(1).await;
    rig.tell([Notice::Focus]).await;
    assert_eq!(rig.layouts(), [1, 0]);
    rig.hyprland().gone = None;
    rig.tell([Notice::ConfigReloaded]).await;
    rig.pass(RELOAD_SETTLE).await;
    assert_eq!(rig.layouts(), [1, 1]);
}

#[tokio::test(start_paused = true)]
async fn a_reload_that_resets_the_keymaps_saves_nothing() {
    let rig = Rig::new(two_keyboards()).await;
    rig.press(1).await;
    rig.tell([Notice::ConfigReloaded]).await;
    rig.set(0);
    rig.tell([Notice::Layout(String::from("first")), Notice::Layout(String::from("second"))])
        .await;
    rig.pass(RELOAD_SETTLE).await;
    assert_eq!(rig.layouts(), [1, 1]);
}

#[tokio::test(start_paused = true)]
async fn after_a_reload_the_layout_is_sent_again_even_if_it_reads_right() {
    let rig = Rig::new(two_keyboards()).await;
    rig.press(1).await;
    rig.hyprland().switches.clear();
    rig.tell([Notice::ConfigReloaded]).await;
    rig.pass(RELOAD_SETTLE).await;
    assert_eq!(
        rig.hyprland().switches,
        ["second 0", "first 0", "second 1", "first 1"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_lock_is_left_alone_and_the_unlock_waits_for_it() {
    let rig = Rig::new(two_keyboards()).await;
    rig.press(1).await;
    rig.write_marker(Duration::ZERO);
    rig.hyprland().locked = true;
    rig.link.lock_changed();
    rig.set(0);
    rig.tell([Notice::Focus, Notice::Layout(String::from("first"))])
        .await;
    assert_eq!(rig.layouts(), [0, 0], "no Thai under the lock");
    // The window under the lock closed, and one that was never switched is there instead.
    rig.write_marker(Duration::from_secs(600));
    rig.hyprland().locked = false;
    rig.hyprland().window = Some(B);
    rig.link.lock_changed();
    rig.settle().await;
    rig.set(1);
    rig.tell([Notice::Layout(String::from("first"))])
        .await;
    rig.pass(Duration::from_millis(500))
        .await;
    assert_eq!(rig.layouts(), [1, 1], "still the lock's turn");
    fs::remove_file(rig.marker()).unwrap();
    rig.pass(LOCK_POLL * 2).await;
    assert_eq!(rig.layouts(), [0, 0]);
    rig.focus(A).await;
    assert_eq!(rig.layouts(), [1, 1]);
}

#[tokio::test(start_paused = true)]
async fn a_marker_that_stays_holds_the_layout_back_for_two_seconds() {
    let rig = Rig::new(two_keyboards()).await;
    rig.press(1).await;
    rig.hyprland().locked = true;
    rig.link.lock_changed();
    rig.settle().await;
    rig.write_marker(Duration::from_secs(600));
    rig.set(0);
    rig.hyprland().locked = false;
    rig.link.lock_changed();
    rig.pass(Duration::from_millis(1500))
        .await;
    assert_eq!(rig.layouts(), [0, 0]);
    rig.pass(Duration::from_secs(1)).await;
    assert_eq!(rig.layouts(), [1, 1]);
    // The stale marker must not swallow the user's switches after that.
    rig.press(0).await;
    rig.focus(B).await;
    rig.focus(A).await;
    assert_eq!(rig.layouts(), [0, 0]);
}

#[tokio::test(start_paused = true)]
async fn a_lock_that_switches_before_the_session_is_locked_saves_nothing() {
    let rig = Rig::new(two_keyboards()).await;
    rig.press(1).await;
    rig.write_marker(Duration::ZERO);
    rig.set(0);
    rig.tell([Notice::Layout(String::from("first"))])
        .await;
    rig.hyprland().locked = true;
    rig.link.lock_changed();
    rig.pass(LOCK_POLL * 2).await;
    fs::remove_file(rig.marker()).unwrap();
    rig.hyprland().locked = false;
    rig.link.lock_changed();
    rig.settle().await;
    assert_eq!(rig.layouts(), [1, 1]);
}

#[tokio::test(start_paused = true)]
async fn a_restart_keeps_the_layouts() {
    let mut rig = Rig::new(two_keyboards()).await;
    rig.press(1).await;
    rig.hold(Holder::Typing(Panel::Clipboard))
        .await;
    rig.press(1).await;
    rig.hold(Holder::Window).await;
    rig.focus(B).await;
    rig.restart().await;
    assert_eq!(
        rig.layouts(),
        [0, 0],
        "B was 0, and this is no first start"
    );
    rig.focus(A).await;
    assert_eq!(rig.layouts(), [1, 1]);
    rig.press(0).await;
    rig.hold(Holder::Typing(Panel::Clipboard))
        .await;
    assert_eq!(rig.layouts(), [1, 1]);
}

#[tokio::test(start_paused = true)]
async fn a_restart_under_the_lock_switches_nothing() {
    let mut rig = Rig::new(two_keyboards()).await;
    rig.press(1).await;
    rig.hyprland().locked = true;
    rig.set(0);
    rig.restart().await;
    assert_eq!(rig.layouts(), [0, 0]);
    rig.hyprland().locked = false;
    rig.link.lock_changed();
    rig.settle().await;
    assert_eq!(rig.layouts(), [1, 1]);
}

#[tokio::test(start_paused = true)]
async fn a_file_that_does_not_fit_is_ignored() {
    let mut rig = Rig::new(two_keyboards()).await;
    let file = rig.dir.join("run/layouts.json");
    rig.press(1).await;
    let good = fs::read_to_string(&file).unwrap();
    assert!(good.contains("0xa"), "{good}");
    let instance = rig
        .dir
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    for bad in [good.replace(&instance, "another"), good.replace("us,th", "us,de"), "{".to_owned()]
    {
        assert_ne!(bad, good);
        fs::write(&file, bad).unwrap();
        rig.set(0);
        rig.restart().await;
        assert_eq!(rig.layouts(), [0, 0], "A is new again");
    }

    fs::write(&file, &good).unwrap();
    rig.hyprland().open = vec![B];
    rig.restart().await;
    assert_eq!(
        rig.layouts(),
        [0, 0],
        "A closed while the shell was away"
    );
}

#[test]
fn only_zero_turns_it_off() {
    assert!(enabled(None));
    assert!(enabled(Some(OsStr::new("1"))));
    assert!(!enabled(Some(OsStr::new("0"))));
}
