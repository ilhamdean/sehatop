//! Keeps the screen and the keyboard as bright as they are while the power profile changes.
//! system76-power darkens both for Balanced and for Battery, and no profile makes them bright again.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::lang::Lang;
use crate::util;

/// The only tool that does this.
const DARKENS: &str = "system76-power";
/// logind lets the user who sits at the laptop do this without root. After it come the kind of the
/// light, its name and its value.
const SET: [&str; 7] = [
    "busctl",
    "call",
    "org.freedesktop.login1",
    "/org/freedesktop/login1/session/auto",
    "org.freedesktop.login1.Session",
    "SetBrightness",
    "ssu",
];
/// It answers at once, or something is wrong with it.
const SET_TIMEOUT: Duration = Duration::from_secs(5);

const SCREEN: &str = "backlight";
const KEYBOARD: &str = "leds";

/// The lights of the laptop, and the command that sets one of them.
pub struct Lights {
    sys: PathBuf,
    set: Vec<String>,
}

struct Light {
    kind: &'static str,
    name: String,
    file: PathBuf,
    value: u32,
}

impl Lights {
    pub fn of_this_laptop() -> Lights {
        Lights::new("/sys", &SET)
    }

    pub(crate) fn new(sys: impl Into<PathBuf>, set: &[&str]) -> Lights {
        Lights { sys: sys.into(), set: set.iter().map(|word| word.to_string()).collect() }
    }

    /// Run these commands with `run`, and set back what they made darker, whether they worked or not.
    /// Also returns a sentence for the user when something stays dark.
    pub fn keep<'a, T>(
        &self,
        mut commands: impl Iterator<Item = &'a Vec<String>>,
        lang: Lang,
        run: impl FnOnce() -> T,
    ) -> (T, Option<&'static str>) {
        let before = if commands.any(|command| darkens(command)) { self.read() } else { Vec::new() };
        let result = run();
        // Brighter can only be the user, who pressed a key in the meantime.
        let is_darker = |light: &Light| value(&light.file).is_some_and(|now| now < light.value);
        let darker: Vec<Light> = before.into_iter().filter(is_darker).collect();
        let dark: Vec<&str> =
            darker.iter().filter(|light| !self.set_back(light)).map(|light| light.kind).collect();
        let note = match dark.contains(&SCREEN) {
            true => Some(lang.t("The screen may be darker now.", "Layar mungkin jadi lebih redup.")),
            false if dark.is_empty() => None,
            false => Some(
                lang.t("The keyboard light may be darker now.", "Lampu keyboard mungkin jadi lebih redup."),
            ),
        };
        (result, note)
    }

    fn read(&self) -> Vec<Light> {
        let of_kind = |kind| {
            let lights = std::fs::read_dir(self.sys.join("class").join(kind)).into_iter().flatten().flatten();
            lights.filter_map(move |entry| {
                let name = entry.file_name().into_string().ok()?;
                let file = entry.path().join("brightness");
                Some(Light { kind, name, value: value(&file)?, file })
            })
        };
        // The other small lights are for Caps Lock, the network and so on.
        let keyboards = of_kind(KEYBOARD).filter(|light| light.name.contains("kbd_backlight"));
        of_kind(SCREEN).chain(keyboards).collect()
    }

    fn set_back(&self, light: &Light) -> bool {
        let value = light.value.to_string();
        let mut words: Vec<&str> = self.set.iter().map(String::as_str).collect();
        words.extend([light.kind, &light.name, &value]);
        util::attempt(&words, SET_TIMEOUT).is_ok()
    }
}

fn darkens(command: &[String]) -> bool {
    command.first().is_some_and(|program| Path::new(program).file_name().is_some_and(|name| name == DARKENS))
}

fn value(file: &Path) -> Option<u32> {
    util::read(file)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logind_gets_the_light_and_its_value() {
        let lights = Lights::of_this_laptop();
        assert_eq!(lights.sys, Path::new("/sys"));
        let command = "busctl call org.freedesktop.login1 /org/freedesktop/login1/session/auto \
                       org.freedesktop.login1.Session SetBrightness ssu";
        assert_eq!(lights.set.join(" "), command);
    }

    #[test]
    fn only_the_program_that_does_it_counts() {
        let command = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<_>>();
        assert!(darkens(&command(&["system76-power", "profile", "balanced"])));
        assert!(!darkens(&command(&["powerprofilesctl", "set", "balanced"])));
        assert!(!darkens(&command(&["asusctl", "profile", "set", "-a", "Balanced"])));
        assert!(!darkens(&[]));
    }
}
