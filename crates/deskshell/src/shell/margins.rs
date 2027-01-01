//! Margin, size, layer, keyboard and close requests, one in flight per surface, so none overtakes
//! an older one.

use iced::{Task, window};
use iced_exwlshell::reexport::{Anchor, KeyboardInteractivity, Layer, LayerSize, Margin};

use super::Message;

#[derive(Debug, Clone, Copy)]
enum Keyboard {
    Take,
    Share,
}

impl Keyboard {
    fn requests(self, id: window::Id) -> Vec<Message> {
        let layer = |layer| Message::LayerChange { id, layer };
        let keyboard = |keyboard_interactivity| Message::KeyboardInteractivityChange {
            id,
            keyboard_interactivity,
        };
        match self {
            Self::Take => vec![
                layer(Layer::Overlay),
                keyboard(KeyboardInteractivity::OnDemand),
                keyboard(KeyboardInteractivity::Exclusive),
            ],
            Self::Share => vec![keyboard(KeyboardInteractivity::OnDemand), layer(Layer::Top)],
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct Pending {
    margin: Option<Margin>,
    layout: Option<(Anchor, LayerSize)>,
    keyboard: Option<Keyboard>,
}

#[derive(Debug)]
struct Held {
    id: window::Id,
    in_flight: Pending,
    pending: Pending,
    closing: bool,
}

// iced runs every task on its own executor task, so two tasks can reach the toolkit out of order.
#[derive(Debug, Default)]
pub(super) struct Margins(Vec<Held>);

impl Margins {
    pub(super) fn hold(&mut self, id: window::Id, task: Task<Message>) -> Task<Message> {
        self.track(id, Pending::default(), task)
    }

    fn track(&mut self, id: window::Id, in_flight: Pending, task: Task<Message>) -> Task<Message> {
        self.0
            .push(Held { id, in_flight, pending: Pending::default(), closing: false });
        task.chain(Task::done(Message::MarginSent(id)))
    }

    pub(super) fn margin(&mut self, id: window::Id, margin: Margin) -> Task<Message> {
        self.change(
            id,
            Pending { margin: Some(margin), ..Pending::default() },
        )
    }

    pub(super) fn layout(
        &mut self,
        id: window::Id,
        anchor: Anchor,
        size: LayerSize,
    ) -> Task<Message> {
        self.place(id, anchor, size, None)
    }

    pub(super) fn place(
        &mut self,
        id: window::Id,
        anchor: Anchor,
        size: LayerSize,
        margin: Option<Margin>,
    ) -> Task<Message> {
        self.change(
            id,
            Pending { margin, layout: Some((anchor, size)), ..Pending::default() },
        )
    }

    /// Hyprland 0.57.2 gives the keyboard to a mapped layer only when it turns exclusive. So an
    /// exclusive one turns on demand and exclusive again, each in its own commit. A fullscreen window
    /// hides a Top layer that has the keyboard too, so the surface goes above everything for it.
    pub(super) fn take_keyboard(&mut self, id: window::Id) -> Task<Message> {
        self.change(
            id,
            Pending { keyboard: Some(Keyboard::Take), ..Pending::default() },
        )
    }

    /// The surface keeps the keyboard until another one is clicked, and is a Top layer again.
    pub(super) fn share_keyboard(&mut self, id: window::Id) -> Task<Message> {
        self.change(
            id,
            Pending { keyboard: Some(Keyboard::Share), ..Pending::default() },
        )
    }

    pub(super) fn holds(&self, id: window::Id) -> bool {
        self.0.iter().any(|held| held.id == id)
    }

    fn change(&mut self, id: window::Id, change: Pending) -> Task<Message> {
        match self
            .0
            .iter_mut()
            .find(|held| held.id == id)
        {
            Some(Held { closing: true, .. }) => Task::none(),
            Some(Held { pending, .. }) => {
                pending.margin = change.margin.or(pending.margin);
                pending.layout = change.layout.or(pending.layout);
                pending.keyboard = change.keyboard.or(pending.keyboard);
                Task::none()
            }
            None => {
                let margin = change
                    .margin
                    .map(|margin| Task::done(Message::MarginChange { id, margin }));
                let layout = change
                    .layout
                    .map(|(anchor, size)| Task::done(Message::LayoutChange { id, anchor, size }));
                let keyboard = change
                    .keyboard
                    .into_iter()
                    .flat_map(|keyboard| keyboard.requests(id))
                    .map(Task::done);
                let send = margin
                    .into_iter()
                    .chain(layout)
                    .chain(keyboard)
                    .reduce(Task::chain)
                    .unwrap_or_else(Task::none);
                self.track(id, change, send)
            }
        }
    }

    pub(super) fn sent(&mut self, id: window::Id) -> Task<Message> {
        let Some(index) = self
            .0
            .iter()
            .position(|held| held.id == id)
        else {
            return Task::none();
        };
        let Held { in_flight, pending, closing, .. } = self.0.swap_remove(index);
        if closing {
            return Task::done(Message::RemoveWindow(id));
        }
        let next = Pending {
            margin: pending
                .margin
                .filter(|margin| in_flight.margin != Some(*margin)),
            layout: pending
                .layout
                .filter(|layout| in_flight.layout != Some(*layout)),
            keyboard: pending.keyboard,
        };
        if next.margin.is_none() && next.layout.is_none() && next.keyboard.is_none() {
            return Task::none();
        }
        self.change(id, next)
    }

    // The toolkit drops a close that overtakes its surface's creation, so a close waits too.
    pub(super) fn close(&mut self, id: window::Id) -> Task<Message> {
        match self
            .0
            .iter_mut()
            .find(|held| held.id == id)
        {
            Some(held) => {
                held.pending = Pending::default();
                held.closing = true;
                Task::none()
            }
            None => Task::done(Message::RemoveWindow(id)),
        }
    }

    pub(super) fn forget(&mut self, id: window::Id) {
        self.0.retain(|held| held.id != id);
    }
}

#[cfg(test)]
mod tests {
    use iced::futures::StreamExt;
    use iced_test::futures::futures::executor::block_on;
    use iced_test::runtime::Action;
    use iced_test::runtime::task::into_stream;

    use super::*;

    #[derive(Debug, PartialEq, Eq)]
    enum Out {
        Margin(window::Id, i32),
        Height(window::Id, u32),
        Layer(window::Id, Layer),
        Keyboard(window::Id, KeyboardInteractivity),
        Sent(window::Id),
        Removed(window::Id),
    }

    fn outputs(task: Task<Message>) -> Vec<Out> {
        let Some(stream) = into_stream(task) else {
            return Vec::new();
        };
        block_on(stream.collect::<Vec<_>>())
            .into_iter()
            .filter_map(|action| match action {
                Action::Output(Message::MarginChange { id, margin }) => {
                    Some(Out::Margin(id, margin.right))
                }
                Action::Output(Message::LayoutChange { id, size, .. }) => {
                    Some(Out::Height(id, size.to_set().1))
                }
                Action::Output(Message::LayerChange { id, layer }) => Some(Out::Layer(id, layer)),
                Action::Output(Message::KeyboardInteractivityChange {
                    id,
                    keyboard_interactivity,
                }) => Some(Out::Keyboard(id, keyboard_interactivity)),
                Action::Output(Message::MarginSent(id)) => Some(Out::Sent(id)),
                Action::Output(Message::RemoveWindow(id)) => Some(Out::Removed(id)),
                _ => None,
            })
            .collect()
    }

    fn right(right: i32) -> Margin {
        Margin { top: 0, right, bottom: 0, left: 0 }
    }

    #[test]
    fn a_newer_margin_waits_for_the_older_one() {
        let mut margins = Margins::default();
        let (a, b) = (window::Id::unique(), window::Id::unique());
        assert_eq!(
            outputs(margins.margin(a, right(1976))),
            [Out::Margin(a, 1976), Out::Sent(a)],
            "the margin and its receipt go out in one task"
        );
        assert_eq!(outputs(margins.margin(a, right(456))), []);
        assert_eq!(outputs(margins.margin(a, right(18))), []);
        assert_eq!(
            outputs(margins.margin(b, right(32))),
            [Out::Margin(b, 32), Out::Sent(b)],
            "another surface does not wait"
        );
        assert_eq!(
            outputs(margins.sent(a)),
            [Out::Margin(a, 18), Out::Sent(a)],
            "only the newest held margin follows"
        );
        assert_eq!(outputs(margins.sent(a)), []);
        assert_eq!(
            outputs(margins.margin(a, right(456))),
            [Out::Margin(a, 456), Out::Sent(a)]
        );
    }

    #[test]
    fn a_new_surface_holds_its_margins_until_it_exists() {
        let mut margins = Margins::default();
        let id = window::Id::unique();
        assert_eq!(
            outputs(margins.hold(id, Task::none())),
            [Out::Sent(id)]
        );
        assert_eq!(outputs(margins.margin(id, right(456))), []);
        assert_eq!(
            outputs(margins.sent(id)),
            [Out::Margin(id, 456), Out::Sent(id)]
        );
        margins.forget(id);
        assert_eq!(
            outputs(margins.sent(id)),
            [],
            "a closed surface gets nothing"
        );
    }

    fn height(margins: &mut Margins, id: window::Id, height: u32) -> Task<Message> {
        margins.layout(id, Anchor::Top, LayerSize::px(480, height))
    }

    #[test]
    fn sizes_and_margins_share_one_queue() {
        let mut margins = Margins::default();
        let id = window::Id::unique();
        assert_eq!(
            outputs(height(&mut margins, id, 456)),
            [Out::Height(id, 456), Out::Sent(id)]
        );
        assert_eq!(outputs(height(&mut margins, id, 680)), []);
        assert_eq!(outputs(margins.margin(id, right(18))), []);
        assert_eq!(outputs(height(&mut margins, id, 456)), []);
        assert_eq!(
            outputs(margins.sent(id)),
            [Out::Margin(id, 18), Out::Sent(id)],
            "the size in flight is not sent again"
        );
        assert_eq!(outputs(height(&mut margins, id, 680)), []);
        assert_eq!(outputs(margins.margin(id, right(10))), []);
        assert_eq!(outputs(margins.margin(id, right(18))), []);
        assert_eq!(
            outputs(margins.sent(id)),
            [Out::Height(id, 680), Out::Sent(id)],
            "nor the margin in flight"
        );
        assert_eq!(outputs(margins.sent(id)), []);
        assert_eq!(
            outputs(margins.place(
                id,
                Anchor::Top,
                LayerSize::px(480, 456),
                Some(right(10))
            )),
            [Out::Margin(id, 10), Out::Height(id, 456), Out::Sent(id)],
            "a size and margin placed together go out together"
        );
    }

    #[test]
    fn a_surface_takes_the_keyboard_in_two_requests() {
        let mut margins = Margins::default();
        let id = window::Id::unique();
        let pair = [
            Out::Layer(id, Layer::Overlay),
            Out::Keyboard(id, KeyboardInteractivity::OnDemand),
            Out::Keyboard(id, KeyboardInteractivity::Exclusive),
            Out::Sent(id),
        ];
        assert!(!margins.holds(id));
        assert_eq!(outputs(margins.take_keyboard(id)), pair);
        assert!(margins.holds(id));
        assert_eq!(outputs(margins.take_keyboard(id)), []);
        assert_eq!(outputs(margins.take_keyboard(id)), []);
        assert_eq!(
            outputs(margins.sent(id)),
            pair,
            "requests that waited go out as one"
        );
        assert_eq!(outputs(margins.sent(id)), []);
        assert!(!margins.holds(id));
    }

    #[test]
    fn the_last_word_about_the_keyboard_counts() {
        let mut margins = Margins::default();
        let id = window::Id::unique();
        let shares = [
            Out::Keyboard(id, KeyboardInteractivity::OnDemand),
            Out::Layer(id, Layer::Top),
            Out::Sent(id),
        ];
        let _ = margins.take_keyboard(id);
        assert_eq!(outputs(margins.take_keyboard(id)), []);
        assert_eq!(outputs(margins.share_keyboard(id)), []);
        assert_eq!(outputs(margins.sent(id)), shares);
        assert_eq!(outputs(margins.take_keyboard(id)), []);
        assert_eq!(
            outputs(margins.sent(id)),
            [
                Out::Layer(id, Layer::Overlay),
                Out::Keyboard(id, KeyboardInteractivity::OnDemand),
                Out::Keyboard(id, KeyboardInteractivity::Exclusive),
                Out::Sent(id),
            ]
        );
        assert_eq!(outputs(margins.sent(id)), []);
        assert_eq!(outputs(margins.share_keyboard(id)), shares);
    }

    #[test]
    fn a_surface_takes_the_keyboard_after_its_size_and_not_once_it_closes() {
        let mut margins = Margins::default();
        let id = window::Id::unique();
        let _ = margins.margin(id, right(18));
        assert_eq!(outputs(margins.take_keyboard(id)), []);
        assert_eq!(outputs(height(&mut margins, id, 456)), []);
        assert_eq!(
            outputs(margins.sent(id)),
            [
                Out::Height(id, 456),
                Out::Layer(id, Layer::Overlay),
                Out::Keyboard(id, KeyboardInteractivity::OnDemand),
                Out::Keyboard(id, KeyboardInteractivity::Exclusive),
                Out::Sent(id),
            ]
        );
        assert_eq!(outputs(margins.take_keyboard(id)), []);
        assert_eq!(outputs(margins.close(id)), []);
        assert_eq!(outputs(margins.sent(id)), [Out::Removed(id)]);
    }

    #[test]
    fn a_close_waits_for_the_creation() {
        let mut margins = Margins::default();
        let id = window::Id::unique();
        let created = margins.hold(id, Task::none());
        assert_eq!(outputs(height(&mut margins, id, 456)), []);
        assert_eq!(
            outputs(margins.close(id)),
            [],
            "the close waits for the creation"
        );
        assert_eq!(outputs(margins.margin(id, right(18))), []);
        assert_eq!(outputs(created), [Out::Sent(id)]);
        assert_eq!(
            outputs(margins.sent(id)),
            [Out::Removed(id)],
            "the close follows without the held size and margin"
        );
        assert_eq!(
            outputs(margins.sent(id)),
            [],
            "nothing stays held"
        );
        let open = window::Id::unique();
        assert_eq!(
            outputs(margins.close(open)),
            [Out::Removed(open)],
            "a surface with nothing in flight closes at once"
        );
    }
}
