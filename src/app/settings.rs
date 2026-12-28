use super::glyph::{glyph, Glyph};
use super::widgets::{quiet, segmented, SCROLL_GAP};
use super::{App, Message};
use crate::ui;
use iced::{
    widget::{
        button, column, container, horizontal_space, row, scrollable, text, text::Wrapping,
        text_input, toggler,
    },
    Alignment, Element, Length, Padding,
};
use phone_tray::{
    model::{
        Codec, InputMode, MouseClicks, ProfileKind, RenderFit, ScrcpyOptions, SettingsField, Typing,
    },
    picker::settings_form::{describe_errors, DraftFieldError},
};

/// The number fields of each group, all outside "Advanced" so that an invalid
/// one is always on show.
pub(super) const LAYOUT_ROWS: [(&str, [SettingsField; 3]); 3] = {
    use SettingsField as F;
    [
        ("Phone", [F::Width, F::Height, F::Dpi]),
        ("Tablet", [F::TabletWidth, F::TabletHeight, F::TabletDpi]),
        (
            "Desktop",
            [F::DesktopWidth, F::DesktopHeight, F::DesktopDpi],
        ),
    ]
};
pub(super) const STREAM_ROWS: [(&str, SettingsField); 2] = [
    ("Frame rate limit", SettingsField::MaxFps),
    ("Bitrate (Mbps)", SettingsField::BitrateMbps),
];
pub(super) const WIFI_ROWS: [(&str, SettingsField); 3] = [
    ("Frame rate limit", SettingsField::WifiMaxFps),
    ("Bitrate (Mbps)", SettingsField::WifiBitrateMbps),
    ("Smoothing (ms)", SettingsField::WifiBufferMs),
];
pub(super) const APP_ROWS: [(&str, SettingsField); 1] =
    [("Max apps per phone", SettingsField::MaxAppsPerPhone)];

impl App {
    pub(super) fn edit_setting(&mut self, field: SettingsField, value: String) {
        self.settings.set_text(field, value);
    }
    pub(super) fn settings_view(&self) -> Element<'_, Message> {
        let header = self.header(row![
            text("Settings").font(ui::SEMIBOLD).size(17),
            horizontal_space(),
        ]);

        let actions = row![
            text("Changes apply to the next app you open.")
                .size(11)
                .color(ui::SECONDARY)
                .width(Length::Fill),
            quiet("Cancel", Message::CancelSettings),
            button(text("Save").size(13))
                .padding([5, 14])
                .style(ui::accent_button)
                .on_press(Message::SaveSettings),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let banner = self.settings_banner().map(|message| {
            container(text(message).size(12).wrapping(Wrapping::WordOrGlyph))
                .padding([8, 10])
                .width(Length::Fill)
                .style(ui::banner(ui::RED))
        });

        column![
            header,
            scrollable(
                container(
                    column![
                        self.phone_group(),
                        self.layouts_group(),
                        self.stream_group(),
                        self.wifi_group(),
                        self.audio_group(),
                        self.apps_group(),
                        self.advanced_section(),
                        self.updates_group(),
                    ]
                    .spacing(14)
                )
                .padding(Padding {
                    right: SCROLL_GAP,
                    ..Padding::ZERO
                })
            )
            .style(ui::scroller)
            .height(Length::Fill),
        ]
        .push_maybe(banner)
        .push(actions)
        .spacing(12)
        .into()
    }
    /// What the last Save said was wrong.
    pub(super) fn settings_banner(&self) -> Option<String> {
        if !self.field_errors.is_empty() {
            Some(describe_errors(&self.field_errors))
        } else if self.save_attempted {
            self.view.settings_error.clone()
        } else {
            None
        }
    }
    /// The switch for one scrcpy option.
    fn switch(&self, on: bool, change: fn(&mut ScrcpyOptions, bool)) -> Element<'_, Message> {
        let o = self.settings.scrcpy;
        toggler(on)
            .on_toggle(move |value| {
                let mut next = o;
                change(&mut next, value);
                Message::Scrcpy(next)
            })
            .size(20)
            .style(ui::switch)
            .into()
    }
    fn field(&self, field: SettingsField, width: f32) -> Element<'_, Message> {
        let errs = self.field_errors.as_slice();
        number(self.settings.text(field), field, width, errs)
    }
    fn field_rows(&self, rows: &[(&'static str, SettingsField)]) -> Vec<Element<'_, Message>> {
        rows.iter()
            .map(|&(label, field)| setting_row(label, self.field(field, 64.0)))
            .collect()
    }
    fn phone_group(&self) -> Element<'_, Message> {
        let o = self.settings.scrcpy;
        settings_group(
            "PHONE",
            vec![
                hinted_row(
                    "Keep the app running",
                    "Wakes a sleeping phone, still locked. Apps keep running when its screen times out.",
                    self.switch(o.keep_awake, |o, v| o.keep_awake = v),
                ),
                hinted_row(
                    "Turn phone screen off",
                    "Wi-Fi only. Puts a phone back to sleep if Phone Tray woke it. For any other, use Turn off.",
                    self.switch(o.screen_off, |o, v| o.screen_off = v),
                ),
            ],
            None,
        )
    }
    fn layouts_group(&self) -> Element<'_, Message> {
        let rows = LAYOUT_ROWS
            .iter()
            .map(|&(label, [width, height, dpi])| {
                setting_row(
                    label,
                    row![
                        self.field(width, 54.0),
                        text("\u{00d7}").size(13).color(ui::SECONDARY),
                        self.field(height, 54.0),
                        text("@").size(12).color(ui::SECONDARY),
                        self.field(dpi, 46.0),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center)
                    .into(),
                )
            })
            .collect();
        settings_group(
            "LAYOUTS",
            rows,
            Some("Width \u{00d7} height @ density (DPI) of the window each layout opens. Apps locked to portrait or landscape are only offered matching layouts."),
        )
    }
    fn stream_group(&self) -> Element<'_, Message> {
        let mut rows = self.field_rows(&STREAM_ROWS);
        rows.push(setting_row(
            "Video codec",
            segmented(
                Codec::ALL
                    .into_iter()
                    .map(|c| (c.label(), self.settings.codec == c, Message::Codec(c)))
                    .collect(),
            ),
        ));
        settings_group("STREAM", rows, None)
    }
    fn wifi_group(&self) -> Element<'_, Message> {
        settings_group(
            "WI-FI",
            self.field_rows(&WIFI_ROWS),
            Some("Used instead of the Stream settings when the phone is connected over Wi-Fi. Smoothing (0\u{2013}1000 ms) evens out stutter but adds that much delay."),
        )
    }
    fn audio_group(&self) -> Element<'_, Message> {
        settings_group(
            "AUDIO",
            vec![setting_row(
                "Forward phone audio",
                toggler(self.settings.audio)
                    .on_toggle(Message::Audio)
                    .size(20)
                    .style(ui::switch)
                    .into(),
            )],
            Some("May include sound from other phone apps. The microphone is never used."),
        )
    }
    fn apps_group(&self) -> Element<'_, Message> {
        settings_group(
            "APPS",
            self.field_rows(&APP_ROWS),
            Some("1\u{2013}5. Each app opens in its own window and uses one video encoder on the phone."),
        )
    }
    /// Window, clipboard and input options, collapsed by default.
    fn advanced_section(&self) -> Element<'_, Message> {
        let head = button(
            row![
                text("Advanced").size(13).font(ui::SEMIBOLD),
                horizontal_space(),
                text(if self.advanced_open { "Hide" } else { "Show" }).size(12),
            ]
            .align_y(Alignment::Center),
        )
        .padding([8, 12])
        .width(Length::Fill)
        .style(ui::card_button)
        .on_press(Message::ToggleAdvanced);
        let mut section = column![container(head).style(ui::card)].spacing(14);
        if !self.advanced_open {
            return section.into();
        }
        let o = self.settings.scrcpy;
        let set = move |change: fn(&mut ScrcpyOptions)| {
            let mut next = o;
            change(&mut next);
            Message::Scrcpy(next)
        };
        // Independent on/off choices: chips, not a one-of-many segmented control.
        let resizable: Element<'_, Message> =
            iced::widget::Row::with_children(ProfileKind::ALL.into_iter().map(|kind| {
                let on = o.flex(kind);
                let mut next = o;
                next.set_flex(kind, !on);
                let label = row![]
                    .push_maybe(on.then(|| glyph(Glyph::Check, 10)))
                    .push(text(kind.label()).size(12))
                    .spacing(4)
                    .align_y(Alignment::Center);
                button(label)
                    .padding([3, 10])
                    .style(ui::chip(on))
                    .on_press(Message::Scrcpy(next))
                    .into()
            }))
            .spacing(4)
            .into();
        let fit = segmented(vec![
            (
                "Auto",
                o.render_fit == RenderFit::Auto,
                set(|o| o.render_fit = RenderFit::Auto),
            ),
            (
                "Fit",
                o.render_fit == RenderFit::Letterbox,
                set(|o| o.render_fit = RenderFit::Letterbox),
            ),
            (
                "Stretch",
                o.render_fit == RenderFit::Stretched,
                set(|o| o.render_fit = RenderFit::Stretched),
            ),
            (
                "1:1",
                o.render_fit == RenderFit::Unscaled,
                set(|o| o.render_fit = RenderFit::Unscaled),
            ),
        ]);
        let window = settings_group(
            "WINDOW",
            vec![
                setting_row("Resizes with window", resizable),
                setting_row("Start fullscreen", self.switch(o.fullscreen, |o, v| o.fullscreen = v)),
                setting_row("Always on top", self.switch(o.always_on_top, |o, v| o.always_on_top = v)),
                setting_row("No window border", self.switch(o.borderless, |o, v| o.borderless = v)),
                setting_row("Picture fit", fit),
                setting_row("Keep aspect ratio", self.switch(o.aspect_lock, |o, v| o.aspect_lock = v)),
                setting_row(
                    "Hide status and nav bars",
                    self.switch(o.hide_system_bars, |o, v| o.hide_system_bars = v),
                ),
            ],
            Some("Resizable layouts change the app's screen size as you resize its window, like a desktop app. Apps locked to portrait stay letterboxed. Fullscreen: F11 or Alt+F toggles it."),
        );

        let paste: Element<'_, Message> = if o.clipboard_sync {
            self.switch(o.legacy_paste, |o, v| o.legacy_paste = v)
        } else {
            toggler(false).size(20).style(ui::switch).into()
        };
        let clipboard = settings_group(
            "CLIPBOARD",
            vec![
                setting_row("Share clipboard", self.switch(o.clipboard_sync, |o, v| o.clipboard_sync = v)),
                dimmed_setting_row("Paste by typing", paste, !o.clipboard_sync),
            ],
            Some("Copy on the computer, paste on the phone and back. Turn on Paste by typing if pasting into the phone does nothing."),
        );

        let keyboard = segmented(vec![
            (
                "Standard",
                o.keyboard == InputMode::Standard,
                set(|o| o.keyboard = InputMode::Standard),
            ),
            (
                "Physical",
                o.keyboard == InputMode::Physical,
                set(|o| o.keyboard = InputMode::Physical),
            ),
        ]);
        let mouse = segmented(vec![
            (
                "Standard",
                o.mouse == InputMode::Standard,
                set(|o| o.mouse = InputMode::Standard),
            ),
            (
                "Captured",
                o.mouse == InputMode::Physical,
                set(|o| o.mouse = InputMode::Physical),
            ),
        ]);
        let clicks = segmented(vec![
            (
                "Shortcuts",
                o.mouse_clicks == MouseClicks::Shortcuts,
                set(|o| o.mouse_clicks = MouseClicks::Shortcuts),
            ),
            (
                "To app",
                o.mouse_clicks == MouseClicks::App,
                set(|o| o.mouse_clicks = MouseClicks::App),
            ),
        ]);
        let typing = segmented(vec![
            (
                "Auto",
                o.typing == Typing::Auto,
                set(|o| o.typing = Typing::Auto),
            ),
            (
                "Text",
                o.typing == Typing::Text,
                set(|o| o.typing = Typing::Text),
            ),
            (
                "Keys",
                o.typing == Typing::Keys,
                set(|o| o.typing = Typing::Keys),
            ),
        ]);
        let input = settings_group(
            "INPUT",
            vec![
                hinted_row(
                    "Keyboard",
                    "Physical acts like a real keyboard. Set its layout on the phone.",
                    keyboard,
                ),
                hinted_row(
                    "Mouse",
                    "Captured is for games. Press Alt to get the pointer back.",
                    mouse,
                ),
                hinted_row(
                    "Extra mouse buttons",
                    "Right is Back, middle is Home. Shift+click does the other.",
                    clicks,
                ),
                hinted_row(
                    "Typing",
                    "Text suits accents and other languages. Keys suits games.",
                    typing,
                ),
                hinted_row(
                    "Repeat held keys",
                    "Holding a key types it again and again.",
                    self.switch(o.key_repeat, |o, v| o.key_repeat = v),
                ),
                hinted_row(
                    "Game controllers",
                    "Use this computer's controllers on the phone.",
                    self.switch(o.gamepad, |o, v| o.gamepad = v),
                ),
            ],
            None,
        );

        section = section.push(window).push(clipboard).push(input);
        section.into()
    }
}

pub(super) fn number<'a>(
    value: &'a str,
    field: SettingsField,
    width: f32,
    errs: &[DraftFieldError],
) -> Element<'a, Message> {
    let invalid = errs.iter().any(|e| e.field() == field);
    text_input("", value)
        .on_input(move |value| Message::Setting(field, value))
        .size(13)
        .padding([4, 8])
        .width(width)
        .align_x(iced::alignment::Horizontal::Right)
        .style(if invalid {
            ui::number_field_invalid
        } else {
            ui::number_field
        })
        .into()
}

/// A settings row whose label is greyed out while its control is unavailable.
pub(super) fn dimmed_setting_row<'a>(
    label: &'a str,
    control: Element<'a, Message>,
    dim: bool,
) -> Element<'a, Message> {
    let color = if dim { ui::TERTIARY } else { ui::TEXT };
    row![
        text(label).size(14).color(color).width(Length::Fill),
        control
    ]
    .spacing(10)
    .align_y(Alignment::Center)
    .into()
}

pub(super) fn setting_row<'a>(
    label: &'a str,
    control: Element<'a, Message>,
) -> Element<'a, Message> {
    row![text(label).size(14).width(Length::Fill), control]
        .spacing(10)
        .align_y(Alignment::Center)
        .into()
}

/// A settings row with a short explanation under it.
pub(super) fn hinted_row<'a>(
    label: &'a str,
    hint: &'a str,
    control: Element<'a, Message>,
) -> Element<'a, Message> {
    column![
        setting_row(label, control),
        text(hint)
            .size(11)
            .color(ui::SECONDARY)
            .wrapping(Wrapping::WordOrGlyph),
    ]
    .spacing(3)
    .into()
}

pub(super) fn settings_group<'a>(
    title: &'a str,
    rows: Vec<Element<'a, Message>>,
    footnote: Option<&'a str>,
) -> Element<'a, Message> {
    let mut group =
        column![
            container(text(title).size(11).font(ui::SEMIBOLD).color(ui::SECONDARY)).padding([0, 4])
        ]
        .spacing(6);
    group = group.push(
        container(iced::widget::Column::with_children(rows).spacing(12))
            .padding([10, 12])
            .width(Length::Fill)
            .style(ui::card),
    );
    if let Some(note) = footnote {
        group = group.push(
            container(
                text(note)
                    .size(11)
                    .color(ui::SECONDARY)
                    .wrapping(Wrapping::WordOrGlyph),
            )
            .padding([0, 4]),
        );
    }
    group.into()
}
