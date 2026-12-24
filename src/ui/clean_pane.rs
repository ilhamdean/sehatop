//! Everything about one line of the Clean up page: what it is, what will be deleted or run, and what
//! that means for the disk. In a wide window it stands beside the list, in a narrow one it is a page
//! of its own.

use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use super::canvas::{Canvas, TEXT_WIDTH};
use super::cleanup::{Line, NAME, State};
use super::drawn::Click;
use super::scroll::{At, List};
use super::text::{fit_path, width, wrap};
use crate::clean::{Folder, Job, Work};
use crate::lang::Lang;
use crate::model::Space;
use crate::util::tilde;

/// First row under the title.
const TOP: u16 = 1;
/// The disk at the bottom: a blank row, its title, the bar and the numbers.
const DISK: u16 = 4;
/// In less rows than this the text needs all of them. Nothing but the height counts, so the disk
/// doesn't come and go from line to line.
const TALL: u16 = 14;
/// Between the columns of the folders.
const GAP: u16 = 3;

/// How the details of the selected line are shown.
#[derive(Debug, Clone, PartialEq)]
pub struct Details {
    /// How far they are scrolled.
    pub at: At,
    /// Every folder has its row, also when that takes more room than there is.
    pub all: bool,
}

impl Default for Details {
    fn default() -> Details {
        Details { at: At::top(), all: false }
    }
}

enum Row<'a> {
    Blank,
    Title(&'static str),
    /// The first line of what went wrong has the mark.
    Trouble(bool, String),
    Text(String),
    Command(String),
    Folder(&'a Folder),
    /// So many folders without a row of their own, and their size together.
    Smaller(usize, u64),
}

/// The rows below the title. `space` is the room for them, when what doesn't fit has to be summed up.
fn rows(line: &Line, lang: Lang, room: u16, space: Option<usize>) -> Vec<Row<'_>> {
    let text = |text: &str| wrap(text, room.min(TEXT_WIDTH).into()).into_iter();
    let mut rows = Vec::new();
    if let State::Failed(why) = &line.state {
        let lines = wrap(why, usize::from(room.min(TEXT_WIDTH)).saturating_sub(2)).into_iter();
        rows.extend(lines.enumerate().map(|(i, text)| Row::Trouble(i == 0, text)));
        rows.push(Row::Blank);
    }
    rows.extend(text(&line.item.about).map(Row::Text));
    // What was cleaned is gone, so there is nothing more to say about it.
    if line.state == State::Done || line.item.size == Some(0) {
        return rows;
    }
    match &line.item.job {
        Some(Job { work: Work::Delete(_), .. }) => {
            rows.extend([Row::Blank, Row::Title(lang.t("What this deletes", "Yang dihapus"))]);
            if line.item.size.is_none() {
                rows.push(Row::Text(lang.t("measuring…", "menghitung…").into()));
            }
        }
        Some(job) => {
            rows.extend([Row::Blank, Row::Title(lang.t("What this runs", "Perintah yang dijalankan"))]);
            rows.extend(text(&job.shown).map(Row::Command));
            if matches!(job.work, Work::Terminal(_)) {
                let password = lang.t("It asks for your password.", "Nanti diminta kata sandi.");
                rows.extend(text(password).map(Row::Text));
            }
            return rows;
        }
        None if line.item.folders.is_empty() => return rows,
        None => rows.extend([Row::Blank, Row::Title(lang.t("What takes the room", "Yang makan tempat"))]),
    }
    let folders = &line.item.folders[..];
    let left = space.map_or(usize::MAX, |space| space.saturating_sub(rows.len()));
    // The biggest one is always named.
    let named = if folders.len() <= left { folders.len() } else { left.saturating_sub(1).max(1) };
    let (named, smaller) = folders.split_at(named);
    rows.extend(named.iter().map(Row::Folder));
    if !smaller.is_empty() {
        rows.push(Row::Smaller(smaller.len(), smaller.iter().map(|folder| folder.size).sum()));
    }
    rows
}

/// Rows for the text, above the disk.
fn space(height: u16) -> usize {
    height.saturating_sub(TOP + if height < TALL { 0 } else { DISK }).into()
}

/// All rows of a line in this part of the window, for moving through them.
pub fn list(line: &Line, lang: Lang, area: Rect) -> List {
    List::text(space(area.height), rows(line, lang, area.width, None).len())
}

/// `alone` means that there is no list beside it.
pub fn draw(c: &mut Canvas, line: &Line, details: &Details, alone: bool) {
    title(c, line, alone);
    let lang = c.lang;
    let space = space(c.height());
    let rows = rows(line, lang, c.width(), (!details.all).then_some(space));
    let list = List::text(space, rows.len());
    let columns = Columns::new(&line.item.folders, lang);
    let (muted, plain, right) = (c.theme.muted(), Style::new(), c.width());
    for (y, row) in (TOP..).zip(rows.iter().skip(list.first(details.at)).take(list.height())) {
        match row {
            Row::Blank => {}
            Row::Title(text) => c.title(y, text),
            Row::Trouble(first, text) => {
                let red = c.theme.red();
                c.put(0, y, if *first { "✗" } else { "" }, red.add_modifier(Modifier::BOLD));
                c.put(2, y, text, red);
            }
            Row::Text(text) => drop(c.put(0, y, text, muted)),
            Row::Command(text) => drop(c.put(0, y, text, plain)),
            Row::Folder(folder) => columns.draw(c, y, folder),
            Row::Smaller(count, size) => {
                let text = match count {
                    1 => lang.t("1 smaller one", "1 lagi yang lebih kecil").to_string(),
                    n => lang.t(format!("{n} smaller ones"), format!("{n} lagi yang lebih kecil")),
                };
                let end = c.put(0, y, &text, plain);
                c.put_right(right, y, &lang.size(*size), muted);
                // The same as its key: go in and read all of them.
                c.click(0, y, end, Click::Key(KeyCode::Right));
            }
        }
    }
    c.more(0, TOP + list.height() as u16, list.below(details.at));
}

/// Beside the list the name is enough; a page of its own also has the box.
fn title(c: &mut Canvas, line: &Line, alone: bool) {
    let lang = c.lang;
    let (theme, bold) = (c.theme, Modifier::BOLD);
    let (value, style) = match (&line.state, line.item.size) {
        (State::Cleaning, _) => (lang.t("cleaning…", "diproses…").into(), theme.blue()),
        (State::Done, size) => {
            let size = lang.size(size.unwrap_or(0));
            (lang.t(format!("{size} freed"), format!("{size} dikosongkan")), theme.green().add_modifier(bold))
        }
        (_, None) => (lang.t("measuring…", "menghitung…").into(), theme.muted()),
        (_, Some(0)) => (lang.t("empty", "kosong").into(), theme.muted()),
        (_, Some(size)) => {
            let style = if line.chosen() { theme.green() } else { Style::new() };
            (lang.size(size), style.add_modifier(bold))
        }
    };
    let (mark, mark_style) = match line.state {
        // The ✗ stands before the reason, right below. Here the box says that Space ticks it again.
        State::Failed(_) if !line.ticked => ("□", theme.muted()),
        _ => line.mark(c),
    };
    let x = if alone && !mark.is_empty() { NAME } else { 0 };
    if x > 0 {
        c.put(0, 0, mark, mark_style);
    }
    let end = c.put_right(c.width(), 0, &value, style).saturating_sub(2);
    c.put_fit(x, 0, &line.item.name, end, Style::new().add_modifier(bold));
}

/// Where the days and the sizes end, so that every folder has them in the same column.
struct Columns {
    /// Widths of the longest ones.
    days: u16,
    size: u16,
}

fn days(folder: &Folder, lang: Lang) -> String {
    folder.days.map_or(String::new(), |days| {
        let number = lang.num(days.into(), 0);
        lang.t(format!("{number} days"), format!("{number} hari"))
    })
}

impl Columns {
    fn new(folders: &[Folder], lang: Lang) -> Columns {
        let widest = |text: &dyn Fn(&Folder) -> String| {
            folders.iter().map(|folder| width(&text(folder)) as u16).max().unwrap_or(0)
        };
        Columns { days: widest(&|folder| days(folder, lang)), size: widest(&|folder| lang.size(folder.size)) }
    }

    fn draw(&self, c: &mut Canvas, y: u16, folder: &Folder) {
        let (lang, muted) = (c.lang, c.theme.muted());
        c.put_right(c.width(), y, &lang.size(folder.size), muted);
        let mut end = c.width().saturating_sub(self.size + GAP);
        if self.days > 0 {
            c.put_right(end, y, &days(folder, lang), muted);
            end = end.saturating_sub(self.days + GAP);
        }
        c.put(0, y, &fit_path(&tilde(&folder.path), end.into()), Style::new());
    }
}

/// At the bottom of the pane, where it stays while the text above it scrolls.
pub fn draw_disk(c: &mut Canvas, disk: Space, freed: u64) {
    if c.height() < TALL {
        return;
    }
    let top = c.height() - DISK + 1;
    c.title(top, c.lang.t("Your disk", "Disk kamu"));
    disk_bar(c, top + 1, disk, freed);
}

/// Used, about to be freed, and free, as one thin line with the numbers below.
pub fn disk_bar(c: &mut Canvas, y: u16, disk: Space, freed: u64) {
    let (theme, lang, cells) = (c.theme, c.lang, c.width());
    // Used and free for normal users, the way `df` counts it; reserved blocks belong to neither.
    let all = (disk.used as f64 + disk.free as f64).max(1.0);
    let part = |bytes: u64| (f64::from(cells) * bytes as f64 / all).round() as u16;
    // However little it is, it shows.
    let green = if freed > 0 { part(freed.min(disk.used)).clamp(1, cells) } else { 0 };
    let used = part(disk.used).min(cells).saturating_sub(green);
    c.put_times(0, y, "━", used, theme.used());
    c.put_times(used, y, theme.freed_cell(), green, theme.green());
    c.put_times(used + green, y, theme.rest_cell(), cells - used - green, theme.rest());
    let free = lang.size(disk.free);
    c.put(0, y + 1, &lang.t(format!("{free} free now"), format!("sisa {free}")), theme.muted());
    if freed > 0 {
        let after = lang.size(disk.free.saturating_add(freed));
        let after = lang.t(format!("{after} after cleaning"), format!("jadi {after} setelah dibersihkan"));
        c.put_right(cells, y + 1, &after, theme.green());
    }
}

#[cfg(test)]
mod tests {
    use super::super::app::{App, Event};
    use super::super::fixtures::{
        app, bar, click, footer, item, items, key, keys, more, mouse, page, pane, render,
    };
    use super::super::theme::Theme;
    use super::*;
    use crate::clean::{Item, ScanEvent};
    use crate::lang::Lang::{En, Id};
    use ratatui::crossterm::event::MouseEventKind;

    const WINDOWS: [(u16, u16); 7] =
        [(60, 16), (80, 24), (99, 40), (100, 16), (100, 24), (113, 33), (200, 50)];

    /// This many build folders, the biggest one first.
    fn rust(count: u64) -> Item {
        let folder = |i: u64| Folder {
            path: crate::util::home().join(format!("code/project-{i}/target")),
            size: (count + 1 - i) * 100_000_000,
            days: None,
        };
        let folders: Vec<Folder> = (1..=count).map(folder).collect();
        let work = Work::Delete(folders.iter().map(|folder| folder.path.clone()).collect());
        Item {
            name: "Rust build output".into(),
            about: "Files that Rust makes while building.".into(),
            size: Some(folders.iter().map(|folder| folder.size).sum()),
            job: Some(Job { shown: format!("delete {count} target folders"), work }),
            folders,
            ..item("rust", None, true)
        }
    }

    fn opened(lang: Lang, items: Vec<Item>) -> App {
        let mut a = app(lang);
        key(&mut a, KeyCode::Tab);
        for item in items {
            a.on_event(Event::Scan(ScanEvent::Item(item)));
        }
        a.on_event(Event::Scan(ScanEvent::Done));
        a
    }

    #[test]
    fn the_pane_names_the_biggest_folders_and_adds_up_the_rest() {
        let mut a = opened(En, vec![rust(20)]);
        assert_eq!(
            pane(&mut a, 100, 28).join("\n"),
            "Rust build output                         21.0 GB
Files that Rust makes while building.

What this deletes
~/code/project-1/target                    2.0 GB
~/code/project-2/target                    1.9 GB
~/code/project-3/target                    1.8 GB
~/code/project-4/target                    1.7 GB
~/code/project-5/target                    1.6 GB
~/code/project-6/target                    1.5 GB
~/code/project-7/target                    1.4 GB
~/code/project-8/target                    1.3 GB
~/code/project-9/target                    1.2 GB
~/code/project-10/target                   1.1 GB
~/code/project-11/target                   1.0 GB
9 smaller ones                             4.5 GB

Your disk
━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
109 GB free now             130 GB after cleaning"
        );
        assert!(footer(&mut a, 100, 28).contains("→ read on"));
        // With room for all of them there is nothing to sum up, and nothing more to read.
        let shown = pane(&mut a, 200, 50).join("\n");
        assert!(shown.contains("~/code/project-20/target") && !shown.contains("smaller"), "{shown}");
        assert!(!footer(&mut a, 200, 50).contains('→'));
    }

    #[test]
    fn every_folder_can_be_read_and_the_disk_stays_where_it_is() {
        for lang in [En, Id] {
            for (w, h) in WINDOWS {
                let mut a = opened(lang, vec![rust(40), item("go", Some(5), true)]);
                a.resize(w, h);
                key(&mut a, KeyCode::Right);
                assert!(footer(&mut a, w, h).contains("Esc"));
                let title = lang.t("Your disk", "Disk kamu");
                let disk = |shown: &[String]| shown.iter().position(|row| row == title);
                let first = disk(&pane(&mut a, w, h));
                let (mut seen, mut left) = (String::new(), usize::MAX);
                for _ in 0..50 {
                    let shown = pane(&mut a, w, h);
                    assert_eq!(disk(&shown), first, "{shown:#?}");
                    // Every step says how much is still below, until nothing is.
                    let below = more(&shown).unwrap_or(0);
                    assert!(below + 1 == left || left == usize::MAX || (below, left) == (0, 0), "{shown:#?}");
                    left = below;
                    assert!(shown[0].contains("Rust build output"), "the title stays as well");
                    seen += &(shown.join("\n") + "\n");
                    key(&mut a, KeyCode::Down);
                }
                for i in 1..=40 {
                    assert!(seen.contains(&format!("~/code/project-{i}/target ")), "{w}x{h}: {i}\n{seen}");
                }
                assert!(left == 0 && !seen.contains(lang.t("smaller", "lebih kecil")), "{seen}");
                key(&mut a, KeyCode::Esc);
                assert!(!a.cleanup.in_pane());
                assert!(!footer(&mut a, w, h).contains("Esc"));
            }
        }
    }

    #[test]
    fn a_low_window_keeps_the_folders_and_drops_the_disk() {
        for (w, h, has_disk) in [(60, 16, false), (100, 16, false), (80, 20, true), (100, 24, true)] {
            let mut a = opened(En, vec![rust(20), item("go", Some(5), true)]);
            a.resize(w, h);
            // From line to line the disk doesn't come and go.
            for _ in 0..2 {
                key(&mut a, KeyCode::Right);
                let shown = pane(&mut a, w, h);
                assert_eq!(shown.iter().any(|row| row == "Your disk"), has_disk, "{w}x{h}: {shown:#?}");
                key(&mut a, KeyCode::Left);
                key(&mut a, KeyCode::Down);
            }
            key(&mut a, KeyCode::Home);
            key(&mut a, KeyCode::Right);
            let folders = pane(&mut a, w, h).iter().filter(|row| row.starts_with("~/code")).count();
            assert!(folders >= 4, "{w}x{h}: {folders}");
        }
    }

    #[test]
    fn right_goes_in_and_enter_and_space_do_the_same_there() {
        for (w, h) in WINDOWS {
            for back in [KeyCode::Left, KeyCode::Esc, KeyCode::Char('h')] {
                let mut a = opened(En, vec![rust(20), item("go", Some(5), true)]);
                a.resize(w, h);
                key(&mut a, KeyCode::Char('l'));
                assert!(a.cleanup.in_pane());
                key(&mut a, KeyCode::Char(' '));
                assert_eq!(a.cleanup.chosen().len(), 1);
                key(&mut a, KeyCode::Char(' '));
                key(&mut a, KeyCode::Enter);
                assert!(a.dialog.is_some());
                key(&mut a, KeyCode::Esc);
                assert!(a.dialog.is_none() && a.cleanup.in_pane(), "one step back at a time");
                key(&mut a, back);
                assert!(!a.cleanup.in_pane());
                assert!(page(&mut a, w, h).iter().any(|row| row.contains("sehatop can clean these")));
            }
        }
        // A window that gets wider or narrower keeps what is open.
        let mut a = opened(En, vec![rust(20)]);
        a.resize(80, 24);
        key(&mut a, KeyCode::Right);
        assert!(page(&mut a, 80, 24)[0].starts_with("■  Rust build output"));
        assert!(page(&mut a, 100, 28).iter().any(|row| row == "sehatop can clean these"));
        assert!(page(&mut a, 80, 24)[0].starts_with("■  Rust build output"));
    }

    #[test]
    fn the_wheel_and_a_click_open_the_rest_of_the_folders() {
        let mut a = opened(En, vec![rust(20), item("go", Some(5), true)]);
        let list = page(&mut a, 100, 28);
        assert!(pane(&mut a, 100, 28).iter().any(|row| row.contains("smaller ones")));
        mouse(&mut a, MouseEventKind::ScrollDown, (60, 10));
        let shown = pane(&mut a, 100, 28);
        assert!(!shown.iter().any(|row| row.contains("smaller ones")), "{shown:#?}");
        assert_eq!(page(&mut a, 100, 28), list, "the list has not moved");
        // Another line starts at its top.
        keys(&mut a, KeyCode::Down, 1);
        keys(&mut a, KeyCode::Up, 1);
        let shown = pane(&mut a, 100, 28);
        assert!(shown.iter().any(|row| row.contains("project-1/")), "{shown:#?}");
        click(&mut a, Click::Key(KeyCode::Right));
        assert!(a.cleanup.in_pane());
    }

    #[test]
    fn web_folders_say_how_long_nobody_touched_the_project() {
        for lang in [En, Id] {
            for (w, h) in WINDOWS {
                let mut node = rust(3);
                let days = [41, 187, 1204];
                let names = ["shop", "clients/north/a-gallery-with-a-very-long-name-indeed", "blog"];
                for ((folder, days), name) in node.folders.iter_mut().zip(days).zip(names) {
                    folder.path = crate::util::home().join(format!("code/{name}/node_modules"));
                    (folder.days, folder.size) = (Some(days), 98_700_000);
                }
                let mut a = opened(lang, vec![node]);
                a.resize(w, h);
                key(&mut a, KeyCode::Right);
                let shown = pane(&mut a, w, h);
                let rows: Vec<&String> = shown.iter().filter(|row| row.contains("node_modules")).collect();
                let days =
                    lang.t(["41 days", "187 days", "1,204 days"], ["41 hari", "187 hari", "1.204 hari"]);
                assert_eq!(rows.len(), 3, "{shown:#?}");
                for (row, days) in rows.iter().zip(days) {
                    let size = lang.t("98.7 MB", "98,7 MB");
                    let path = row.strip_suffix(&format!("{days}   {size}")).expect(row);
                    assert!(path.ends_with("   ") && path.trim_end().ends_with("/node_modules"), "{row}");
                }
                assert!(rows[1].contains("a-gallery"), "{}", rows[1]);
            }
        }
    }

    #[test]
    fn a_command_is_shown_as_it_will_be_run() {
        let mut a = opened(En, items());
        keys(&mut a, KeyCode::Down, 3);
        let shown = pane(&mut a, 100, 28);
        assert_eq!(shown[0], "System logs                                5.4 GB");
        let from = shown.iter().position(|row| row == "What this runs").unwrap();
        assert_eq!(
            shown[from + 1..from + 3],
            ["sudo journalctl --vacuum-size=200M", "It asks for your password."]
        );
        // Nothing will be deleted from what the user has to check.
        keys(&mut a, KeyCode::Down, 2);
        let shown = pane(&mut a, 100, 28);
        assert!(shown[0].starts_with("Flatpak apps") && !shown.iter().any(|row| row.contains("What ")));
        let look = Item { job: None, ..rust(2) };
        let shown = pane(&mut opened(En, vec![look]), 100, 28);
        assert!(shown.iter().any(|row| row == "What takes the room"), "{shown:#?}");
    }

    #[test]
    fn the_side_with_the_keys_is_marked_without_colours_as_well() {
        for theme in [Theme::COLOURLESS, Theme::mixed((30, 30, 46), (205, 214, 244))] {
            let mut a = opened(En, vec![rust(2)]);
            a.theme = theme;
            let list = render(&mut a, 100, 28);
            key(&mut a, KeyCode::Right);
            let inside = render(&mut a, 100, 28);
            assert_ne!(list[(60, 4)].style(), inside[(60, 4)].style(), "the title of the pane");
            assert_ne!(list[(20, 7)].style(), inside[(20, 7)].style(), "the line in the list");
        }
    }

    #[test]
    fn the_disk_says_what_ticking_changes() {
        let mut a = opened(En, vec![item("go", Some(3_800_000_000), true)]);
        let numbers = |a: &mut App| pane(a, 100, 28).into_iter().rfind(|row| !row.is_empty()).unwrap();
        assert_eq!(numbers(&mut a), "109 GB free now             113 GB after cleaning");
        key(&mut a, KeyCode::Char(' '));
        assert_eq!(numbers(&mut a), "109 GB free now");
        assert_eq!(bar(&mut a, 100, 28), "");
    }

    #[test]
    fn the_bar_of_the_disk_is_always_as_wide_as_its_place() {
        // Next to nothing, more than there is, and disks that are empty, full or unknown.
        for (used, free, freed) in [
            (300, 100, 1),
            (300, 100, 900),
            (0, 100, 0),
            (0, 100, 5),
            (400, 0, 0),
            (400, 0, 7),
            (0, 0, 0),
            (0, 0, 3),
        ] {
            let mut a = opened(En, vec![item("go", Some(freed), true)]);
            a.theme = Theme::COLOURLESS;
            a.data.disk.as_mut().unwrap().root = Some(Space { total: 400, used, free, pct: 0.0 });
            let shown = page(&mut a, 80, 24)[1].clone();
            let count = |cell| shown.matches(cell).count();
            assert_eq!(count("━") + count("═") + count("─"), 73, "{shown}");
            assert_eq!(count("═") > 0, freed > 0, "{shown}");
        }
    }
}
