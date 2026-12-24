//! Colours. Accents are the terminal's own, so the app follows the user's theme. Greys are mixed
//! between the terminal's real background and foreground when both are known; otherwise the
//! terminal's "dim" and "reverse" do the same job.

use std::time::Duration;

use ratatui::style::{Color, Modifier, Style};

use super::message::Tone;

/// How far a grey sits between background (0) and foreground (1).
const MUTED: f64 = 0.66;
const REST: f64 = 0.20;
/// The pane beside a list.
const SURFACE: f64 = 0.055;
/// The selected line where the keys act, and on the other side.
const SELECTED: f64 = 0.13;
const QUIET: f64 = 0.07;
/// The pane is lighter, so a selection on it needs a little more.
const ON_PANE: f64 = 0.04;
/// How much of a colour is mixed into the background of a result.
const TINT: f64 = 0.16;
/// What is left of a page behind a dialog.
const BEHIND: f64 = 0.35;

/// Local terminals answer within a few milliseconds; over a slow connection greys fall back.
const ASK_TIMEOUT: Duration = Duration::from_millis(200);

type Rgb = (u8, u8, u8);

/// Only for the tint behind a result: the terminal's own colours can't be mixed, because nobody knows
/// their values.
const GREEN: Rgb = (64, 160, 64);
const YELLOW: Rgb = (190, 150, 30);
const RED: Rgb = (200, 60, 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    accents: bool,
    /// Background and foreground of the terminal, when greys can be mixed from them.
    base: Option<(Rgb, Rgb)>,
    /// The console without a desktop, see `console_sign`.
    pub console: bool,
}

/// The usual fonts of the Linux console don't have these signs and show the same block for all of
/// them, so what is good would look like what was not checked. They do have the ones on the right.
pub fn console_sign(sign: &str) -> Option<&'static str> {
    Some(match sign {
        "✓" => "+",
        "○" => "o",
        "□" => "-",
        "▌" => "│",
        "▁" | "▂" | "▃" | "▄" => "░",
        "▅" | "▆" | "▇" => "█",
        _ => return None,
    })
}

impl Theme {
    /// Only the terminal's own colours, no mixed greys.
    pub const PLAIN: Theme = Theme { accents: true, base: None, console: false };
    /// `NO_COLOR`: weight and reverse only.
    pub const COLOURLESS: Theme = Theme { accents: false, base: None, console: false };

    #[cfg(test)]
    pub const fn mixed(background: Rgb, foreground: Rgb) -> Theme {
        Theme { base: Some((background, foreground)), ..Theme::PLAIN }
    }

    /// Ask the terminal. Call this once, before the app takes over the screen.
    pub fn detect() -> Theme {
        let console = std::env::var_os("TERM").is_some_and(|term| term == "linux");
        if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
            return Theme { console, ..Theme::COLOURLESS };
        }
        let truecolor = matches!(std::env::var("COLORTERM").as_deref(), Ok("truecolor" | "24bit"));
        Theme { base: if truecolor { ask_terminal() } else { None }, console, ..Theme::PLAIN }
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

    /// Without colours a shape has to say what a colour says otherwise.
    pub fn coloured(self) -> bool {
        self.accents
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

    /// Background of the selected line, brighter where the keys act. `None` means that there are
    /// no greys to mix.
    pub fn selection(self, focused: bool, on_pane: bool) -> Option<Color> {
        let share = if focused { SELECTED } else { QUIET };
        self.mixed_grey(share + if on_pane { ON_PANE } else { 0.0 })
    }

    /// Background of the pane beside a list.
    pub fn surface(self) -> Option<Color> {
        self.mixed_grey(SURFACE)
    }

    /// Background of the line that tells a result.
    pub fn strip(self, tone: Tone) -> Option<Color> {
        let (bg, _) = self.base?;
        match tone {
            Tone::Plain => self.mixed_grey(QUIET),
            Tone::Good => Some(rgb(mix(bg, GREEN, TINT))),
            Tone::Partly => Some(rgb(mix(bg, YELLOW, TINT))),
            Tone::Bad => Some(rgb(mix(bg, RED, TINT))),
        }
    }

    /// What a colour looks like behind a dialog. Accents turn grey like everything else: a terminal
    /// that shows dim colours like any other would leave them as the brightest thing on the screen.
    pub fn behind(self, colour: Color) -> Style {
        match (colour, self.base) {
            (Color::Rgb(..), Some(_)) => Style::new().fg(self.faded(colour)),
            (_, Some((bg, fg))) => Style::new().fg(rgb(mix(bg, fg, BEHIND))),
            _ => Style::new().add_modifier(Modifier::DIM),
        }
    }

    /// The same for a background: most of it goes, so only the dialog stands out.
    pub fn faded(self, colour: Color) -> Color {
        match (colour, self.base) {
            (Color::Rgb(r, g, b), Some((bg, _))) => rgb(mix(bg, (r, g, b), BEHIND)),
            _ => Color::Reset,
        }
    }

    fn mixed_grey(self, share: f64) -> Option<Color> {
        self.base.map(|(bg, fg)| rgb(mix(bg, fg, share)))
    }

    fn accent(self, colour: Color) -> Style {
        if self.accents { Style::new().fg(colour) } else { Style::new() }
    }

    fn grey(self, share: f64) -> Style {
        match self.mixed_grey(share) {
            Some(grey) => Style::new().fg(grey),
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
        assert_eq!(DARK.surface(), Some(Color::Rgb(0x28, 0x28, 0x39)));
        assert_eq!(DARK.selection(true, false), Some(Color::Rgb(0x35, 0x36, 0x48)));
        // The same shares work on a light terminal, where the greys must be darker than the page.
        let light = Theme::mixed((250, 250, 250), (43, 43, 43));
        assert_eq!(light.selection(true, false), Some(Color::Rgb(223, 223, 223)));
    }

    #[test]
    fn every_background_can_be_told_from_the_one_below_it() {
        let light = Theme::mixed((250, 250, 250), (43, 43, 43));
        for theme in [DARK, light] {
            let distance = |colour: Option<Color>| match (colour, theme.base) {
                (Some(Color::Rgb(r, _, _)), Some((bg, _))) => r.abs_diff(bg.0),
                _ => panic!("no mixed colour"),
            };
            let page = [theme.selection(false, false), theme.selection(true, false)].map(distance);
            let pane = [theme.surface(), theme.selection(false, true), theme.selection(true, true)];
            let pane = pane.map(distance);
            assert!(page[0] >= 10 && page[1] >= page[0] + 9, "{page:?}");
            assert!(pane[0] >= 9 && pane[1] >= pane[0] + 9 && pane[2] >= pane[1] + 9, "{pane:?}");
        }
    }

    #[test]
    fn unknown_terminals_get_dim_and_reverse() {
        assert_eq!(Theme::PLAIN.muted(), Style::new().add_modifier(Modifier::DIM));
        assert_eq!((Theme::PLAIN.selection(true, false), Theme::PLAIN.surface()), (None, None));
        assert_eq!(Theme::PLAIN.strip(Tone::Good), None);
        assert_ne!(Theme::PLAIN.used(), Theme::PLAIN.rest());
    }

    #[test]
    fn no_color_means_no_colours_anywhere() {
        let t = Theme::COLOURLESS;
        for style in [t.blue(), t.green(), t.yellow(), t.red(), t.muted(), t.rest(), t.button(), t.used()] {
            assert_eq!((style.fg, style.bg), (None, None));
        }
        let tones = [Tone::Plain, Tone::Good, Tone::Bad].map(|tone| t.strip(tone));
        assert_eq!((t.selection(true, true), t.surface(), tones), (None, None, [None; 3]));
    }

    #[test]
    fn the_page_behind_a_dialog_fades() {
        assert_eq!(DARK.behind(Color::Reset).fg, Some(Color::Rgb(0x5b, 0x5e, 0x73)));
        assert_eq!(DARK.behind(Color::Blue), DARK.behind(Color::Reset), "no accent stands out");
        for theme in [Theme::PLAIN, Theme::COLOURLESS] {
            assert_eq!(theme.behind(Color::Yellow), Style::new().add_modifier(Modifier::DIM));
        }
        assert_eq!(DARK.faded(Color::Rgb(0x28, 0x28, 0x39)), Color::Rgb(0x22, 0x22, 0x32));
        assert_eq!(DARK.faded(Color::Reset), Color::Reset);
    }
}
