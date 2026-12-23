//! Colours. Accents are the terminal's own, so the app follows the user's theme. Greys are mixed
//! between the terminal's real background and foreground when both are known; otherwise the
//! terminal's "dim" and "reverse" do the same job.

use std::time::Duration;

use ratatui::style::{Color, Modifier, Style};

/// How far a grey sits between background (0) and foreground (1).
const MUTED: f64 = 0.66;
const REST: f64 = 0.18;
const SELECTED: f64 = 0.11;
/// What is left of a page behind a dialog.
const BEHIND: f64 = 0.35;

/// Local terminals answer within a few milliseconds; over a slow connection greys fall back.
const ASK_TIMEOUT: Duration = Duration::from_millis(200);

type Rgb = (u8, u8, u8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    accents: bool,
    /// Background and foreground of the terminal, when greys can be mixed from them.
    base: Option<(Rgb, Rgb)>,
}

impl Theme {
    /// Only the terminal's own colours, no mixed greys.
    pub const PLAIN: Theme = Theme { accents: true, base: None };
    /// `NO_COLOR`: weight and reverse only.
    pub const COLOURLESS: Theme = Theme { accents: false, base: None };

    #[cfg(test)]
    pub const fn mixed(background: Rgb, foreground: Rgb) -> Theme {
        Theme { accents: true, base: Some((background, foreground)) }
    }

    /// Ask the terminal. Call this once, before the app takes over the screen.
    pub fn detect() -> Theme {
        if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
            return Theme::COLOURLESS;
        }
        let truecolor = matches!(std::env::var("COLORTERM").as_deref(), Ok("truecolor" | "24bit"));
        Theme { base: if truecolor { ask_terminal() } else { None }, ..Theme::PLAIN }
    }

    /// Text that supports other text.
    pub fn muted(self) -> Style {
        self.grey(MUTED)
    }

    /// The empty part of a meter, and the line under a chart.
    pub fn rest(self) -> Style {
        self.grey(REST)
    }

    /// One cell of the empty part of a bar. Without colour only its shape tells it from the filled
    /// part, because many terminals show dim text like any other.
    pub fn rest_cell(self) -> &'static str {
        if self.accents { "━" } else { "─" }
    }

    /// One cell of what a cleaning would free.
    pub fn freed_cell(self) -> &'static str {
        if self.accents { "━" } else { "═" }
    }

    /// The used part of the disk bar. Without mixed greys it must still differ from `rest`.
    pub fn used(self) -> Style {
        if self.base.is_some() { self.muted() } else { Style::new() }
    }

    pub fn blue(self) -> Style {
        self.accent(Color::Blue)
    }

    pub fn green(self) -> Style {
        self.accent(Color::Green)
    }

    pub fn yellow(self) -> Style {
        self.accent(Color::Yellow)
    }

    pub fn red(self) -> Style {
        self.accent(Color::Red)
    }

    /// The same accent, less loud.
    pub fn quiet(self, accent: Style) -> Style {
        accent.add_modifier(Modifier::DIM)
    }

    /// The chosen button. Reversed blue takes the terminal's background as text colour, so it is
    /// exactly as readable as blue text is on this theme, light or dark.
    pub fn button(self) -> Style {
        self.blue().add_modifier(Modifier::REVERSED | Modifier::BOLD)
    }

    /// Background of the selected line; `None` means "reverse the line".
    pub fn selection(self) -> Option<Color> {
        self.base.map(|(bg, fg)| rgb(mix(bg, fg, SELECTED)))
    }

    /// What a cell looks like behind a dialog.
    pub fn behind(self, colour: Color) -> Style {
        match (colour, self.base) {
            (Color::Rgb(r, g, b), Some((bg, _))) => Style::new().fg(rgb(mix(bg, (r, g, b), BEHIND))),
            (Color::Reset, Some((bg, fg))) => Style::new().fg(rgb(mix(bg, fg, BEHIND))),
            _ => Style::new().fg(colour).add_modifier(Modifier::DIM),
        }
    }

    fn accent(self, colour: Color) -> Style {
        if self.accents { Style::new().fg(colour) } else { Style::new() }
    }

    fn grey(self, share: f64) -> Style {
        match self.base {
            Some((bg, fg)) => Style::new().fg(rgb(mix(bg, fg, share))),
            None => Style::new().add_modifier(Modifier::DIM),
        }
    }
}

fn ask_terminal() -> Option<(Rgb, Rgb)> {
    let mut options = terminal_colorsaurus::QueryOptions::default();
    options.timeout = ASK_TIMEOUT;
    let palette = terminal_colorsaurus::color_palette(options).ok()?;
    Some((palette.background.scale_to_8bit(), palette.foreground.scale_to_8bit()))
}

fn rgb((r, g, b): Rgb) -> Color {
    Color::Rgb(r, g, b)
}

fn mix(from: Rgb, to: Rgb, share: f64) -> Rgb {
    let one = |a: u8, b: u8| (f64::from(a) + (f64::from(b) - f64::from(a)) * share).round() as u8;
    (one(from.0, to.0), one(from.1, to.1), one(from.2, to.2))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DARK: Theme = Theme::mixed((0x1e, 0x1e, 0x2e), (0xcd, 0xd6, 0xf4));

    #[test]
    fn greys_sit_between_background_and_foreground() {
        assert_eq!(DARK.muted(), Style::new().fg(Color::Rgb(0x92, 0x97, 0xb1)));
        assert_eq!(DARK.selection(), Some(Color::Rgb(0x31, 0x32, 0x44)));
        // The same shares work on a light terminal, where the greys must be darker than the page.
        let light = Theme::mixed((250, 250, 250), (43, 43, 43));
        assert_eq!(light.selection(), Some(Color::Rgb(227, 227, 227)));
    }

    #[test]
    fn unknown_terminals_get_dim_and_reverse() {
        assert_eq!(Theme::PLAIN.muted(), Style::new().add_modifier(Modifier::DIM));
        assert_eq!(Theme::PLAIN.selection(), None);
        assert_ne!(Theme::PLAIN.used(), Theme::PLAIN.rest());
    }

    #[test]
    fn no_color_means_no_colours_anywhere() {
        let t = Theme::COLOURLESS;
        for style in [t.blue(), t.green(), t.yellow(), t.red(), t.muted(), t.rest(), t.button(), t.used()] {
            assert_eq!((style.fg, style.bg), (None, None));
        }
        assert_eq!(t.selection(), None);
    }

    #[test]
    fn the_page_behind_a_dialog_fades() {
        assert_eq!(DARK.behind(Color::Reset).fg, Some(Color::Rgb(0x5b, 0x5e, 0x73)));
        assert_eq!(DARK.behind(Color::Blue), Style::new().fg(Color::Blue).add_modifier(Modifier::DIM));
    }
}
