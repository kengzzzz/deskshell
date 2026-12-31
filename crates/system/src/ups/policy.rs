//! What each poll leads to: the toasts once per outage, and power off after a run of low reads.

use super::KEEP_FAILED;
use crate::model::{Effect, UpsStatus};

/// Reads in a row with b7 and b6 both set before power off.
pub(crate) const LOW_READS: u8 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Toast {
    OnBattery(Option<u8>),
    LowBattery { power_off: bool },
    Silent { power_off: bool },
    MainsBack,
    PowerOffFailed(String),
}

impl Toast {
    pub(crate) fn alarm(&self) -> bool {
        !matches!(self, Self::MainsBack)
    }

    /// Only an alarm can have a sound.
    pub(crate) fn effect(self, sound: bool) -> Effect {
        let (summary, body) = match self {
            Self::MainsBack => {
                return Effect::Notify {
                    summary: String::from("UPS back on mains"),
                    body: String::from("Mains power is back."),
                    critical: false,
                };
            }
            Self::OnBattery(charge) => (
                "UPS on battery",
                match charge {
                    Some(charge) => format!("Mains power is out. About {charge}% left."),
                    None => String::from("Mains power is out."),
                },
            ),
            Self::LowBattery { power_off: true } => (
                "UPS battery is low",
                String::from("The computer powers off in a few seconds."),
            ),
            Self::LowBattery { power_off: false } => (
                "UPS battery is low",
                String::from("Save your work and shut down now."),
            ),
            Self::Silent { power_off } => (
                "UPS stopped answering",
                String::from(if power_off {
                    "Mains power was out. The computer cannot power off by itself now. Save your work and shut down."
                } else {
                    "Mains power was out. Save your work and shut down."
                }),
            ),
            Self::PowerOffFailed(error) => (
                "Cannot power off",
                format!("The UPS battery is low, but the power off failed: {error}"),
            ),
        };
        Effect::Alarm { summary: summary.to_owned(), body, sound }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    Toast(Toast),
    PowerOff,
}

#[derive(Debug, Default)]
pub(crate) struct Policy {
    power_off: bool,
    outage: bool,
    low_told: bool,
    missed: u8,
    silent_told: bool,
    streak: u8,
    requested: bool,
    failure_told: bool,
}

impl Policy {
    pub(crate) fn new(power_off: bool) -> Self {
        Self { power_off, ..Self::default() }
    }

    /// `None` is a failed or garbled poll, which starts the count of low reads again. In an
    /// outage, the one that ends the last known status is an alarm.
    pub(crate) fn observe(&mut self, status: Option<&UpsStatus>, actions: &mut Vec<Action>) {
        let Some(status) = status else {
            self.streak = 0;
            self.missed = self.missed.saturating_add(1);
            if self.outage && self.missed >= KEEP_FAILED && !self.silent_told {
                self.silent_told = true;
                actions.push(Action::Toast(Toast::Silent {
                    power_off: self.power_off,
                }));
            }
            return;
        };
        self.missed = 0;
        if status.on_battery {
            if !self.outage {
                self.outage = true;
                actions.push(Action::Toast(Toast::OnBattery(status.charge)));
            }
            if status.battery_low && !self.low_told {
                self.low_told = true;
                actions.push(Action::Toast(Toast::LowBattery {
                    power_off: self.power_off,
                }));
            }
        } else if self.outage {
            *self = Self::new(self.power_off);
            actions.push(Action::Toast(Toast::MainsBack));
        }
        if status.on_battery && status.battery_low {
            self.streak = self.streak.saturating_add(1);
        } else {
            self.streak = 0;
        }
        if self.power_off && self.streak >= LOW_READS && !self.requested {
            self.requested = true;
            actions.push(Action::PowerOff);
        }
    }

    /// The next read that still qualifies tries again. The first refusal of an outage posts a
    /// toast.
    pub(crate) fn power_off_failed(&mut self, error: String) -> Option<Toast> {
        self.requested = false;
        (!std::mem::replace(&mut self.failure_told, true)).then_some(Toast::PowerOffFailed(error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(on_battery: bool, battery_low: bool) -> UpsStatus {
        UpsStatus {
            on_battery,
            battery_low,
            bypass: false,
            failed: false,
            charge: on_battery.then_some(40),
            input_volts: Some(if on_battery { 0 } else { 230 }),
            temperature: Some(27),
        }
    }

    fn run(policy: &mut Policy, reads: &[Option<UpsStatus>]) -> Vec<Action> {
        let mut actions = Vec::new();
        for read in reads {
            policy.observe(read.as_ref(), &mut actions);
        }
        actions
    }

    const MAINS: Option<UpsStatus> = Some(UpsStatus {
        on_battery: false,
        battery_low: false,
        bypass: false,
        failed: false,
        charge: None,
        input_volts: Some(230),
        temperature: Some(27),
    });

    #[test]
    fn toasts_once_per_outage() {
        let mut policy = Policy::new(true);
        let battery = Some(status(true, false));
        assert_eq!(
            run(
                &mut policy,
                &[MAINS, battery, battery, None, battery]
            ),
            vec![Action::Toast(Toast::OnBattery(Some(40)))]
        );
        assert_eq!(
            run(&mut policy, &[MAINS, MAINS]),
            vec![Action::Toast(Toast::MainsBack)]
        );
        assert_eq!(
            run(&mut policy, &[battery]),
            vec![Action::Toast(Toast::OnBattery(Some(40)))],
            "a new outage toasts again"
        );
    }

    #[test]
    fn a_silent_ups_in_an_outage_is_one_alarm() {
        let mut policy = Policy::new(true);
        let battery = Some(status(true, false));
        assert_eq!(
            run(
                &mut policy,
                &[battery, None, None, battery, None, None]
            ),
            vec![Action::Toast(Toast::OnBattery(Some(40)))],
            "two failed polls in a row are no alarm"
        );
        let silent = Toast::Silent { power_off: true };
        assert!(silent.alarm());
        assert_eq!(
            run(&mut policy, &[None, None, None]),
            vec![Action::Toast(silent.clone())]
        );
        assert!(
            run(&mut policy, &[battery, None, None, None]).is_empty(),
            "once per outage"
        );
        assert_eq!(
            run(&mut policy, &[MAINS]),
            vec![Action::Toast(Toast::MainsBack)]
        );
        assert_eq!(
            run(&mut policy, &[battery, None, None, None]),
            vec![Action::Toast(Toast::OnBattery(Some(40))), Action::Toast(silent)],
            "a new outage tells it again"
        );
    }

    #[test]
    fn a_silent_ups_on_mains_posts_nothing() {
        let mut policy = Policy::new(true);
        assert!(
            run(
                &mut policy,
                &[None, None, None, MAINS, None, None, None, None]
            )
            .is_empty()
        );
    }

    #[test]
    fn mains_at_start_posts_nothing() {
        let mut policy = Policy::new(true);
        assert!(run(&mut policy, &[MAINS, None, MAINS]).is_empty());
    }

    #[test]
    fn low_on_mains_posts_nothing() {
        let mut policy = Policy::new(true);
        let recharging = Some(status(false, true));
        assert!(run(&mut policy, &[recharging; 5]).is_empty());
    }

    #[test]
    fn powers_off_after_three_low_reads_in_a_row() {
        let mut policy = Policy::new(true);
        let low = Some(status(true, true));
        assert_eq!(
            run(&mut policy, &[low, low]),
            vec![
                Action::Toast(Toast::OnBattery(Some(40))),
                Action::Toast(Toast::LowBattery { power_off: true }),
            ]
        );
        assert_eq!(run(&mut policy, &[low]), vec![Action::PowerOff]);
        assert!(
            run(&mut policy, &[low, low]).is_empty(),
            "one request per outage while it runs"
        );
    }

    #[test]
    fn a_failed_read_starts_the_count_again() {
        let mut policy = Policy::new(true);
        let low = Some(status(true, true));
        let battery = Some(status(true, false));
        let actions = run(&mut policy, &[low, low, None, low, low]);
        assert!(
            !actions.contains(&Action::PowerOff),
            "{actions:?}"
        );
        let actions = run(&mut policy, &[battery, low, low]);
        assert!(
            !actions.contains(&Action::PowerOff),
            "{actions:?}"
        );
        assert_eq!(run(&mut policy, &[low]), vec![Action::PowerOff]);
    }

    #[test]
    fn a_refused_power_off_tries_again_and_toasts_once() {
        let mut policy = Policy::new(true);
        let low = Some(status(true, true));
        run(&mut policy, &[low, low, low]);
        assert_eq!(
            policy.power_off_failed(String::from("denied")),
            Some(Toast::PowerOffFailed(String::from("denied")))
        );
        assert_eq!(run(&mut policy, &[low]), vec![Action::PowerOff]);
        assert_eq!(
            policy.power_off_failed(String::from("denied")),
            None
        );
        run(&mut policy, &[MAINS]);
        run(&mut policy, &[low, low, low]);
        assert!(
            policy
                .power_off_failed(String::from("denied"))
                .is_some(),
            "a new outage toasts a refusal again"
        );
    }

    #[test]
    fn never_powers_off_without_the_setting() {
        let mut policy = Policy::new(false);
        let low = Some(status(true, true));
        assert_eq!(
            run(&mut policy, &[low; 6]),
            vec![
                Action::Toast(Toast::OnBattery(Some(40))),
                Action::Toast(Toast::LowBattery { power_off: false }),
            ]
        );
    }

    #[test]
    fn toast_texts() {
        assert_eq!(
            Toast::OnBattery(Some(80)).effect(true),
            Effect::Alarm {
                summary: String::from("UPS on battery"),
                body: String::from("Mains power is out. About 80% left."),
                sound: true,
            }
        );
        assert_eq!(
            Toast::MainsBack.effect(false),
            Effect::Notify {
                summary: String::from("UPS back on mains"),
                body: String::from("Mains power is back."),
                critical: false,
            }
        );
    }
}
