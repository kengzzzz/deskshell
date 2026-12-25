//! The toasts with fake popups and a clock passed in.

use std::sync::Arc;
use std::time::{Duration, Instant};

use deskshell::notification::{self, Body, Content, Settings};
use deskshell::toasts::place::Place;
use deskshell::toasts::{
    CRITICAL_LIFETIME, GROW_WAIT, LIFETIME, Message, Request, Swipe, TICK, Toast, Toasts, WIDTH,
};
use deskshell_apps::Snapshot;
use deskshell_notify::{Action, Command, Entry, Urgency};
use deskshell_ui::Theme;
use deskshell_ui::anim::motion::{self, State, isolate};
use deskshell_ui::fonts;
use iced::advanced::renderer::{Headless, Style};
use iced::advanced::widget::{Id, Operation};
use iced::advanced::{clipboard, mouse};
use iced::{Color, Event, Pixels, Point, Rectangle, Size, window};
use iced_test::futures::futures::executor::block_on;
use iced_test::runtime::user_interface::{Cache, UserInterface};

fn entry(uid: &str, summary: &str) -> Entry {
    Entry {
        uid: uid.to_owned(),
        server_id: 1,
        received_at: 1,
        app_name: String::from("Chat"),
        app_icon: String::new(),
        desktop_entry: String::new(),
        category: String::new(),
        summary: summary.to_owned(),
        body: String::from("Body text"),
        image: None,
        urgency: Urgency::Normal,
        actions: Vec::new(),
        inline_reply: None,
        live: true,
    }
}

fn with_default(mut entry: Entry) -> Entry {
    entry
        .actions
        .push(Action { identifier: String::from("default"), label: String::from("Open") });
    entry
}

fn hide(uid: &str) -> Request {
    Request::Notify(Command::HidePopup(uid.to_owned()))
}

struct Rig {
    toasts: Toasts,
    theme: Theme,
    apps: Snapshot,
    start: Instant,
    requests: Vec<Request>,
}

impl Rig {
    fn new() -> Self {
        Self {
            toasts: Toasts::default(),
            theme: Theme::default(),
            apps: Snapshot::default(),
            start: Instant::now(),
            requests: Vec::new(),
        }
    }

    fn at(&self, ms: u64) -> Instant {
        self.start + Duration::from_millis(ms)
    }

    fn sync(&mut self, popups: &[Arc<Entry>], ms: u64) -> bool {
        let now = self.at(ms);
        self.toasts
            .sync(popups, &self.theme, &self.apps, now)
            .0
    }

    fn send(&mut self, message: Message, ms: u64) -> bool {
        let now = self.at(ms);
        self.toasts
            .update(message, &self.theme, now, &mut self.requests)
    }

    fn key(&self, index: usize) -> u64 {
        self.toasts.toasts()[index].key()
    }

    fn tick(&mut self, from: u64, to: u64) -> Option<u64> {
        let step = TICK.as_millis() as u64;
        let mut ms = from + step;
        while ms <= to {
            let cards = self.toasts.column().count();
            let redrew = self.send(Message::Tick(self.at(ms)), ms);
            let ended = self
                .requests
                .iter()
                .any(|request| matches!(request, Request::Notify(Command::HidePopup(_))));
            let dropped = self.toasts.column().count() < cards;
            assert_eq!(
                redrew,
                ended || dropped,
                "a tick shows only an end"
            );
            if ended {
                return Some(ms);
            }
            ms += step;
        }
        None
    }

    fn take(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.requests)
    }

    fn due(&mut self, ms: u64) -> bool {
        self.send(Message::Due(self.at(ms)), ms)
    }

    fn uids(&self) -> Vec<&str> {
        self.toasts
            .column()
            .map(|toast| toast.entry().uid.as_str())
            .collect()
    }

    fn card(&self, uid: &str) -> &Toast {
        self.toasts
            .column()
            .find(|toast| toast.entry().uid == uid)
            .expect("a card")
    }

    fn room(&self, uid: &str, ms: u64) -> f32 {
        self.card(uid)
            .place()
            .room(Place::Stays, self.at(ms))
    }

    /// Settled toasts, the first one on top.
    fn settled(&mut self, uids: &[&str]) -> Vec<Arc<Entry>> {
        let popups: Vec<_> = uids
            .iter()
            .map(|uid| Arc::new(entry(uid, "Hello")))
            .collect();
        self.sync(&popups, 0);
        self.send(Message::Frame(self.at(300)), 300);
        assert!(!self.toasts.animating());
        popups
    }
}

#[test]
fn a_toast_ends_after_six_seconds() {
    let mut rig = Rig::new();
    rig.sync(&[Arc::new(entry("a", "Hello"))], 0);
    assert!(rig.toasts.ticking());
    let ended = rig
        .tick(0, 7000)
        .expect("the toast ends");
    assert_eq!(ended, LIFETIME.as_millis() as u64);
    assert_eq!(rig.take(), [hide("a")]);
    assert!(!rig.toasts.ticking(), "an ended countdown stops");
    assert_eq!(rig.tick(ended, ended + 500), None, "it asks once");
}

#[test]
fn a_critical_toast_ends_after_ten_seconds() {
    let mut rig = Rig::new();
    let mut critical = entry("c", "Battery low");
    critical.urgency = Urgency::Critical;
    rig.sync(&[Arc::new(critical)], 0);
    assert_eq!(rig.tick(0, 9950), None);
    assert_eq!(
        rig.tick(9950, 11000),
        Some(CRITICAL_LIFETIME.as_millis() as u64)
    );
}

#[test]
fn hover_pauses_the_countdown() {
    let mut rig = Rig::new();
    rig.sync(&[Arc::new(entry("a", "Hello"))], 0);
    assert_eq!(rig.tick(0, 2000), None);
    let key = rig.key(0);
    assert!(
        !rig.send(Message::Hover(key, true), 2000),
        "hover draws nothing"
    );
    assert!(!rig.toasts.ticking());
    assert_eq!(
        rig.tick(2000, 20000),
        None,
        "no end while hovered"
    );
    rig.send(Message::Hover(key, false), 20000);
    assert_eq!(rig.tick(20000, 30000), Some(24000));
}

#[test]
fn a_swipe_pauses_the_countdown() {
    let mut rig = Rig::new();
    rig.sync(&[Arc::new(entry("a", "Hello"))], 0);
    assert_eq!(rig.tick(0, 1000), None);
    let key = rig.key(0);
    rig.send(Message::Swipe(key, Swipe::Start), 1000);
    rig.send(Message::Swipe(key, Swipe::Move(40.0)), 1100);
    assert_eq!(rig.tick(1000, 9000), None);
    rig.send(Message::Swipe(key, Swipe::End(40.0)), 9000);
    assert!(
        rig.take().is_empty(),
        "a short swipe hides nothing"
    );
    assert_eq!(rig.tick(9000, 20000), Some(14000));
}

#[test]
fn expanding_pauses_the_countdown() {
    let mut rig = Rig::new();
    rig.sync(&[Arc::new(entry("a", "Hello"))], 0);
    assert_eq!(rig.tick(0, 1000), None);
    let key = rig.key(0);
    assert!(rig.send(
        Message::Entry(key, notification::Message::ToggleExpand),
        1000
    ));
    assert!(
        rig.toasts
            .expanded(&rig.toasts.toasts()[0])
    );
    assert_eq!(rig.tick(1000, 30000), None);
    rig.send(
        Message::Entry(key, notification::Message::ToggleExpand),
        30000,
    );
    assert_eq!(rig.tick(30000, 40000), Some(35000));
}

#[test]
fn a_replaced_entry_starts_the_countdown_again() {
    let mut rig = Rig::new();
    rig.sync(&[Arc::new(entry("a", "first"))], 0);
    for frame in (0..=300).step_by(16) {
        rig.send(Message::Frame(rig.at(frame)), frame);
    }
    assert_eq!(rig.toasts.toasts()[0].x(), 0.0);
    let key = rig.key(0);
    assert_eq!(rig.tick(0, 4000), None);
    assert!(
        rig.sync(&[Arc::new(entry("a", "second"))], 4000),
        "a replace shows"
    );
    let toast = &rig.toasts.toasts()[0];
    assert_eq!(toast.key(), key, "the same toast");
    assert_eq!(toast.entry().summary, "second");
    assert_eq!(
        toast.x(),
        0.0,
        "the enter slide does not run again"
    );
    assert!(!rig.toasts.animating());
    assert_eq!(rig.tick(4000, 20000), Some(10000));

    let mut rig = Rig::new();
    let same = Arc::new(entry("a", "first"));
    rig.sync(std::slice::from_ref(&same), 0);
    assert!(
        !rig.sync(std::slice::from_ref(&same), 100),
        "the same Arc changes nothing"
    );
}

#[test]
fn a_swipe_past_thirty_percent_hides_the_toast() {
    let mut rig = Rig::new();
    rig.sync(&[Arc::new(entry("a", "Hello"))], 0);
    let key = rig.key(0);
    rig.send(Message::Swipe(key, Swipe::Start), 1000);
    assert!(rig.send(Message::Swipe(key, Swipe::Move(200.0)), 1050));
    assert_eq!(
        rig.toasts.toasts()[0].x(),
        200.0,
        "the card follows the pointer"
    );
    rig.send(
        Message::Swipe(key, Swipe::End(WIDTH * 0.3 + 1.0)),
        1100,
    );
    assert_eq!(rig.take(), [hide("a")]);
}

#[test]
fn a_short_swipe_slides_back() {
    let mut rig = Rig::new();
    rig.sync(&[Arc::new(entry("a", "Hello"))], 0);
    for frame in (0..=300).step_by(16) {
        rig.send(Message::Frame(rig.at(frame)), frame);
    }
    let key = rig.key(0);
    rig.send(Message::Swipe(key, Swipe::Start), 1000);
    rig.send(Message::Swipe(key, Swipe::Move(-30.0)), 1020);
    assert_eq!(
        rig.toasts.toasts()[0].x(),
        0.0,
        "a swipe never moves left"
    );
    rig.send(
        Message::Swipe(key, Swipe::Move(WIDTH * 0.3)),
        1050,
    );
    rig.send(Message::Swipe(key, Swipe::End(WIDTH * 0.3)), 1100);
    assert!(rig.take().is_empty(), "exactly 30% stays");
    assert!(rig.toasts.animating());
    rig.send(Message::Frame(rig.at(1180)), 1180);
    let halfway = rig.toasts.toasts()[0].x();
    assert!(
        halfway > 0.0 && halfway < WIDTH * 0.3,
        "{halfway}"
    );
    rig.send(Message::Frame(rig.at(1260)), 1260);
    assert_eq!(rig.toasts.toasts()[0].x(), 0.0);
    assert!(
        !rig.toasts.animating(),
        "frames stop with the slide"
    );
}

#[test]
fn the_enter_slide_and_fade() {
    let mut rig = Rig::new();
    rig.sync(&[Arc::new(entry("a", "Hello"))], 0);
    let toast = &rig.toasts.toasts()[0];
    assert_eq!((toast.x(), toast.alpha()), (60.0, 0.0));
    assert!(rig.toasts.animating());
    rig.send(Message::Frame(rig.at(120)), 120);
    let toast = &rig.toasts.toasts()[0];
    assert!(toast.x() > 0.0 && toast.x() < 60.0);
    assert!(toast.alpha() > 0.0 && toast.alpha() < 1.0);
    rig.send(Message::Frame(rig.at(240)), 240);
    let toast = &rig.toasts.toasts()[0];
    assert_eq!((toast.x(), toast.alpha()), (0.0, 1.0));
    assert!(!rig.toasts.animating());
}

#[test]
fn a_click_invokes_the_default_action_of_a_live_entry() {
    let mut rig = Rig::new();
    rig.sync(&[Arc::new(with_default(entry("a", "Hello")))], 0);
    rig.send(Message::Click(rig.key(0)), 500);
    assert_eq!(
        rig.take(),
        [
            Request::Notify(Command::Invoke(
                String::from("a"),
                String::from("default")
            )),
            hide("a"),
        ]
    );
}

#[test]
fn a_click_without_a_default_action_opens_the_hub() {
    let mut rig = Rig::new();
    let mut other = entry("a", "Hello");
    other
        .actions
        .push(Action { identifier: String::from("reply"), label: String::from("Reply") });
    rig.sync(&[Arc::new(other)], 0);
    rig.send(Message::Click(rig.key(0)), 500);
    assert_eq!(rig.take(), [Request::ShowHub, hide("a")]);
}

#[test]
fn a_click_on_a_loaded_entry_opens_the_hub() {
    let mut rig = Rig::new();
    let mut loaded = with_default(entry("a", "Hello"));
    loaded.live = false;
    rig.sync(&[Arc::new(loaded)], 0);
    rig.send(Message::Click(rig.key(0)), 500);
    assert_eq!(rig.take(), [Request::ShowHub, hide("a")]);
}

#[test]
fn entry_buttons() {
    let mut rig = Rig::new();
    let mut busy = with_default(entry("a", "Hello"));
    busy.actions
        .push(Action { identifier: String::from("mark"), label: String::from("Mark") });
    rig.sync(&[Arc::new(busy)], 0);
    let key = rig.key(0);
    rig.send(
        Message::Entry(key, notification::Message::Action(1)),
        100,
    );
    assert_eq!(
        rig.take(),
        [
            Request::Notify(Command::Invoke(
                String::from("a"),
                String::from("mark")
            )),
            hide("a"),
        ],
        "an action hides the toast, as actionTriggered does"
    );

    let mut rig = Rig::new();
    rig.settled(&["a"]);
    rig.send(
        Message::Entry(rig.key(0), notification::Message::Close),
        400,
    );
    assert_eq!(rig.take(), [hide("a")]);
}

#[test]
fn three_toasts_at_most_and_the_pill_counts_the_rest() {
    let mut rig = Rig::new();
    let popups: Vec<Arc<Entry>> = (1..=5)
        .rev()
        .map(|n| Arc::new(entry(&format!("{n}"), &format!("Message {n}"))))
        .collect();
    rig.sync(&popups, 0);
    let shown: Vec<&str> = rig
        .toasts
        .toasts()
        .iter()
        .map(|toast| toast.entry().uid.as_str())
        .collect();
    assert_eq!(shown, ["5", "4", "3"], "newest first");
    assert_eq!(rig.toasts.hidden(), 2);
    assert_eq!(rig.toasts.more_label(), "2 more");
    rig.send(Message::More, 100);
    assert_eq!(rig.take(), [Request::ShowHub]);

    rig.sync(&popups[..3], 200);
    assert_eq!(rig.toasts.hidden(), 0);
    assert_eq!(rig.toasts.more_label(), "");
}

#[test]
fn a_toast_keeps_its_state_when_a_newer_one_arrives() {
    let mut rig = Rig::new();
    let a = Arc::new(entry("a", "older"));
    rig.sync(std::slice::from_ref(&a), 0);
    let key = rig.key(0);
    rig.send(Message::Hover(key, true), 100);
    let b = Arc::new(entry("b", "newer"));
    rig.sync(&[Arc::clone(&b), Arc::clone(&a)], 1000);
    let toasts = rig.toasts.toasts();
    assert_eq!(
        toasts[1].key(),
        key,
        "the older toast moved down with its state"
    );
    assert!(!toasts[1].running(), "still hovered");
    assert!(toasts[0].running());
}

#[test]
fn a_toast_pushed_out_starts_over_when_it_returns() {
    let mut rig = Rig::new();
    let entries: Vec<Arc<Entry>> = (0..4)
        .map(|n| Arc::new(entry(&format!("{n}"), "x")))
        .collect();
    rig.sync(&entries[..3], 0);
    assert_eq!(rig.tick(0, 3000), None);
    let old = rig.key(2);
    rig.sync(
        &[
            Arc::clone(&entries[3]),
            Arc::clone(&entries[0]),
            Arc::clone(&entries[1]),
            Arc::clone(&entries[2]),
        ],
        3000,
    );
    rig.sync(&entries[..3], 3500);
    let back = &rig.toasts.toasts()[2];
    assert_ne!(back.key(), old, "a new toast");
    assert_eq!(back.elapsed(), Duration::ZERO);
}

#[test]
fn ticks_change_nothing_that_shows() {
    let mut rig = Rig::new();
    rig.sync(&[Arc::new(entry("a", "Hello"))], 0);
    for frame in (0..=300).step_by(16) {
        rig.send(Message::Frame(rig.at(frame)), frame);
    }
    let before: Vec<(f32, f32, String)> = rig
        .toasts
        .toasts()
        .iter()
        .map(|toast| (toast.x(), toast.alpha(), toast.label().to_owned()))
        .collect();
    assert!(!Message::Tick(rig.at(0)).redraws());
    assert_eq!(rig.tick(300, 3000), None);
    let after: Vec<(f32, f32, String)> = rig
        .toasts
        .toasts()
        .iter()
        .map(|toast| (toast.x(), toast.alpha(), toast.label().to_owned()))
        .collect();
    assert_eq!(before, after);
    assert!(
        !rig.toasts.animating(),
        "no frames once the toast stands"
    );
}

#[test]
fn the_time_label_shows_the_app_name_without_an_icon() {
    let mut rig = Rig::new();
    let mut critical = entry("c", "Low");
    critical.urgency = Urgency::Critical;
    rig.sync(
        &[Arc::new(entry("a", "Hello")), Arc::new(critical)],
        0,
    );
    assert_eq!(rig.toasts.toasts()[0].label(), "Chat · now");
    assert_eq!(rig.toasts.toasts()[1].label(), "Chat · critical");
}

#[test]
fn a_lost_surface_forgets_hover_and_swipe() {
    let mut rig = Rig::new();
    rig.sync(
        &[Arc::new(entry("a", "Hello")), Arc::new(entry("b", "Other"))],
        0,
    );
    let (a, b) = (rig.key(0), rig.key(1));
    assert_eq!(rig.tick(0, 1000), None);
    rig.send(Message::Hover(a, true), 1000);
    rig.send(Message::Swipe(b, Swipe::Start), 1000);
    rig.send(Message::Swipe(b, Swipe::Move(50.0)), 1050);
    assert!(!rig.toasts.ticking(), "both paused");
    rig.toasts.surface_lost(rig.at(2000));
    assert!(
        rig.toasts
            .toasts()
            .iter()
            .all(|toast| toast.running())
    );
    assert_eq!(
        rig.toasts.toasts()[1].x(),
        0.0,
        "the swiped card is back in place"
    );
    assert_eq!(
        rig.tick(2000, 10000),
        Some(7000),
        "the countdowns go on"
    );
}

#[test]
fn with_motion_off_a_toast_is_in_place_at_once() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    let popups = [Arc::new(entry("a", "Hello"))];
    rig.sync(&popups, 0);
    rig.send(Message::Frame(rig.at(20)), 20);
    assert!(rig.toasts.animating());
    motion::set_on(false);
    rig.send(Message::Frame(rig.at(24)), 24);
    let toast = &rig.toasts.toasts()[0];
    assert_eq!((toast.x(), toast.alpha()), (0.0, 1.0));
    assert!(!rig.toasts.animating());

    let mut rig = Rig::new();
    rig.sync(&popups, 0);
    let toast = &rig.toasts.toasts()[0];
    assert_eq!((toast.x(), toast.alpha()), (0.0, 1.0));
    assert!(!rig.toasts.animating());
    let key = rig.key(0);
    rig.send(Message::Swipe(key, Swipe::Start), 1000);
    rig.send(Message::Swipe(key, Swipe::End(40.0)), 1100);
    assert_eq!(rig.toasts.toasts()[0].x(), 0.0);
    assert!(!rig.toasts.animating());
    assert_eq!(
        rig.tick(1100, 7200),
        Some(7100),
        "the timeout keeps its length"
    );
    assert!(rig.toasts.is_empty(), "nothing slides");
}

const EXITS: [&str; 6] = ["timeout", "close", "action", "click", "swipe", "sender"];

fn busy(uid: &str) -> Arc<Entry> {
    let mut entry = with_default(entry(uid, "Hello"));
    entry
        .actions
        .push(Action { identifier: String::from("mark"), label: String::from("Mark") });
    Arc::new(entry)
}

fn without(popups: &[Arc<Entry>], uid: &str) -> Vec<Arc<Entry>> {
    popups
        .iter()
        .filter(|entry| entry.uid != uid)
        .cloned()
        .collect()
}

/// Ends the toast "b" and gives back when, and what the service hears.
fn end(rig: &mut Rig, popups: &[Arc<Entry>], how: &str) -> (u64, Vec<Request>) {
    let at = if how == "timeout" { LIFETIME.as_millis() as u64 } else { 1000 };
    let key = rig.card("b").key();
    let drew = match how {
        "timeout" => {
            for index in 0..popups.len() {
                let other = rig.key(index);
                if other != key {
                    rig.send(Message::Hover(other, true), 1000);
                }
            }
            rig.send(Message::Tick(rig.at(at)), at)
        }
        "close" => rig.send(
            Message::Entry(key, notification::Message::Close),
            at,
        ),
        "action" => rig.send(
            Message::Entry(key, notification::Message::Action(1)),
            at,
        ),
        "click" => rig.send(Message::Click(key), at),
        "swipe" => {
            rig.send(Message::Swipe(key, Swipe::Start), at);
            rig.send(Message::Swipe(key, Swipe::Move(180.0)), at);
            rig.send(Message::Swipe(key, Swipe::End(180.0)), at)
        }
        "sender" => rig.sync(&without(popups, "b"), at),
        _ => unreachable!(),
    };
    assert!(drew, "{how} draws the surface once");
    (at, rig.take())
}

fn asked(how: &str) -> Vec<Request> {
    let invoke = |action: &str| {
        Request::Notify(Command::Invoke(
            String::from("b"),
            action.to_owned(),
        ))
    };
    match how {
        "sender" => Vec::new(),
        "action" => vec![invoke("mark"), hide("b")],
        "click" => vec![invoke("default"), hide("b")],
        _ => vec![hide("b")],
    }
}

#[test]
fn every_way_out_is_one_exit_that_asks_once() {
    let _motion = isolate(State::DEFAULT);
    for how in EXITS {
        let mut rig = Rig::new();
        let popups = [busy("a"), busy("b"), busy("c")];
        rig.sync(&popups, 0);
        rig.send(Message::Frame(rig.at(300)), 300);
        let key = rig.card("b").key();
        let (at, requests) = end(&mut rig, &popups, how);
        assert_eq!(
            requests,
            asked(how),
            "{how}, as it starts to leave"
        );
        assert_eq!(rig.uids(), ["a", "b", "c"], "it keeps its place");
        assert!(rig.card("b").leaving());
        assert_eq!(rig.toasts.toasts().len(), 2);

        if how != "sender" {
            assert!(
                !rig.sync(&popups, at + 1),
                "{how}: the service has yet to hear of it"
            );
        }
        rig.sync(&without(&popups, "b"), at + 2);

        for message in [
            Message::Hover(key, true),
            Message::Click(key),
            Message::Swipe(key, Swipe::Start),
            Message::Swipe(key, Swipe::Move(20.0)),
            Message::Swipe(key, Swipe::End(400.0)),
            Message::Entry(key, notification::Message::Close),
            Message::Entry(key, notification::Message::Action(1)),
            Message::Entry(key, notification::Message::ToggleExpand),
            Message::Tick(rig.at(at + 40)),
        ] {
            assert!(
                !rig.send(message, at + 40),
                "{how}: input does nothing"
            );
        }
        assert!(
            rig.take().is_empty(),
            "{how}: nothing is asked twice"
        );
        let end = at + if how == "swipe" { 211 } else { 300 };
        assert!(!rig.due(end - 1), "{how}: too early");
        assert!(
            rig.due(end),
            "{how}: dropped on time with no frame"
        );
        assert_eq!(rig.uids(), ["a", "c"]);
        assert!(rig.take().is_empty());
    }
}

#[test]
fn a_frame_past_the_deadline_drops_the_card_too() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    let popups = rig.settled(&["a", "b", "c"]);
    end(&mut rig, &popups, "close");
    for ms in (1000..1300).step_by(4) {
        rig.send(Message::Frame(rig.at(ms)), ms);
        assert_eq!(rig.uids(), ["a", "b", "c"], "at {ms} ms");
    }
    rig.send(Message::Frame(rig.at(1300)), 1300);
    assert_eq!(rig.uids(), ["a", "c"]);
}

#[test]
fn the_cards_below_close_up_once_the_card_is_out() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    let popups = rig.settled(&["a", "b", "c"]);
    end(&mut rig, &popups, "sender");
    let x = |rig: &Rig, ms| rig.card("b").place().x(rig.at(ms));
    assert_eq!((x(&rig, 1000), rig.room("b", 1000)), (0.0, 1.0));
    assert!(x(&rig, 1100) > 200.0);
    assert_eq!(
        rig.room("b", 1119),
        1.0,
        "they wait for the slide"
    );
    assert_eq!((x(&rig, 1120), rig.room("b", 1120)), (WIDTH, 1.0));
    assert_eq!(rig.room("b", 1210), 0.5);
    assert_eq!(rig.room("b", 1300), 0.0, "and land with the drop");
    assert_eq!(rig.card("b").alpha(), 1.0, "glass does not fade");
}

#[test]
fn the_last_card_leaves_when_it_is_out() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    let popups = rig.settled(&["a", "b"]);
    end(&mut rig, &popups, "sender");
    assert!(!rig.due(1169));
    assert!(rig.due(1170), "nothing below has to close up");

    rig.sync(&[], 2000);
    assert!(
        !rig.toasts.is_empty(),
        "the surface stays for the slide"
    );
    assert!(!rig.due(2169));
    assert!(rig.due(2170));
    assert!(rig.toasts.is_empty());
}

#[test]
fn cards_that_leave_together_go_together() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    rig.settled(&["a", "b", "c"]);
    assert!(rig.sync(&[], 1000));
    assert_eq!(rig.uids(), ["a", "b", "c"]);
    assert!(rig.toasts.toasts().is_empty());
    assert!(rig.due(1170));
    assert!(rig.toasts.is_empty());
}

#[test]
fn a_swiped_card_goes_on_from_the_swipe() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    rig.settled(&["a", "b"]);
    let key = rig.key(0);
    rig.send(Message::Swipe(key, Swipe::Start), 1000);
    rig.send(Message::Swipe(key, Swipe::Move(200.0)), 1050);
    let alpha = rig.toasts.toasts()[0].alpha();
    rig.send(Message::Swipe(key, Swipe::End(200.0)), 1060);
    let mut last = 199.9;
    for ms in 1060..1100 {
        let x = rig.card("a").place().x(rig.at(ms));
        assert!(x >= last, "{x} after {last}");
        if ms == 1060 {
            assert!((x - 200.0).abs() < 0.1, "{x}");
        }
        last = x;
    }
    assert_eq!(last, WIDTH, "out after the rest of the way");
    assert_eq!(
        rig.card("a").alpha(),
        alpha,
        "no step in its alpha"
    );
}

#[test]
fn older_toasts_make_room_once_the_surface_has_it() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    let mut popups = rig.settled(&["a", "b"]);
    popups.insert(0, Arc::new(entry("n", "New")));
    assert!(rig.sync(&popups, 1000));
    assert_eq!(rig.uids(), ["n", "a", "b"]);
    rig.send(Message::Frame(rig.at(1010)), 1010);
    assert_eq!(
        (rig.room("n", 1010), rig.card("n").alpha()),
        (0.0, 0.0)
    );
    assert!(
        rig.toasts.animating(),
        "frames go on while it waits"
    );

    assert!(rig.send(Message::Room, 1012));
    assert_eq!(rig.room("n", 1012), 0.0);
    assert_eq!(rig.room("n", 1102), 0.875);
    assert_eq!(rig.room("n", 1192), 1.0);
    rig.send(Message::Room, 1100);
    assert_eq!(rig.room("n", 1102), 0.875, "it starts once");
    rig.send(Message::Frame(rig.at(1252)), 1252);
    let toast = rig.card("n");
    assert_eq!((toast.x(), toast.alpha()), (0.0, 1.0));
    assert!(!rig.toasts.animating());

    // A covered surface never says that it has room.
    let wait = GROW_WAIT.as_millis() as u64;
    popups.insert(0, Arc::new(entry("m", "Newer")));
    popups.pop();
    rig.sync(&popups, 2000);
    assert_eq!(rig.room("m", 2000 + wait), 0.0);
    assert_eq!(rig.room("m", 2180 + wait), 1.0);
}

#[test]
fn toasts_that_arrive_together_or_first_do_not_wait() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    rig.sync(
        &[Arc::new(entry("a", "One")), Arc::new(entry("b", "Two"))],
        0,
    );
    let (a, b) = (rig.card("a").place(), rig.card("b").place());
    assert!(!a.waits(rig.at(0)));
    assert_eq!(
        a.room(b, rig.at(0)),
        1.0,
        "each has its own place"
    );
}

#[test]
fn a_fourth_toast_pushes_the_oldest_out() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    let mut popups = rig.settled(&["a", "b", "c"]);
    popups.insert(0, Arc::new(entry("n", "New")));
    rig.sync(&popups, 1000);
    assert_eq!(rig.uids(), ["n", "a", "b", "c"]);
    assert!(rig.card("c").leaving());
    assert!(
        !rig.card("c")
            .place()
            .is_out(rig.at(1000))
    );
    assert_eq!(rig.toasts.hidden(), 1);
    assert!(!rig.due(1170), "the pill below closes up");
    assert!(rig.due(1300));

    // The new one goes, and the hidden one comes up below what leaves.
    rig.sync(&popups[1..], 2000);
    assert_eq!(rig.uids(), ["n", "a", "b", "c"]);
    assert!(rig.card("n").leaving() && !rig.card("c").leaving());
    assert!(!rig.due(2170));
    assert!(rig.due(2300));
}

#[test]
fn a_new_toast_goes_above_the_one_that_leaves() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    let popups = rig.settled(&["a", "b", "c"]);
    rig.sync(&popups[1..], 1000);
    rig.sync(&popups[2..], 1010);
    let new = Arc::new(entry("n", "New"));
    rig.sync(&[Arc::clone(&new), Arc::clone(&popups[2])], 1050);
    assert_eq!(rig.uids(), ["n", "a", "b", "c"]);
    assert!(rig.due(1300), "the deadlines stay");
    assert_eq!(rig.uids(), ["n", "b", "c"]);
    assert!(rig.due(1310));
    assert_eq!(rig.uids(), ["n", "c"]);

    // The sender closes one and posts the next at once.
    rig.sync(&[Arc::new(entry("m", "Next"))], 2000);
    assert_eq!(rig.uids(), ["m", "n", "c"]);
    rig.due(2300);
    assert_eq!(rig.uids(), ["m"]);
}

#[test]
fn the_same_id_again_is_a_new_toast() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    rig.settled(&["a"]);
    let old = rig.key(0);
    rig.send(
        Message::Entry(old, notification::Message::ToggleExpand),
        900,
    );
    rig.sync(&[], 1000);
    let again = [Arc::new(entry("a", "Again"))];
    assert!(rig.sync(&again, 1050));
    assert_eq!(rig.uids(), ["a", "a"]);
    let new = rig.key(0);
    assert_ne!(new, old);
    let toast = &rig.toasts.toasts()[0];
    assert_eq!(
        (toast.elapsed(), toast.alpha()),
        (Duration::ZERO, 0.0)
    );
    assert!(!rig.toasts.expanded(toast));

    rig.send(Message::Click(old), 1060);
    assert!(rig.take().is_empty());
    rig.due(1170);
    assert_eq!(rig.uids(), ["a"]);
    assert_eq!(rig.key(0), new);

    // Closed here, and posted again before the service has taken the first one away.
    rig.send(
        Message::Entry(new, notification::Message::Close),
        2000,
    );
    assert_eq!(rig.take(), [hide("a")]);
    rig.sync(&[Arc::new(entry("a", "Once more"))], 2001);
    assert_eq!(
        rig.toasts.toasts()[0].entry().summary,
        "Once more"
    );
}

#[test]
fn a_closed_toast_does_not_return_with_the_next_change() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    let mut popups = rig.settled(&["a", "b"]);
    let key = rig.key(0);
    rig.send(
        Message::Entry(key, notification::Message::Close),
        1000,
    );
    rig.due(1300);
    assert_eq!(rig.uids(), ["b"]);
    popups.insert(0, Arc::new(entry("n", "New")));
    rig.sync(&popups, 1400);
    assert_eq!(rig.uids(), ["n", "b"], "the service is late");
    assert_eq!(rig.toasts.hidden(), 0);
}

#[test]
fn without_frames_nothing_is_left_to_play() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    let mut popups = rig.settled(&["a", "b", "c"]);
    let later = LIFETIME.as_millis() as u64 - 1000;
    for index in [0, 2] {
        rig.send(Message::Hover(rig.key(index), true), 500);
    }
    popups.insert(0, Arc::new(entry("n", "New")));
    popups.pop();
    rig.sync(&popups, later);
    let ended = rig
        .tick(later, later + 2000)
        .expect("b ends");
    assert_eq!(rig.take(), [hide("b")]);
    rig.sync(&without(&popups, "b"), ended);
    rig.tick(ended, ended + 300);
    rig.due(ended + 300);
    assert_eq!(rig.uids(), ["n", "a"]);
    for toast in rig.toasts.column() {
        assert_eq!((toast.x(), toast.alpha()), (0.0, 1.0));
        let at = rig.at(ended + 300);
        assert!(
            !toast
                .place()
                .moves([Place::Stays].into_iter(), at)
        );
    }
}

#[test]
fn a_lost_surface_ends_every_exit() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    let popups = rig.settled(&["a", "b"]);
    rig.sync(&popups[..1], 1000);
    rig.toasts.surface_lost(rig.at(1010));
    assert_eq!(rig.uids(), ["a"]);
    rig.sync(&[], 1020);
    rig.toasts.surface_lost(rig.at(1030));
    assert!(rig.toasts.is_empty(), "no surface opens for it");
}

#[test]
fn with_motion_off_toasts_come_and_go_at_once() {
    for off in [State { scale: 0.0, on: true }, State { scale: 1.0, on: false }] {
        let _motion = isolate(off);
        for how in EXITS {
            let mut rig = Rig::new();
            let popups = [busy("a"), busy("b"), busy("c")];
            rig.sync(&popups, 0);
            let (at, requests) = end(&mut rig, &popups, how);
            assert_eq!(requests, asked(how));
            assert_eq!(rig.uids(), ["a", "c"], "{how}");
            rig.sync(&[busy("n"), busy("a")], at + 100);
            assert_eq!(rig.uids(), ["n", "a"]);
            assert_eq!(rig.room("n", at + 100), 1.0);
            let toast = rig.card("n");
            assert_eq!((toast.x(), toast.alpha()), (0.0, 1.0));
            assert!(!rig.toasts.animating());
        }
    }
}

#[test]
fn motion_that_goes_off_ends_the_exits() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    let popups = rig.settled(&["a", "b", "c"]);
    end(&mut rig, &popups, "close");
    motion::set_on(false);
    assert!(rig.send(Message::Tick(rig.at(1040)), 1040));
    assert_eq!(rig.uids(), ["a", "c"]);
}

#[test]
fn the_scale_stretches_the_exit_and_not_the_timeout() {
    let _motion = isolate(State { scale: 2.0, on: true });
    let mut rig = Rig::new();
    let popups = [busy("a"), busy("b"), busy("c")];
    rig.sync(&popups, 0);
    let (at, _) = end(&mut rig, &popups, "timeout");
    assert!(!rig.due(at + 599));
    assert!(rig.due(at + 600));
}

struct Texts(Vec<(String, Rectangle)>);

impl Operation for Texts {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn text(&mut self, _id: Option<&Id>, bounds: Rectangle, text: &str) {
        self.0.push((text.to_owned(), bounds));
    }
}

/// How far the pointer on the pill with `label` lights up any part of an entry drawn at `alpha`.
fn lit(label: &str, alpha: f32) -> u8 {
    const VIEW: Size<u32> = Size::new(400, 200);
    let theme = Theme::default();
    let mut entry = entry("a", "Three buttons");
    entry.actions = ["First", "Second", "Third"]
        .map(|label| Action { identifier: label.to_lowercase(), label: label.to_owned() })
        .into();
    let body = Body::parse(&entry.body);
    let state = notification::State::default();
    let settings = Settings { primary_action: true, ..Settings::default() };
    let mut renderer = block_on(iced::Renderer::new(
        fonts::PLEX,
        Pixels(16.0),
        Some("tiny-skia"),
    ))
    .expect("a tiny-skia renderer");
    let mut ui = UserInterface::build(
        notification::view(
            &theme,
            Content { entry: &entry, body: &body, image: None, truncated: false },
            &state,
            &settings,
            alpha,
        ),
        Size::new(VIEW.width as f32, VIEW.height as f32),
        Cache::new(),
        &mut renderer,
    );
    let mut texts = Texts(Vec::new());
    ui.operate(&renderer, &mut texts);
    let (_, pill) = texts
        .0
        .iter()
        .find(|(text, _)| text == label)
        .unwrap();
    let mut draw = |position: Point| {
        let cursor = mouse::Cursor::Available(position);
        let _ = ui.update(
            &[
                Event::Mouse(mouse::Event::CursorMoved { position }),
                Event::Window(window::Event::RedrawRequested(Instant::now())),
            ],
            cursor,
            &mut renderer,
            &mut clipboard::Null,
            &mut Vec::new(),
        );
        ui.draw(
            &mut renderer,
            &iced::Theme::TokyoNight,
            &Style { text_color: Color::WHITE },
            cursor,
        );
        renderer.screenshot(VIEW, 1.0, Color::BLACK)
    };
    let rest = draw(Point::ORIGIN);
    let hovered = draw(pill.center());
    rest.iter()
        .zip(&hovered)
        .map(|(rest, hovered)| rest.abs_diff(*hovered))
        .max()
        .unwrap()
}

#[test]
fn a_hovered_button_fades_with_its_toast() {
    let _motion = isolate(State::DEFAULT);
    for label in ["First", "Second", "more_horiz"] {
        let seen = [1.0, 0.5, 0.1, 0.0].map(|alpha| lit(label, alpha));
        assert!(seen[0] >= 7, "{label}: {seen:?}");
        assert!(
            seen.is_sorted_by(|a, b| a >= b) && seen[2] <= 3 && seen[3] == 0,
            "{label}: {seen:?}"
        );
    }
}
