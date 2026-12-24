//! The phone's own screen: woken to open apps, switched off while streaming
//! and put back the way it was when the last app closes. Every adb call goes
//! through the coordinator's `Tool`, so it shares its cleanup tracker.
//!
//! Everything known about one phone is in one [`Phone`] record, keyed by
//! `Device::phone_key` like streams are, so a phone that streams over USB and
//! Wi-Fi at once is one phone here. The adb serial to send commands to is the
//! connection that last streamed.
//!
//! Once sent, a screen, wake or sleep command is left to finish (killing the
//! local adb would not stop it on the phone), and one lock per phone keeps the
//! next one, from a restore or a launch preparation, from overtaking it.
use super::{
    jobs::Job,
    pairing_flow::wait_or_cancel,
    tool::{adb_text, checked, Tool},
    About, Coordinator, ScreenChange,
};
use crate::{catalog_transport::cancelled, model::*, phone};
use std::{collections::VecDeque, sync::Arc, time::Duration};
use tokio::sync::{watch, Mutex, OwnedMutexGuard};

/// When to switch a phone's screen off after an app starts (each from the
/// previous): after its wake-up has finished, and once more for a slow one.
const SCREEN_OFF_AFTER_START: [Duration; 2] =
    [Duration::from_millis(1500), Duration::from_millis(2500)];
/// Per command when putting a phone back; an unplugged phone must not hold
/// Quit up.
pub(super) const RESTORE_TIMEOUT: Duration = Duration::from_secs(2);
/// Failed give-backs in a row, while the phone stays listed, before waiting
/// for it to disappear and come back (or for Quit).
const MAX_GIVE_BACKS: u8 = 5;

/// One phone's commands at Quit, in order, and the lock to send them under.
pub(super) type Restore = (Arc<Mutex<()>>, Vec<Vec<String>>);

/// What Phone Tray knows about, and has done to, one phone.
#[derive(Debug, Default)]
pub(super) struct Phone {
    /// How its screen can be switched, once probed.
    pub(super) control: Option<phone::ScreenControl>,
    /// The adb connection that last streamed from it.
    pub(super) serial: Option<String>,
    /// Set from the start of a launch until the phone is put back.
    pub(super) hold: Option<Hold>,
    panel: Panel,
    /// The screen work in progress; finished work is cleared.
    task: Option<Task>,
    /// Held while a command that must not be overtaken is on its way.
    pub(super) lock: Arc<Mutex<()>>,
}

/// Phone Tray is using the phone for apps.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Hold {
    /// A launch is being prepared: not to be put back yet.
    pub(super) preparing: bool,
    /// Phone Tray woke it from sleep, so it goes back to sleep.
    pub(super) woke: bool,
}

impl Hold {
    fn merge(a: Option<Hold>, b: Option<Hold>) -> Option<Hold> {
        match (a, b) {
            (Some(a), Some(b)) => Some(Hold {
                preparing: a.preparing || b.preparing,
                woke: a.woke || b.woke,
            }),
            (a, b) => a.or(b),
        }
    }
}

/// Whether the panel may be off because of us: anything but `Android`, from
/// just before a `power-off` is sent until a give-back is confirmed. Ordered
/// by how much it says so.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Panel {
    #[default]
    Android,
    /// A give-back is still to be sent, after `failures` failed ones.
    Owed { failures: u8 },
    /// A give-back is on its way.
    GivingBack { failures: u8 },
    /// `confirmed` once a `power-off` succeeded: shown as off.
    Off { confirmed: bool },
}

impl Panel {
    fn failures(self) -> u8 {
        match self {
            Panel::Owed { failures } | Panel::GivingBack { failures } => failures,
            Panel::Android | Panel::Off { .. } => 0,
        }
    }
}

#[derive(Debug)]
struct Task {
    /// Tells its job results apart from those of replaced tasks, whatever key
    /// the record has by then. Higher is newer.
    seq: u64,
    cancel: watch::Sender<bool>,
    work: Work,
}

#[derive(Debug)]
enum Work {
    /// Send `power-off`, then again after each of `later`.
    SwitchOff {
        later: VecDeque<Duration>,
        /// One of these sends succeeded.
        confirmed: bool,
    },
    /// Put the phone back: `sleep` undoes the hold it took over (dropped once
    /// that is answered), then `give_back` hands the panel to Android. In this
    /// order an asleep phone stays dark.
    Restore {
        sleep: Option<Hold>,
        give_back: bool,
    },
}

impl Phone {
    /// Stop the work in progress between commands. What it had not finished
    /// goes back to the record: the hold, and the give-back.
    fn cancel_task(&mut self) {
        let Some(task) = self.task.take() else {
            return;
        };
        task.cancel.send_replace(true);
        if let Work::Restore { sleep, give_back } = task.work {
            self.hold = Hold::merge(self.hold, sleep);
            let pending = give_back || matches!(self.panel, Panel::GivingBack { .. });
            if pending && self.panel != Panel::Android {
                self.panel = Panel::Owed {
                    failures: self.panel.failures(),
                };
            }
        }
    }

    fn restoring(&self) -> bool {
        matches!(
            self.task,
            Some(Task {
                work: Work::Restore { .. },
                ..
            })
        )
    }

    /// Stop a pending or running switch-off (a restore keeps running).
    pub(super) fn cancel_switch_off(&mut self) {
        if !self.restoring() {
            self.cancel_task();
        }
    }

    /// An app is to be opened: a restore must not go on under it.
    pub(super) fn cancel_restore(&mut self) {
        if self.restoring() {
            self.cancel_task();
        }
    }

    /// Take in another record of the same phone (two keys became one). The
    /// newer task wins.
    fn absorb(&mut self, mut other: Phone) {
        let seq = |phone: &Phone| phone.task.as_ref().map(|task| task.seq);
        if seq(&other) > seq(self) {
            self.cancel_task();
            // The winner's command may be on its way: keep its lock.
            self.lock = other.lock.clone();
        } else {
            other.cancel_task();
        }
        self.task = self.task.take().or(other.task);
        self.control = self.control.or(other.control);
        self.serial = self.serial.take().or(other.serial);
        self.hold = Hold::merge(self.hold, other.hold);
        self.panel = self.panel.max(other.panel);
        if self.hold.is_some() {
            self.cancel_restore();
        }
    }
}

impl Coordinator {
    /// The phone key of connection `serial` (as `Device::phone_key` has it).
    pub(super) fn phone_key_of(&self, serial: &str) -> String {
        // The key its launch filed the stream under wins: a hardware id
        // forgotten since (connection briefly gone) must not change it.
        self.serial_key
            .get(serial)
            .or_else(|| self.hardware_ids.get(serial))
            .cloned()
            .unwrap_or_else(|| serial.to_owned())
    }

    /// The record of phone `key`, created if this is the first word of it.
    pub(super) fn phone(&mut self, key: &str) -> &mut Phone {
        self.phones.entry(key.to_owned()).or_default()
    }

    /// Switch a phone's own screen off, or give it back to Android, where
    /// `cmd display` supports it (Android 15+). Older phones use scrcpy's
    /// own option at launch, so nothing is sent here for them.
    pub(super) fn set_phone_screen(&mut self, key: &str, off: bool) {
        if off {
            self.switch_off(key, &[Duration::ZERO]);
            return;
        }
        let Some(phone) = self.phones.get_mut(key) else {
            return;
        };
        phone.cancel_task();
        if phone.panel != Panel::Android {
            // Asked for by hand: a fresh set of tries.
            phone.panel = Panel::Owed { failures: 0 };
            self.give_back(key);
        }
    }

    /// After an app starts, switch the phone's screen off once the phone has
    /// finished waking up: a wake still in progress turns the screen back on
    /// over an earlier `power-off`. Sent twice to cover a slow wake.
    pub(super) fn switch_off_after_start(&mut self, key: &str) {
        self.switch_off(key, &SCREEN_OFF_AFTER_START);
    }

    /// Whether the connection Phone Tray talks to for `key` is a Wi-Fi one
    /// (ip:port or mDNS name). A phone whose stream runs over USB is USB, even
    /// when it is also connected over Wi-Fi.
    fn over_wifi(&self, key: &str) -> bool {
        crate::pairing::is_wireless_serial(&self.adb_serial(key))
    }

    fn display_restore(&self, key: &str) -> Option<&'static str> {
        match self.phones.get(key)?.control? {
            phone::ScreenControl::Display { restore } => Some(restore),
            phone::ScreenControl::Scrcpy => None,
        }
    }

    fn start_task(&mut self, key: &str, work: Work) {
        self.screen_seq += 1;
        let task = Task {
            seq: self.screen_seq,
            cancel: watch::channel(false).0,
            work,
        };
        let phone = self.phone(key);
        phone.cancel_task();
        phone.task = Some(task);
    }

    /// Send `power-off` after each delay. The panel is only ever switched off
    /// over Wi-Fi.
    fn switch_off(&mut self, key: &str, delays: &[Duration]) {
        if self.display_restore(key).is_none() || !self.over_wifi(key) {
            return;
        }
        self.start_task(
            key,
            Work::SwitchOff {
                later: delays.iter().copied().collect(),
                confirmed: false,
            },
        );
        self.next_switch_off(key);
    }

    /// Wait for the next delay of the switch-off task, or send now.
    fn next_switch_off(&mut self, key: &str) {
        let Some(task) = self.phones.get_mut(key).and_then(|p| p.task.as_mut()) else {
            return;
        };
        let Work::SwitchOff { later, .. } = &mut task.work else {
            return;
        };
        let Some(delay) = later.pop_front() else {
            return;
        };
        if delay.is_zero() {
            self.send_switch_off(key);
            return;
        }
        let (seq, mut cancel) = (task.seq, task.cancel.subscribe());
        self.jobs.spawn(async move {
            if wait_or_cancel(delay, &mut cancel).await {
                Job::ScreenDue(seq)
            } else {
                Job::ScreenCancelled
            }
        });
    }

    fn send_switch_off(&mut self, key: &str) {
        let Some(restore) = self.display_restore(key) else {
            return;
        };
        if !self.over_wifi(key) {
            return;
        }
        let Ok(args) = phone::adb_screen_args(&self.adb_serial(key), true, restore) else {
            return;
        };
        let phone = self.phone(key);
        // Recorded before it is sent: from here on it may be off.
        if !matches!(phone.panel, Panel::Off { .. }) {
            phone.panel = Panel::Off { confirmed: false };
        }
        self.send_step(key, args, DISCOVERY_TIMEOUT, Job::ScreenOff);
    }

    /// Send the current task's next command; `done` carries its answer back.
    fn send_step(
        &mut self,
        key: &str,
        args: Vec<String>,
        timeout: Duration,
        done: fn(u64, Result<(), String>) -> Job,
    ) {
        let adb = self.tool(&self.programs.adb);
        let phone = self.phone(key);
        let Some(task) = &phone.task else {
            return;
        };
        let (seq, mut cancel, lock) = (task.seq, task.cancel.subscribe(), phone.lock.clone());
        // Not tied to Quit: a restore in flight at Quit must still finish.
        self.jobs.spawn(async move {
            let Some(_sending) = locked(&lock, &mut cancel).await else {
                return Job::ScreenCancelled;
            };
            done(seq, send(&adb, &args, timeout).await)
        });
    }

    /// Hand the panel back: the panel command only.
    fn give_back(&mut self, key: &str) {
        if self.display_restore(key).is_none() {
            return;
        }
        self.start_task(
            key,
            Work::Restore {
                sleep: None,
                give_back: true,
            },
        );
        self.next_restore(key);
    }

    /// Send what the restore task still has to do, or clear it.
    fn next_restore(&mut self, key: &str) {
        let serial = self.adb_serial(key);
        let restore = self.display_restore(key);
        let Some(phone) = self.phones.get_mut(key) else {
            return;
        };
        let Some(Work::Restore { sleep, give_back }) = phone.task.as_mut().map(|t| &mut t.work)
        else {
            return;
        };
        let args = if sleep.is_some() {
            phone::adb_sleep_args(&serial).ok()
        } else if std::mem::take(give_back) {
            let failures = phone.panel.failures();
            phone.panel = Panel::GivingBack { failures };
            restore.and_then(|restore| phone::adb_screen_args(&serial, false, restore).ok())
        } else {
            None
        };
        match args {
            Some(args) => self.send_step(key, args, RESTORE_TIMEOUT, Job::Restored),
            None => phone.task = None,
        }
    }

    /// The adb serial to talk to for phone `key`.
    /// The remembered connection is used only while it is authorized;
    /// otherwise another authorized connection of the same phone.
    fn adb_serial(&self, key: &str) -> String {
        let remembered = self.phones.get(key).and_then(|p| p.serial.as_ref());
        if let Some(serial) = remembered.filter(|s| self.authorized_serials.contains(*s)) {
            return serial.clone();
        }
        self.view
            .devices
            .iter()
            .find(|d| d.phone_key() == key && phone::can_query(d))
            .map(|d| d.serial.clone())
            .or_else(|| remembered.cloned())
            .unwrap_or_else(|| key.to_owned())
    }

    /// Stop holding phone `key`: what is left to undo, as (the hold to sleep
    /// off, whether the panel is to be given back).
    fn release(&mut self, key: &str) -> (Option<Hold>, bool) {
        let display = self.display_restore(key).is_some();
        let phone = self.phone(key);
        // A pending switch-off must not land after the phone is restored.
        phone.cancel_task();
        let sleep = phone.hold.take().filter(|hold| hold.woke);
        (sleep, display && phone.panel != Panel::Android)
    }

    /// Phones with no app left, running or being prepared, go back to how they
    /// were. Asking the stream manager (not `Ended` events) keeps this right
    /// across USB and Wi-Fi connections of one phone, and covers every launch
    /// that came to nothing.
    pub(super) fn release_idle_phones(&mut self) {
        let idle: Vec<String> = self
            .phones
            .iter()
            .filter(|(key, p)| p.hold.is_some_and(|h| !h.preparing) && !self.streams.is_active(key))
            .map(|(key, _)| key.clone())
            .collect();
        for key in idle {
            let (sleep, give_back) = self.release(&key);
            if sleep.is_some() || give_back {
                self.start_task(&key, Work::Restore { sleep, give_back });
                self.next_restore(&key);
            }
        }
    }

    /// At Quit: every held phone and every panel that may still be off, as one
    /// ordered command list per phone, with the phone's lock.
    pub(super) fn release_all_phones(&mut self) -> Vec<Restore> {
        let keys: Vec<String> = self.phones.keys().cloned().collect();
        let mut all = Vec::new();
        for key in keys {
            let (sleep, give_back) = self.release(&key);
            let serial = self.adb_serial(&key);
            let mut commands = Vec::new();
            if sleep.is_some() {
                commands.extend(phone::adb_sleep_args(&serial).ok());
            }
            if let Some(restore) = self.display_restore(&key).filter(|_| give_back) {
                commands.extend(phone::adb_screen_args(&serial, false, restore).ok());
            }
            if !commands.is_empty() {
                all.push((self.phone(&key).lock.clone(), commands));
            }
        }
        all
    }

    /// An app just started on the phone, so what was still pending from
    /// putting it back is stale. A panel not yet given back is the new
    /// stream's if it will switch it off itself, else it is given back now.
    pub(super) fn take_over_screen(&mut self, key: &str) {
        let switches_off = self.settings.get().scrcpy.screen_off && self.over_wifi(key);
        let phone = self.phone(key);
        phone.cancel_restore();
        if matches!(phone.panel, Panel::GivingBack { .. } | Panel::Owed { .. }) {
            if switches_off {
                phone.panel = Panel::Off { confirmed: false };
            } else {
                phone.panel = Panel::Owed { failures: 0 };
                self.give_back(key);
            }
        }
    }

    /// A panel is off or still to be given back, on any phone.
    pub(super) fn owes_give_back(&self) -> bool {
        self.phones.values().any(|p| p.panel != Panel::Android)
    }

    /// After a successful device listing: send owed give-backs to the phones
    /// that are reachable, at most once per listing.
    pub(super) fn retry_give_backs(&mut self) {
        let owed: Vec<(String, u8)> = self
            .phones
            .iter()
            .filter_map(|(key, p)| match p.panel {
                // Not while a switch-off is about to take the panel over.
                Panel::Owed { failures } if p.task.is_none() => Some((key.clone(), failures)),
                _ => None,
            })
            .collect();
        for (key, failures) in owed {
            let reachable = self
                .view
                .devices
                .iter()
                .any(|d| d.phone_key() == key && phone::can_query(d));
            if !reachable {
                // Gone: a fresh set of tries once it is back.
                self.phone(&key).panel = Panel::Owed { failures: 0 };
            } else if failures < MAX_GIVE_BACKS {
                self.give_back(&key);
            }
        }
    }

    /// Every turn: when a phone's stream moved to USB, undo what Phone Tray
    /// did to its panel (a pending automatic switch-off is cancelled, a
    /// switched-off panel is given back). Moving to Wi-Fi changes nothing by
    /// itself: the button appears, but no automatic switch-off happens
    /// mid-stream. Then derive what the UI shows from the records.
    pub(super) fn reconcile_screens(&mut self) {
        let usb: Vec<String> = self
            .phones
            .keys()
            .filter(|key| !self.over_wifi(key))
            .cloned()
            .collect();
        for key in usb {
            let phone = self.phone(&key);
            phone.cancel_switch_off();
            // A restore in progress gives the panel back itself.
            if matches!(phone.panel, Panel::Off { .. }) && !phone.restoring() {
                self.give_back(&key);
            }
        }
        self.view.screen_controllable = self
            .phones
            .keys()
            .filter(|key| self.display_restore(key).is_some() && self.over_wifi(key))
            .cloned()
            .collect();
        self.view.screen_off = self
            .phones
            .iter()
            .filter(|(_, p)| match p.panel {
                Panel::Off { confirmed } => confirmed,
                // A give-back that failed: "Turn on" stays on offer.
                Panel::Owed { .. } => true,
                Panel::GivingBack { failures } => failures > 0,
                Panel::Android => false,
            })
            .map(|(key, _)| key.clone())
            .collect();
    }

    /// A phone's key changed (its hardware id became known).
    pub(super) fn rekey_screen(&mut self, from: &str, to: &str) {
        if let Some(mut phone) = self.phones.remove(from) {
            if let Some(other) = self.phones.remove(to) {
                phone.absorb(other);
            }
            self.phones.insert(to.to_owned(), phone);
        }
        for key in self.serial_key.values_mut() {
            if key == from {
                *key = to.to_owned();
            }
        }
    }

    /// The phone whose current task is `seq`, unless it was replaced.
    fn task_owner(&self, seq: u64) -> Option<String> {
        self.phones
            .iter()
            .find(|(_, p)| p.task.as_ref().is_some_and(|task| task.seq == seq))
            .map(|(key, _)| key.clone())
    }

    /// A switch-off delay has passed.
    pub(super) fn on_screen_due(&mut self, seq: u64) {
        if let Some(key) = self.task_owner(seq) {
            self.send_switch_off(&key);
        }
    }

    /// One `power-off` result.
    pub(super) fn on_screen_off(&mut self, seq: u64, result: Result<(), String>) {
        let Some(key) = self.task_owner(seq) else {
            return;
        };
        let Some(phone) = self.phones.get_mut(&key) else {
            return;
        };
        let Some(Work::SwitchOff { later, confirmed }) = phone.task.as_mut().map(|t| &mut t.work)
        else {
            return;
        };
        let last = later.is_empty();
        match result {
            Ok(()) => {
                *confirmed = true;
                phone.panel = Panel::Off { confirmed: true };
                self.view.resolve(About::Screen(ScreenChange::Off));
            }
            // None of this task's sends worked. Still possibly off.
            Err(error) if last && !*confirmed => {
                phone.panel = Panel::Off { confirmed: false };
                self.view.report(
                    About::Screen(ScreenChange::Off),
                    format!("Could not switch the phone's screen off: {error}"),
                );
            }
            Err(_) => {}
        }
        if last {
            phone.task = None;
        } else {
            self.next_switch_off(&key);
        }
    }

    /// The answer to one command of a restore task. Returns the phone's key if
    /// the task was not replaced; `next_restore` then carries on.
    pub(super) fn on_restored(&mut self, seq: u64, result: Result<(), String>) -> Option<String> {
        let key = self.task_owner(seq)?;
        let phone = self.phones.get_mut(&key)?;
        let Some(Work::Restore { sleep, .. }) = phone.task.as_mut().map(|t| &mut t.work) else {
            return None;
        };
        // Sleep is answered first; a failed one is not tried again.
        if sleep.take().is_some() {
            match result {
                Ok(()) => self.view.resolve(About::Screen(ScreenChange::Sleep)),
                Err(error) => self.view.report(
                    About::Screen(ScreenChange::Sleep),
                    format!("Could not put the phone back to sleep: {error}"),
                ),
            }
        } else {
            match result {
                Ok(()) => {
                    phone.panel = Panel::Android;
                    self.view.resolve(About::Screen(ScreenChange::On));
                }
                Err(error) => {
                    phone.panel = Panel::Owed {
                        failures: phone.panel.failures().saturating_add(1),
                    };
                    self.view.report(
                        About::Screen(ScreenChange::On),
                        format!("Could not switch the phone's screen on: {error}"),
                    );
                }
            }
        }
        Some(key)
    }

    pub(super) fn carry_on_restore(&mut self, seq: u64, result: Result<(), String>) {
        if let Some(key) = self.on_restored(seq, result) {
            self.next_restore(&key);
        }
    }
}

/// Take `lock`, unless cancelled first or meanwhile.
pub(super) async fn locked(
    lock: &Arc<Mutex<()>>,
    cancel: &mut CancelRx,
) -> Option<OwnedMutexGuard<()>> {
    tokio::select! {
        guard = lock.clone().lock_owned() => (!*cancel.borrow()).then_some(guard),
        _ = cancelled(cancel) => None,
    }
}

/// Send a screen, wake or sleep command and let it finish: confirmed by exit
/// status and text.
pub(super) async fn send(adb: &Tool, args: &[String], timeout: Duration) -> Result<(), String> {
    let (_keep, cancel) = watch::channel(false);
    checked(adb, args, timeout, cancel)
        .await
        .and_then(screen_reply)
}

/// `cmd display` reports failures as text on stdout.
fn screen_reply(text: String) -> Result<(), String> {
    if text.to_ascii_lowercase().contains("error") {
        Err(crate::settings::sanitize_display_text(text.trim(), 120))
    } else {
        Ok(())
    }
}

/// How this phone's screen can be switched (`cmd display help`), or `None` if
/// the phone did not answer with the help text: ask again next time. Android
/// prints the help and then exits with a failure, so the text decides.
pub(super) async fn screen_control(
    adb: &Tool,
    serial: &str,
    cancel: CancelRx,
) -> Option<phone::ScreenControl> {
    let args = phone::adb_display_help_args(serial).ok()?;
    let help = adb_text(adb, &args, DISCOVERY_TIMEOUT, cancel).await.ok()?;
    match phone::parse_screen_control(&help) {
        // "Older Android" only when its help really arrived.
        phone::ScreenControl::Scrcpy => help
            .lines()
            .any(|line| line.trim() == "Display manager commands:")
            .then_some(phone::ScreenControl::Scrcpy),
        display => Some(display),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(seq: u64, work: Work) -> (Task, watch::Receiver<bool>) {
        let (cancel, rx) = watch::channel(false);
        (Task { seq, cancel, work }, rx)
    }
    fn switch_off() -> Work {
        Work::SwitchOff {
            later: VecDeque::new(),
            confirmed: false,
        }
    }

    #[test]
    fn merging_two_records_keeps_the_newer_task_and_loses_nothing() {
        let woke = Hold {
            preparing: false,
            woke: true,
        };
        let preparing = Hold {
            preparing: true,
            woke: false,
        };
        let (restore, restore_cancelled) = task(
            1,
            Work::Restore {
                sleep: Some(woke),
                give_back: true,
            },
        );
        let (newer, newer_cancelled) = task(2, switch_off());
        let mut a = Phone {
            hold: Some(preparing),
            panel: Panel::Off { confirmed: false },
            task: Some(newer),
            ..Phone::default()
        };
        let b = Phone {
            control: Some(phone::ScreenControl::Scrcpy),
            panel: Panel::Off { confirmed: true },
            task: Some(restore),
            ..Phone::default()
        };
        a.absorb(b);
        assert_eq!(a.task.as_ref().map(|t| t.seq), Some(2));
        assert!(*restore_cancelled.borrow() && !*newer_cancelled.borrow());
        assert_eq!(
            a.hold,
            Some(Hold {
                preparing: true,
                woke: true
            })
        );
        assert!(a.control.is_some());
        assert_ne!(a.panel, Panel::Android);
    }

    #[test]
    fn a_restore_does_not_survive_a_merge_with_a_phone_in_use() {
        let (restore, cancelled) = task(
            5,
            Work::Restore {
                sleep: None,
                give_back: true,
            },
        );
        let mut idle = Phone {
            panel: Panel::Off { confirmed: true },
            task: Some(restore),
            ..Phone::default()
        };
        idle.absorb(Phone {
            hold: Some(Hold::default()),
            ..Phone::default()
        });
        assert!(idle.task.is_none() && *cancelled.borrow());
        assert_eq!(idle.panel, Panel::Owed { failures: 0 });
    }
}
