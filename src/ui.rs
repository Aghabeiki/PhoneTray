//! Visual design: a dark, macOS-style popover palette and widget styles.
//!
//! Only presentation lives here; no state and no behaviour.

use iced::{
    border::Radius,
    font::Weight,
    theme::Palette,
    widget::{button, container, pick_list, scrollable, text_input, toggler},
    Background, Border, Color, Font, Shadow, Theme,
};

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: 1.0,
    }
}

/// Window background (macOS dark popover).
pub const BACKGROUND: Color = rgb(0x1E, 0x1E, 0x20);
/// Grouped surfaces: search field, picker, cards.
pub const SURFACE: Color = rgb(0x2C, 0x2C, 0x2E);
/// Hovered row / raised control.
pub const SURFACE_HOVER: Color = rgb(0x3A, 0x3A, 0x3C);
/// Pressed row.
pub const SURFACE_PRESSED: Color = rgb(0x48, 0x48, 0x4A);
/// Hairline separators and field outlines.
pub const SEPARATOR: Color = rgb(0x38, 0x38, 0x3A);
pub const TEXT: Color = rgb(0xF5, 0xF5, 0xF7);
/// Hints, footnotes, section titles.
pub const SECONDARY: Color = rgb(0xB4, 0xB4, 0xBA);
/// Disabled text and placeholders: the dimmest text that is still readable.
pub const TERTIARY: Color = rgb(0x98, 0x98, 0x9D);
/// Outlines and focus rings.
pub const ACCENT: Color = rgb(0x0A, 0x84, 0xFF);
/// Accent-coloured text.
pub const ACCENT_TEXT: Color = rgb(0x5A, 0xAB, 0xFF);
/// Accent fill under white text.
pub const ACCENT_FILL: Color = rgb(0x00, 0x6D, 0xD9);
pub const GREEN: Color = rgb(0x30, 0xD1, 0x58);
pub const ORANGE: Color = rgb(0xFF, 0x9F, 0x0A);
pub const RED: Color = rgb(0xFF, 0x45, 0x3A);
/// Red text on a red tint.
const RED_TEXT: Color = rgb(0xFF, 0x94, 0x8E);
/// Scrollbar and disabled switch knob: not text.
const KNOB: Color = rgb(0x63, 0x63, 0x66);

pub const RADIUS: f32 = 10.0;
pub const ROW_RADIUS: f32 = 8.0;

pub const SEMIBOLD: Font = Font {
    weight: Weight::Semibold,
    ..Font::DEFAULT
};

pub fn theme() -> Theme {
    Theme::custom(
        "Phone Tray".into(),
        Palette {
            background: BACKGROUND,
            text: TEXT,
            primary: ACCENT,
            success: GREEN,
            danger: RED,
        },
    )
}

fn border(radius: f32) -> Border {
    Border {
        radius: Radius::from(radius),
        ..Border::default()
    }
}

fn with_alpha(color: Color, a: f32) -> Color {
    Color { a, ..color }
}

/// A full-width list row: transparent, highlighted on hover/press.
pub fn row_button(_: &Theme, status: button::Status) -> button::Style {
    let background = match status {
        button::Status::Hovered => Some(Background::Color(SURFACE_HOVER)),
        button::Status::Pressed => Some(Background::Color(SURFACE_PRESSED)),
        button::Status::Active | button::Status::Disabled => None,
    };
    button::Style {
        background,
        text_color: if status == button::Status::Disabled {
            TERTIARY
        } else {
            TEXT
        },
        border: border(ROW_RADIUS),
        shadow: Shadow::default(),
    }
}

/// Row highlighted by keyboard selection (the app Enter would open).
pub fn row_button_selected(theme: &Theme, status: button::Status) -> button::Style {
    let mut style = row_button(theme, status);
    if status != button::Status::Pressed {
        style.background = Some(Background::Color(SURFACE_HOVER));
    }
    style.border = Border {
        width: 1.0,
        color: with_alpha(ACCENT, 0.7),
        ..border(ROW_RADIUS)
    };
    style
}

/// Multi-select toggle chip: independent on/off choices, unlike the
/// mutually exclusive `segment`.
pub fn chip(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let background = match (selected, status) {
            (true, button::Status::Hovered) => with_alpha(ACCENT, 0.35),
            (true, _) => with_alpha(ACCENT, 0.25),
            (false, button::Status::Hovered) => SURFACE_HOVER,
            (false, _) => Color::TRANSPARENT,
        };
        button::Style {
            background: Some(Background::Color(background)),
            text_color: if selected { TEXT } else { SECONDARY },
            border: Border {
                width: 1.0,
                color: if selected { ACCENT } else { SEPARATOR },
                ..border(12.0)
            },
            shadow: Shadow::default(),
        }
    }
}

/// Quiet text button (Settings, Quit, Refresh, Cancel).
pub fn text_button(_: &Theme, status: button::Status) -> button::Style {
    let (background, text_color) = match status {
        button::Status::Hovered => (Some(Background::Color(SURFACE)), TEXT),
        button::Status::Pressed => (Some(Background::Color(SURFACE_HOVER)), TEXT),
        button::Status::Active => (None, SECONDARY),
        button::Status::Disabled => (None, TERTIARY),
    };
    button::Style {
        background,
        text_color,
        border: border(6.0),
        shadow: Shadow::default(),
    }
}

/// A [`text_button`] inside a card, whose own colour is the usual hover.
pub fn card_button(theme: &Theme, status: button::Status) -> button::Style {
    let mut style = text_button(theme, status);
    let background = match status {
        button::Status::Hovered => Some(SURFACE_HOVER),
        button::Status::Pressed => Some(SURFACE_PRESSED),
        button::Status::Active | button::Status::Disabled => None,
    };
    style.background = background.map(Background::Color);
    if status == button::Status::Pressed {
        style.text_color = TEXT;
    }
    style
}

/// Primary action (Save).
pub fn accent_button(_: &Theme, status: button::Status) -> button::Style {
    let background = match status {
        button::Status::Hovered => rgb(0x08, 0x74, 0xE0),
        button::Status::Pressed => rgb(0x00, 0x5B, 0xB5),
        button::Status::Active => ACCENT_FILL,
        button::Status::Disabled => SURFACE,
    };
    button::Style {
        background: Some(Background::Color(background)),
        text_color: if status == button::Status::Disabled {
            TERTIARY
        } else {
            Color::WHITE
        },
        border: border(7.0),
        shadow: Shadow::default(),
    }
}

/// Small destructive pill (Stop).
pub fn stop_pill(_: &Theme, status: button::Status) -> button::Style {
    let background = match status {
        button::Status::Hovered => with_alpha(RED, 0.24),
        button::Status::Pressed => with_alpha(RED, 0.30),
        _ => with_alpha(RED, 0.18),
    };
    button::Style {
        background: Some(Background::Color(background)),
        text_color: RED_TEXT,
        border: border(12.0),
        shadow: Shadow::default(),
    }
}

/// One half of a segmented control.
pub fn segment(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let background = if selected {
            SURFACE_PRESSED
        } else if status == button::Status::Hovered {
            SURFACE_HOVER
        } else {
            SURFACE
        };
        button::Style {
            background: Some(Background::Color(background)),
            text_color: if selected { TEXT } else { SECONDARY },
            border: border(7.0),
            shadow: Shadow::default(),
        }
    }
}

/// Rounded grouped card (settings groups, Now Streaming).
pub fn card(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(SURFACE)),
        border: border(RADIUS),
        ..container::Style::default()
    }
}

/// Tinted banner for warnings and errors.
pub fn banner(color: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(with_alpha(color, 0.15))),
        text_color: Some(if color == RED { RED_TEXT } else { color }),
        border: border(ROW_RADIUS),
        ..container::Style::default()
    }
}

/// Small filled circle (status dots).
pub fn dot(color: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(color)),
        border: border(4.0),
        ..container::Style::default()
    }
}

/// Letter tile shown when an app has no icon (circular, like the icons).
pub fn letter_tile(dim: bool) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(if dim { SURFACE } else { SURFACE_HOVER })),
        text_color: Some(if dim { TERTIARY } else { TEXT }),
        border: border(14.0),
        ..container::Style::default()
    }
}

pub fn search_field(_: &Theme, status: text_input::Status) -> text_input::Style {
    let outline = match status {
        text_input::Status::Focused => with_alpha(ACCENT, 0.8),
        _ => Color::TRANSPARENT,
    };
    text_input::Style {
        background: Background::Color(SURFACE),
        border: Border {
            radius: Radius::from(ROW_RADIUS),
            width: 1.0,
            color: outline,
        },
        icon: SECONDARY,
        placeholder: TERTIARY,
        value: TEXT,
        selection: with_alpha(ACCENT, 0.45),
    }
}

/// Right-aligned numeric field inside a settings card.
pub fn number_field(_: &Theme, status: text_input::Status) -> text_input::Style {
    let outline = match status {
        text_input::Status::Focused => with_alpha(ACCENT, 0.8),
        _ => SEPARATOR,
    };
    text_input::Style {
        background: Background::Color(BACKGROUND),
        border: Border {
            radius: Radius::from(6.0),
            width: 1.0,
            color: outline,
        },
        icon: SECONDARY,
        placeholder: TERTIARY,
        value: TEXT,
        selection: with_alpha(ACCENT, 0.45),
    }
}

/// A number field whose text failed validation: red outline.
pub fn number_field_invalid(theme: &Theme, status: text_input::Status) -> text_input::Style {
    let mut style = number_field(theme, status);
    style.border.color = RED;
    style
}

pub fn picker(_: &Theme, status: pick_list::Status) -> pick_list::Style {
    let background = match status {
        pick_list::Status::Hovered | pick_list::Status::Opened => SURFACE_HOVER,
        pick_list::Status::Active => SURFACE,
    };
    pick_list::Style {
        text_color: TEXT,
        placeholder_color: SECONDARY,
        handle_color: SECONDARY,
        background: Background::Color(background),
        border: border(ROW_RADIUS),
    }
}

pub fn picker_menu(_: &Theme) -> iced::overlay::menu::Style {
    iced::overlay::menu::Style {
        background: Background::Color(SURFACE),
        border: Border {
            radius: Radius::from(ROW_RADIUS),
            width: 1.0,
            color: SEPARATOR,
        },
        text_color: TEXT,
        selected_text_color: Color::WHITE,
        selected_background: Background::Color(ACCENT_FILL),
    }
}

/// Thin, rail-less overlay-style scrollbar.
pub fn scroller(_: &Theme, status: scrollable::Status) -> scrollable::Style {
    let thumb = match status {
        scrollable::Status::Hovered {
            is_vertical_scrollbar_hovered: true,
            ..
        }
        | scrollable::Status::Dragged {
            is_vertical_scrollbar_dragged: true,
            ..
        } => SECONDARY,
        _ => KNOB,
    };
    let rail = scrollable::Rail {
        background: None,
        border: Border::default(),
        scroller: scrollable::Scroller {
            color: thumb,
            border: border(3.0),
        },
    };
    scrollable::Style {
        container: container::Style::default(),
        vertical_rail: rail,
        horizontal_rail: rail,
        gap: None,
    }
}

/// iOS-style green switch.
pub fn switch(_: &Theme, status: toggler::Status) -> toggler::Style {
    let on = matches!(
        status,
        toggler::Status::Active { is_toggled: true }
            | toggler::Status::Hovered { is_toggled: true }
    );
    let disabled = matches!(status, toggler::Status::Disabled);
    toggler::Style {
        background: if disabled {
            BACKGROUND
        } else if on {
            GREEN
        } else {
            SURFACE_PRESSED
        },
        background_border_width: 0.0,
        background_border_color: Color::TRANSPARENT,
        foreground: if disabled { KNOB } else { Color::WHITE },
        foreground_border_width: 0.0,
        foreground_border_color: Color::TRANSPARENT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `top` painted over the opaque `under`.
    fn over(top: Color, under: Color) -> Color {
        let mix = |t: f32, u: f32| t * top.a + u * (1.0 - top.a);
        Color {
            r: mix(top.r, under.r),
            g: mix(top.g, under.g),
            b: mix(top.b, under.b),
            a: 1.0,
        }
    }

    /// WCAG relative luminance.
    fn luminance(color: Color) -> f32 {
        let linear = |c: f32| {
            if c <= 0.040_45 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    }

    fn ratio(text: Color, background: Color) -> f32 {
        let (a, b) = (luminance(over(text, background)), luminance(background));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    fn paint(background: Option<Background>, parent: Color) -> Color {
        match background {
            Some(Background::Color(color)) => over(color, parent),
            _ => parent,
        }
    }

    /// Every (name, text, real background) the window draws.
    fn pairs() -> Vec<(String, Color, Color)> {
        let theme = theme();
        let mut pairs = Vec::new();
        let mut add = |name: String, text: Color, background: Color| {
            pairs.push((name, text, background));
        };
        // Plain text on the window, on cards and on hovered rows.
        for (name, color) in [("text", TEXT), ("secondary", SECONDARY)] {
            for (i, parent) in [BACKGROUND, SURFACE, SURFACE_HOVER].into_iter().enumerate() {
                add(format!("{name} on surface {i}"), color, parent);
            }
        }
        for (name, color) in [
            ("tertiary", TERTIARY),
            ("accent text", ACCENT_TEXT),
            ("green", GREEN),
            ("orange", ORANGE),
        ] {
            for (i, parent) in [BACKGROUND, SURFACE].into_iter().enumerate() {
                add(format!("{name} on surface {i}"), color, parent);
            }
        }
        use button::Status as B;
        let statuses = [B::Active, B::Hovered, B::Pressed, B::Disabled];
        type Style = Box<dyn Fn(&Theme, B) -> button::Style>;
        // Each button style with the surfaces it sits on.
        let buttons: Vec<(&str, Style, Vec<Color>)> = vec![
            ("row", Box::new(row_button), vec![BACKGROUND]),
            (
                "selected row",
                Box::new(row_button_selected),
                vec![BACKGROUND],
            ),
            ("chip on", Box::new(chip(true)), vec![SURFACE]),
            ("chip off", Box::new(chip(false)), vec![SURFACE]),
            ("text", Box::new(text_button), vec![BACKGROUND, SURFACE]),
            ("card", Box::new(card_button), vec![SURFACE]),
            ("accent", Box::new(accent_button), vec![BACKGROUND, SURFACE]),
            ("stop", Box::new(stop_pill), vec![BACKGROUND, SURFACE]),
            ("segment on", Box::new(segment(true)), vec![SURFACE]),
            ("segment off", Box::new(segment(false)), vec![SURFACE]),
        ];
        for (name, style, parents) in buttons {
            for parent in parents {
                for status in statuses {
                    // Only an app that can be opened is ever selected.
                    if name == "selected row" && status == B::Disabled {
                        continue;
                    }
                    let style = style(&theme, status);
                    let background = paint(style.background, parent);
                    add(format!("{name} {status:?}"), style.text_color, background);
                }
            }
        }
        use text_input::Status as I;
        for status in [I::Active, I::Hovered, I::Focused, I::Disabled] {
            for (name, style) in [
                ("search", search_field(&theme, status)),
                ("number", number_field(&theme, status)),
                ("invalid number", number_field_invalid(&theme, status)),
            ] {
                let background = paint(Some(style.background), BACKGROUND);
                add(
                    format!("{name} {status:?} hint"),
                    style.placeholder,
                    background,
                );
                add(format!("{name} {status:?} value"), style.value, background);
            }
        }
        use pick_list::Status as P;
        for status in [P::Active, P::Hovered, P::Opened] {
            let style = picker(&theme, status);
            let background = paint(Some(style.background), BACKGROUND);
            add(format!("picker {status:?}"), style.text_color, background);
            add(
                format!("picker {status:?} hint"),
                style.placeholder_color,
                background,
            );
            add(
                format!("picker {status:?} handle"),
                style.handle_color,
                background,
            );
        }
        let menu = picker_menu(&theme);
        add(
            "menu".into(),
            menu.text_color,
            paint(Some(menu.background), BACKGROUND),
        );
        add(
            "menu selected".into(),
            menu.selected_text_color,
            paint(Some(menu.selected_background), BACKGROUND),
        );
        for (name, tint) in [("orange", ORANGE), ("red", RED)] {
            let style = banner(tint)(&theme);
            let background = paint(style.background, BACKGROUND);
            add(
                format!("{name} banner"),
                style.text_color.unwrap_or(TEXT),
                background,
            );
            // The banner's Dismiss button, which is never disabled.
            for status in [B::Active, B::Hovered, B::Pressed] {
                let dismiss = text_button(&theme, status);
                add(
                    format!("{name} banner button {status:?}"),
                    dismiss.text_color,
                    paint(dismiss.background, background),
                );
            }
        }
        // The update banner: its text, its Dismiss and Cancel, and its button.
        let update = paint(banner(ACCENT_TEXT)(&theme).background, BACKGROUND);
        add(
            "update banner".into(),
            banner(ACCENT_TEXT)(&theme).text_color.unwrap_or(TEXT),
            update,
        );
        for status in statuses {
            let primary = accent_button(&theme, status);
            add(
                format!("update banner action {status:?}"),
                primary.text_color,
                paint(primary.background, update),
            );
            if status != B::Disabled {
                let quiet = text_button(&theme, status);
                add(
                    format!("update banner button {status:?}"),
                    quiet.text_color,
                    paint(quiet.background, update),
                );
            }
        }
        for dim in [false, true] {
            let tile = letter_tile(dim)(&theme);
            add(
                format!("letter tile dim={dim}"),
                tile.text_color.unwrap_or(TEXT),
                paint(tile.background, BACKGROUND),
            );
        }
        pairs
    }

    #[test]
    fn every_informative_text_reaches_4_5_to_1() {
        let low: Vec<String> = pairs()
            .into_iter()
            .filter(|(_, text, background)| ratio(*text, *background) < 4.5)
            .map(|(name, text, background)| format!("{name}: {:.2}", ratio(text, background)))
            .collect();
        assert!(low.is_empty(), "{low:#?}");
    }

    /// A disabled row must not look like an enabled one.
    #[test]
    fn disabled_rows_keep_their_own_colour() {
        let theme = theme();
        let enabled = row_button(&theme, button::Status::Active).text_color;
        let disabled = row_button(&theme, button::Status::Disabled).text_color;
        assert!(ratio(enabled, disabled) > 2.0);
    }
}
