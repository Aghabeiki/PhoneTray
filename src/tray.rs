//! KDE/freedesktop StatusNotifierItem integration for the tray-first daemon.

use std::sync::Arc;

use tokio::sync::{mpsc, Mutex};

use phone_tray::lifecycle::{TrayMessage, TRAY_ICON_NAME, TRAY_TITLE};

/// Events emitted by the tray worker and consumed by the iced subscription.
#[derive(Debug, Clone)]
pub enum TrayEvent {
    Registered,
    Failed(String),
    Message(TrayMessage),
}

/// The shared receiver is deliberately kept outside the ksni callbacks: callbacks
/// only ever send typed `TrayMessage` values.
pub type TrayReceiver = Arc<Mutex<mpsc::Receiver<TrayEvent>>>;

/// Lets the window change what the tray menu offers.
#[derive(Default)]
pub struct TrayHandle(Option<ksni::Handle<SniItem>>);

impl TrayHandle {
    /// Offer the newer release `version` in the menu, or stop offering one.
    pub fn set_update(&self, version: Option<String>) {
        if let Some(handle) = &self.0 {
            handle.update(|item| item.update = version);
        }
    }
}

/// Starts ksni on its own thread and returns the event receiver for iced.
pub fn start() -> (TrayReceiver, TrayHandle) {
    let (sender, receiver) = mpsc::channel(16);
    let receiver = Arc::new(Mutex::new(receiver));

    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        // The channel is new: there is room.
        let _ = sender.try_send(TrayEvent::Failed(
            "No tray icon is available here, so Phone Tray stays open as a window.".into(),
        ));
        return (receiver, TrayHandle::default());
    }

    let service = ksni::TrayService::new(SniItem {
        sender: sender.clone(),
        update: None,
    });
    let handle = TrayHandle(Some(service.handle()));
    std::thread::spawn(move || {
        // `watcher_online` confirms registration with a tray host, while
        // `watcher_offine` opens the visible fallback if no host exists.
        if let Err(error) = service.run() {
            let _ = sender.blocking_send(TrayEvent::Failed(format!(
                "The tray icon stopped working, so Phone Tray stays open as a window ({error})."
            )));
        }
    });

    (receiver, handle)
}

pub struct SniItem {
    sender: mpsc::Sender<TrayEvent>,
    /// The newer release's version, if there is one.
    update: Option<String>,
}

impl SniItem {
    fn send(&self, message: TrayMessage) -> bool {
        match self.sender.try_send(TrayEvent::Message(message)) {
            Ok(()) => true,
            Err(error) => {
                eprintln!("phone-tray: tray event delivery failed: {error}");
                false
            }
        }
    }
}

impl ksni::Tray for SniItem {
    fn id(&self) -> String {
        TRAY_TITLE.to_owned()
    }

    fn title(&self) -> String {
        TRAY_TITLE.to_owned()
    }

    fn icon_name(&self) -> String {
        TRAY_ICON_NAME.to_owned()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let queued = self.send(TrayMessage::Open);
        eprintln!("phone-tray: tray activation received; open_queued={queued}");
    }

    fn watcher_online(&self) {
        let _ = self.sender.try_send(TrayEvent::Registered);
    }

    fn watcher_offine(&self) -> bool {
        let _ = self.sender.try_send(TrayEvent::Failed(
            "Your desktop shows no tray icon, so Phone Tray stays open as a window.".into(),
        ));
        true
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;

        let update = self.update.as_ref().map(|version| {
            StandardItem {
                label: format!("Update available (v{version})"),
                activate: Box::new(|item: &mut SniItem| {
                    item.send(TrayMessage::ShowUpdate);
                }),
                ..StandardItem::default()
            }
            .into()
        });
        let mut items: Vec<ksni::MenuItem<Self>> = vec![
            StandardItem {
                label: "Open Phone Tray".to_owned(),
                activate: Box::new(|item: &mut SniItem| {
                    item.send(TrayMessage::Open);
                }),
                ..StandardItem::default()
            }
            .into(),
            StandardItem {
                label: "Settings".to_owned(),
                activate: Box::new(|item: &mut SniItem| {
                    item.send(TrayMessage::Settings);
                }),
                ..StandardItem::default()
            }
            .into(),
            StandardItem {
                label: "Quit".to_owned(),
                activate: Box::new(|item: &mut SniItem| {
                    item.send(TrayMessage::Quit);
                }),
                ..StandardItem::default()
            }
            .into(),
        ];
        if let Some(update) = update {
            items.insert(1, update);
        }
        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item_and_receiver() -> (SniItem, mpsc::Receiver<TrayEvent>) {
        let (sender, receiver) = mpsc::channel(16);
        (
            SniItem {
                sender,
                update: None,
            },
            receiver,
        )
    }

    #[test]
    fn primary_activation_emits_open() {
        let (mut item, mut receiver) = item_and_receiver();

        ksni::Tray::activate(&mut item, 0, 0);

        assert!(matches!(
            receiver.try_recv(),
            Ok(TrayEvent::Message(TrayMessage::Open))
        ));
    }

    #[test]
    fn send_reports_full_queue() {
        let (sender, _receiver) = mpsc::channel(1);
        let item = SniItem {
            sender,
            update: None,
        };
        item.sender.try_send(TrayEvent::Registered).unwrap();

        assert!(!item.send(TrayMessage::Open));
    }

    #[test]
    fn send_reports_closed_receiver() {
        let (item, receiver) = item_and_receiver();
        drop(receiver);

        assert!(!item.send(TrayMessage::Open));
    }

    fn labels(item: &SniItem) -> Vec<String> {
        ksni::Tray::menu(item)
            .iter()
            .filter_map(|entry| match entry {
                ksni::MenuItem::Standard(entry) => Some(entry.label.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_newer_release_adds_a_menu_item_that_shows_it() {
        let (mut item, mut receiver) = item_and_receiver();
        assert_eq!(labels(&item), ["Open Phone Tray", "Settings", "Quit"]);
        item.update = Some("9.0.0".into());
        assert_eq!(
            labels(&item),
            [
                "Open Phone Tray",
                "Update available (v9.0.0)",
                "Settings",
                "Quit"
            ]
        );
        let mut menu = ksni::Tray::menu(&item);
        let ksni::MenuItem::Standard(entry) = menu.remove(1) else {
            panic!("a standard item");
        };
        (entry.activate)(&mut item);
        assert!(matches!(
            receiver.try_recv(),
            Ok(TrayEvent::Message(TrayMessage::ShowUpdate))
        ));
    }
}
