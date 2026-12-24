use super::widgets::{quiet, SCROLL_GAP};
use super::{App, Message};
use crate::ui;
use iced::{
    widget::{
        button, column, container, horizontal_space, qr_code, row, scrollable, text,
        text::Wrapping, text_input,
    },
    Alignment, Element, Length, Padding,
};
use phone_tray::coordinator::PairingStatus;

impl App {
    pub(super) fn pairing_view(&self) -> Element<'_, Message> {
        let status = self.view.pairing.as_ref().map(|p| &p.status);
        let done = matches!(status, Some(PairingStatus::Connected(_)));
        let header = self.header(row![
            text("Connect over Wi-Fi").font(ui::SEMIBOLD).size(17),
            horizontal_space(),
            quiet(if done { "Done" } else { "Cancel" }, Message::ClosePairing),
        ]);

        let step = |n: &'static str, body: &'static str| {
            row![
                text(n).size(12).font(ui::SEMIBOLD).color(ui::ACCENT_TEXT),
                text(body).size(12).wrapping(Wrapping::WordOrGlyph),
            ]
            .spacing(8)
        };
        let steps = container(
            column![
                step("1", "Connect the phone and this computer to the same Wi-Fi."),
                step("2", "On the phone: Settings \u{203a} System \u{203a} Developer options \u{203a} Wireless debugging, and turn it on."),
                step("3", "Tap \u{201c}Pair device with QR code\u{201d} and scan the code below. A camera app can't do this."),
            ]
            .spacing(8),
        )
        .padding(12)
        .width(Length::Fill)
        .style(ui::card);

        let code: Element<'_, Message> = match &self.qr {
            Some((_, data)) if !done => {
                container(qr_code(data).cell_size(5).style(|_| qr_code::Style {
                    cell: iced::Color::BLACK,
                    background: iced::Color::WHITE,
                }))
                .padding(10)
                .style(|_| container::Style {
                    background: Some(iced::Background::Color(iced::Color::WHITE)),
                    border: iced::Border {
                        radius: 8.0.into(),
                        ..iced::Border::default()
                    },
                    ..container::Style::default()
                })
                .into()
            }
            _ => horizontal_space().height(0).into(),
        };

        let (status_text, status_color) = match status {
            Some(PairingStatus::WaitingForScan) => (
                "Waiting for the phone to scan the code\u{2026}".to_owned(),
                ui::SECONDARY,
            ),
            Some(PairingStatus::Pairing) => {
                ("Pairing and connecting\u{2026}".to_owned(), ui::SECONDARY)
            }
            Some(PairingStatus::Connected(address)) => (
                format!("Connected over Wi-Fi ({address}). It now appears in the phone list."),
                ui::GREEN,
            ),
            Some(PairingStatus::Failed(reason)) => (reason.clone(), ui::ORANGE),
            None => (String::new(), ui::SECONDARY),
        };
        let mut status_row = row![text(status_text)
            .size(12)
            .color(status_color)
            .wrapping(Wrapping::WordOrGlyph)
            .width(Length::Fill)]
        .spacing(8)
        .align_y(Alignment::Center);
        if matches!(status, Some(PairingStatus::Failed(_))) {
            status_row = status_row.push(quiet("New code", Message::NewPairingCode));
        }

        let fallback = column![
            text("NO CAMERA?").size(11).font(ui::SEMIBOLD).color(ui::SECONDARY),
            text("Tap \u{201c}Pair device with pairing code\u{201d} on the phone and enter what it shows:")
                .size(12)
                .color(ui::SECONDARY)
                .wrapping(Wrapping::WordOrGlyph),
            row![
                text_input("192.168.1.20:41234", &self.pair_address)
                    .on_input(Message::PairAddress)
                    .size(13)
                    .padding([5, 8])
                    .style(ui::search_field),
                text_input("6-digit code", &self.pair_code)
                    .on_input(Message::PairCode)
                    .on_submit(Message::PairWithCode)
                    .size(13)
                    .padding([5, 8])
                    .width(96)
                    .style(ui::search_field),
                button(text("Pair").size(13))
                    .padding([5, 12])
                    .style(ui::accent_button)
                    .on_press(Message::PairWithCode),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        ]
        .spacing(6);

        column![
            header,
            scrollable(
                container(
                    column![
                        steps,
                        container(code).center_x(Length::Fill),
                        status_row,
                        fallback,
                    ]
                    .spacing(14),
                )
                .padding(Padding {
                    right: SCROLL_GAP,
                    ..Padding::ZERO
                }),
            )
            .style(ui::scroller)
            .height(Length::Fill),
        ]
        .spacing(12)
        .into()
    }
}
