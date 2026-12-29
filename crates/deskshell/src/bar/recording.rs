//! The recording pill: a red dot and the elapsed time. A click stops the recording.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use deskshell_ui::text::{self, Tone};
use deskshell_ui::{Leaving, Theme, uncover_x};
use deskshell_wl::Edge;
use iced::font::Weight;
use iced::futures::{Stream, stream};
use iced::widget::row;
use iced::widget::text::Wrapping;
use iced::{Alignment, Color, Element};

use super::in_use;

#[derive(Debug, Default)]
pub struct Recording {
    began: Option<Instant>,
    text: String,
    pub leaving: Leaving<(), String>,
}

impl Recording {
    pub fn set(&mut self, began: Option<Instant>, now: Instant) -> bool {
        if self.began == began {
            return false;
        }
        self.began = began;
        if began.is_some() {
            self.leaving.take(&());
            self.tick(now);
        } else {
            let text = std::mem::take(&mut self.text);
            self.leaving
                .push((), text, None, now, super::hold());
        }
        true
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        let Some(began) = self.began else {
            return false;
        };
        let before = std::mem::take(&mut self.text);
        let seconds = now
            .saturating_duration_since(began)
            .as_secs();
        let (hours, minutes) = (seconds / 3600, seconds / 60 % 60);
        let _ = if hours > 0 {
            write!(
                self.text,
                "{hours}:{minutes:02}:{:02}",
                seconds % 60
            )
        } else {
            write!(self.text, "{minutes}:{:02}", seconds % 60)
        };
        self.text != before
    }

    pub fn began(&self) -> Option<Instant> {
        self.began
    }

    /// The text to show, also while the pill leaves.
    pub fn text(&self) -> Option<&str> {
        match self.began {
            Some(_) => Some(&self.text),
            None => self
                .leaving
                .get(&())
                .map(String::as_str),
        }
    }
}

/// Ticks at once, then at every whole second since `began`.
pub fn seconds(began: &Instant) -> impl Stream<Item = ()> + use<> {
    let began = *began;
    stream::unfold(began, move |next| async move {
        tokio::time::sleep_until(next.into()).await;
        let whole = began.elapsed().as_secs() + 1;
        Some(((), began + Duration::from_secs(whole)))
    })
}

pub fn pill<'a, M: 'a>(text: &'a str, theme: &Theme) -> Element<'a, M> {
    let [r, g, b] = Edge::RED;
    let content = row![
        in_use::dot(Color::from_rgb8(r, g, b)),
        text::label(theme, text, Tone::Primary, Weight::Medium)
            .size(13)
            .wrapping(Wrapping::None),
    ]
    .spacing(in_use::DOT_GAP)
    .align_y(Alignment::Center);
    in_use::plate(uncover_x(content))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_from_the_first_data() {
        let began = Instant::now();
        let mut recording = Recording::default();
        assert_eq!(recording.text(), None);
        assert!(recording.set(Some(began), began));
        assert!(!recording.set(Some(began), began));
        assert_eq!(recording.text(), Some("0:00"));
        assert!(!recording.tick(began + Duration::from_millis(999)));
        for (seconds, text) in [(161, "2:41"), (3599, "59:59"), (3661, "1:01:01")] {
            assert!(recording.tick(began + Duration::from_secs(seconds)));
            assert_eq!(recording.text(), Some(text));
        }
    }

    #[test]
    fn the_last_time_stays_while_the_pill_leaves() {
        let _motion =
            deskshell_ui::anim::motion::isolate(deskshell_ui::anim::motion::State::DEFAULT);
        let began = Instant::now();
        let end = began + Duration::from_secs(5);
        let mut recording = Recording::default();
        recording.set(Some(began), end);
        assert!(recording.set(None, end));
        assert_eq!(recording.text(), Some("0:05"));
        assert!(!recording.tick(end), "it no longer counts");
        assert!(
            recording
                .leaving
                .expire(end + Duration::from_secs(5))
        );
        assert_eq!(recording.text(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn ticks_at_once_and_on_whole_seconds() {
        use iced::futures::StreamExt;

        let began = tokio::time::Instant::now().into_std();
        let mut ticks = std::pin::pin!(seconds(&began));
        ticks.next().await;
        assert_eq!(tokio::time::Instant::now().into_std(), began);
        ticks.next().await;
        assert_eq!(
            tokio::time::Instant::now().into_std(),
            began + Duration::from_secs(1)
        );
    }
}
