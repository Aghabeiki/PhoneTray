use super::glyph::{glyph, Glyph};
use super::Message;
use crate::ui;
use iced::{
    widget::{button, container, horizontal_space, row, scrollable, text, text::Wrapping},
    Alignment, Element, Length,
};

/// Right padding of scrolled content: the scrollbar and a small gap.
pub(super) const SCROLL_GAP: f32 = 14.0;
const LINE_HEIGHT: f32 = 1.3;

/// About five lines of banner text.
const BANNER_TEXT_HEIGHT: f32 = 80.0;

/// Segmented control: one button per choice (label, selected, message).
pub(super) fn segmented(choices: Vec<(&str, bool, Message)>) -> Element<'_, Message> {
    container(
        iced::widget::Row::with_children(choices.into_iter().map(|(label, on, message)| {
            button(text(label).size(12))
                .padding([4, 10])
                .style(ui::segment(on))
                .on_press(message)
                .into()
        }))
        .spacing(2),
    )
    .padding(2)
    .style(ui::card)
    .into()
}

/// Phone model labels from adb use underscores (`Pixel_11_Pro`).
pub(super) fn phone_name(label: &str) -> String {
    label.replace('_', " ")
}

/// Quiet text button for secondary actions.
pub(super) fn quiet(label: &str, message: Message) -> iced::widget::Button<'_, Message> {
    button(text(label).size(13))
        .padding([4, 8])
        .style(ui::text_button)
        .on_press(message)
}

/// The cross that closes the window or clears the search box.
pub(super) fn close_button<'a>(message: Message) -> iced::widget::Button<'a, Message> {
    button(glyph(Glyph::Cross, 11))
        .padding([7, 8])
        .style(ui::text_button)
        .on_press(message)
}

pub(super) fn status_dot<'a>(color: iced::Color) -> Element<'a, Message> {
    container(horizontal_space())
        .width(8)
        .height(8)
        .style(ui::dot(color))
        .into()
}

/// One line that takes the width left to it. The widget is exactly one line
/// high, so a text that does not fit is cut after its last whole word (or
/// letter, in one long word). iced 0.13 ignores `Wrapping::None`.
pub(super) fn one_line(line: iced::widget::Text<'_>, size: u16) -> Element<'_, Message> {
    container(
        line.size(size)
            .line_height(LINE_HEIGHT)
            .wrapping(Wrapping::WordOrGlyph),
    )
    .width(Length::Fill)
    .height(f32::from(size) * LINE_HEIGHT)
    .clip(true)
    .into()
}

/// Rounded tile with the app's first letter, for apps without an icon.
pub(super) fn letter_tile<'a>(label: &str, size: u16, dim: bool) -> Element<'a, Message> {
    let letter = label
        .chars()
        .find(|c| c.is_alphanumeric())
        .map_or_else(|| "?".to_owned(), |c| c.to_uppercase().collect());
    container(
        text(letter)
            .size(if size < 24 { 11 } else { 13 })
            .font(ui::SEMIBOLD),
    )
    .center(size)
    .style(ui::letter_tile(dim))
    .into()
}

pub(super) fn notice(message: &str, color: iced::Color) -> Element<'_, Message> {
    container(text(message).size(12).wrapping(Wrapping::WordOrGlyph))
        .padding([8, 10])
        .width(Length::Fill)
        .style(ui::banner(color))
        .into()
}

pub(super) fn dismissible_notice(
    message: &str,
    color: iced::Color,
    dismiss: Message,
) -> Element<'_, Message> {
    container(
        row![
            container(
                scrollable(
                    container(
                        text(message)
                            .size(12)
                            .wrapping(Wrapping::WordOrGlyph)
                            .width(Length::Fill),
                    )
                    .padding(iced::Padding::ZERO.right(SCROLL_GAP)),
                )
                .style(ui::scroller),
            )
            .max_height(BANNER_TEXT_HEIGHT),
            quiet("Dismiss", dismiss),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .padding([8, 10])
    .width(Length::Fill)
    .style(ui::banner(color))
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever the name, the line is one line high and only fills what its
    /// neighbours leave, so a hint or button beside it keeps its place.
    #[test]
    fn every_name_takes_exactly_one_line() {
        for name in [
            "Maps",
            "An Extremely Long Application Name That Cannot Possibly Fit",
            "Donaudampfschifffahrtsgesellschaftskapitaensmuetzenhalter",
        ] {
            let size = one_line(text(name), 14).as_widget().size();
            assert_eq!(size.width, Length::Fill);
            assert_eq!(size.height, Length::Fixed(14.0 * LINE_HEIGHT));
        }
    }
}
