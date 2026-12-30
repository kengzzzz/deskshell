//! What makes an approval in the review panel, with real event sequences.

mod aur_common;
#[path = "aur_common/rig.rs"]
mod rig;

use std::sync::Arc;

use aur_common::pc::{Aur, Pc, files_of};
use aur_common::{NOW, desk, entry, unchanged, waiting};
use deskshell::aur::Request;
use deskshell::panel::aur_review::Message;
use deskshell_pacman::Config;
use deskshell_pacman::review::{Loaded, Member, Problem, Stand, Waiting};
use iced::keyboard::{self, Modifiers};
use iced::{Event, window};
use rig::{HOLD, LET_GO, MS, Rig, down, page_down, press, release, up};

fn text(base: &str, lines: usize) -> String {
    let mut text = format!("pkgname={base}\n");
    for line in 1..lines {
        text.push_str(&format!("line {line}\n"));
    }
    text
}

/// A first review with new files of this many lines.
fn loaded(base: &str, files: &[(&str, usize)]) -> Loaded {
    let texts: Vec<_> = files
        .iter()
        .map(|(name, lines)| (*name, text(base, *lines)))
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
        ("PKGBUILD", text("example-tool", 3).as_bytes()),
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
