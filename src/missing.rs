//! The window shown instead of the app when adb or scrcpy is missing.
//! Closing it ends Phone Tray; nothing else starts.

use iced::widget::{button, column, container, horizontal_space, row, text};
use iced::{window, Element, Length, Size, Task};

use crate::app::APP_ID;
use crate::ui;

struct Missing {
    message: String,
}

#[derive(Debug, Clone)]
enum Message {
    Close,
}

/// Show `message` in a small window and return when the user closes it.
pub fn show(message: String) -> iced::Result {
    iced::application("Phone Tray", update, view)
        .theme(|_| ui::theme())
        .window(window::Settings {
            size: Size::new(460.0, 320.0),
            resizable: false,
            platform_specific: window::settings::PlatformSpecific {
                application_id: APP_ID.to_owned(),
                ..Default::default()
            },
            ..Default::default()
        })
        .run_with(move || (Missing { message }, Task::none()))
}

fn update(_: &mut Missing, message: Message) -> Task<Message> {
    match message {
        Message::Close => iced::exit(),
    }
}

fn view(state: &Missing) -> Element<'_, Message> {
    container(
        column![
            text("Phone Tray can't start").font(ui::SEMIBOLD).size(17),
            container(text(&state.message).size(13))
                .padding([10, 12])
                .width(Length::Fill)
                .style(ui::card),
            row![
                horizontal_space(),
                button(text("Close").size(13))
                    .padding([5, 14])
                    .style(ui::accent_button)
                    .on_press(Message::Close),
            ],
        ]
        .spacing(14),
    )
    .padding(18)
    .into()
}
