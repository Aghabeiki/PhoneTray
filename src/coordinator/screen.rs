//! The phone's own screen: a sleeping phone is woken to open apps, then put
//! back to sleep once over Wi-Fi (it locks; the app runs on, on its own
//! display). A phone that was awake gets no command unless a button asks for
//! one. Where sleep is not known to leave the app running, the panel is
//! switched off instead and given back when the last app closes. Every adb
//! call goes through the coordinator's `Tool`, so it shares its cleanup
//! tracker.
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
    jobs::{Job, Prepared, TurnedOn},
    pairing_flow::wait_or_cancel,
    tool::{adb_text, checked, output, Tool},
    About, Coordinator, ScreenChange,
};
use crate::{catalog_transport::cancelled, model::*, phone};
use std::{
    collections::BTreeSet,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::{watch, Mutex, OwnedMutexGuard};

/// When to darken a phone after an app starts: once its wake-up has finished.
const AFTER_START: Duration = Duration::from_millis(1500);
/// When to ask once more if the app's power group is not there yet.
const ASK_AGAIN: Duration = Duration::from_millis(2500);
/// Per command when putting a phone back; an unplugged phone must not hold
/// Quit up.
pub(super) const RESTORE_TIMEOUT: Duration = Duration::from_secs(2);
/// Failed give-backs in a row, while the phone stays listed, before waiting
/// for it to disappear and come back (or for Quit).
const MAX_GIVE_BACKS: u8 = 5;

/// What puts one phone back at Quit, and the lock to send it under.
pub(super) struct Restore {
    lock: Arc<Mutex<()>>,
    /// The question whether it sleeps already, and the sleep if not.
    sleep: Option<(Vec<String>, Vec<String>)>,
    give_back: Option<Vec<String>>,
    given_back: Arc<AtomicBool>,
}

impl Restore {
    pub(super) async fn run(self, adb: Tool) {
        let _sending = self.lock.lock_owned().await;
        // In this order an asleep phone stays dark.
        if let Some((ask, sleep)) = self.sleep {
            let (_keep, cancel) = watch::channel(false);
            let unclaimed = AtomicBool::new(false);
            let _ = sleep_unless_asleep(&adb, &ask, &sleep, cancel, &unclaimed).await;
        }
        if let Some(args) = self.give_back {
            let _ = give_panel_back(&adb, &args, &self.given_back).await;
        }
    }
}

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
    /// Whether its own screen sleeps, as last heard; `None` if not known.
    pub(super) asleep: Option<bool>,
    /// The question about that which is on its way and still counts.
    asked: Option<u64>,
    /// Apps started without `--keep-active`, by package.
    pub(super) timing_out: BTreeSet<String>,
    /// scrcpy was told to switch the panel off, and does not say how it is.
    pub(super) scrcpy_dark: bool,
    /// The screen work in progress; finished work is cleared.
    task: Option<Task>,
    /// Held while a command that must not be overtaken is on its way.
    pub(super) lock: Arc<Mutex<()>>,
    /// True from a `power-reset` the phone confirmed until a `power-off` is
    /// sent; used under `lock`. A task that replaced the one which sent the
    /// give-back never saw its answer, and need not send it again.
    given_back: Arc<AtomicBool>,
}

/// Phone Tray is using the phone for apps.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Hold {
    /// A launch is being prepared: not to be put back yet.
    pub(super) preparing: bool,
    /// Phone Tray woke it and still has to put it back to sleep; only then
    /// does it send a sleep by itself. Over once a sleep was sent or the phone
    /// was read as asleep, once an app started that nothing darkens, and once
    /// the user pressed "Turn on".
    pub(super) woke: bool,
    /// "Turn on" was pressed during the preparation: its wake does not count.
    pub(super) kept: bool,
}

impl Hold {
    fn merge(a: Option<Hold>, b: Option<Hold>) -> Option<Hold> {
        match (a, b) {
            (Some(a), Some(b)) => Some(Hold {
                preparing: a.preparing || b.preparing,
                woke: a.woke || b.woke,
                kept: a.kept || b.kept,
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
    /// Ask the phone, then put it to sleep or send `power-off`, once. `again`
    /// is the one later question left if the app's group is not there yet.
    /// `by_itself` if no button asked for it: only for a phone we woke.
    SwitchOff {
        again: Option<Duration>,
        by_itself: bool,
    },
    /// Put the phone back: `sleep` undoes the hold it took over (dropped once
    /// that is answered), then `give_back` hands the panel to Android. In this
    /// order an asleep phone stays dark. The job sets `claimed` before it acts
    /// on the sleep, and cancelling sets it to stop that: whoever is first
    /// decides whether the sleep counts as sent.
    Restore {
        sleep: Option<Hold>,
        give_back: bool,
        claimed: Arc<AtomicBool>,
    },
    /// "Turn on": give the panel back and wake the phone if it sleeps.
    TurnOn,
}

impl Phone {
    /// Stop the work in progress between commands. What it had not finished
    /// goes back to the record: the hold, and the give-back.
    fn cancel_task(&mut self) {
        let Some(task) = self.task.take() else {
            return;
        };
        task.cancel.send_replace(true);
        let sending = matches!(self.panel, Panel::GivingBack { .. });
        let pending = match task.work {
            Work::Restore {
                sleep,
                give_back,
                claimed,
            } => {
                let sent = claimed.swap(true, Ordering::SeqCst);
                let sleep = sleep.map(|hold| Hold {
                    woke: hold.woke && !sent,
                    ..hold
                });
                self.hold = Hold::merge(self.hold, sleep);
                give_back || sending
            }
            Work::TurnOn => sending,
            Work::SwitchOff { .. } => false,
        };
        if pending && self.panel != Panel::Android {
            self.panel = Panel::Owed {
                failures: self.panel.failures(),
            };
        }
    }

    /// A command is about to change, or has changed, the phone's power: an
    /// answer still on its way may be older than that.
    pub(super) fn forget_question(&mut self) {
        self.asked = None;
    }

    /// A wake was sent: what was heard is out of date, and a panel we had
    /// switched off is not known to be off any more.
    pub(super) fn woken(&mut self) {
        self.asleep = None;
        if matches!(self.panel, Panel::Off { .. }) {
            self.panel = Panel::Off { confirmed: false };
        }
    }

    /// Nothing is left to put to sleep: see [`Hold::woke`].
    fn served(&mut self) {
        if let Some(hold) = &mut self.hold {
            hold.woke = false;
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

    fn switching_off(&self) -> bool {
        matches!(
            self.task,
            Some(Task {
                work: Work::SwitchOff { .. },
                ..
            })
        )
    }

    fn checking_by_itself(&self) -> bool {
        matches!(
            self.task,
            Some(Task {
                work: Work::SwitchOff {
                    by_itself: true,
                    ..
                },
                ..
            })
        )
    }

    /// Stop a pending or running switch-off or "Turn on" (a restore keeps
    /// running).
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
        self.asleep = self.asleep.or(other.asleep);
        self.forget_question();
        // A command of the other record may still be on its way.
        self.given_back = Arc::default();
        self.timing_out.extend(other.timing_out);
        self.scrcpy_dark |= other.scrcpy_dark;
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

    /// Darken a phone's own screen, or give it back to Android, where
    /// `cmd display` supports it (Android 15+). Older phones use scrcpy's
    /// own option at launch, so nothing is sent here for them.
    pub(super) fn set_phone_screen(&mut self, key: &str, off: bool) {
        if let Some(phone) = self.phones.get_mut(key) {
            phone.forget_question();
        }
        if off {
            self.switch_off(key, Duration::ZERO, false);
            return;
        }
        let Some(phone) = self.phones.get_mut(key) else {
            return;
        };
        phone.cancel_task();
        // Whoever pressed "Turn on" is using the phone.
        if let Some(hold) = &mut phone.hold {
            hold.woke = false;
            hold.kept = hold.preparing;
        }
        if phone.panel != Panel::Android {
            // Asked for by hand: a fresh set of tries.
            phone.panel = Panel::Owed { failures: 0 };
        }
        // The button is for Wi-Fi phones: only those are woken.
        if self.over_wifi(key) {
            self.turn_on(key);
        } else if self.phone(key).panel != Panel::Android {
            self.give_back(key);
        }
    }

    /// Give the panel back if need be, then ask the phone and wake it (without
    /// unlocking) unless it clearly is awake, all under its lock. A wake does
    /// nothing to an awake phone, and fails aloud if adb does.
    fn turn_on(&mut self, key: &str) {
        let Some(restore) = self.display_restore(key) else {
            return;
        };
        let serial = self.adb_serial(key);
        let (Ok(ask), Ok(wake)) = (
            phone::adb_power_args(&serial),
            phone::adb_wake_args(&serial),
        ) else {
            return;
        };
        self.start_task(key, Work::TurnOn);
        let adb = self.tool(&self.programs.adb);
        let phone = self.phone(key);
        let give_back = if phone.panel == Panel::Android {
            None
        } else {
            phone.panel = Panel::GivingBack { failures: 0 };
            phone::adb_screen_args(&serial, false, restore).ok()
        };
        let Some(task) = &phone.task else {
            return;
        };
        let (seq, mut cancel, lock) = (task.seq, task.cancel.subscribe(), phone.lock.clone());
        let given_back = phone.given_back.clone();
        self.jobs.spawn(async move {
            let Some(_sending) = locked(&lock, &mut cancel).await else {
                return Job::ScreenCancelled;
            };
            let mut done = TurnedOn {
                panel: None,
                asleep: None,
                wake: None,
            };
            if let Some(args) = give_back {
                done.panel = Some(give_panel_back(&adb, &args, &given_back).await);
            }
            if !*cancel.borrow() {
                done.asleep = asleep(&adb, &ask, cancel.clone()).await;
            }
            if done.asleep != Some(false) && !*cancel.borrow() {
                done.wake = Some(send(&adb, &wake, DISCOVERY_TIMEOUT).await);
            }
            Job::TurnedOn(seq, done)
        });
    }

    pub(super) fn on_turned_on(&mut self, seq: u64, done: TurnedOn) {
        let Some(key) = self.task_owner(seq) else {
            return;
        };
        let Some(phone) = self.phones.get_mut(&key) else {
            return;
        };
        phone.task = None;
        phone.forget_question();
        // Closed meanwhile: nobody sees it, and it would be stale at reopen.
        if self.window_open {
            phone.asleep = match (done.asleep, &done.wake) {
                (Some(true), Some(Ok(()))) => Some(false),
                // Woken without having been read: the next poll says.
                (None, Some(Ok(()))) => None,
                (heard, _) => heard.or(phone.asleep),
            };
        }
        if let Some(Err(error)) = done.wake {
            self.view.report(
                About::Screen(ScreenChange::On),
                format!("Could not wake the phone: {error}"),
            );
        }
        match done.panel {
            Some(Ok(())) => phone.panel = Panel::Android,
            Some(Err(error)) => {
                phone.panel = Panel::Owed { failures: 1 };
                self.view.report(
                    About::Screen(ScreenChange::On),
                    format!("Could not switch the phone's screen on: {error}"),
                );
            }
            None => {}
        }
    }

    /// With the listing poll: ask each phone with a running app whether its
    /// screen sleeps. Only while the window shows the answer.
    pub(super) fn ask_power(&mut self) {
        if !self.window_open {
            return;
        }
        let keys: Vec<String> = self
            .view
            .devices
            .iter()
            .filter(|d| phone::can_query(d))
            .map(|d| d.phone_key().to_owned())
            .filter(|key| self.streams.is_active(key))
            .collect();
        for key in keys {
            let Ok(args) = phone::adb_power_args(&self.adb_serial(&key)) else {
                continue;
            };
            let (adb, cancel) = (self.tool(&self.programs.adb), self.quit.subscribe());
            let seq = self.screen_seq + 1;
            let phone = self.phone(&key);
            // One question at a time per phone.
            if phone.asked.is_some() {
                continue;
            }
            phone.asked = Some(seq);
            self.screen_seq = seq;
            self.jobs
                .spawn(async move { Job::Power(seq, asleep(&adb, &args, cancel).await) });
        }
    }

    /// An answer that is still the newest word; an unreadable one says nothing.
    pub(super) fn on_power(&mut self, seq: u64, answer: Option<bool>) {
        if let Some(phone) = self.phones.values_mut().find(|p| p.asked == Some(seq)) {
            phone.asked = None;
            phone.asleep = answer.or(phone.asleep);
            if answer == Some(true) {
                phone.served();
            }
        }
    }

    /// The window was closed: what was heard goes stale unseen.
    pub(super) fn forget_power(&mut self) {
        for phone in self.phones.values_mut() {
            phone.asleep = None;
            phone.forget_question();
        }
    }

    /// After an app starts, darken a phone we woke, once it is fully awake:
    /// a wake still in progress would undo it. Nothing is sent a second time,
    /// so a screen that comes on later is left alone.
    pub(super) fn switch_off_after_start(&mut self, key: &str) {
        if self.ours_to_put_back(key) {
            self.switch_off(key, AFTER_START, true);
        }
    }

    pub(super) fn ours_to_put_back(&self, key: &str) -> bool {
        let hold = self.phones.get(key).and_then(|p| p.hold);
        hold.is_some_and(|hold| hold.woke)
    }

    /// An app just started. If nothing darkens the phone or is going to, its
    /// own timeout takes over and our wake needs no sleep after it.
    pub(super) fn settle_wake(&mut self, key: &str) {
        let over_wifi = self.over_wifi(key);
        let will_darken = self.settings.get().scrcpy.screen_off
            && over_wifi
            && self.display_restore(key).is_some();
        let phone = self.phone(key);
        // An earlier app may keep it dark whatever this one asks for.
        let dark = phone.scrcpy_dark || (over_wifi && matches!(phone.panel, Panel::Off { .. }));
        if !will_darken && !dark {
            phone.served();
        }
    }

    /// Whether `KEYCODE_SLEEP` is known to leave every app of this phone
    /// running: measured only with `--keep-active`, so every running app must
    /// have been started with it. Without that measurement this would be true
    /// for any app; drop it after a phone test.
    fn sleep_leaves_apps_running(&self, key: &str) -> bool {
        let timing_out = self.phones.get(key).map(|p| &p.timing_out);
        self.streams.snapshot().get(key).is_some_and(|apps| {
            apps.iter()
                .all(|app| !timing_out.is_some_and(|t| t.contains(app)))
        })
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

    /// Start darkening the phone after `delay`. Only ever over Wi-Fi.
    fn switch_off(&mut self, key: &str, delay: Duration, by_itself: bool) {
        if self.display_restore(key).is_none()
            || !self.over_wifi(key)
            || !self.streams.is_active(key)
        {
            return;
        }
        // Off by us and no wake since: there is nothing to send.
        if self.phone(key).panel == (Panel::Off { confirmed: true }) {
            return;
        }
        self.start_task(
            key,
            Work::SwitchOff {
                again: Some(ASK_AGAIN),
                by_itself,
            },
        );
        if delay.is_zero() {
            self.ask_before_switch_off(key);
        } else {
            self.wait_to_ask(key, delay);
        }
    }

    fn wait_to_ask(&mut self, key: &str, delay: Duration) {
        let Some(task) = self.phones.get(key).and_then(|p| p.task.as_ref()) else {
            return;
        };
        let (seq, mut cancel) = (task.seq, task.cancel.subscribe());
        self.jobs.spawn(async move {
            if wait_or_cancel(delay, &mut cancel).await {
                Job::ScreenDue(seq)
            } else {
                Job::ScreenCancelled
            }
        });
    }

    /// Ask the phone how it is, and keep its lock until that is acted on.
    fn ask_before_switch_off(&mut self, key: &str) {
        let Ok(args) = phone::adb_power_args(&self.adb_serial(key)) else {
            return;
        };
        let adb = self.tool(&self.programs.adb);
        let phone = self.phone(key);
        let Some(task) = &phone.task else {
            return;
        };
        let (seq, mut cancel, lock) = (task.seq, task.cancel.subscribe(), phone.lock.clone());
        self.jobs.spawn(async move {
            let Some(held) = locked(&lock, &mut cancel).await else {
                return Job::ScreenCancelled;
            };
            let answer = output(&adb, args, cancel.clone()).await.ok();
            if *cancel.borrow() {
                Job::ScreenCancelled
            } else {
                Job::ScreenState(seq, answer, held)
            }
        });
    }

    /// The fresh answer: send what is needed to darken the phone, if anything.
    pub(super) fn on_screen_state(
        &mut self,
        seq: u64,
        answer: Option<String>,
        held: OwnedMutexGuard<()>,
    ) {
        let Some(key) = self.task_owner(seq) else {
            return;
        };
        // The last app ended while the phone was asked.
        if !self.streams.is_active(&key) {
            self.phone(&key).task = None;
            return;
        }
        // A launch is about to wake the phone, or to add an app that sleep is
        // not known to leave running: drop the lock and ask again after it.
        if self.phone(&key).hold.is_some_and(|hold| hold.preparing) {
            self.wait_to_ask(&key, AFTER_START);
            return;
        }
        let serial = self.adb_serial(&key);
        let over_wifi = self.over_wifi(&key);
        let may_sleep = self.sleep_leaves_apps_running(&key);
        let restore = self.display_restore(&key);
        let window_open = self.window_open;
        let asleep = answer.as_deref().and_then(phone::parse_asleep);
        let app_group = answer.as_deref().is_some_and(phone::parse_other_awake);
        let Some(phone) = self.phones.get_mut(&key) else {
            return;
        };
        phone.forget_question();
        if window_open {
            phone.asleep = asleep.or(phone.asleep);
        }
        if asleep == Some(true) {
            phone.served();
        }
        let woke = phone.hold.is_some_and(|hold| hold.woke);
        let Some(Work::SwitchOff { again, by_itself }) = phone.task.as_mut().map(|t| &mut t.work)
        else {
            return;
        };
        if !over_wifi || asleep == Some(true) || (*by_itself && !woke) {
            phone.task = None;
            return;
        }
        // Never blind: sleep only a phone read as awake with another group
        // awake, or the app might stop with it.
        if may_sleep && asleep == Some(false) && app_group {
            if let Ok(args) = phone::adb_sleep_args(&serial) {
                phone.served();
                self.send_step(&key, args, held, Job::Slept);
            }
            return;
        }
        if let Some(delay) = again.take().filter(|_| may_sleep) {
            self.wait_to_ask(&key, delay);
            return;
        }
        let Some(Ok(args)) = restore.map(|restore| phone::adb_screen_args(&serial, true, restore))
        else {
            return;
        };
        // Recorded before it is sent: from here on it may be off.
        phone.panel = Panel::Off { confirmed: false };
        phone.given_back.store(false, Ordering::SeqCst);
        self.send_step(&key, args, held, Job::ScreenOff);
    }

    /// Send the current task's command under the phone's lock, taken already;
    /// `done` carries its answer back. It is sent even if the task is replaced
    /// meanwhile: what is recorded about the phone counts on it.
    fn send_step(
        &mut self,
        key: &str,
        args: Vec<String>,
        held: OwnedMutexGuard<()>,
        done: fn(u64, Result<(), String>) -> Job,
    ) {
        let adb = self.tool(&self.programs.adb);
        let Some(seq) = self.phone(key).task.as_ref().map(|task| task.seq) else {
            return;
        };
        // Not tied to Quit: a command in flight at Quit must still finish.
        self.jobs.spawn(async move {
            let _sending = held;
            done(seq, send(&adb, &args, DISCOVERY_TIMEOUT).await)
        });
    }

    /// The restore task's give-back.
    fn give_back_step(&mut self, key: &str, args: Vec<String>) {
        let adb = self.tool(&self.programs.adb);
        let phone = self.phone(key);
        let Some(task) = &phone.task else {
            return;
        };
        let (seq, mut cancel, lock) = (task.seq, task.cancel.subscribe(), phone.lock.clone());
        let given_back = phone.given_back.clone();
        // Not tied to Quit: a restore in flight at Quit must still finish.
        self.jobs.spawn(async move {
            let Some(_sending) = locked(&lock, &mut cancel).await else {
                return Job::ScreenCancelled;
            };
            Job::Restored(seq, give_panel_back(&adb, &args, &given_back).await)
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
                claimed: Arc::default(),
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
        let Some(Work::Restore {
            sleep,
            give_back,
            claimed,
        }) = phone.task.as_mut().map(|t| &mut t.work)
        else {
            return;
        };
        if sleep.is_some() {
            let (Ok(ask), Ok(args)) = (
                phone::adb_power_args(&serial),
                phone::adb_sleep_args(&serial),
            ) else {
                return;
            };
            let claimed = claimed.clone();
            self.sleep_step(key, ask, args, claimed);
            return;
        }
        let args = if std::mem::take(give_back) {
            let failures = phone.panel.failures();
            phone.panel = Panel::GivingBack { failures };
            restore.and_then(|restore| phone::adb_screen_args(&serial, false, restore).ok())
        } else {
            None
        };
        match args {
            Some(args) => self.give_back_step(key, args),
            None => phone.task = None,
        }
    }

    /// The restore task's sleep, unless the phone sleeps already.
    fn sleep_step(
        &mut self,
        key: &str,
        ask: Vec<String>,
        sleep: Vec<String>,
        claimed: Arc<AtomicBool>,
    ) {
        let adb = self.tool(&self.programs.adb);
        let phone = self.phone(key);
        let Some(task) = &phone.task else {
            return;
        };
        let (seq, mut cancel, lock) = (task.seq, task.cancel.subscribe(), phone.lock.clone());
        self.jobs.spawn(async move {
            let Some(_sending) = locked(&lock, &mut cancel).await else {
                return Job::ScreenCancelled;
            };
            match sleep_unless_asleep(&adb, &ask, &sleep, cancel, &claimed).await {
                Some(result) => Job::Restored(seq, result),
                None => Job::ScreenCancelled,
            }
        });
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
                let work = Work::Restore {
                    sleep,
                    give_back,
                    claimed: Arc::default(),
                };
                self.start_task(&key, work);
                self.next_restore(&key);
            }
        }
    }

    /// At Quit: every held phone and every panel that may still be off.
    pub(super) fn release_all_phones(&mut self) -> Vec<Restore> {
        let keys: Vec<String> = self.phones.keys().cloned().collect();
        let mut all = Vec::new();
        for key in keys {
            let (sleep, give_back) = self.release(&key);
            let serial = self.adb_serial(&key);
            let sleep = sleep.and_then(|_| {
                let ask = phone::adb_power_args(&serial).ok()?;
                Some((ask, phone::adb_sleep_args(&serial).ok()?))
            });
            let give_back = self
                .display_restore(&key)
                .filter(|_| give_back)
                .and_then(|restore| phone::adb_screen_args(&serial, false, restore).ok());
            if sleep.is_some() || give_back.is_some() {
                let phone = self.phone(&key);
                all.push(Restore {
                    lock: phone.lock.clone(),
                    given_back: phone.given_back.clone(),
                    sleep,
                    give_back,
                });
            }
        }
        all
    }

    /// An app just started on the phone, so what was still pending from
    /// putting it back is stale. A panel not yet given back is the new
    /// stream's if it will switch it off itself, else it is given back now.
    pub(super) fn take_over_screen(&mut self, key: &str) {
        let switches_off = self.settings.get().scrcpy.screen_off
            && self.over_wifi(key)
            && self.ours_to_put_back(key);
        let phone = self.phone(key);
        phone.cancel_restore();
        // An older check is out of date; this app's start makes a new one. A
        // "Turn off" still waiting for the app's group goes on.
        if phone.checking_by_itself() {
            phone.cancel_task();
        }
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
            // A "Turn on" goes on: it gives the panel back. A phone plugged in
            // before its check acted is at hand: nothing puts it to sleep.
            if phone.switching_off() {
                phone.cancel_task();
                if phone.panel == Panel::Android {
                    phone.served();
                }
            }
            // A restore in progress gives the panel back itself.
            if matches!(phone.panel, Panel::Off { .. }) && !phone.restoring() {
                self.give_back(&key);
            }
        }
        let running = self.streams.snapshot();
        for (key, phone) in &mut self.phones {
            let apps = running.get(key);
            phone
                .timing_out
                .retain(|app| apps.is_some_and(|apps| apps.contains(app)));
            if !self.streams.is_active(key) {
                phone.asleep = None;
                phone.scrcpy_dark = false;
                phone.forget_question();
            }
        }
        self.view.asleep = self
            .phones
            .iter()
            .filter(|(_, p)| p.asleep == Some(true))
            .map(|(key, _)| key.clone())
            .collect();
        // "On" only when the phone said awake and the panel is Android's.
        self.view.screen_on = self
            .phones
            .iter()
            .filter(|(_, p)| p.asleep == Some(false) && p.panel == Panel::Android && !p.scrcpy_dark)
            .map(|(key, _)| key.clone())
            .collect();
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

    /// The delay before asking has passed.
    pub(super) fn on_screen_due(&mut self, seq: u64) {
        let Some(key) = self.task_owner(seq) else {
            return;
        };
        if !self.streams.is_active(&key) {
            self.phone(&key).task = None;
        } else if self.phone(&key).hold.is_some_and(|hold| hold.preparing) {
            // Not under a launch that is about to wake the phone.
            self.wait_to_ask(&key, AFTER_START);
        } else {
            self.ask_before_switch_off(&key);
        }
    }

    /// The `power-off` result.
    pub(super) fn on_screen_off(&mut self, seq: u64, result: Result<(), String>) {
        let Some(key) = self.task_owner(seq) else {
            return;
        };
        let Some(phone) = self.phones.get_mut(&key) else {
            return;
        };
        phone.task = None;
        match result {
            Ok(()) => {
                phone.panel = Panel::Off { confirmed: true };
                self.view.resolve(About::Screen(ScreenChange::Off));
            }
            // Still possibly off.
            Err(error) => {
                phone.panel = Panel::Off { confirmed: false };
                self.view.report(
                    About::Screen(ScreenChange::Off),
                    format!("Could not switch the phone's screen off: {error}"),
                );
            }
        }
    }

    /// The sleep result. Nothing is owed for it, and it is not tried again.
    pub(super) fn on_slept(&mut self, seq: u64, result: Result<(), String>) {
        let Some(key) = self.task_owner(seq) else {
            return;
        };
        let window_open = self.window_open;
        let Some(phone) = self.phones.get_mut(&key) else {
            return;
        };
        phone.task = None;
        phone.forget_question();
        match result {
            Ok(()) => {
                if window_open {
                    phone.asleep = Some(true);
                }
                self.view.resolve(About::Screen(ScreenChange::Off));
            }
            Err(error) => self.view.report(
                About::Screen(ScreenChange::Off),
                format!("Could not put the phone to sleep: {error}"),
            ),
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

/// Hand the panel back to Android, unless that was confirmed already and no
/// `power-off` was sent since. Only under the phone's lock.
async fn give_panel_back(
    adb: &Tool,
    args: &[String],
    given_back: &AtomicBool,
) -> Result<(), String> {
    if given_back.load(Ordering::SeqCst) {
        return Ok(());
    }
    let result = send(adb, args, RESTORE_TIMEOUT).await;
    given_back.store(result.is_ok(), Ordering::SeqCst);
    result
}

/// Before an app is opened: wake the phone (not unlock it) unless it clearly
/// is awake, as an asleep phone may show nothing on the app's display.
/// Best effort: a failure only means the user may have to wake the phone.
pub(super) async fn wake_for_launch(
    adb: &Tool,
    serial: &str,
    cancel: CancelRx,
    prepared: &mut Prepared,
) {
    let (Ok(ask), Ok(wake)) = (phone::adb_power_args(serial), phone::adb_wake_args(serial)) else {
        return;
    };
    let asleep = asleep(adb, &ask, cancel.clone()).await;
    if asleep == Some(false) || *cancel.borrow() {
        return;
    }
    prepared.woke = asleep == Some(true);
    prepared.wake_sent = true;
    let _ = send(adb, &wake, DISCOVERY_TIMEOUT).await;
}

/// Put the phone to sleep unless it is read as asleep already (sleeping it
/// again is not needed). `None` if cancelled before that was decided.
async fn sleep_unless_asleep(
    adb: &Tool,
    ask: &[String],
    sleep: &[String],
    cancel: CancelRx,
    claimed: &AtomicBool,
) -> Option<Result<(), String>> {
    // Short: at Quit this comes out of the same deadline as the give-back.
    let answer = checked(adb, ask, RESTORE_TIMEOUT / 2, cancel.clone())
        .await
        .ok()
        .and_then(|text| phone::parse_asleep(&text));
    if claimed.swap(true, Ordering::SeqCst) {
        None
    } else if answer == Some(true) {
        Some(Ok(()))
    } else {
        Some(send(adb, sleep, RESTORE_TIMEOUT).await)
    }
}

/// Ask whether the phone's own screen sleeps; `None` if it did not say.
async fn asleep(adb: &Tool, args: &[String], cancel: CancelRx) -> Option<bool> {
    let text = output(adb, args.to_vec(), cancel).await.ok()?;
    phone::parse_asleep(&text)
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
            again: None,
            by_itself: true,
        }
    }

    #[test]
    fn merging_two_records_keeps_the_newer_task_and_loses_nothing() {
        let woke = Hold {
            woke: true,
            ..Hold::default()
        };
        let preparing = Hold {
            preparing: true,
            ..Hold::default()
        };
        let (restore, restore_cancelled) = task(
            1,
            Work::Restore {
                sleep: Some(woke),
                give_back: true,
                claimed: Arc::default(),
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
                woke: true,
                kept: false
            })
        );
        assert!(a.control.is_some());
        assert_ne!(a.panel, Panel::Android);
    }

    #[test]
    fn moving_to_usb_lets_a_turn_on_finish_and_a_failed_one_is_still_owed() {
        let (views, _) = watch::channel(Arc::new(crate::coordinator::View::default()));
        let paths = AppPaths {
            config_file: "/nonexistent/config.toml".into(),
            history_file: "/nonexistent/history.json".into(),
            cache_dir: "/nonexistent/cache".into(),
        };
        let programs = crate::coordinator::Programs {
            adb: "/nonexistent/adb".into(),
            scrcpy: "/nonexistent/scrcpy".into(),
            helper: "/nonexistent/helper.jar".into(),
            update: None,
        };
        let mut coordinator = Coordinator::new(paths, programs, views);
        let (turn_on, cancelled) = task(1, Work::TurnOn);
        let phone = coordinator.phone("phone1");
        phone.panel = Panel::GivingBack { failures: 0 };
        phone.task = Some(turn_on);
        coordinator.reconcile_screens();
        assert!(!*cancelled.borrow());
        coordinator.on_turned_on(
            1,
            TurnedOn {
                panel: Some(Err("gone".into())),
                asleep: None,
                wake: None,
            },
        );
        let phone = coordinator.phone("phone1");
        assert!(phone.task.is_none());
        assert_eq!(phone.panel, Panel::Owed { failures: 1 });
    }

    #[test]
    fn apps_that_are_gone_are_forgotten() {
        let (views, _) = watch::channel(Arc::new(crate::coordinator::View::default()));
        let paths = AppPaths {
            config_file: "/nonexistent/config.toml".into(),
            history_file: "/nonexistent/history.json".into(),
            cache_dir: "/nonexistent/cache".into(),
        };
        let programs = crate::coordinator::Programs {
            adb: "/nonexistent/adb".into(),
            scrcpy: "/nonexistent/scrcpy".into(),
            helper: "/nonexistent/helper.jar".into(),
            update: None,
        };
        let mut coordinator = Coordinator::new(paths, programs, views);
        coordinator.phone("phone1").timing_out.insert("a.b".into());
        coordinator.reconcile_screens();
        assert!(coordinator.phone("phone1").timing_out.is_empty());
    }

    #[test]
    fn a_restore_does_not_survive_a_merge_with_a_phone_in_use() {
        let (restore, cancelled) = task(
            5,
            Work::Restore {
                sleep: None,
                give_back: true,
                claimed: Arc::default(),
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
