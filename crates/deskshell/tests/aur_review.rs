//! What makes an approval in the review panel, with real event sequences.

mod aur_common;
#[path = "aur_common/rig.rs"]
mod rig;

use std::ops::Add as _;
use std::sync::Arc;

use aur_common::pc::{Aur, Pc, files_of};
use aur_common::{NOW, desk, entry, unchanged, waiting};
use deskshell::aur::Request;
use deskshell::aur::step::Step;
use deskshell::panel::Effect;
use deskshell::panel::aur_review::Message;
use deskshell::updates::{Gap, View};
use deskshell_pacman::Config;
use deskshell_pacman::review::{Loaded, Member, Problem, Stand, Waiting};
use deskshell_system::install::Kind;
use deskshell_ui::Theme;
use iced::advanced::text::{self, Paragraph as _};
use iced::alignment::Vertical;
use iced::font::Weight;
use iced::keyboard::{self, Modifiers};
use iced::mouse;
use iced::{Event, Size, window};
use rig::{FRAME, HOLD, LET_GO, MS, Rig, down, page_down, page_up, press, release, space, up};

fn lines_of(base: &str, lines: usize) -> String {
    let mut text = format!("pkgname={base}\n");
    for line in 1..lines {
        text.push_str(&format!("{base} line {line}\n"));
    }
    text
}

/// A first review with new files of this many lines.
fn loaded(base: &str, files: &[(&str, usize)]) -> Loaded {
    let texts: Vec<_> = files
        .iter()
        .map(|(name, lines)| (*name, lines_of(base, *lines)))
        .collect();
    let files: Vec<_> = texts
        .iter()
        .map(|(name, text)| (*name, text.as_bytes()))
        .collect();
    aur_common::loaded(
        waiting(base, Stand::ToReview),
        None,
        files_of(&files),
    )
}

/// Packages that wait for a review, each with this many lines in its one file.
fn rig(lines: usize) -> Rig {
    let bases = ["example-lib", "example-theme-git", "example-tool"];
    let mut rig = Rig::new(desk(
        bases.map(|base| entry(base, Stand::ToReview)),
    ));
    for base in bases {
        rig.fetched(Ok(loaded(base, &[("PKGBUILD", lines)])));
    }
    rig
}

fn approved(rig: &mut Rig) -> Vec<String> {
    rig.requests()
        .into_iter()
        .map(|request| match request {
            Request::Approve { loaded, .. } => {
                assert_eq!(loaded.digest, loaded.files.digest());
                let base = &loaded.waiting.base;
                let pkgbuild = &loaded
                    .files
                    .get("PKGBUILD")
                    .unwrap()
                    .bytes;
                assert!(
                    pkgbuild.starts_with(format!("pkgname={base}\n").as_bytes()),
                    "the bytes and the name belong together"
                );
                base.clone()
            }
            other => panic!("no approval: {other:?}"),
        })
        .collect()
}

/// The shell has stored what the panel asked for.
fn stored(rig: &mut Rig) -> Vec<String> {
    let requests = rig.requests();
    let mut bases = Vec::new();
    for request in requests {
        let Request::Approve { token, loaded } = request else {
            panic!("no approval: {request:?}");
        };
        let base = &loaded.waiting.base;
        for entry in &mut rig.desk.entries {
            if entry.waiting.base == *base {
                entry.waiting.stand = Stand::Approved;
                entry.approval = Some(loaded.approval());
            }
        }
        rig.send(Message::Refresh);
        rig.send(Message::Stored { token, result: Ok(()) });
        bases.push(base.clone());
    }
    bases
}

fn tap(rig: &mut Rig) {
    rig.batch(&[press('a', false), release('a')]);
}

#[test]
fn approve_counts_after_one_second_on_the_screen() {
    let mut rig = rig(3);
    rig.frame(MS);
    rig.play(980 * MS);
    tap(&mut rig);
    assert_eq!(approved(&mut rig), [""; 0], "too early");
    rig.play(40 * MS);
    tap(&mut rig);
    assert_eq!(approved(&mut rig), ["example-lib"]);
}

#[test]
fn time_without_a_frame_is_no_reading() {
    let mut rig = rig(3);
    rig.now += 5000 * MS;
    tap(&mut rig);
    rig.frame(MS);
    tap(&mut rig);
    assert_eq!(
        approved(&mut rig),
        [""; 0],
        "it is on the screen since one frame"
    );
}

#[test]
fn approve_waits_for_the_end_of_every_file() {
    let mut rig = Rig::new(desk([entry("example-tool", Stand::ToReview)]));
    rig.fetched(Ok(loaded(
        "example-tool",
        &[("PKGBUILD", 40), ("example-tool.install", 60)],
    )));
    rig.read();
    tap(&mut rig);
    assert_eq!(approved(&mut rig), [""; 0], "no end was seen");
    assert!(
        rig.find("Scroll to the end of 2 files to approve")
            .is_some()
    );
    rig.batch(&[page_down()]);
    rig.read();
    rig.batch(&[page_down()]);
    rig.read();
    tap(&mut rig);
    assert_eq!(
        approved(&mut rig),
        [""; 0],
        "one file has no seen end"
    );
    assert!(
        rig.find("Scroll to the end of the file to approve")
            .is_some()
    );
    for _ in 0..4 {
        rig.batch(&[page_down()]);
        rig.play(40 * MS);
    }
    tap(&mut rig);
    assert_eq!(approved(&mut rig), ["example-tool"]);
}

#[test]
fn a_jump_over_a_file_does_not_show_its_end() {
    let mut rig = Rig::new(desk([entry("example-tool", Stand::ToReview)]));
    rig.fetched(Ok(loaded(
        "example-tool",
        &[("PKGBUILD", 200), ("config", 5), (".SRCINFO", 5)],
    )));
    rig.read();
    rig.send(Message::Jump(2));
    rig.read();
    tap(&mut rig);
    assert_eq!(
        approved(&mut rig),
        ["example-tool"],
        "the last page shows every end"
    );
    let mut far = Rig::new(desk([entry("example-tool", Stand::ToReview)]));
    far.fetched(Ok(loaded(
        "example-tool",
        &[("PKGBUILD", 200), ("config", 50)],
    )));
    far.read();
    far.send(Message::Jump(1));
    far.send(Message::Page(9));
    far.read();
    tap(&mut far);
    assert_eq!(
        approved(&mut far),
        [""; 0],
        "nobody saw the end of the PKGBUILD"
    );
}

#[test]
fn a_held_key_approves_one_package() {
    let mut rig = rig(3);
    rig.read();
    rig.batch(&[press('a', false)]);
    assert_eq!(stored(&mut rig), ["example-lib"]);
    // The toolkit marks no repeat of a held key. A marked one counts just as little.
    for at in 0..60 {
        rig.play(33 * MS);
        rig.batch(&[press('a', at % 2 == 0)]);
    }
    assert_eq!(approved(&mut rig), [""; 0]);
    assert!(
        rig.find("Take back").is_none(),
        "the next package is on the screen"
    );
    rig.batch(&[release('a')]);
    tap(&mut rig);
    assert_eq!(approved(&mut rig), ["example-theme-git"]);
}

#[test]
fn a_key_that_was_down_before_the_second_ended_counts_for_nothing() {
    let mut rig = rig(3);
    rig.frame(MS);
    rig.batch(&[press('a', false)]);
    for _ in 0..60 {
        rig.play(33 * MS);
        rig.batch(&[press('a', false)]);
    }
    assert_eq!(approved(&mut rig), [""; 0]);
    rig.batch(&[release('a'), press('a', false)]);
    assert_eq!(approved(&mut rig), ["example-lib"]);
}

#[test]
fn two_keys_before_one_frame_approve_one_package() {
    let mut rig = rig(3);
    rig.read();
    rig.batch(&[press('a', false), release('a'), press('a', false), release('a')]);
    assert_eq!(stored(&mut rig), ["example-lib"]);
    // The next package is drawn now, and the same two presses come again at once.
    rig.batch(&[press('a', false), release('a'), press('a', false), release('a')]);
    rig.frame(MS);
    tap(&mut rig);
    assert_eq!(approved(&mut rig), [""; 0]);
}

#[test]
fn a_key_after_a_change_of_the_package_belongs_to_the_old_one() {
    let mut rig = rig(3);
    rig.read();
    rig.batch(&[down(), press('a', false), release('a')]);
    assert_eq!(
        approved(&mut rig),
        [""; 0],
        "the press was made on another package than the shown one"
    );
    rig.read();
    rig.batch(&[press('s', false), release('s'), press('a', false), release('a')]);
    assert_eq!(approved(&mut rig), [""; 0], "after a skip too");
    rig.read();
    rig.batch(&[press('s', false), release('s'), press('s', false), release('s')]);
    rig.batch(&[up()]);
    assert_eq!(approved(&mut rig), [""; 0]);
}

#[test]
fn nothing_else_is_approved_while_one_is_stored() {
    let mut rig = rig(3);
    rig.read();
    tap(&mut rig);
    rig.batch(&[down()]);
    rig.read();
    tap(&mut rig);
    let requests = rig.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
}

#[test]
fn an_approval_that_was_not_stored_says_so() {
    let mut rig = rig(3);
    rig.read();
    tap(&mut rig);
    let Some(Request::Approve { token, .. }) = rig.requests().pop() else {
        panic!("no approval");
    };
    let result = Err(String::from("no space left on device"));
    rig.send(Message::Stored { token, result });
    assert!(
        rig.find("Not saved: no space left on device")
            .is_some()
    );
    tap(&mut rig);
    assert_eq!(
        approved(&mut rig),
        ["example-lib"],
        "the same files can be approved again"
    );
}

#[test]
fn a_mouse_press_that_began_on_another_package_is_dropped() {
    let mut rig = rig(3);
    rig.read();
    rig.point_at("Approve");
    rig.batch(&[HOLD]);
    rig.batch(&[down()]);
    rig.read();
    rig.batch(&[LET_GO]);
    assert_eq!(approved(&mut rig), [""; 0]);
    rig.batch(&[HOLD, LET_GO]);
    assert_eq!(approved(&mut rig), ["example-theme-git"]);
}

#[test]
fn a_mouse_press_before_the_second_ended_is_dropped() {
    let mut rig = rig(3);
    rig.frame(MS);
    rig.point_at("Approve");
    rig.batch(&[HOLD]);
    rig.read();
    rig.batch(&[LET_GO]);
    assert_eq!(approved(&mut rig), [""; 0]);
}

#[test]
fn a_press_and_a_change_in_one_batch_approve_what_was_drawn() {
    let mut rig = rig(3);
    rig.read();
    rig.point_at("Approve");
    rig.batch(&[HOLD, LET_GO, down(), HOLD, LET_GO]);
    assert_eq!(approved(&mut rig), ["example-lib"]);
}

#[test]
fn a_shortcut_approves_nothing() {
    let mut rig = rig(3);
    rig.read();
    let Event::Keyboard(keyboard::Event::KeyPressed {
        key,
        modified_key,
        physical_key,
        location,
        text,
        repeat,
        ..
    }) = press('a', false)
    else {
        unreachable!();
    };
    for modifiers in [Modifiers::CTRL, Modifiers::ALT, Modifiers::LOGO] {
        rig.batch(&[
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: key.clone(),
                modified_key: modified_key.clone(),
                physical_key,
                location,
                modifiers,
                text: text.clone(),
                repeat,
            }),
            release('a'),
        ]);
    }
    assert_eq!(approved(&mut rig), [""; 0]);
}

#[test]
fn a_repeat_whose_press_went_to_another_window_counts_for_nothing() {
    let mut rig = rig(3);
    rig.read();
    rig.batch(&[press('a', true)]);
    assert_eq!(approved(&mut rig), [""; 0]);
}

#[test]
fn a_key_that_was_released_over_another_window_is_not_held_for_ever() {
    let mut rig = rig(3);
    rig.frame(MS);
    rig.batch(&[press('a', false), Event::Window(window::Event::Unfocused)]);
    rig.read();
    rig.batch(&[press('a', false)]);
    assert_eq!(approved(&mut rig), ["example-lib"]);
}

#[test]
fn a_late_message_of_the_package_before_approves_nothing() {
    let mut rig = rig(3);
    rig.read();
    tap(&mut rig);
    let [Request::Approve { token, .. }] = rig.requests()[..] else {
        panic!("no approval");
    };
    rig.send(Message::Stored { token, result: Err(String::from("no")) });
    rig.batch(&[down()]);
    rig.read();
    rig.send(Message::Act(token));
    assert_eq!(approved(&mut rig), [""; 0]);
    tap(&mut rig);
    assert_eq!(approved(&mut rig), ["example-theme-git"]);
}

#[test]
fn a_file_that_is_no_text_blocks_the_approval() {
    let mut rig = Rig::new(desk([entry("example-tool", Stand::ToReview)]));
    let files = files_of(&[
        ("PKGBUILD", lines_of("example-tool", 3).as_bytes()),
        ("icon.png", &[0x89, 0x50, 0, 0xff]),
    ]);
    let waiting = waiting("example-tool", Stand::ToReview);
    rig.fetched(Ok(aur_common::loaded(waiting, None, files)));
    rig.read();
    tap(&mut rig);
    assert_eq!(approved(&mut rig), [""; 0]);
    assert!(
        rig.find("icon.png is no text, so this package stays by hand")
            .is_some()
    );
}

#[test]
fn nothing_can_be_approved_without_its_files() {
    let mut rig = Rig::new(desk([entry("example-tool", Stand::ToReview)]));
    rig.read();
    tap(&mut rig);
    assert_eq!(approved(&mut rig), [""; 0]);
    // The second starts when the files are there.
    rig.fetched(Ok(loaded("example-tool", &[("PKGBUILD", 3)])));
    rig.play(500 * MS);
    tap(&mut rig);
    assert_eq!(approved(&mut rig), [""; 0]);
    rig.play(600 * MS);
    tap(&mut rig);
    assert_eq!(approved(&mut rig), ["example-tool"]);
}

#[test]
fn approve_goes_on_to_the_next_package_and_never_back_to_a_skipped_one() {
    let mut rig = rig(3);
    rig.read();
    rig.batch(&[press('s', false), release('s')]);
    rig.read();
    tap(&mut rig);
    assert_eq!(stored(&mut rig), ["example-theme-git"]);
    rig.read();
    tap(&mut rig);
    assert_eq!(stored(&mut rig), ["example-tool"]);
    rig.read();
    assert!(rig.find("Take back").is_some());
    rig.batch(&[up(), up()]);
    rig.read();
    tap(&mut rig);
    assert_eq!(
        approved(&mut rig),
        ["example-lib"],
        "a skip hides nothing"
    );
}

#[test]
fn the_same_key_takes_an_approval_back_after_its_second() {
    let mut rig = Rig::new(desk([entry("example-tool", Stand::Approved)]));
    rig.fetched(Ok(unchanged("example-tool")));
    rig.frame(MS);
    tap(&mut rig);
    assert!(rig.requests().is_empty(), "too early");
    rig.read();
    tap(&mut rig);
    let requests = rig.requests();
    assert!(
        matches!(&requests[..], [Request::TakeBack { base, .. }] if base == "example-tool"),
        "{requests:?}"
    );
}

#[test]
fn a_second_press_does_not_take_the_new_approval_back() {
    let mut rig = Rig::new(desk([entry("example-tool", Stand::ToReview)]));
    rig.fetched(Ok(loaded("example-tool", &[("PKGBUILD", 3)])));
    rig.read();
    tap(&mut rig);
    assert_eq!(stored(&mut rig), ["example-tool"]);
    tap(&mut rig);
    rig.frame(MS);
    tap(&mut rig);
    assert!(rig.requests().is_empty());
}

#[test]
fn a_new_opening_forgets_the_skips_and_the_seen_ends() {
    let mut rig = rig(3);
    rig.read();
    rig.batch(&[press('s', false), release('s')]);
    assert!(rig.find("Skipped").is_some());
    rig.review.release();
    rig.open();
    assert!(rig.find("Skipped").is_none());
    rig.fetched(Ok(loaded("example-lib", &[("PKGBUILD", 3)])));
    rig.read();
    tap(&mut rig);
    assert_eq!(
        approved(&mut rig),
        [""; 0],
        "an answer to the closed panel is dropped"
    );
}

#[test]
fn a_later_answer_of_the_aur_goes_to_the_shell() {
    let mut rig = Rig::new(desk([entry("example-tool", Stand::ToReview)]));
    rig.fetched(Ok(loaded("example-tool", &[("PKGBUILD", 3)])));
    assert!(rig.requests().is_empty(), "nothing new");
    let mut later = loaded("example-tool", &[("PKGBUILD", 3)]);
    later.waiting.version = String::from("2.6.0-1");
    let waiting = later.waiting.clone();
    rig.fetched(Ok(later));
    assert_eq!(
        rig.requests(),
        [Request::Heard(Some(Box::new(waiting)))]
    );
    rig.fetched(Err(("example-tool", Problem::Done)));
    assert_eq!(rig.requests(), [Request::Heard(None)]);
    assert!(rig.find("It is up to date").is_some());
}

#[test]
fn an_archive_is_asked_for_only_once() {
    let pc = Pc::new();
    pc.installed("example-tool", "1.1-1");
    // The files of a newer change are not kept, because the AUR can still send older ones.
    let aur = Aur::start(*NOW - 1000);
    let mut rig = Rig::new(desk([]));
    rig.config = Some(Arc::new(Config {
        aur: aur.url.clone(),
        ..pc.config.clone()
    }));
    let mut entry = entry("example-tool", Stand::ToReview);
    entry.waiting = Waiting {
        packages: vec![Member {
            name: String::from("example-tool"),
            installed: String::from("1.1-1"),
        }],
        version: String::from("1.2-1"),
        ..entry.waiting
    };
    rig.desk = desk([entry]);

    rig.open_and_fetch();
    assert_eq!(aur.asked(), ["/rpc", "/example-tool.tar.gz"]);
    let requests = rig.requests();
    assert!(
        matches!(&requests[..], [Request::Heard(Some(waiting))]
            if waiting.last_modified == *NOW - 1000),
        "{requests:?}"
    );

    rig.review.release();
    rig.open_and_fetch();
    assert_eq!(aur.asked(), ["/rpc"], "the files are kept");
    assert!(
        rig.find("example-tool.install")
            .is_some()
    );
    assert!(
        rig.find("Scroll to the end of 5 files to approve")
            .is_some(),
        "but no end of them counts as seen"
    );

    aur.change(*NOW);
    rig.review.release();
    rig.open_and_fetch();
    assert_eq!(aur.asked(), ["/rpc", "/example-tool.tar.gz"]);
}

const ROW: f32 = deskshell::panel::aur_review::ROW;
const PAIR: [&str; 2] = ["example-lib", "example-tool"];

/// Six files with 66 rows each, and no name or line is in the other package too.
fn long(base: &str) -> Loaded {
    let names = ["PKGBUILD", "a", "b", "c", "d", "e"].map(|name| match name {
        "PKGBUILD" => name.to_owned(),
        name => format!("{base}-{name}.patch"),
    });
    let files: Vec<_> = names
        .iter()
        .map(|name| (name.as_str(), 64))
        .collect();
    loaded(base, &files)
}

fn pair() -> Rig {
    let mut rig = Rig::new(desk(
        PAIR.map(|base| entry(base, Stand::ToReview)),
    ));
    for base in PAIR {
        rig.fetched(Ok(long(base)));
    }
    rig.read();
    rig
}

/// The right side of the card, where one package is.
fn package(rig: &mut Rig) -> Vec<u8> {
    let left = rig.lists()[0].0;
    let from = (left.x + left.width) as usize + 20;
    let (width, _, rgba) = rig.pixels(1.0);
    rgba.chunks(width as usize * 4)
        .flat_map(|row| &row[from * 4..])
        .copied()
        .collect()
}

/// Every list beside the packages.
fn places(rig: &mut Rig) -> Vec<f32> {
    rig.lists()[1..]
        .iter()
        .map(|(_, offset)| *offset)
        .collect()
}

fn scroll_to_the_end(rig: &mut Rig) {
    let files = rig.lists()[1].0.center();
    rig.point(files);
    rig.batch(&[Event::Mouse(mouse::Event::WheelScrolled {
        delta: mouse::ScrollDelta::Lines { x: 0.0, y: -9.0 },
    })]);
    for _ in 0..25 {
        rig.batch(&[page_down()]);
        rig.play(40 * MS);
    }
    let places = places(rig);
    assert!(
        places.iter().all(|place| *place > 0.0),
        "{places:?}"
    );
    rig.read();
}

/// `base` came on the screen just now, after another package was read to its end.
fn assert_starts_new(rig: &mut Rig, base: &str, how: &str) {
    let mut alone = Rig::new(desk([entry(base, Stand::ToReview)]));
    alone.fetched(Ok(long(base)));
    let drawn = package(rig);
    assert!(
        drawn == package(&mut alone),
        "{how}: another picture than of {base} alone"
    );
    assert_eq!(places(rig), [0.0, 0.0], "{how}");
    rig.frame(MS);
    rig.read();
    assert!(
        rig.find("Scroll to the end of 6 files to approve")
            .is_some(),
        "{how}: no end of {base} was on the screen"
    );
    tap(rig);
    assert_eq!(approved(rig), [""; 0], "{how}");
    rig.batch(&[page_down()]);
    assert_eq!(places(rig)[1], 21.0 * ROW, "{how}");
    scroll_to_the_end(rig);
    tap(rig);
    let [Request::Approve { token, loaded }] = &rig.requests()[..] else {
        panic!("{how}: no approval of {base}");
    };
    assert_eq!(loaded.waiting.base, base, "{how}");
    let result = Err(String::from("no"));
    rig.send(Message::Stored { token: *token, result });
}

#[test]
fn the_next_package_starts_new_after_an_approval() {
    let mut rig = pair();
    scroll_to_the_end(&mut rig);
    tap(&mut rig);
    assert_eq!(stored(&mut rig), ["example-lib"]);
    assert_starts_new(&mut rig, "example-tool", "approved");
}

#[test]
fn a_package_starts_new_each_time_it_is_chosen() {
    for how in ["down", "skip", "click"] {
        let mut rig = pair();
        scroll_to_the_end(&mut rig);
        match how {
            "down" => rig.batch(&[down()]),
            "skip" => rig.batch(&[press('s', false), release('s')]),
            _ => {
                rig.point_at("example-tool");
                rig.batch(&[HOLD, LET_GO]);
            }
        }
        assert_starts_new(&mut rig, "example-tool", how);
        rig.batch(&[up()]);
        assert_starts_new(&mut rig, "example-lib", "back");
    }
}

#[test]
fn files_that_come_after_the_choice_start_new() {
    let mut rig = Rig::new(desk(
        PAIR.map(|base| entry(base, Stand::ToReview)),
    ));
    rig.fetched(Ok(long("example-lib")));
    rig.read();
    scroll_to_the_end(&mut rig);
    rig.batch(&[down()]);
    rig.read();
    rig.fetched(Ok(long("example-tool")));
    assert_starts_new(&mut rig, "example-tool", "fetched later");
}

#[test]
fn a_scroll_of_the_package_before_moves_nothing() {
    let mut rig = pair();
    rig.batch(&[page_down(), down()]);
    assert_eq!(
        places(&mut rig),
        [0.0, 0.0],
        "the key came before the change"
    );
    rig.batch(&[up()]);
    rig.read();
    let diff = rig.lists()[2].0.center();
    rig.point(diff);
    let wheel = Event::Mouse(mouse::Event::WheelScrolled {
        delta: mouse::ScrollDelta::Lines { x: 0.0, y: -9.0 },
    });
    rig.now += FRAME;
    let redraw = Event::Window(window::Event::RedrawRequested(rig.now));
    rig.batch(&[down(), wheel, redraw]);
    rig.frame(FRAME);
    rig.batch(&[page_down()]);
    assert_eq!(places(&mut rig)[1], 21.0 * ROW);
}

#[test]
fn one_press_shows_its_page_in_the_next_frame() {
    let mut rig = pair();
    assert!(!rig.asks, "at rest it draws nothing");
    let mut before = package(&mut rig);
    for (event, row) in [(page_down(), 21.0), (space(), 42.0), (page_up(), 21.0)] {
        rig.batch(&[event]);
        assert!(rig.asks, "nothing draws the page at row {row}");
        rig.frame(FRAME);
        assert_eq!(places(&mut rig)[1], row * ROW);
        let after = package(&mut rig);
        assert!(after != before, "row {row}");
        before = after;
        rig.read();
        assert!(!rig.asks, "at rest again");
    }
    rig.point_at("example-lib-a.patch");
    rig.batch(&[HOLD, LET_GO]);
    assert!(rig.asks, "nothing draws the start of the file");
    rig.frame(FRAME);
    assert_eq!(places(&mut rig)[1], 66.0 * ROW);
}

#[test]
fn no_press_goes_over_a_page_that_was_not_drawn() {
    let mut rig = pair();
    rig.batch(&[page_down(), page_down()]);
    rig.batch(&[space()]);
    assert_eq!(places(&mut rig)[1], 21.0 * ROW);
    rig.lost_frame(FRAME);
    rig.batch(&[page_down()]);
    assert_eq!(
        places(&mut rig)[1],
        21.0 * ROW,
        "that frame was lost"
    );
    rig.frame(FRAME);
    rig.batch(&[page_down()]);
    assert_eq!(
        places(&mut rig)[1],
        42.0 * ROW,
        "one frame is enough"
    );

    rig.batch(&[down()]);
    rig.batch(&[page_down()]);
    assert_eq!(
        places(&mut rig)[1],
        0.0,
        "its first page was not drawn"
    );
}

#[test]
fn an_end_counts_only_when_it_was_drawn() {
    let left = "Scroll to the end of the file to approve";
    let mut rig = Rig::new(desk([entry("example-tool", Stand::ToReview)]));
    rig.fetched(Ok(loaded("example-tool", &[("PKGBUILD", 3)])));
    for _ in 0..80 {
        rig.lost_frame(FRAME);
    }
    tap(&mut rig);
    assert_eq!(approved(&mut rig), [""; 0]);
    assert!(rig.find(left).is_some());
    rig.play(2 * FRAME);
    tap(&mut rig);
    assert_eq!(approved(&mut rig), ["example-tool"]);

    let mut rig = Rig::new(desk([entry("example-tool", Stand::ToReview)]));
    rig.fetched(Ok(loaded(
        "example-tool",
        &[("PKGBUILD", 40), ("config", 60)],
    )));
    rig.read();
    rig.send(Message::Jump(1));
    rig.lost_frame(FRAME);
    rig.send(Message::Jump(0));
    rig.read();
    assert!(
        rig.find("Scroll to the end of 2 files to approve")
            .is_some(),
        "the end of the first file was above a page that nobody saw"
    );
}

#[test]
fn what_a_frame_showed_counts_without_another_event() {
    let mut rig = Rig::new(desk([entry("example-tool", Stand::ToReview)]));
    rig.fetched(Ok(loaded("example-tool", &[("PKGBUILD", 40)])));
    rig.rest();
    rig.batch(&[page_down()]);
    rig.rest();
    assert!(
        rig.find("Scroll to the end of the file to approve")
            .is_none()
    );
    tap(&mut rig);
    assert_eq!(approved(&mut rig), ["example-tool"]);
}

#[test]
fn a_late_word_of_a_frame_counts_only_for_what_it_showed() {
    let mut rig = pair();
    rig.batch(&[page_down()]);
    rig.frame(FRAME);
    let late = rig.messages(&[release('a')], false);
    assert_eq!(late.len(), 1, "{late:?}");
    rig.send(Message::Select(1));
    rig.send(Message::Select(0));
    for message in late {
        rig.send(message);
    }
    rig.batch(&[page_down()]);
    assert_eq!(
        places(&mut rig)[1],
        0.0,
        "it came from the showing before"
    );
}

/// `lines` lines that are one row each at 100 columns and three at 40.
fn wide(lines: usize) -> Rig {
    let text = "#".repeat(99).add("\n").repeat(lines);
    let mut rig = Rig::new(desk([entry("example-tool", Stand::ToReview)]));
    rig.fetched(Ok(aur_common::loaded(
        waiting("example-tool", Stand::ToReview),
        None,
        files_of(&[("PKGBUILD", text.as_bytes())]),
    )));
    rig.send(Message::Columns(40));
    rig.frame(FRAME);
    rig
}

#[test]
fn the_rows_of_another_width_do_not_count() {
    let mut rig = wide(15);
    let late = rig.messages(&[release('a')], false);
    assert_eq!(late.len(), 1, "{late:?}");
    rig.send(Message::Columns(100));
    for message in late {
        rig.send(message);
    }
    assert!(
        rig.find("Scroll to the end of the file to approve")
            .is_some(),
        "no frame showed the end at this width"
    );

    let mut rig = wide(90);
    rig.rest();
    rig.batch(&[release('a')]);
    rig.send(Message::Columns(40));
    rig.batch(&[page_down()]);
    assert_eq!(
        places(&mut rig)[1],
        0.0,
        "no frame showed the rows of this width"
    );
}

#[test]
fn a_window_that_the_review_opens_is_not_behind_it() {
    let mut rig = Rig::new(desk([entry("example-tool", Stand::Failed)]));
    rig.fetched(Ok(unchanged("example-tool")));
    let files = files_of(&[("PKGBUILD", &[0, 0xff])]);
    let mut by_hand = Rig::new(desk([entry("example-tool", Stand::ToReview)]));
    by_hand.fetched(Ok(aur_common::loaded(
        waiting("example-tool", Stand::ToReview),
        None,
        files,
    )));
    let log = "aur-build-example-tool.log";
    let page = "https://aur.archlinux.org/pkgbase/example-tool";
    for (rig, button, target) in
        [(&mut rig, "Open log", log), (&mut by_hand, "Open the AUR page", page)]
    {
        rig.effects.clear();
        rig.point_at(button);
        rig.batch(&[HOLD, LET_GO]);
        let effects = std::mem::take(&mut rig.effects);
        let [Effect::Close, Effect::Spawn { argv, .. }] = &effects[..] else {
            panic!("{button}: {effects:?}");
        };
        assert!(argv.last().unwrap().ends_with(target), "{argv:?}");
    }
}

#[test]
fn an_approval_ends_the_skip_of_its_package() {
    let mut rig = rig(3);
    rig.read();
    rig.batch(&[press('s', false), release('s')]);
    rig.batch(&[press('s', false), release('s')]);
    rig.send(Message::Select(0));
    rig.read();
    tap(&mut rig);
    let Some(Request::Approve { token, .. }) = rig.requests().pop() else {
        panic!("no approval");
    };
    let result = Err(String::from("no"));
    rig.send(Message::Stored { token, result });
    assert_eq!(
        rig.find_all("Skipped").len(),
        2,
        "nothing was stored"
    );
    tap(&mut rig);
    assert_eq!(stored(&mut rig), ["example-lib"]);
    assert_eq!(rig.find_all("Skipped").len(), 1);
}

/// A press on this button, and what it asks for.
fn click(rig: &mut Rig, button: &str) -> Vec<Request> {
    rig.requests();
    rig.point_at(button);
    rig.batch(&[HOLD, LET_GO]);
    rig.requests()
}

#[test]
fn build_again_waits_for_a_result_and_for_another_run() {
    let base = "example-tool";
    let again = [Request::BuildAgain(base.to_owned())];
    let mut rig = Rig::new(desk([
        entry(base, Stand::Failed),
        entry("example-lib", Stand::Ready),
    ]));
    rig.fetched(Ok(unchanged(base)));
    assert_eq!(click(&mut rig, "Build again"), []);
    assert!(
        rig.find("Install the ready packages first")
            .is_some()
    );

    rig.desk = desk([entry(base, Stand::Failed)]);
    rig.send(Message::Refresh);
    assert!(
        rig.find("Build again starts a failed package")
            .is_some()
    );
    assert_eq!(click(&mut rig, "Build again"), again);
    let started = Gap::Starts(Kind::AurBuild);
    for run in
        [View { gap: Some(started), ..View::default() }, View { active: true, ..View::default() }]
    {
        rig.run = run;
        assert_eq!(click(&mut rig, "Build again"), []);
        assert!(
            rig.find("Another run is active")
                .is_some()
        );
    }
    rig.run = View::default();
    assert_eq!(click(&mut rig, "Build again"), again);
}

#[test]
fn the_main_button_is_gone_between_two_runs() {
    let mut rig = Rig::new(desk([entry("example-tool", Stand::Approved)]));
    assert_eq!(
        click(&mut rig, "Build and install 1"),
        [Request::Run(Step::Build)]
    );
    let gap = Gap::Over { kind: Kind::Install, done: true };
    rig.run = View { gap: Some(gap), ..View::default() };
    assert!(
        rig.find("Build and install 1")
            .is_none()
    );
    assert_eq!(click(&mut rig, "Starting the build"), []);
}

fn width(theme: &Theme, content: &str, size: f32, weight: Weight) -> f32 {
    <iced::Renderer as text::Renderer>::Paragraph::with_text(text::Text {
        content,
        bounds: Size::INFINITE,
        size: size.into(),
        line_height: text::LineHeight::default(),
        font: theme.font(weight),
        align_x: text::Alignment::Left,
        align_y: Vertical::Top,
        shaping: text::Shaping::default(),
        wrapping: text::Wrapping::None,
    })
    .min_width()
}

#[test]
fn a_long_text_in_the_list_ends_with_an_ellipsis() {
    let name = "example-tool-with-a-name-that-is-longer-than-the-list";
    let version = "2.5.0.r1234.gabcdef0.really.long-1";
    let mut long = entry(name, Stand::ToReview);
    long.waiting.version = version.to_owned();
    let mut rig = Rig::new(desk([
        entry("example-lib", Stand::ToReview),
        long,
    ]));
    let list = rig.lists()[0].0;
    let texts: Vec<_> = rig
        .texts()
        .into_iter()
        .filter(|(_, bounds)| bounds.x < list.x + list.width)
        .collect();
    for whole in ["example-lib", "2.4.1-1 → 2.5.0-1", "Fetching the files…"] {
        assert!(
            texts
                .iter()
                .any(|(text, _)| text == whole),
            "{whole}: {texts:?}"
        );
    }
    let change = format!("2.4.1-1 → {version}");
    for (whole, size, weight) in
        [(name, 14.0, Weight::Semibold), (change.as_str(), 12.0, Weight::Normal)]
    {
        let (shown, bounds) = texts
            .iter()
            .rfind(|(text, _)| text.starts_with(&whole[..12]))
            .unwrap_or_else(|| panic!("{whole}: {texts:?}"));
        let start = shown
            .strip_suffix('…')
            .unwrap_or_else(|| panic!("{shown}"));
        assert!(whole.starts_with(start), "{shown}");
        assert!(width(&rig.theme, shown, size, weight) <= bounds.width);
        let more = format!("{}…", &whole[..=start.len()]);
        assert!(
            width(&rig.theme, &more, size, weight) > bounds.width,
            "{shown} has room for more"
        );
    }
}
