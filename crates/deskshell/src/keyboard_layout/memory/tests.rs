use super::*;

const A: Address = Address(0xa);
const B: Address = Address(0xb);
const LAUNCHER: Holder = Holder::Typing(Panel::Launcher);
const HUB: Holder = Holder::Typing(Panel::Hub);

/// Two keyboards and a memory, stepped the way the task does it.
struct Rig {
    memory: Memory,
    keyboards: Vec<Keyboard>,
    window: Option<Address>,
    holder: Holder,
    plugged: Vec<Plugged>,
}

fn keyboard(address: u64, name: &str, main: bool) -> Keyboard {
    Keyboard {
        address: Address(address),
        name: name.to_owned(),
        layout: String::from("us,th"),
        main,
        ..Keyboard::default()
    }
}

impl Rig {
    fn empty() -> Self {
        Self {
            memory: Memory::new(Some((String::from("us,th"), Saved::default()))),
            keyboards: vec![keyboard(1, "first", true), keyboard(2, "second", false)],
            window: Some(A),
            holder: Holder::Window,
            plugged: Vec::new(),
        }
    }

    fn new() -> Self {
        let mut rig = Self::empty();
        rig.look();
        rig
    }

    fn step(&mut self, cause: Cause<'_>) -> Step {
        let step = self.memory.step(
            Look { window: self.window, keyboards: &self.keyboards, plugged: &self.plugged },
            self.holder,
            cause,
        );
        for keyboard in &mut self.keyboards {
            if step
                .switch
                .iter()
                .any(|(address, _)| *address == keyboard.address)
            {
                keyboard.active_layout_index = step.layout;
            }
        }
        step
    }

    fn look(&mut self) -> Step {
        self.step(Cause::default())
    }

    fn reapply(&mut self) -> Step {
        self.step(Cause { reapply: true, ..Cause::default() })
    }

    fn hold(&mut self, holder: Holder) -> Step {
        self.holder = holder;
        self.look()
    }

    fn focus(&mut self, window: impl Into<Option<Address>>) -> Step {
        self.window = window.into();
        self.look()
    }

    /// Win+Space on the first keyboard.
    fn press(&mut self, layout: u32) -> Step {
        self.keyboards[0].active_layout_index = layout;
        self.look()
    }

    fn layouts(&self) -> Vec<u32> {
        self.keyboards
            .iter()
            .map(|keyboard| keyboard.active_layout_index)
            .collect()
    }
}

#[test]
fn each_window_keeps_its_layout() {
    let mut rig = Rig::new();
    assert!(rig.press(1).save);
    assert_eq!(
        rig.layouts(),
        [1, 1],
        "the other keyboard follows"
    );
    assert!(!rig.focus(B).save);
    assert_eq!(rig.layouts(), [0, 0], "a new window starts in 0");
    rig.focus(A);
    assert_eq!(rig.layouts(), [1, 1]);
    assert_eq!(rig.look(), Step { layout: 1, ..Step::default() });
}

#[test]
fn typing_panels_keep_theirs_and_give_the_window_its_own_back() {
    let mut rig = Rig::new();
    rig.press(1);
    rig.hold(LAUNCHER);
    assert_eq!(rig.layouts(), [0, 0], "the first time");
    assert!(rig.press(1).save);
    rig.hold(HUB);
    assert_eq!(
        rig.layouts(),
        [0, 0],
        "panel to panel, each has its own"
    );
    rig.hold(Holder::Window);
    assert_eq!(rig.layouts(), [1, 1]);
    rig.press(0);
    rig.hold(LAUNCHER);
    assert_eq!(rig.layouts(), [1, 1]);
    rig.hold(Holder::Window);
    assert_eq!(rig.layouts(), [0, 0]);
}

#[test]
fn a_pin_goes_back_to_the_first_layout() {
    let mut rig = Rig::new();
    rig.press(1);
    rig.hold(Holder::Pin);
    assert_eq!(rig.layouts(), [0, 0]);
    let undone = rig.press(1);
    assert_eq!(
        undone,
        Step { layout: 0, switch: vec![(Address(1), String::from("first"))], save: false }
    );
    assert_eq!(rig.layouts(), [0, 0]);
    rig.hold(Holder::Window);
    assert_eq!(rig.layouts(), [1, 1]);
}

#[test]
fn a_password_starts_in_the_first_layout_and_can_switch() {
    let mut rig = Rig::new();
    rig.press(1);
    let prompt = |number| Holder::Password(Prompt::Keyring(number));
    rig.hold(prompt(1));
    assert_eq!(rig.layouts(), [0, 0]);
    assert!(!rig.press(1).save);
    assert_eq!(rig.layouts(), [1, 1]);
    rig.reapply();
    assert_eq!(
        rig.layouts(),
        [1, 1],
        "a reconnect keeps the user's choice"
    );
    rig.hold(prompt(2));
    assert_eq!(
        rig.layouts(),
        [0, 0],
        "the next prompt starts over"
    );
    rig.press(1);
    rig.hold(Holder::Password(Prompt::Wifi(2)));
    assert_eq!(rig.layouts(), [0, 0]);
}

#[test]
fn other_surfaces_leave_the_layout_and_the_window_alone() {
    let mut rig = Rig::new();
    rig.press(1);
    assert!(
        rig.hold(Holder::Other)
            .switch
            .is_empty()
    );
    assert_eq!(rig.layouts(), [1, 1]);
    assert!(!rig.press(0).save);
    assert_eq!(rig.layouts(), [0, 0]);
    rig.hold(Holder::Window);
    assert_eq!(rig.layouts(), [1, 1]);
}

#[test]
fn without_a_window_nothing_is_switched_or_saved() {
    let mut rig = Rig::new();
    rig.press(1);
    assert_eq!(
        rig.focus(None),
        Step { layout: 1, ..Step::default() }
    );
    assert_eq!(rig.press(0), Step::default());
    assert_eq!(rig.layouts(), [0, 1]);
    rig.focus(A);
    assert_eq!(rig.layouts(), [1, 1]);
}

#[test]
fn an_unlock_saves_nothing() {
    let mut rig = Rig::new();
    rig.press(1);
    for keyboard in &mut rig.keyboards {
        keyboard.active_layout_index = 0;
    }
    assert!(!rig.reapply().save);
    assert_eq!(rig.layouts(), [1, 1], "the same window");
    rig.window = Some(B);
    rig.reapply();
    assert_eq!(rig.layouts(), [0, 0], "another window");
    assert_eq!(rig.memory.saved().window(A), 1);
    assert_eq!(rig.memory.saved().window(B), 0);
}

#[test]
fn a_new_keyboard_is_not_a_switch() {
    let mut rig = Rig::new();
    rig.press(1);
    rig.keyboards
        .push(keyboard(3, "third", false));
    let step = rig.look();
    assert_eq!(
        step,
        Step { layout: 1, switch: vec![(Address(3), String::from("third"))], save: false }
    );

    // The name comes back with another address, and nothing told of the unplug.
    rig.keyboards[2] = keyboard(4, "third", false);
    assert!(!rig.look().save);
    assert_eq!(rig.layouts(), [1, 1, 1]);
    rig.press(0);
    assert_eq!(
        rig.layouts(),
        [0, 0, 0],
        "a real switch still counts"
    );
}

#[test]
fn a_replugged_keyboard_with_its_old_address_is_not_a_switch() {
    let mut rig = Rig::new();
    rig.press(1);
    rig.plugged = vec![Plugged::fake("event2", "Second")];
    rig.keyboards[1].active_layout_index = 0;
    assert!(!rig.look().save);
    assert_eq!(rig.layouts(), [1, 1]);
    rig.press(0);
    assert_eq!(
        rig.layouts(),
        [0, 0],
        "the other one still switches"
    );
    rig.keyboards[1].active_layout_index = 1;
    rig.look();
    assert_eq!(
        rig.layouts(),
        [1, 1],
        "a new keyboard starts in 0, so this was the user"
    );
    rig.keyboards[1].active_layout_index = 0;
    assert!(rig.look().save);
    assert_eq!(
        rig.layouts(),
        [0, 0],
        "being new explains one start, not this"
    );
}

#[test]
fn a_plug_in_while_in_the_first_layout_is_used_up_too() {
    let mut rig = Rig::new();
    rig.plugged = vec![Plugged::fake("event2", "Second")];
    rig.look();
    rig.press(1);
    rig.keyboards[1].active_layout_index = 0;
    assert!(rig.look().save);
    assert_eq!(rig.layouts(), [0, 0]);
}

#[test]
fn a_second_keyboard_with_the_same_name_uses_up_its_own_plug_in() {
    let mut rig = Rig::new();
    rig.press(1);
    rig.plugged = vec![Plugged::fake("event3", "First")];
    rig.keyboards
        .push(keyboard(3, "first-1", false));
    rig.look();
    assert_eq!(rig.layouts(), [1, 1, 1]);
    assert!(rig.press(0).save);
    assert_eq!(rig.layouts(), [0, 0, 0]);
}

#[test]
fn a_switch_while_a_keyboard_with_the_same_name_appears_counts() {
    let mut rig = Rig::new();
    rig.press(1);
    rig.plugged = vec![Plugged::fake("event3", "First")];
    rig.keyboards
        .push(keyboard(3, "first-1", false));
    assert!(rig.press(0).save);
    assert_eq!(rig.layouts(), [0, 0, 0]);
}

#[test]
fn a_new_keyboard_with_a_new_address_can_switch_at_once() {
    let mut rig = Rig::new();
    rig.press(1);
    rig.plugged = vec![Plugged::fake("event3", "Third")];
    rig.keyboards
        .push(keyboard(3, "third", false));
    assert!(!rig.look().save);
    assert_eq!(rig.layouts(), [1, 1, 1]);
    rig.keyboards[2].active_layout_index = 0;
    assert!(rig.look().save);
    assert_eq!(rig.layouts(), [0, 0, 0]);
}

#[test]
fn the_keyboard_of_the_event_wins() {
    let mut rig = Rig::new();
    for keyboard in &mut rig.keyboards {
        keyboard.layout = String::from("us,th,de");
    }
    rig.look();
    rig.keyboards[0].active_layout_index = 1;
    rig.keyboards[1].active_layout_index = 2;
    rig.step(Cause { named: Some("second"), ..Cause::default() });
    assert_eq!(rig.layouts(), [2, 2]);
}

#[test]
fn the_main_keyboard_is_switched_last() {
    let mut rig = Rig::new();
    rig.press(1);
    let step = rig.focus(B);
    let names: Vec<&str> = step
        .switch
        .iter()
        .map(|(_, name)| name.as_str())
        .collect();
    assert_eq!(names, ["second", "first"]);
}

const QUIET: [&str; 6] = [
    "yubico-yubikey-otp+fido+ccid",
    "power-button-1",
    "sleep-button",
    "video-bus",
    "example-consumer-control",
    "example-system-control-2",
];

#[test]
fn keyboards_nobody_types_on_are_switched_but_never_the_user() {
    let mut rig = Rig::new();
    for name in QUIET {
        let address = rig.keyboards.len() as u64 + 1;
        rig.keyboards
            .push(keyboard(address, name, false));
    }
    rig.look();
    rig.press(1);
    assert_eq!(rig.layouts(), [1; 8]);
    // Plugged in, so it is the seat's current one and in 0.
    for main in 2..8 {
        for (index, keyboard) in rig.keyboards.iter_mut().enumerate() {
            keyboard.main = index == main;
        }
        rig.keyboards[main].active_layout_index = 0;
        let step = rig.look();
        assert!(!step.save);
        assert_eq!(step.switch.len(), 1);
        assert_eq!(rig.layouts(), [1; 8]);
    }
    rig.press(0);
    assert_eq!(rig.layouts(), [0; 8]);
}

#[test]
fn virtual_keyboards_and_other_lists_are_left_alone() {
    let mut rig = Rig::new();
    rig.keyboards
        .push(keyboard(3, "hl-virtual-keyboard-wtype", false));
    rig.keyboards
        .push(Keyboard { layout: String::from("de,fr"), ..keyboard(20, "german", false) });
    rig.look();
    let step = rig.press(1);
    assert_eq!(
        step.switch,
        [(Address(2), String::from("second"))]
    );
    for main in [2, 3] {
        for (index, keyboard) in rig.keyboards.iter_mut().enumerate() {
            keyboard.main = index == main;
        }
        rig.keyboards[main].active_layout_index = 0;
        assert_eq!(rig.look(), Step { layout: 1, ..Step::default() });
    }
    assert_eq!(rig.memory.layouts(), "us,th");
}

#[test]
fn a_new_window_with_the_address_of_a_closed_one_starts_in_the_first_layout() {
    let mut rig = Rig::new();
    rig.press(1);
    rig.memory.forget(A);
    rig.look();
    assert_eq!(rig.layouts(), [0, 0]);
    rig.press(1);
    rig.memory.keep_windows(|_| false);
    rig.look();
    assert_eq!(rig.layouts(), [0, 0]);
}

#[test]
fn a_refused_keyboard_is_no_switch() {
    let mut rig = Rig::new();
    rig.memory.refuse(Address(2));
    rig.press(1);
    assert_eq!(rig.layouts(), [1, 0]);
    assert_eq!(rig.look(), Step { layout: 1, ..Step::default() });
    rig.memory.retry_refused();
    rig.reapply();
    assert_eq!(rig.layouts(), [1, 1]);
}

#[test]
fn another_layout_list_starts_over() {
    let mut rig = Rig::new();
    rig.press(1);
    rig.hold(LAUNCHER);
    rig.press(1);
    for keyboard in &mut rig.keyboards {
        keyboard.layout = String::from("us,de,th");
        keyboard.active_layout_index = 0;
    }
    assert!(rig.reapply().save);
    assert_eq!(rig.memory.saved(), &Saved::default());
    assert_eq!(rig.memory.layouts(), "us,de,th");
    assert_eq!(rig.layouts(), [0, 0]);
}

#[test]
fn a_new_list_on_the_main_keyboard_alone_starts_over() {
    let mut rig = Rig::new();
    rig.press(1);
    rig.keyboards[0].layout = String::from("us,de");
    rig.keyboards[0].active_layout_index = 0;
    assert!(rig.reapply().save);
    assert_eq!(rig.memory.layouts(), "us,de");
    rig.press(1);
    rig.focus(B);
    assert_eq!(rig.keyboards[0].active_layout_index, 0);
    rig.focus(A);
    assert_eq!(rig.keyboards[0].active_layout_index, 1);
}

#[test]
fn a_second_layout_on_the_main_keyboard_alone_is_found() {
    let mut rig = Rig::empty();
    for keyboard in &mut rig.keyboards {
        keyboard.layout = String::from("us");
    }
    rig.look();
    rig.keyboards[0].layout = String::from("us,th");
    rig.reapply();
    assert!(!rig.memory.single());
    rig.press(1);
    rig.hold(Holder::Pin);
    assert_eq!(rig.layouts(), [0, 0]);
}

#[test]
fn a_restart_finds_a_second_layout_on_the_main_keyboard_alone() {
    let stored = Some((String::from("us"), Saved::default()));
    let mut rig = Rig { memory: Memory::new(stored), ..Rig::empty() };
    rig.keyboards[1].layout = String::from("us");
    rig.look();
    assert_eq!(rig.memory.layouts(), "us,th");
}

#[test]
fn an_index_from_before_a_new_list_is_not_kept() {
    let mut rig = Rig::new();
    rig.press(1);
    for keyboard in &mut rig.keyboards {
        keyboard.layout = String::from("us,de");
    }
    assert!(rig.reapply().save);
    assert_eq!(rig.memory.saved(), &Saved::default());
    assert_eq!(rig.layouts(), [0, 0]);
}

#[test]
fn one_layout_does_nothing() {
    let mut rig = Rig::empty();
    for keyboard in &mut rig.keyboards {
        keyboard.layout = String::from("us");
    }
    rig.look();
    assert!(rig.memory.single());
    assert_eq!(rig.hold(Holder::Pin), Step::default());
}

#[test]
fn the_first_window_of_a_session_keeps_the_current_layout() {
    let mut rig = Rig { memory: Memory::new(None), ..Rig::empty() };
    for keyboard in &mut rig.keyboards {
        keyboard.active_layout_index = 1;
    }
    let step = rig.look();
    assert!(
        step.save,
        "so a restart knows the session is not new"
    );
    assert!(step.switch.is_empty());
    rig.focus(B);
    assert_eq!(rig.layouts(), [0, 0]);
    rig.focus(A);
    assert_eq!(rig.layouts(), [1, 1]);
}

#[test]
fn a_closed_window_is_forgotten() {
    let mut rig = Rig::new();
    rig.press(1);
    rig.focus(B);
    rig.press(1);
    assert!(rig.memory.forget(A));
    assert!(!rig.memory.forget(A));
    assert!(
        !rig.memory
            .keep_windows(|window| window == B)
    );
    assert!(rig.memory.keep_windows(|_| false));
    assert_eq!(rig.memory.saved(), &Saved::default());
}

#[test]
fn no_keyboard_at_all_is_not_a_switch() {
    let mut rig = Rig::new();
    rig.press(1);
    let keyboards = std::mem::take(&mut rig.keyboards);
    assert_eq!(rig.look(), Step::default());
    rig.keyboards = keyboards;
    for keyboard in &mut rig.keyboards {
        keyboard.active_layout_index = 0;
    }
    assert!(!rig.look().save);
    assert_eq!(rig.layouts(), [1, 1]);
}
