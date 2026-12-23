//! The Clean up page: what takes up space, what will be freed, and the cleaning itself.

use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Modifier, Style};

use super::app::{Effect, Selection};
use super::canvas::{Canvas, Hint, LEFT, message_row, right_edge};
use super::dialog::{Confirm, Dialog};
use super::scroll::List;
use super::text::{fit, width};
use crate::clean::{CleanEvent, Item, ORDER, ScanEvent, Work};
use crate::lang::Lang;
use crate::model::Space;
use crate::util::tilde;

/// First row of the list, and the columns of a line after its box.
const TOP: u16 = 7;
const NAME: u16 = 7;
const NOTE: u16 = 27;

#[derive(Debug, Clone, PartialEq)]
enum State {
    /// Nothing happened to it yet.
    Here,
    Cleaning,
    Done,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
struct Line {
    item: Item,
    ticked: bool,
    /// The user ticked or unticked it, so a late size must not change that.
    touched: bool,
    state: State,
}

impl Line {
    fn cleanable(&self) -> bool {
        self.item.job.is_some()
    }

    /// Finished lines stay on the page, but no key does anything with them.
    fn selectable(&self) -> bool {
        self.cleanable() && self.state != State::Done
    }
}

/// A cleaning run.
#[derive(Debug, Clone, PartialEq)]
struct Run {
    keys: Vec<&'static str>,
    total: u64,
    /// Commands for the real terminal, run after the rest.
    in_terminal: Vec<(&'static str, String)>,
    /// Only those are left. They ask for a password, so they wait until the user is here.
    waiting: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CleanUp {
    lines: Vec<Line>,
    selected: Selection,
    /// Rows scrolled past the last line that can be ticked.
    extra: usize,
    scan_started: bool,
    scanning: bool,
    run: Option<Run>,
    /// What the last run freed.
    freed: Option<u64>,
    just_finished: bool,
}

enum Row<'a> {
    Blank,
    Title(&'static str),
    Line(&'a Line),
}

/// Place of a line on the page. An unknown key goes last.
fn rank(key: &str) -> usize {
    ORDER.iter().position(|k| *k == key).unwrap_or(ORDER.len())
}

impl CleanUp {
    /// `true` when the caller has to start the search: the page was opened for the first time.
    pub fn start_scan(&mut self) -> bool {
        !self.scan_started && self.restart_scan()
    }

    /// Forget everything and search again, unless something is still going on.
    pub fn restart_scan(&mut self) -> bool {
        if self.busy() {
            return false;
        }
        *self = CleanUp { scan_started: true, scanning: true, ..CleanUp::default() };
        true
    }

    fn busy(&self) -> bool {
        self.scanning || self.cleaning()
    }

    /// The search or the cleaning is running now.
    pub fn working(&self) -> bool {
        self.scanning || (self.cleaning() && !self.waiting())
    }

    /// Everything is cleaned that doesn't need a password.
    pub fn waiting(&self) -> bool {
        self.run.as_ref().is_some_and(|run| run.waiting)
    }

    /// A password will be asked at the end of this run.
    pub fn asks_password(&self) -> bool {
        self.run.as_ref().is_some_and(|run| !run.in_terminal.is_empty())
    }

    pub fn cleaning(&self) -> bool {
        self.run.is_some()
    }

    pub fn on_scan(&mut self, event: ScanEvent) {
        let item = match event {
            ScanEvent::Done => {
                self.scanning = false;
                return;
            }
            ScanEvent::Item(item) => item,
        };
        match self.lines.iter_mut().find(|l| l.item.key == item.key) {
            // Its size is part of a run or of a result now.
            Some(line) if line.state != State::Here => {}
            Some(line) => {
                if !line.touched {
                    line.ticked = item.ticked;
                }
                line.item = item;
            }
            None => {
                let ticked = item.ticked;
                // Lines arrive in the order they are found; the page always shows the same order.
                let at = self.lines.partition_point(|l| rank(l.item.key) <= rank(item.key));
                self.lines.insert(at, Line { item, ticked, touched: false, state: State::Here });
            }
        }
        self.selected.follow(&self.keys());
    }

    /// Lines to show. What takes no space is not worth a line.
    fn shown(&self) -> impl Iterator<Item = &Line> {
        self.lines.iter().filter(|l| l.item.size != Some(0))
    }

    fn keys(&self) -> Vec<&'static str> {
        self.shown().filter(|l| l.selectable()).map(|l| l.item.key).collect()
    }

    pub fn has_selectable(&self) -> bool {
        self.shown().any(Line::selectable)
    }

    /// Ticked, measured and still there: what would be cleaned now.
    fn pending(&self) -> impl Iterator<Item = &Line> {
        self.shown().filter(|l| l.selectable() && l.ticked && l.item.size.is_some())
    }

    pub fn chosen(&self) -> Vec<&Item> {
        self.pending().map(|l| &l.item).collect()
    }

    fn total(&self) -> u64 {
        match &self.run {
            Some(run) => run.total,
            None => self.pending().filter_map(|l| l.item.size).sum(),
        }
    }

    fn selected_line(&self) -> Option<&Line> {
        let keys = self.keys();
        let key = *keys.get(self.selected.index(&keys))?;
        self.lines.iter().find(|l| l.item.key == key)
    }

    /// Tick or untick the selected line. `false` when its size isn't known yet. A line that is out
    /// of view is shown first: nothing may change where nobody sees it.
    pub fn toggle(&mut self, height: u16) -> bool {
        let line = self.selected.index(&self.keys());
        let list = list(&self.rows(Lang::En), height);
        if !list.shows((line, self.extra)) {
            self.extra = list.reveal(line).1;
            return true;
        }
        let Some(key) = self.selected_line().map(|l| l.item.key) else { return true };
        // From now on this is the user's line, so it stays selected when lines arrive above it.
        let keys = self.keys();
        self.selected.set(&keys, self.selected.index(&keys));
        let Some(line) = self.lines.iter_mut().find(|l| l.item.key == key) else { return true };
        if line.item.size.is_none() {
            return false;
        }
        line.ticked = !line.ticked;
        line.touched = true;
        true
    }

    pub fn on_key(&mut self, code: KeyCode, height: u16) {
        let keys = self.keys();
        let now = self.selected.index(&keys);
        let (next, extra) = list(&self.rows(Lang::En), height).step(code, (now, self.extra));
        if next != now {
            self.selected.set(&keys, next);
        }
        self.extra = extra;
    }

    pub fn dialog(&self, lang: Lang) -> Dialog {
        let mut items = self.chosen();
        // A long list of folders must not push what is gone for good out of sight.
        items.sort_by_key(|item| item.ticked);
        let size = lang.size(self.total());
        // Only lines that rebuild themselves are ticked from the start.
        let mut text = if items.iter().all(|i| i.ticked) {
            lang.t(
                "All of it can be rebuilt. Your project files stay as they are.",
                "Semuanya bisa dibuat lagi. File proyekmu tidak disentuh.",
            )
        } else {
            lang.t("This can't be undone.", "Ini tidak bisa dibatalkan.")
        }
        .to_string();
        let jobs = || items.iter().filter_map(|i| i.job.as_ref());
        if jobs().any(|job| matches!(job.work, Work::Terminal(_))) {
            text += lang.t(" It asks for your password.", " Nanti diminta kata sandi.");
        }
        let keys = items.iter().map(|i| i.key).collect();
        let mut rows = Vec::new();
        for item in items {
            let Some(job) = &item.job else { continue };
            rows.push((item.name.clone(), job.shown.clone()));
            if let Work::Delete(folders) = &job.work {
                rows.extend(folders.iter().map(|folder| (String::new(), tilde(folder))));
            }
            // For the others the user has to know what is lost, and the note says it.
            if !item.ticked {
                rows.push((String::new(), item.note.clone()));
            }
        }
        let title = lang.t(format!("Clean {size}?"), format!("Bersihkan {size}?"));
        Dialog::new(title, text, lang.t("Clean", "Bersihkan"), Confirm::Clean(keys)).list(rows)
    }

    /// Clean the lines the user agreed to. Nothing happens while a run is going on.
    pub fn start(&mut self, agreed: &[&str]) -> Vec<Effect> {
        if self.cleaning() {
            return Vec::new();
        }
        let items: Vec<Item> =
            self.chosen().into_iter().filter(|i| agreed.contains(&i.key)).cloned().collect();
        let mut run = Run {
            keys: items.iter().map(|i| i.key).collect(),
            total: items.iter().filter_map(|i| i.size).sum(),
            in_terminal: Vec::new(),
            waiting: false,
        };
        let mut background = Vec::new();
        for item in items {
            match item.job.as_ref().map(|j| &j.work) {
                Some(Work::Terminal(command)) => run.in_terminal.push((item.key, command.clone())),
                Some(_) => background.push(item),
                None => {}
            }
        }
        for line in self.lines.iter_mut().filter(|l| run.keys.contains(&l.item.key)) {
            line.state = State::Here;
        }
        self.freed = None;
        self.extra = 0;
        run.waiting = background.is_empty();
        self.run = Some(run);
        if background.is_empty() { self.ask_password() } else { vec![Effect::Clean(background)] }
    }

    pub fn on_clean(&mut self, event: CleanEvent, lang: Lang) {
        match event {
            CleanEvent::Started(key) => self.set_state(key, State::Cleaning),
            CleanEvent::Finished(key, Ok(())) => self.set_state(key, State::Done),
            CleanEvent::Finished(key, Err(why)) => self.set_state(key, State::Failed(why)),
            CleanEvent::AllDone => match &mut self.run {
                Some(run) if !run.in_terminal.is_empty() => run.waiting = true,
                _ => self.finish(lang),
            },
        }
    }

    /// Run what needs a password, if it is waiting. Call this only while the user is on this page.
    pub fn ask_password(&mut self) -> Vec<Effect> {
        let Some(run) = self.run.as_mut().filter(|run| run.waiting) else { return Vec::new() };
        run.waiting = false;
        let commands = std::mem::take(&mut run.in_terminal);
        for (key, _) in &commands {
            self.set_state(key, State::Cleaning);
        }
        vec![Effect::CleanInTerminal(commands)]
    }

    pub fn on_terminal(&mut self, results: Vec<(&'static str, Result<(), String>)>, lang: Lang) {
        for (key, result) in results {
            self.set_state(key, result.map_or_else(State::Failed, |()| State::Done));
        }
        self.finish(lang);
    }

    fn set_state(&mut self, key: &str, state: State) {
        if let Some(line) = self.lines.iter_mut().find(|l| l.item.key == key) {
            line.state = state;
        }
    }

    /// The run is over. A line that didn't report success by now did not work.
    fn finish(&mut self, lang: Lang) {
        let Some(run) = self.run.take() else { return };
        let mut freed = 0;
        for line in self.lines.iter_mut().filter(|l| run.keys.contains(&l.item.key)) {
            match &line.state {
                State::Done => freed += line.item.size.unwrap_or(0),
                State::Failed(_) => {}
                State::Here | State::Cleaning => {
                    let why = lang.t("The command did not finish", "Perintahnya tidak selesai");
                    line.state = State::Failed(why.into());
                }
            }
            // Finished lines keep their mark; a failed one has to be ticked again on purpose.
            line.ticked = false;
        }
        self.selected.follow(&self.keys());
        self.freed = Some(freed);
        self.just_finished = true;
    }

    /// `true` once after every run: the disk has to be read again.
    pub fn take_finished(&mut self) -> bool {
        std::mem::take(&mut self.just_finished)
    }

    /// The error on the selected line, when the line is too short for it.
    pub fn selected_error(&self, window: u16) -> Option<&str> {
        let line = self.selected_line().filter(|_| !self.cleaning())?;
        // Two blanks and "measuring…" is the most that can stand behind the note.
        let room = right_edge(window).saturating_sub(NOTE + 12);
        match &line.state {
            State::Failed(why) if width(why) > room.into() => Some(why),
            _ => None,
        }
    }

    fn rows(&self, lang: Lang) -> Vec<Row<'_>> {
        let (clean, look): (Vec<&Line>, Vec<&Line>) = self.shown().partition(|l| l.cleanable());
        let mut rows = Vec::new();
        if !clean.is_empty() {
            rows.push(Row::Title(lang.t("Safe to clean", "Aman dibersihkan")));
            rows.extend(clean.into_iter().map(Row::Line));
        }
        if !look.is_empty() {
            if !rows.is_empty() {
                rows.push(Row::Blank);
            }
            rows.push(Row::Title(lang.t(
                "Check these yourself, not deleted from here",
                "Cek sendiri dulu, tidak dihapus dari sini",
            )));
            rows.extend(look.into_iter().map(Row::Line));
        }
        rows
    }

    pub fn hints(&self, lang: Lang, height: u16) -> Vec<Hint> {
        let next = ("Tab", lang.t("next page", "halaman lain"));
        let mut hints = Vec::new();
        if self.waiting() {
            hints.push(("Enter", lang.t("go on", "lanjutkan")));
        } else if self.cleaning() {
            return vec![next];
        } else if self.has_selectable() {
            hints.push(("↑↓", lang.t("select", "pilih")));
            hints.push((lang.t("Space", "Spasi"), lang.t("tick", "centang")));
            hints.push(("Enter", lang.t("clean", "bersihkan")));
        } else if list(&self.rows(lang), height).more(0) > 0 {
            hints.push(("↑↓", lang.t("scroll", "gulir")));
        }
        hints.push(next);
        hints.push(("q", lang.t("quit", "keluar")));
        hints
    }

    pub fn draw(&self, c: &mut Canvas, disk: Option<Space>) {
        self.draw_summary(c, disk);
        let rows = self.rows(c.lang);
        let height = space(c.height());
        let list = list(&rows, c.height());
        // During a run the line that is being cleaned stays in view, afterwards the selection.
        let selected = self.selected_line().map(|l| l.item.key).filter(|_| !self.cleaning());
        let working = rows.iter().position(|r| matches!(r, Row::Line(l) if l.state == State::Cleaning));
        let first = match working {
            Some(row) => list.around(row),
            None => list.first((self.selected.index(&self.keys()), self.extra)),
        };
        for (y, row) in (TOP..).zip(rows.iter().skip(first).take(height)) {
            match row {
                Row::Blank => {}
                Row::Title(text) => c.title(y, text),
                Row::Line(line) => {
                    let selected = selected == Some(line.item.key);
                    draw_line(c, y, line, selected);
                }
            }
        }
    }

    fn draw_summary(&self, c: &mut Canvas, disk: Option<Space>) {
        let lang = c.lang;
        let total = self.total();
        let size = lang.size(total);
        let headline = if total > 0 {
            lang.t(format!("{size} will be freed"), format!("{size} akan dikosongkan"))
        } else if let Some(freed) = self.freed {
            let size = lang.size(freed);
            match freed {
                0 => lang.t("Nothing was freed", "Tidak ada yang dikosongkan").into(),
                _ => lang.t(format!("{size} freed"), format!("{size} sudah dikosongkan")),
            }
        } else if self.scanning {
            lang.t("Measuring…", "Menghitung…").into()
        } else if self.has_selectable() {
            lang.t("Nothing is ticked", "Belum ada yang dicentang").into()
        } else {
            lang.t("Nothing to clean", "Tidak ada yang perlu dibersihkan").into()
        };
        let Some(disk) = disk else { return c.headline(3, &headline, "", Style::new()) };
        let free = lang.size(disk.free);
        let aside = if total > 0 {
            let after = lang.size(disk.free.saturating_add(total));
            lang.t(format!("{free} free now, {after} after"), format!("sisa disk {free} jadi {after}"))
        } else {
            lang.t(format!("{free} free now"), format!("sisa disk {free}"))
        };
        c.headline(3, &headline, &aside, Style::new());
        draw_bar(c, disk, total);
    }
}

/// Used, about to be freed, and free, as one thin line with labels below.
fn draw_bar(c: &mut Canvas, disk: Space, total: u64) {
    let (theme, lang) = (c.theme, c.lang);
    let cells = c.right_edge().saturating_sub(LEFT);
    // Used and free for normal users, the way `df` counts it; reserved blocks belong to neither.
    let all = (disk.used as f64 + disk.free as f64).max(1.0);
    let part = |bytes: u64| (f64::from(cells) * bytes as f64 / all).round() as u16;
    let used = part(disk.used.saturating_sub(total)).min(cells);
    let freed = part(total.min(disk.used)).min(cells - used);
    c.put_times(LEFT, 4, "━", used, theme.used());
    c.put_times(LEFT + used, 4, theme.freed_cell(), freed, theme.green());
    c.put_times(LEFT + used + freed, 4, theme.rest_cell(), cells - used - freed, theme.rest());
    let end = c.put(LEFT, 5, lang.t("used", "terpakai"), theme.muted());
    if freed > 0 {
        let label = lang.t("freed", "dikosongkan");
        let last = c.right_edge().saturating_sub(width(label) as u16);
        c.put((LEFT + used).min(last).max(end + 2), 5, label, theme.green());
    }
}

fn draw_line(c: &mut Canvas, y: u16, line: &Line, selected: bool) {
    let (theme, lang) = (c.theme, c.lang);
    let (muted, plain) = (theme.muted(), Style::new());
    let bold = |style: Style, on: bool| if on { style.add_modifier(Modifier::BOLD) } else { style };
    if line.cleanable() {
        let ticked = line.state == State::Done || (line.ticked && line.item.size.is_some());
        let x = c.put(LEFT, y, "[", muted);
        let x = c.put(x, y, if ticked { "x" } else { " " }, bold(theme.green(), true));
        c.put(x, y, "]", muted);
    }
    c.put_fit(NAME, y, &line.item.name, NOTE - 1, bold(plain, selected));
    let (size, style) = match line.item.size {
        Some(bytes) if !line.cleanable() || line.state == State::Done => (lang.size(bytes), muted),
        Some(bytes) => (lang.size(bytes), plain),
        None => (lang.t("measuring…", "menghitung…").to_string(), muted),
    };
    let end = c.put_right(c.right_edge(), y, &fit(&size, 12), style).saturating_sub(2);
    let (note, style) = match &line.state {
        State::Here => (line.item.note.as_str(), muted),
        State::Cleaning => (lang.t("cleaning…", "membersihkan…"), theme.blue()),
        State::Done => (lang.t("done", "selesai"), theme.green()),
        State::Failed(why) => (why.as_str(), theme.red()),
    };
    c.put_fit(NOTE, y, note, end, style);
    if selected {
        c.select(y);
    }
}

fn space(height: u16) -> usize {
    message_row(height).saturating_sub(TOP).into()
}

fn list(rows: &[Row], height: u16) -> List {
    let lines = rows.iter().enumerate().filter(|(_, row)| matches!(row, Row::Line(l) if l.selectable()));
    List::new(rows.len(), space(height), lines.map(|(y, _)| y).collect())
}

#[cfg(test)]
mod tests {
    use super::super::app::{App, Event, Page};
    use super::super::fixtures::{app, item, items, key, keys, lines, render, screen};
    use super::super::theme::Theme;
    use super::*;
    use crate::clean::Job;
    use crate::lang::Lang::{En, Id};
    use crate::model::Reading;

    /// The Clean up page with these lines, all of them already sent.
    fn opened(lang: Lang, items: Vec<Item>) -> App {
        let mut a = app(lang);
        assert_eq!(key(&mut a, KeyCode::Tab), [Effect::Scan]);
        assert_eq!(a.page, Page::CleanUp);
        for item in items {
            a.on_event(Event::Scan(ScanEvent::Item(item)));
        }
        a
    }

    fn page(a: &mut App) -> Vec<String> {
        lines(&render(a, 100, 28))
    }

    #[test]
    fn clean_up_looks_like_the_design() {
        assert_eq!(
            screen(opened(En, items()), 100, 28),
            "
   Health    Clean up    History                                              ASUS TUF Gaming F15
             ────────

   28.6 GB will be freed                                            109 GB free now, 138 GB after
   ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
   used                                                              freed

   Safe to clean
   [x] Rust build output   Rebuilt on the next build                                      14.1 GB
   [x] Docker build cache  Rebuilt on the next build                                      10.7 GB
   [ ] Docker images       Gone until downloaded or built again                            8.4 GB
   [ ] System logs         Old logs are gone for good                                      5.4 GB
   [x] Go build cache      Rebuilt automatically                                           3.8 GB

   Check these yourself, not deleted from here
       Flatpak apps        Remove unused ones in your app store                           15.6 GB
       Steam               Remove games in Steam                                       measuring…
       Docker volumes      May hold databases from old projects                            7.3 GB









   ↑↓ select    Space tick    Enter clean    Tab next page    q quit
"
        );
    }

    #[test]
    fn without_colour_the_parts_of_the_bar_have_different_shapes() {
        let mut a = opened(En, items());
        a.theme = Theme::COLOURLESS;
        let bar = page(&mut a)[4].trim().to_string();
        let parts = ["━", "═", "─"].map(|cell| bar.matches(cell).count());
        assert_eq!(parts.iter().sum::<usize>(), 94, "{bar}");
        assert!(parts.iter().all(|n| *n > 0), "{bar}");
        assert!(bar.starts_with('━') && bar.ends_with('─'), "{bar}");
    }

    #[test]
    fn the_question_looks_like_the_design() {
        let mut a = opened(En, items());
        key(&mut a, KeyCode::Enter);
        let shown = page(&mut a)[7..20].join("\n");
        assert_eq!(
            shown,
            "   Safe to clean╭──────────────────────────────────────────────────────────────────╮
   [x] Rust buil│                                                                  │      14.1 GB
   [x] Docker bu│  Clean 28.6 GB?                                                  │      10.7 GB
   [ ] Docker im│  All of it can be rebuilt. Your project files stay as they are.  │       8.4 GB
   [ ] System lo│                                                                  │       5.4 GB
   [x] Go build │  Rust build output   delete the target folder                    │       3.8 GB
                │  Docker build cache  docker builder prune -a -f                  │
   Check these y│  Go build cache      go clean -cache                             │
       Flatpak a│                                                                  │      15.6 GB
       Steam    │                                                                  │   measuring…
       Docker vo│   Clean   Cancel                               ←→ choose, Enter  │       7.3 GB
                │                                                                  │
                ╰──────────────────────────────────────────────────────────────────╯"
        );
    }

    #[test]
    fn the_question_names_what_does_not_come_back_by_itself() {
        let mut a = opened(En, items());
        keys(&mut a, KeyCode::Down, 3);
        key(&mut a, KeyCode::Char(' '));
        key(&mut a, KeyCode::Enter);
        let shown = page(&mut a);
        let line = |text: &str| shown.iter().position(|l| l.contains(text));
        assert!(line("Clean 34.0 GB?").is_some() && line("This can't be undone.").is_some(), "{shown:#?}");
        assert!(line("All of it can be rebuilt").is_none());
        let logs = line("System logs         sudo journalctl --vacuum-size=200M").unwrap();
        assert!(shown[logs + 1].contains("│                      Old logs are gone for good"), "{shown:#?}");
        assert!(line("This can't be undone. It asks for your password.").is_some());
    }

    #[test]
    fn the_question_names_every_folder_that_will_be_deleted() {
        let folders: Vec<_> =
            (1..=30).map(|i| crate::util::home().join(format!("code/project-{i}/target"))).collect();
        for (lang, w, h) in [(En, 80, 24), (Id, 80, 24), (En, 60, 16), (Id, 60, 16)] {
            let shown = lang.t("delete 30 target folders", "hapus 30 folder target").to_string();
            let mut rust = item("rust", Some(9_000_000_000), true);
            rust.job = Some(Job { shown: shown.clone(), work: Work::Delete(folders.clone()) });
            let mut a = opened(lang, vec![rust]);
            a.resize(w, h);
            key(&mut a, KeyCode::Enter);
            let mut seen = String::new();
            for _ in 0..40 {
                let page = lines(&render(&mut a, w, h)).join("\n");
                // The buttons never leave the screen, and the hint says that there is more.
                assert!(page.contains(lang.t(" Clean   Cancel ", " Bersihkan   Batal ")), "{page}");
                assert!(page.contains(lang.t("↑↓ see all, ←→ choose", "↑↓ gulir, ←→ pilih")), "{page}");
                seen += &page;
                key(&mut a, KeyCode::Down);
            }
            assert!(seen.contains(&shown), "{seen}");
            for i in 1..=30 {
                assert!(seen.contains(&format!("~/code/project-{i}/target ")), "{i}\n{seen}");
            }
        }
    }

    #[test]
    fn what_is_gone_for_good_stands_above_a_long_list_of_folders() {
        let folders = (1..=30).map(|i| format!("/srv/project-{i}/target").into()).collect();
        let mut list = items();
        list[0].job = Some(Job { shown: "delete 30 target folders".into(), work: Work::Delete(folders) });
        let mut a = opened(En, list);
        keys(&mut a, KeyCode::Down, 3);
        key(&mut a, KeyCode::Char(' '));
        key(&mut a, KeyCode::Enter);
        for (w, h) in [(60, 16), (80, 24)] {
            let page = lines(&render(&mut a, w, h)).join("\n");
            assert!(page.contains("Old logs are gone for good   "), "{page}");
            assert!(page.contains("/srv/project-1/target") && !page.contains("/srv/project-30/"), "{page}");
        }
    }

    #[test]
    fn long_notes_can_be_read_in_full() {
        let notes = [
            ("Gone until downloaded or built again", "Hilang sampai diunduh atau dibuat lagi"),
            ("Gone for good, also on connected drives", "Hilang permanen, juga di drive lain"),
        ];
        for lang in [En, Id] {
            let both = ["docker-images", "trash"].into_iter().zip(notes);
            let both = both.map(|(key, note)| Item {
                note: lang.t(note.0, note.1).into(),
                ..item(key, Some(8_400_000_000), false)
            });
            let mut a = opened(lang, both.collect());
            key(&mut a, KeyCode::Char(' '));
            key(&mut a, KeyCode::Down);
            key(&mut a, KeyCode::Char(' '));
            for (w, h) in [(80, 24), (100, 28)] {
                let page = lines(&render(&mut a, w, h)).join("\n");
                assert!(notes.iter().all(|n| page.contains(lang.t(n.0, n.1))), "{page}");
            }
            // The narrowest window cuts them on the page, but not in the question.
            key(&mut a, KeyCode::Enter);
            for (w, h) in [(60, 24), (80, 24)] {
                let page = lines(&render(&mut a, w, h));
                let second = |l: &String| l.split_once('│')?.1.rsplit_once('│').map(|(l, _)| l.to_string());
                let words: Vec<String> = page.iter().filter_map(second).collect();
                let words = words.join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
                assert!(notes.iter().all(|n| words.contains(lang.t(n.0, n.1))), "{page:#?}");
            }
        }
    }

    #[test]
    fn ticks_change_the_total() {
        let mut a = opened(En, items());
        key(&mut a, KeyCode::Char(' '));
        assert!(page(&mut a)[3].starts_with("   14.5 GB will be freed"));
        assert!(page(&mut a)[8].starts_with("   [ ] Rust build output"));
        keys(&mut a, KeyCode::Down, 1);
        key(&mut a, KeyCode::Char(' '));
        key(&mut a, KeyCode::End);
        key(&mut a, KeyCode::Char(' '));
        // While sizes are still coming in, one of them may tick its line.
        assert!(page(&mut a)[3].starts_with("   Measuring…"));
        a.on_event(Event::Scan(ScanEvent::Done));
        let shown = page(&mut a);
        assert!(shown[3].starts_with("   Nothing is ticked"));
        assert!(shown[3].ends_with("109 GB free now"));
        assert_eq!(shown[5], "   used");
        // Nothing to ask then.
        assert!(key(&mut a, KeyCode::Enter).is_empty());
        assert!(a.dialog.is_none());
        assert_eq!(page(&mut a)[26], "   Tick something with Space first");
    }

    #[test]
    fn a_late_size_ticks_its_line_unless_the_user_did_something_else() {
        let mut a = opened(En, vec![item("rust", None, true), item("go", Some(10), true)]);
        assert!(page(&mut a)[8].starts_with("   [ ]"), "an unknown size can't be ticked yet");
        key(&mut a, KeyCode::Char(' '));
        assert_eq!(page(&mut a)[26], "   Still measuring this one");
        a.on_event(Event::Scan(ScanEvent::Item(item("rust", Some(5_000_000_000), true))));
        assert!(page(&mut a)[8].starts_with("   [x]"));
        assert!(page(&mut a)[3].starts_with("   5.0 GB will be freed"));

        // Unticked by the user: a corrected size must not tick it again.
        key(&mut a, KeyCode::Char(' '));
        a.on_event(Event::Scan(ScanEvent::Item(item("rust", Some(6_000_000_000), true))));
        assert!(page(&mut a)[8].starts_with("   [ ]"));
        assert!(page(&mut a)[8].ends_with("6.0 GB"));
    }

    #[test]
    fn empty_lines_are_hidden_and_the_selection_stays_on_its_line() {
        let mut a =
            opened(En, vec![item("go", None, true), item("rust", None, true), item("npm", Some(7), false)]);
        // They arrive in any order; the page shows rust, go, npm.
        key(&mut a, KeyCode::Down);
        a.on_event(Event::Scan(ScanEvent::Item(item("rust", Some(0), true))));
        assert!(!page(&mut a).iter().any(|l| l.contains("rust ")));
        a.on_event(Event::Scan(ScanEvent::Item(item("go", Some(3_000_000_000), false))));
        key(&mut a, KeyCode::Char(' '));
        assert!(page(&mut a)[3].starts_with("   3.0 GB will be freed"), "go is still selected");
    }

    #[test]
    fn a_tidy_laptop_has_nothing_to_clean() {
        for (lang, text) in [(En, "   Nothing to clean"), (Id, "   Tidak ada yang perlu dibersihkan")] {
            let mut a = opened(lang, vec![item("go", Some(0), true)]);
            assert!(page(&mut a)[3].starts_with(lang.t("   Measuring…", "   Menghitung…")));
            a.on_event(Event::Scan(ScanEvent::Done));
            assert!(page(&mut a)[3].starts_with(text));
            assert!(!page(&mut a)[27].contains("Enter"));
            assert!(key(&mut a, KeyCode::Enter).is_empty() && a.dialog.is_none());
        }
    }

    /// Tick the system logs too and confirm. Returns the app and what it wants done.
    fn cleaning() -> (App, Vec<Effect>) {
        let mut a = opened(En, items());
        a.on_event(Event::Scan(ScanEvent::Done));
        keys(&mut a, KeyCode::Down, 3);
        key(&mut a, KeyCode::Char(' '));
        key(&mut a, KeyCode::Enter);
        let effects = key(&mut a, KeyCode::Enter);
        (a, effects)
    }

    #[test]
    fn cleaning_reports_every_line_and_runs_sudo_last() {
        let (mut a, effects) = cleaning();
        let [Effect::Clean(sent)] = &effects[..] else { panic!("{effects:?}") };
        assert_eq!(sent.iter().map(|i| i.key).collect::<Vec<_>>(), ["rust", "docker-build", "go"]);

        a.on_event(Event::Clean(CleanEvent::Started("rust")));
        assert!(page(&mut a)[8].contains("[x] Rust build output   cleaning…"));
        // No second run, no page of its own, and no way out in the middle of it.
        assert!(key(&mut a, KeyCode::Enter).is_empty() && a.dialog.is_none());
        assert!(key(&mut a, KeyCode::Char('q')).is_empty());
        assert_eq!(page(&mut a)[26], "   Still cleaning, please wait");
        assert_eq!(page(&mut a)[27], "   Tab next page");
        key(&mut a, KeyCode::Tab);
        assert_eq!(a.page, Page::History);
        a.on_event(Event::Clean(CleanEvent::Finished("rust", Ok(()))));
        key(&mut a, KeyCode::BackTab);
        assert!(page(&mut a)[8].contains("[x] Rust build output   done"));
        assert!(page(&mut a)[3].starts_with("   34.0 GB will be freed"));

        a.on_event(Event::Clean(CleanEvent::Finished("docker-build", Err("Docker is not running".into()))));
        a.on_event(Event::Clean(CleanEvent::Finished("go", Ok(()))));
        let next = a.on_event(Event::Clean(CleanEvent::AllDone));
        assert_eq!(
            next,
            [Effect::CleanInTerminal(vec![("journal", "sudo journalctl --vacuum-size=200M".into())])]
        );
        assert!(!key(&mut a, KeyCode::Char('q')).contains(&Effect::Quit));

        assert_eq!(a.on_event(Event::CleanedInTerminal(vec![("journal", Ok(()))])), [Effect::Read]);
        let shown = page(&mut a);
        // 14.1 + 3.8 + 5.4; the line that failed doesn't count.
        assert!(shown[3].starts_with("   23.3 GB freed"), "{shown:#?}");
        assert!(shown[9].starts_with("   [ ] Docker build cache  Docker is not running"));
        assert!(shown[11].contains("[x] System logs         done"));
        assert_eq!(key(&mut a, KeyCode::Char('q')), [Effect::Quit]);
    }

    #[test]
    fn a_size_that_arrives_during_the_question_is_not_cleaned() {
        let mut a = opened(En, vec![item("rust", Some(9), true), item("go", None, true)]);
        key(&mut a, KeyCode::Enter);
        a.on_event(Event::Scan(ScanEvent::Item(item("go", Some(5_000_000_000), true))));
        let effects = key(&mut a, KeyCode::Enter);
        let [Effect::Clean(sent)] = &effects[..] else { panic!("{effects:?}") };
        assert_eq!(sent.iter().map(|i| i.key).collect::<Vec<_>>(), ["rust"]);
    }

    #[test]
    fn the_free_space_is_read_again_after_cleaning() {
        let (mut a, _) = cleaning();
        for key in ["rust", "docker-build", "go"] {
            a.on_event(Event::Clean(CleanEvent::Finished(key, Ok(()))));
        }
        a.on_event(Event::Clean(CleanEvent::AllDone));
        let error = "Stopped, or ended with an error".to_string();
        a.on_event(Event::CleanedInTerminal(vec![("journal", Err(error))]));
        let mut disk = a.data.disk.clone().unwrap();
        disk.root = Some(Space { total: 493, used: 322_400_000_000, free: 137_600_000_000, pct: 70.0 });
        a.on_event(Event::Reading(Reading::Disk(disk)));
        let shown = page(&mut a);
        assert!(shown[3].starts_with("   28.6 GB freed") && shown[3].ends_with("138 GB free now"));
        assert!(shown[11].starts_with("   [ ] System logs         Stopped, or ended with an error"));
        // Finished lines can't be selected again: the first line that is left are the images.
        key(&mut a, KeyCode::Home);
        key(&mut a, KeyCode::Char(' '));
        let shown = page(&mut a);
        assert!(shown[3].starts_with("   8.4 GB will be freed"), "{shown:#?}");
        assert!(shown[10].starts_with("   [x] Docker images"));
    }

    #[test]
    fn the_footer_only_offers_keys_that_do_something() {
        let all = "   ↑↓ select    Space tick    Enter clean    Tab next page    q quit";
        let mut a = opened(En, vec![item("rust", Some(9), true), item("go", Some(8), true)]);
        a.on_event(Event::Scan(ScanEvent::Done));
        assert_eq!(page(&mut a)[27], all);
        key(&mut a, KeyCode::Enter);
        key(&mut a, KeyCode::Enter);
        a.on_event(Event::Clean(CleanEvent::Finished("rust", Ok(()))));
        a.on_event(Event::Clean(CleanEvent::Finished("go", Err("go is not running".into()))));
        a.on_event(Event::Clean(CleanEvent::AllDone));
        // The line that failed can be tried again.
        assert_eq!(page(&mut a)[27], all);
        key(&mut a, KeyCode::Char(' '));
        key(&mut a, KeyCode::Enter);
        key(&mut a, KeyCode::Enter);
        a.on_event(Event::Clean(CleanEvent::Finished("go", Ok(()))));
        a.on_event(Event::Clean(CleanEvent::AllDone));
        assert_eq!(page(&mut a)[27], "   Tab next page    q quit");
        assert!(key(&mut a, KeyCode::Char(' ')).is_empty() && key(&mut a, KeyCode::Enter).is_empty());
        assert!(a.dialog.is_none() && page(&mut a)[26].is_empty());

        // Without a line to select the page can still be too long for the window.
        let look: Vec<Item> = items().into_iter().filter(|i| i.job.is_none()).cycle().take(3).collect();
        let mut a = opened(En, look);
        a.on_event(Event::Scan(ScanEvent::Done));
        assert_eq!(page(&mut a)[27], "   Tab next page    q quit");
        for key in ["models", "playwright", "downloads", "docker-containers"] {
            a.on_event(Event::Scan(ScanEvent::Item(Item { job: None, ..item(key, Some(9), false) })));
        }
        assert_eq!(lines(&render(&mut a, 60, 16))[15], "   ↑↓ scroll    Tab next page    q quit");
    }

    #[test]
    fn a_search_counts_as_work_also_while_a_password_is_awaited() {
        let mut a = opened(En, vec![item("rust", Some(1_500_000_000), true)]);
        let mut logs = items().into_iter().find(|i| i.key == "journal").unwrap();
        logs.ticked = true;
        a.on_event(Event::Scan(ScanEvent::Item(logs)));
        key(&mut a, KeyCode::Enter);
        key(&mut a, KeyCode::Enter);
        key(&mut a, KeyCode::Tab);
        a.on_event(Event::Clean(CleanEvent::Finished("rust", Ok(()))));
        a.on_event(Event::Clean(CleanEvent::AllDone));
        assert!(a.cleanup.waiting() && a.cleanup.working());
        a.on_event(Event::Scan(ScanEvent::Done));
        assert!(a.cleanup.waiting() && !a.cleanup.working());
    }

    #[test]
    fn the_password_is_only_asked_while_the_user_is_on_this_page() {
        let sudo = Effect::CleanInTerminal(vec![("journal", "sudo journalctl --vacuum-size=200M".into())]);
        let (a, _) = cleaning();
        let mut a = super::super::fixtures::with_checks(a, super::super::fixtures::checks());
        assert_eq!(page(&mut a)[26], "   It asks for your password at the end");
        key(&mut a, KeyCode::BackTab);
        assert_eq!(a.page, Page::Health);
        assert!(a.on_event(Event::Clean(CleanEvent::AllDone)).is_empty(), "no prompt over another page");
        assert_eq!(page(&mut a)[26], "   Cleaning needs your password, open Clean up");

        // Nothing is running, so a test can start, and it isn't interrupted either.
        for code in [KeyCode::Enter, KeyCode::Char('4')] {
            assert!(key(&mut a, code).is_empty());
        }
        assert_eq!(key(&mut a, KeyCode::Enter), [Effect::StressTest]);
        assert!(key(&mut a, KeyCode::Tab).is_empty());
        assert!(a.on_event(Event::StressDone(None)).is_empty());

        assert!(key(&mut a, KeyCode::Tab).is_empty(), "the prompt doesn't jump at somebody passing by");
        let shown = page(&mut a);
        assert_eq!(shown[26], "   The last step needs your password, press Enter");
        assert_eq!(shown[27], "   Enter go on    Tab next page    q quit");
        assert_eq!(key(&mut a, KeyCode::Enter), [sudo]);
        assert!(key(&mut a, KeyCode::Enter).is_empty(), "only once");
        a.on_event(Event::CleanedInTerminal(vec![("journal", Ok(()))]));
        assert!(page(&mut a)[3].starts_with("   5.4 GB freed"));

        // Somebody who wants to leave instead can do that.
        let (mut a, _) = cleaning();
        key(&mut a, KeyCode::Tab);
        assert!(key(&mut a, KeyCode::Char('q')).is_empty(), "still deleting");
        a.on_event(Event::Clean(CleanEvent::AllDone));
        assert_eq!(key(&mut a, KeyCode::Char('q')), [Effect::Quit]);
    }

    #[test]
    fn a_long_error_can_be_read_below_the_list() {
        let why = "The folder is still in use by a program that is running, close it and try again";
        let mut a = opened(En, vec![item("rust", Some(9), true)]);
        key(&mut a, KeyCode::Enter);
        key(&mut a, KeyCode::Enter);
        a.on_event(Event::Clean(CleanEvent::Finished("rust", Err(why.into()))));
        a.on_event(Event::Clean(CleanEvent::AllDone));
        let shown = lines(&render(&mut a, 80, 24));
        assert!(shown[8].contains("…  9 B"), "{shown:#?}");
        assert!(shown[22].starts_with("   The folder is still in use by a program that is running"));
    }

    #[test]
    fn space_never_ticks_a_line_that_is_out_of_view() {
        // In the smallest window six finished lines hide the first one that is left.
        let keys = ["rust", "docker-build", "go", "npm", "pnpm", "pip", "thumbnails"];
        let mut a = opened(En, keys.map(|k| item(k, Some(1_500_000_000), k != "thumbnails")).to_vec());
        a.on_event(Event::Scan(ScanEvent::Done));
        key(&mut a, KeyCode::Enter);
        key(&mut a, KeyCode::Enter);
        for k in &keys[..6] {
            a.on_event(Event::Clean(CleanEvent::Finished(k, Ok(()))));
        }
        a.on_event(Event::Clean(CleanEvent::AllDone));
        let ticks = |a: &mut App| {
            let shown = lines(&render(a, 60, 16));
            shown.iter().find(|l| l.contains("thumbnails")).map(|l| l.contains("[x]"))
        };
        assert_eq!(ticks(&mut a), None);
        key(&mut a, KeyCode::Char(' '));
        assert_eq!(ticks(&mut a), Some(false), "shown first");
        key(&mut a, KeyCode::Char(' '));
        assert_eq!(ticks(&mut a), Some(true));
    }

    #[test]
    fn long_lists_scroll_and_columns_never_touch() {
        const KEYS: [&str; 14] = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n"];
        for lang in [En, Id] {
            let mut all: Vec<Item> = KEYS.iter().map(|k| item(k, Some(1_500_000_000), true)).collect();
            for line in &mut all {
                line.name = "Docker build cache x".chars().take(19).collect();
                line.note = "n".repeat(40);
            }
            all.extend(items().into_iter().filter(|i| i.job.is_none()));
            let mut a = opened(lang, all);
            for (w, h) in [(60, 16), (80, 24), (100, 28)] {
                a.resize(w, h);
                keys(&mut a, KeyCode::End, 1);
                let shown = lines(&render(&mut a, w, h));
                let last = &shown[usize::from(h) - 3];
                assert!(last.contains("7.3 GB") || last.contains("7,3 GB"), "{shown:#?}");
                for line in shown.iter().filter(|l| l.contains("nnn")) {
                    let cells: Vec<char> = line.chars().collect();
                    assert_eq!(cells[26], ' ', "{line}");
                    assert!(cells.len() <= usize::from(w) - 3, "{line}");
                    assert!(line.rsplit_once("  ").is_some_and(|(l, _)| l.contains("nnn")), "{line}");
                }
                key(&mut a, KeyCode::Home);
                assert!(lines(&render(&mut a, w, h))[7].starts_with(lang.t("   Safe", "   Aman")));
            }
        }
    }
}
