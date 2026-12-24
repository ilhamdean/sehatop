//! Fitting text into columns. Widths are display cells, not bytes or characters.

use ratatui::text::Span;

pub fn width(text: &str) -> usize {
    Span::raw(text).width()
}

fn char_width(c: char) -> usize {
    width(c.encode_utf8(&mut [0; 4]))
}

/// The text with a full stop, unless it ends in another way. The words of a command may be a question
/// or cut off.
pub fn sentence(text: &str) -> String {
    let stop = if text.ends_with(['.', '?', '!', '…']) { "" } else { "." };
    format!("{text}{stop}")
}

/// The text itself, or its beginning with "…" when it is wider than `max` cells.
pub fn fit(text: &str, max: usize) -> String {
    if width(text) <= max {
        return text.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let (head, _) = split_at_width(text, max - 1);
    format!("{}…", head.trim_end())
}

fn split_at_width(text: &str, max: usize) -> (&str, &str) {
    let mut used = 0;
    for (i, c) in text.char_indices() {
        used += char_width(c);
        if used > max {
            return text.split_at(i);
        }
    }
    (text, "")
}

/// A path in at most `max` cells. The middle gives way: the last two folders say which project it is
/// and what is in it, and the beginning says where to look.
pub fn fit_path(path: &str, max: usize) -> String {
    if width(path) <= max {
        return path.to_string();
    }
    let parts: Vec<&str> = path.split('/').collect();
    let (start, end) = parts.split_at(parts.len().saturating_sub(2));
    let end = end.join("/");
    let mut head = String::new();
    for part in start {
        if width(&head) + width(part) + width("/…/") + width(&end) > max {
            break;
        }
        head += part;
        head.push('/');
    }
    let short = format!("{head}…/{end}");
    if width(&short) <= max {
        return short;
    }
    // Two long names. Of the first one its beginning says the most, of the last one its end.
    let tail = match end.rfind('/') {
        Some(slash) if width(&end[slash..]) <= max / 2 => &end[slash..],
        _ => end_of_width(&end, max / 2),
    };
    let (front, _) = split_at_width(&end, max.saturating_sub(1 + width(tail)));
    format!("{front}…{tail}")
}

/// The last `max` cells of a text.
fn end_of_width(text: &str, max: usize) -> &str {
    let mut from = text.len();
    for (i, _) in text.char_indices().rev() {
        if width(&text[i..]) > max {
            break;
        }
        from = i;
    }
    &text[from..]
}

/// Break text into lines of at most `max` cells. Nothing is lost: a word that is longer than a
/// line (a path in a command) continues on the next one, and repeated spaces are kept. There is
/// always at least one line.
pub fn wrap(text: &str, max: usize) -> Vec<String> {
    let max = max.max(1);
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        for (i, word) in paragraph.split(' ').enumerate() {
            if i > 0 && width(&line) + 1 + width(word) <= max {
                line.push(' ');
                line.push_str(word);
                continue;
            }
            if i > 0 {
                lines.push(std::mem::take(&mut line));
            }
            let mut rest = word;
            while width(rest) > max {
                // A single character wider than the line would never fit; take it anyway.
                let cut = match split_at_width(rest, max).0.len() {
                    0 => rest.chars().next().map_or(rest.len(), char::len_utf8),
                    fits => fits,
                };
                lines.push(rest[..cut].to_string());
                rest = &rest[cut..];
            }
            line = rest.to_string();
        }
        lines.push(line);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Like `wrap`, but when the text needs more than one line, every sentence starts a new one.
pub fn sentences(text: &str, max: usize) -> Vec<String> {
    if width(text) <= max && !text.contains('\n') {
        return if text.is_empty() { Vec::new() } else { vec![text.to_string()] };
    }
    let mut lines = Vec::new();
    let mut rest = text;
    while let Some(end) = rest.find(". ") {
        lines.extend(wrap(&rest[..=end], max));
        rest = rest[end + 1..].trim_start();
    }
    lines.extend(wrap(rest, max));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_text_is_shortened_by_display_width() {
        assert_eq!(fit("95°C", 4), "95°C");
        assert_eq!(fit("Rust build output", 8), "Rust bu…");
        assert_eq!(fit("Rust build output", 6), "Rust…");
        assert_eq!(fit("abc", 1), "…");
        assert_eq!(fit("abc", 0), "");
        // Wide characters take two cells each.
        assert_eq!(fit("日本語", 5), "日本…");
        assert_eq!(fit("日本語", 4), "日…");
    }

    #[test]
    fn a_long_path_keeps_its_project_and_its_last_folder() {
        let path = "~/code/clients/north/web-shop/node_modules";
        assert_eq!(fit_path(path, 42), path);
        assert_eq!(fit_path(path, 41), "~/code/clients/…/web-shop/node_modules");
        assert_eq!(fit_path(path, 37), "~/code/…/web-shop/node_modules");
        assert_eq!(fit_path(path, 23), "…/web-shop/node_modules");
        // Then the name of the project gives way, and never the kind of folder.
        assert_eq!(fit_path("~/a-project-with-a-long-name/target", 20), "a-project-wi…/target");
        // One long name, such as a file in Downloads.
        assert_eq!(fit_path("~/Downloads/a-system-image-for-laptops.iso", 24), "Downloads/a…-laptops.iso");
        for max in 0..45 {
            for path in [path, "/srv/日本語日本語/target", "name-without-any-folder"] {
                assert!(width(&fit_path(path, max)) <= max.max(1), "{max} {path}");
            }
        }
    }

    #[test]
    fn wrapping_loses_nothing() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("sudo rm /a/very/long/path", 8), ["sudo rm", "/a/very/", "long/pat", "h"]);
        assert_eq!(wrap("grep 'a  b' x", 40), ["grep 'a  b' x"]);
        assert_eq!(wrap("first\nsecond", 40), ["first", "second"]);
        assert_eq!(wrap("日本", 1), ["日", "本", ""]);
        assert_eq!(wrap("", 9), [""]);
    }

    #[test]
    fn sentences_start_on_their_own_line_when_they_do_not_fit() {
        assert_eq!(sentences("One. Two.", 20), ["One. Two."]);
        assert_eq!(
            sentences("It gets hot. Builds take longer.", 20),
            ["It gets hot.", "Builds take longer."]
        );
        assert_eq!(sentences("Writes 3.5 GB to the disk", 14), ["Writes 3.5 GB", "to the disk"]);
        assert!(sentences("", 20).is_empty());
    }
}
