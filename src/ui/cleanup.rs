//! The Clean up page: what takes up space, what will be freed, and the cleaning itself. This is the
//! list and what happens to its lines; `clean_pane` draws everything about the selected one.

use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Modifier, Style};

use super::app::Effect;
use super::canvas::Canvas;
use super::clean_pane::{self, Details, disk_bar};
use super::dialog::{Confirm, Dialog};
use super::drawn::{Click, View};
use super::hint::Hint;
use super::layout::{Focus, Layout};
use super::message::{Message, Tone};
use super::scroll::{At, List};
use super::selection::Selection;
use super::text::{sentence, width, wrap};
use crate::clean::{CleanEvent, Item, ORDER, ScanEvent, Work};
use crate::lang::Lang;
use crate::model::Space;
use crate::util::tilde;

/// First row of the list, after the headline.
const TOP: u16 = 2;
/// On a page of its own the bar of the disk and its numbers come first, unless the page is shorter
/// than this.
const BAR: u16 = 2;
const TALL: u16 = 14;
/// Names stand behind the box. On a page of its own a note follows after the longest name.
pub(super) const NAME: u16 = 3;
const NOTE: u16 = 24;
/// In less columns the number of ticked lines would push another key out of the footer.
const COUNTED: u16 = 72;

#[derive(Debug, Clone, PartialEq)]
pub(super) enum State {
    /// Nothing happened to it yet.
    Here,
    Cleaning,
    Done,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Line {
    pub item: Item,
    /// It stands under "Check these yourself". A line stays in its group under the eyes of the user,
    /// also when it turns out that it can't be cleaned.
    listed: bool,
    pub ticked: bool,
    /// The user ticked or unticked it, so a late size must not change that.
    touched: bool,
    pub state: State,
}

impl Line {
    fn new(item: Item) -> Line {
        let (listed, ticked) = (item.job.is_none(), item.ticked);
        Line { item, listed, ticked, touched: false, state: State::Here }
    }

    fn update(&mut self, item: Item) {
        if !self.touched {
            self.ticked = item.ticked;
        }
        self.item = item;
    }

    /// Place on the page. An unknown key goes last.
    fn order(&self) -> (bool, usize) {
        let key = self.item.key;
        (self.listed, ORDER.iter().position(|k| *k == key).unwrap_or(ORDER.len()))
    }

    fn is_empty(&self) -> bool {
        self.item.size == Some(0)
    }

    /// Ticked, measured and still there: it would be cleaned now.
    pub fn chosen(&self) -> bool {
        self.ticked && self.why_not(Lang::En).is_none()
    }

    /// Why this line can't be ticked, or `None` when it can.
    fn why_not(&self, lang: Lang) -> Option<&'static str> {
        Some(match self.state {
            State::Done => lang.t("This one is already clean", "Yang ini sudah bersih"),
            _ if self.is_empty() => {
                lang.t("There is nothing to clean here", "Tidak ada yang perlu dibersihkan di sini")
            }
            _ if self.item.job.is_some() && self.item.size.is_some() => return None,
            _ if self.item.job.is_some() => lang.t("Still measuring this one", "Yang ini masih dihitung"),
            _ if is_personal(self.item.key) => lang.t(
                "Only you can tell what you still need here",
                "Cuma kamu yang tahu mana yang masih dipakai",
            ),
            _ => lang.t(
                "Can't be cleaned from here now, press → to see why",
                "Belum bisa dibersihkan, tekan → untuk lihat sebabnya",
            ),
        })
    }

    /// The mark in front of the line, and its colour.
    pub fn mark(&self, c: &Canvas) -> (&'static str, Style) {
        match self.state {
            State::Done => ("✓", c.theme.green()),
            State::Failed(_) if !self.ticked => ("✗", c.theme.red()),
            _ if self.chosen() => ("■", c.theme.green()),
            _ if self.item.job.is_some() && !self.is_empty() => ("□", c.theme.muted()),
            _ => ("", Style::new()),
        }
    }
}

/// These hold things that nobody but the user can judge.
fn is_personal(key: &str) -> bool {
    matches!(
        key,
        "flatpak" | "steam" | "docker-volumes" | "docker-containers" | "models" | "playwright" | "downloads"
    )
}

/// A cleaning run.
#[derive(Debug, Clone, PartialEq)]
struct Run {
    keys: Vec<&'static str>,
    /// What is gone already, and what is still to come.
    freed: u64,
    to_free: u64,
    /// A command is part of it, and nobody knows how long that takes: years of Docker builds need
    /// minutes.
    slow: bool,
    /// Commands for the real terminal, run after the rest.
    in_terminal: Vec<(&'static str, String)>,
    /// Only those are left. They ask for a password, so they wait until the user is here.
    waiting: bool,
}

/// What the last run did.
#[derive(Debug, Clone, PartialEq)]
struct Outcome {
    freed: u64,
    /// The lines that are not clean, or not completely.
    left: Vec<&'static str>,
    /// The disk was read again since then.
    disk_read: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CleanUp {
    /// In the order of the page.
    lines: Vec<Line>,
    selected: Selection,
    /// The side that has the keys, and what the other one shows.
    focus: Focus,
    details: Details,
    scan_started: bool,
    scanning: bool,
    run: Option<Run>,
    outcome: Option<Outcome>,
    just_finished: bool,
}

enum Row<'a> {
    Blank,
    Title(&'static str),
    Line(usize, &'a Line),
}

impl CleanUp {
    /// `true` when the caller has to start the search: the page was opened for the first time.
    pub fn start_scan(&mut self) -> bool {
        !self.scan_started && self.restart_scan()
    }

    /// Search again, unless something is still going on. The lines stay where they are and get
    /// their new sizes there. Only what was cleaned goes.
    pub fn restart_scan(&mut self) -> bool {
        if self.busy() {
            return false;
        }
        let selected = self.selected_key();
        self.lines.retain(|line| line.state != State::Done && !line.is_empty());
        for line in &mut self.lines {
            (line.item.size, line.state) = (None, State::Here);
            line.listed = line.item.job.is_none();
        }
        self.lines.sort_by_key(Line::order);
        self.selected.follow(&self.keys());
        if self.selected_key() != selected {
            (self.focus, self.details) = (Focus::List, Details::default());
        }
        (self.scan_started, self.scanning, self.outcome) = (true, true, None);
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

    pub fn may_take_long(&self) -> bool {
        self.run.as_ref().is_some_and(|run| run.slow && !run.waiting)
    }

    pub fn cleaning(&self) -> bool {
        self.run.is_some()
    }

    /// The details have the keys. In a narrow window they are a page of their own then.
    pub fn in_pane(&self) -> bool {
        self.focus == Focus::Pane
    }

    pub fn on_scan(&mut self, event: ScanEvent) {
        let item = match event {
            ScanEvent::Done => {
                self.scanning = false;
                // Lines of an earlier search that didn't come again are gone.
                self.lines.iter_mut().filter(|l| l.item.size.is_none()).for_each(|l| l.item.size = Some(0));
                if !self.selected.pinned() {
                    self.lines.retain(|line| !line.is_empty());
                }
                return;
            }
            ScanEvent::Item(item) => item,
        };
        let line = match self.lines.iter().position(|l| l.item.key == item.key) {
            // Its size is part of a run or of a result now.
            Some(at) if self.lines[at].state != State::Here => return,
            // The user is looking at the list, so every line stays in its row.
            Some(at) if self.selected.pinned() => return self.lines[at].update(item),
            Some(at) => {
                let mut line = self.lines.remove(at);
                line.update(item);
                Line { listed: line.item.job.is_none(), ..line }
            }
            None => Line::new(item),
        };
        // What takes no space is not worth a line.
        if !line.is_empty() {
            self.lines.insert(self.place(&line), line);
        }
    }

    /// Where a new line goes. They arrive in the order they are found, and the page always shows the
    /// same order. But nothing may come in above the line that the user has selected: then it goes to
    /// the end of its group, or if that is above as well, below everything.
    fn place(&self, line: &Line) -> usize {
        let after = self.lines.iter().position(|l| l.order() > line.order());
        let usual = after.unwrap_or(self.lines.len());
        let selected = self.selected.index(&self.keys());
        if !self.selected.pinned() || usual > selected {
            return usual;
        }
        let group = self.lines.iter().skip(selected).rposition(|l| l.listed == line.listed);
        group.map_or(self.lines.len(), |at| selected + at + 1)
    }

    fn keys(&self) -> Vec<&'static str> {
        self.lines.iter().map(|line| line.item.key).collect()
    }

    fn selected_line(&self) -> Option<&Line> {
        self.lines.get(self.selected.index(&self.keys()))
    }

    fn selected_key(&self) -> Option<&'static str> {
        self.selected_line().map(|line| line.item.key)
    }

    /// Is there anything that could be ticked?
    pub fn can_clean(&self) -> bool {
        self.lines.iter().any(|line| line.why_not(Lang::En).is_none())
    }

    pub fn chosen(&self) -> Vec<&Item> {
        self.lines.iter().filter(|line| line.chosen()).map(|line| &line.item).collect()
    }

    /// What a cleaning would free, or what the rest of the running one will.
    fn total(&self) -> u64 {
        match &self.run {
            Some(run) => run.to_free,
            None => self.chosen().iter().filter_map(|item| item.size).sum(),
        }
    }

    /// The disk as it is now. During a run and right after it, the numbers that were read are still
    /// those from before.
    fn now(&self, disk: Space) -> Space {
        let gone = match (&self.run, &self.outcome) {
            (Some(run), _) => run.freed,
            (None, Some(outcome)) if !outcome.disk_read => outcome.freed,
            _ => 0,
        };
        Space { used: disk.used.saturating_sub(gone), free: disk.free.saturating_add(gone), ..disk }
    }

    // --------------------------------------------------------- keys and mouse

    /// Tick or untick the selected line. Returns why when that isn't possible. A line that is out of
    /// view is shown first: nothing may change where nobody sees it.
    pub fn toggle(&mut self, lang: Lang, layout: &Layout) -> Option<&'static str> {
        let keys = self.keys();
        let at = self.selected.at(&keys);
        let list = self.list(layout);
        let is_a_page = self.in_pane() && layout.split.is_none();
        if !is_a_page && !list.shows(at, at.line) {
            self.selected.go(&keys, list.reveal(at, at.line));
            return None;
        }
        if self.cleaning() {
            return Some(still_cleaning(lang));
        }
        // From now on this is the user's line, so it stays where it is when others arrive.
        self.selected.pin(&keys);
        let line = self.lines.get_mut(at.line)?;
        let why_not = line.why_not(lang);
        if why_not.is_none() {
            (line.ticked, line.touched) = (!line.ticked, true);
        }
        why_not
    }

    pub fn on_key(&mut self, code: KeyCode, lang: Lang, layout: &Layout) {
        match (self.focus, code) {
            (Focus::List, KeyCode::Right) => self.enter_pane(),
            (Focus::List, code) => {
                let at = self.selected.at(&self.keys());
                self.go(self.list(layout).step(code, at));
            }
            (Focus::Pane, KeyCode::Left | KeyCode::Esc) => self.focus = Focus::List,
            (Focus::Pane, code) => {
                self.details.at = self.text(lang, layout).step(code, self.details.at);
            }
        }
    }

    fn enter_pane(&mut self) {
        if !self.lines.is_empty() {
            self.selected.pin(&self.keys());
            (self.focus, self.details.all) = (Focus::Pane, true);
        }
    }

    /// The details always belong to the selected line.
    fn go(&mut self, at: At) {
        let keys = self.keys();
        if at.line != self.selected.index(&keys) {
            self.details = Details::default();
        }
        self.selected.go(&keys, at);
    }

    /// Select this line, which is in view.
    pub fn select(&mut self, index: usize, layout: &Layout) {
        let keys = self.keys();
        self.go(self.list(layout).pick(self.selected.at(&keys), index));
        self.selected.pin(&keys);
        self.focus = Focus::List;
    }

    /// Scroll one of the two sides. The selection stays where it is.
    pub fn scroll(&mut self, view: View, rows: isize, lang: Lang, layout: &Layout) {
        if view == View::Pane {
            self.details.all = true;
            self.details.at = self.text(lang, layout).scroll(self.details.at, rows);
        } else {
            let keys = self.keys();
            self.selected.go(&keys, self.list(layout).scroll(self.selected.at(&keys), rows));
        }
    }

    pub fn hints(&self, lang: Lang, layout: &Layout) -> Vec<Hint> {
        let mut hints = Vec::new();
        let more = self.text(lang, layout).scrolls();
        if self.waiting() {
            hints.push(Hint::new("Enter", KeyCode::Enter, lang.t("go on", "lanjutkan")));
        }
        if self.in_pane() {
            hints.extend(more.then(|| Hint::arrows(lang.t("scroll", "gulir"))));
        } else if !self.lines.is_empty() {
            hints.push(Hint::arrows(lang.t("select", "pilih")));
        }
        if !self.cleaning() {
            if self.selected_line().is_some_and(|line| line.why_not(lang).is_none()) {
                let space = lang.t("Space", "Spasi");
                hints.push(Hint::new(space, KeyCode::Char(' '), lang.t("tick", "centang")));
            }
            let clean = match self.chosen().len() {
                0 => None,
                _ if layout.page.width < COUNTED => Some(lang.t("clean", "bersihkan").to_string()),
                1 => Some(lang.t("clean 1 thing", "bersihkan 1 item").to_string()),
                n => Some(lang.t(format!("clean {n} things"), format!("bersihkan {n} item"))),
            };
            hints.extend(clean.map(|clean| Hint::new("Enter", KeyCode::Enter, clean)));
        }
        if self.in_pane() {
            hints.push(Hint::back(lang));
        } else if layout.split.is_none() && !self.lines.is_empty() {
            hints.push(Hint::new("→", KeyCode::Right, lang.t("open", "buka")));
        } else if more {
            hints.push(Hint::new("→", KeyCode::Right, lang.t("read on", "baca terus")));
        }
        hints.push(Hint::next_page(lang));
        hints
    }

    // -------------------------------------------------------------- cleaning

    pub fn dialog(&self, lang: Lang) -> Dialog {
        let items = self.chosen();
        let size = lang.size(self.total());
        // Only lines that rebuild themselves are ticked from the start.
        let all_come_back = items.iter().all(|item| item.ticked);
        let mut text = if all_come_back {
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
        // The folders come last. There may be many, and they must not push the rest out of sight.
        let (mut rows, mut folders) = (Vec::new(), Vec::new());
        for item in items {
            let Some(job) = &item.job else { continue };
            rows.push((item.name.clone(), job.shown.clone()));
            if let Work::Delete(paths) = &job.work {
                folders.extend(paths.iter().map(|path| tilde(path)));
            }
            // For the others the user has to know what is lost, and the note says it.
            if !item.ticked {
                rows.push((String::new(), item.note.clone()));
            }
        }
        let title = lang.t(format!("Clean {size}?"), format!("Bersihkan {size}?"));
        let dialog = Dialog::new(title, text, lang.t("Clean", "Bersihkan"), Confirm::Clean(keys));
        let dialog = dialog.list(rows, folders);
        // One Enter too many must not cost anything that is gone for good.
        if all_come_back { dialog } else { dialog.careful() }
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
            freed: 0,
            to_free: items.iter().filter_map(|i| i.size).sum(),
            slow: false,
            in_terminal: Vec::new(),
            waiting: false,
        };
        let mut background = Vec::new();
        for item in items {
            match item.job.as_ref().map(|j| &j.work) {
                Some(Work::Terminal(command)) => run.in_terminal.push((item.key, command.clone())),
                Some(work) => {
                    run.slow |= matches!(work, Work::Command(_));
                    background.push(item);
                }
                None => {}
            }
        }
        for line in self.lines.iter_mut().filter(|l| run.keys.contains(&l.item.key)) {
            line.state = State::Here;
        }
        self.outcome = None;
        // The user has seen these lines and agreed, so they stay in their rows.
        self.selected.pin(&self.keys());
        run.waiting = background.is_empty();
        self.run = Some(run);
        if background.is_empty() { self.ask_password() } else { vec![Effect::Clean(background)] }
    }

    pub fn on_clean(&mut self, event: CleanEvent, lang: Lang) {
        match event {
            CleanEvent::Started(key) => self.set_state(key, State::Cleaning),
            CleanEvent::Partly(item) => {
                if let Some(line) = self.lines.iter_mut().find(|l| l.item.key == item.key) {
                    let gone = line.item.size.unwrap_or(0).saturating_sub(item.size.unwrap_or(0));
                    line.item = item;
                    self.count(gone);
                }
            }
            CleanEvent::Finished(key, result) => self.finished(key, result),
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
            self.finished(key, result);
        }
        self.finish(lang);
    }

    fn finished(&mut self, key: &str, result: Result<(), String>) {
        let size = self.lines.iter().find(|l| l.item.key == key).and_then(|l| l.item.size).unwrap_or(0);
        if result.is_ok() {
            self.count(size);
        } else if let Some(run) = &mut self.run {
            run.to_free = run.to_free.saturating_sub(size);
        }
        // It is dealt with, so its box goes. A line that failed has to be ticked again on purpose.
        if let Some(line) = self.lines.iter_mut().find(|l| l.item.key == key) {
            line.ticked = false;
        }
        self.set_state(key, result.map_or_else(State::Failed, |()| State::Done));
    }

    fn count(&mut self, bytes: u64) {
        if let Some(run) = &mut self.run {
            run.freed += bytes;
            run.to_free = run.to_free.saturating_sub(bytes);
        }
    }

    fn set_state(&mut self, key: &str, state: State) {
        if let Some(line) = self.lines.iter_mut().find(|l| l.item.key == key) {
            line.state = state;
        }
    }

    /// The run is over. A line that didn't report success by now did not work.
    fn finish(&mut self, lang: Lang) {
        let Some(run) = self.run.take() else { return };
        let mut left = Vec::new();
        for line in self.lines.iter_mut().filter(|l| run.keys.contains(&l.item.key)) {
            if matches!(line.state, State::Here | State::Cleaning) {
                let why = lang.t("The command did not finish", "Perintahnya tidak selesai");
                line.state = State::Failed(why.into());
            }
            if line.state != State::Done {
                left.push(line.item.key);
            }
            line.ticked = false;
        }
        self.outcome = Some(Outcome { freed: run.freed, left, disk_read: false });
        self.just_finished = true;
    }

    /// `true` once after every run: the disk has to be read again.
    pub fn take_finished(&mut self) -> bool {
        std::mem::take(&mut self.just_finished)
    }

    /// The numbers of the disk are new. `true` when they were still those from before a run.
    pub fn disk_was_read(&mut self) -> bool {
        self.outcome.as_mut().is_some_and(|outcome| !std::mem::replace(&mut outcome.disk_read, true))
    }

    /// What the last run freed, how much is free now if that is known, and what was left alone.
    pub fn result(&self, lang: Lang, free: Option<u64>) -> Option<Message> {
        let outcome = self.outcome.as_ref()?;
        let freed = lang.size(outcome.freed);
        let mut text = match free.map(|free| lang.size(free)) {
            _ if outcome.freed == 0 => lang.t("Nothing was freed.", "Tidak ada yang dikosongkan.").into(),
            Some(free) => lang.t(
                format!("Freed {freed}, now {free} free."),
                format!("{freed} dikosongkan, sisa disk {free}."),
            ),
            None => lang.t(format!("Freed {freed}."), format!("{freed} dikosongkan.")),
        };
        let left: Vec<&Line> = self.lines.iter().filter(|l| outcome.left.contains(&l.item.key)).collect();
        match &left[..] {
            [] => {}
            [line] => text += &format!(" {}", why_left(line)),
            lines => {
                let names: Vec<&str> = lines.iter().map(|line| line.item.name.as_str()).collect();
                let names = names.join(", ");
                text += &lang.t(
                    format!(" Not clean yet: {names}. Select one to see why."),
                    format!(" Belum bersih: {names}. Pilih salah satu untuk lihat sebabnya."),
                );
            }
        }
        let tone = match outcome.freed {
            0 => Tone::Bad,
            _ if left.is_empty() => Tone::Good,
            _ => Tone::Partly,
        };
        Some(Message::new(tone, text))
    }

    // --------------------------------------------------------------- drawing

    fn rows(&self, lang: Lang) -> Vec<Row<'_>> {
        let mut rows = Vec::new();
        let mut group = None;
        for (i, line) in self.lines.iter().enumerate() {
            if group != Some(line.listed) {
                if group.is_some() {
                    rows.push(Row::Blank);
                }
                rows.push(Row::Title(if line.listed {
                    lang.t("Check these yourself", "Cek sendiri dulu")
                } else {
                    lang.t("sehatop can clean these", "Bisa dibersihkan di sini")
                }));
                group = Some(line.listed);
            }
            rows.push(Row::Line(i, line));
        }
        rows
    }

    /// The rows of the list in this window, for moving through them.
    fn list(&self, layout: &Layout) -> List {
        let height = layout.list().height;
        list(&self.rows(Lang::En), height.saturating_sub(top(height, layout.split.is_some())))
    }

    /// The same for everything there is to read about the selected line.
    fn text(&self, lang: Lang, layout: &Layout) -> List {
        self.selected_line().map_or(List::text(0, 0), |line| clean_pane::list(line, lang, layout.pane()))
    }

    /// `alone` means that there is no pane beside it.
    pub fn draw(&self, c: &mut Canvas, disk: Option<Space>, alone: bool) {
        c.wheel(View::List);
        let top = top(c.height(), !alone);
        let disk = disk.map(|disk| self.now(disk));
        self.draw_headline(c, disk.filter(|_| alone && top == TOP));
        if let Some(disk) = disk.filter(|_| top > TOP) {
            disk_bar(c, 1, disk, self.total());
        }
        let rows = self.rows(c.lang);
        let at = self.selected.at(&self.keys());
        let list = list(&rows, c.height().saturating_sub(top));
        c.more(NAME, top + list.height() as u16, list.below(at));
        for (y, row) in (top..).zip(rows.iter().skip(list.first(at)).take(list.height())) {
            match row {
                Row::Blank => {}
                Row::Title(text) => c.title(y, text),
                Row::Line(i, line) => {
                    draw_line(c, y, line, *i == at.line, alone);
                    if *i == at.line {
                        c.select(y, 1, !self.in_pane());
                    }
                    c.click_lines(y, 1, Click::Line(*i));
                    c.click(0, y, NAME, Click::Tick(*i));
                }
            }
        }
    }

    /// `disk` is there when no bar shows its numbers.
    fn draw_headline(&self, c: &mut Canvas, disk: Option<Space>) {
        let lang = c.lang;
        let total = self.total();
        let size = lang.size(total);
        let freed = self.outcome.as_ref().map(|outcome| outcome.freed);
        let headline = if let Some(progress) = self.progress(c) {
            progress
        } else if total > 0 {
            lang.t(format!("{size} will be freed"), format!("{size} akan dikosongkan"))
        } else if let Some(freed) = freed.filter(|freed| *freed > 0) {
            let size = lang.size(freed);
            lang.t(format!("{size} freed"), format!("{size} sudah dikosongkan"))
        } else if self.scanning {
            lang.t("Measuring…", "Menghitung…").into()
        } else if self.can_clean() {
            lang.t("Nothing is ticked", "Belum ada yang dicentang").into()
        } else if !self.lines.is_empty() {
            lang.t("Nothing to clean", "Tidak ada yang perlu dibersihkan").into()
        } else {
            return tidy(c);
        };
        let aside = match disk.map(|disk| disk.free) {
            Some(free) if total > 0 => {
                let (free, after) = (lang.size(free), lang.size(free.saturating_add(total)));
                lang.t(format!("{free} free now, {after} after"), format!("sisa {free} jadi {after}"))
            }
            Some(free) => {
                let free = lang.size(free);
                lang.t(format!("{free} free now"), format!("sisa {free}"))
            }
            // The number may still grow.
            None if self.scanning && total > 0 => lang.t("measuring…", "menghitung…").into(),
            None => String::new(),
        };
        c.headline(&headline, Style::new(), &aside, c.theme.muted());
    }

    /// "Cleaning 2 of 3: Docker build cache…"
    fn progress(&self, c: &Canvas) -> Option<String> {
        let lang = c.lang;
        let run = self.run.as_ref()?;
        let name = &self.lines.iter().find(|line| line.state == State::Cleaning)?.item.name;
        let is_over = |line: &&Line| matches!(line.state, State::Done | State::Failed(_));
        let number = 1 + self.lines.iter().filter(|l| run.keys.contains(&l.item.key)).filter(is_over).count();
        let all = run.keys.len();
        if all == 1 {
            return Some(lang.t(format!("Cleaning {name}…"), format!("Membersihkan {name}…")));
        }
        let short = lang.t(format!("{number} of {all}: {name}…"), format!("{number} dari {all}: {name}…"));
        let long = lang.t("Cleaning ", "Membersihkan ").to_string() + &short;
        // The line itself says "cleaning…" too, so the name is worth more here.
        Some(if width(&long) <= c.width().into() { long } else { short })
    }

    pub fn draw_pane(&self, c: &mut Canvas, disk: Option<Space>, alone: bool) {
        c.wheel(View::Pane);
        if let Some(line) = self.selected_line() {
            clean_pane::draw(c, line, &self.details, alone);
            if self.in_pane() && !alone {
                c.select(0, 1, true);
            }
        }
        if let Some(disk) = disk {
            clean_pane::draw_disk(c, self.now(disk), self.total());
        }
    }
}

pub fn still_cleaning(lang: Lang) -> &'static str {
    lang.t("Still cleaning, please wait", "Masih membersihkan, tunggu sebentar")
}

/// The reason for a folder names the folder itself. That for a command doesn't say what it was for.
fn why_left(line: &Line) -> String {
    let State::Failed(why) = &line.state else { return String::new() };
    if matches!(line.item.job.as_ref().map(|job| &job.work), Some(Work::Delete(_))) {
        return sentence(why);
    }
    let mut letters = why.chars();
    let first = letters.next().map(|c| c.to_lowercase().to_string()).unwrap_or_default();
    sentence(&format!("{}: {first}{}", line.item.name, letters.as_str()))
}

/// There is nothing at all to show.
fn tidy(c: &mut Canvas) {
    let text = c.lang.t(
        "Your laptop is tidy, there is nothing to clean",
        "Laptopmu sudah rapi, tidak ada yang perlu dibersihkan",
    );
    let bold = Style::new().add_modifier(Modifier::BOLD);
    for (y, line) in (0..).zip(wrap(text, c.width().into())) {
        c.put(0, y, &line, bold);
    }
}

/// First row of the list in a part of the window with this height.
fn top(height: u16, beside_a_pane: bool) -> u16 {
    if beside_a_pane || height < TALL { TOP } else { TOP + BAR }
}

fn draw_line(c: &mut Canvas, y: u16, line: &Line, selected: bool, alone: bool) {
    let (theme, lang) = (c.theme, c.lang);
    let (muted, plain) = (theme.muted(), Style::new());
    let (mark, style) = line.mark(c);
    c.put(0, y, mark, style);
    let (value, style) = match (&line.state, line.item.size) {
        (State::Cleaning, _) => (lang.t("cleaning…", "diproses…").into(), theme.blue()),
        (State::Done, _) => (lang.t("cleaned", "bersih").into(), muted),
        (_, None) => (lang.t("measuring…", "menghitung…").into(), muted),
        (_, Some(0)) => (lang.t("empty", "kosong").into(), muted),
        (_, Some(bytes)) => (lang.size(bytes), if line.chosen() { plain } else { muted }),
    };
    let end = c.put_right(c.width(), y, &value, style).saturating_sub(2);
    let name = if selected { plain.add_modifier(Modifier::BOLD) } else { plain };
    if !alone {
        c.put_fit(NAME, y, &line.item.name, end, name);
        return;
    }
    c.put_fit(NAME, y, &line.item.name, NOTE - 1, name);
    let freed = lang.size(line.item.size.unwrap_or(0));
    let freed = lang.t(format!("{freed} freed"), format!("{freed} dikosongkan"));
    let (note, style) = match &line.state {
        State::Done => (&freed, muted),
        State::Failed(why) => (why, theme.red()),
        _ => (&line.item.note, muted),
    };
    c.put_fit(NOTE, y, note, end, style);
}

fn list(rows: &[Row], height: u16) -> List {
    let lines = rows.iter().enumerate().filter(|(_, row)| matches!(row, Row::Line(..)));
    List::within(height.into(), rows.len(), lines.map(|(y, _)| y..y + 1).collect())
}

#[cfg(test)]
mod tests {
    use super::super::app::{App, Event, Page};
    use super::super::fixtures::{self, app, click, item, items, key, keys, lines, mouse, render, screen};
    use super::super::theme::Theme;
    use super::*;
    use crate::clean::Job;
    use crate::lang::Lang::{En, Id};
    use crate::model::Reading;
    use ratatui::crossterm::event::MouseEventKind;

    const WINDOWS: [(u16, u16); 6] = [(60, 16), (80, 24), (99, 40), (100, 24), (113, 33), (200, 50)];

    /// The Clean up page with these lines, all of them already sent.
    fn opened(lang: Lang, items: Vec<Item>) -> App {
        let mut a = app(lang);
        assert_eq!(key(&mut a, KeyCode::Tab), [Effect::Scan]);
        assert_eq!(a.page, Page::CleanUp);
        for item in items {
            send(&mut a, item);
        }
        a
    }

    /// The list beside the pane.
    fn page(a: &mut App) -> Vec<String> {
        fixtures::page(a, 100, 28)
    }

    /// The row of this line there.
    fn row(a: &mut App, name: &str) -> String {
        let shown = page(a);
        shown.iter().find(|row| row.contains(name)).unwrap_or_else(|| panic!("{name}: {shown:#?}")).clone()
    }

    fn send(a: &mut App, item: Item) {
        a.on_event(Event::Scan(ScanEvent::Item(item)));
    }

    fn finish(a: &mut App, key: &'static str, result: Result<(), String>) {
        a.on_event(Event::Clean(CleanEvent::Finished(key, result)));
    }

    fn bar(a: &mut App) -> String {
        fixtures::bar(a, 100, 28)
    }

    fn footer(a: &mut App) -> String {
        fixtures::footer(a, 100, 28)
    }

    #[test]
    fn clean_up_looks_like_the_design() {
        assert_eq!(
            screen(opened(En, items()), 100, 28),
            "

    Health     Clean up     History                                           ASUS TUF Gaming F15


    28.6 GB will be freed    measuring…       Rust build output                         14.1 GB
                                              Made again when it is needed.
    sehatop can clean these
  ▌ ■  Rust build output        14.1 GB       What this runs
    ■  Docker build cache       10.7 GB       delete the target folder
    □  Docker images             8.4 GB
    □  System logs               5.4 GB
    ■  Go build cache            3.8 GB

    Check these yourself
       Flatpak apps             15.6 GB
       Steam                 measuring…
       Docker volumes            7.3 GB




                                              Your disk
                                              ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
                                              109 GB free now             138 GB after cleaning


    ↑↓ select    Space tick    Enter clean 3 things    Tab next page    ? all keys    q quit

"
        );
        assert_eq!(
            screen(opened(En, items()), 80, 24),
            "

    Health     Clean up     History                       ASUS TUF Gaming F15

    28.6 GB will be freed                                          measuring…
    ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
    109 GB free now                                     138 GB after cleaning

    sehatop can clean these
  ▌ ■  Rust build output    Rebuilt on the next build                 14.1 GB
    ■  Docker build cache   Rebuilt on the next build                 10.7 GB
    □  Docker images        Gone until downloaded or built again       8.4 GB
    □  System logs          Gone for good                              5.4 GB
    ■  Go build cache       Rebuilt automatically                      3.8 GB

    Check these yourself
       Flatpak apps         Remove unused ones in your app store      15.6 GB
       Steam                Remove games in Steam                  measuring…
       Docker volumes       May hold databases from old projects       7.3 GB




    ↑↓ select  Space tick  Enter clean 3 things  → open  ? all keys  q quit

"
        );
    }

    #[test]
    fn without_colour_the_parts_of_the_bar_have_different_shapes() {
        let mut a = opened(En, items());
        a.theme = Theme::COLOURLESS;
        let bar = fixtures::page(&mut a, 80, 24)[1].trim().to_string();
        let parts = ["━", "═", "─"].map(|cell| bar.matches(cell).count());
        assert_eq!(parts.iter().sum::<usize>(), 73, "{bar}");
        assert!(parts.iter().all(|n| *n > 0), "{bar}");
        assert!(bar.starts_with('━') && bar.ends_with('─'), "{bar}");
    }

    #[test]
    fn the_question_looks_like_the_design() {
        let mut a = opened(En, items());
        key(&mut a, KeyCode::Enter);
        let shown = lines(&render(&mut a, 100, 28))[7..20].join("\n");
        assert_eq!(
            shown,
            "  ▌ ■  Rust buil╭──────────────────────────────────────────────────────────────────╮
    ■  Docker bu│                                                                  │
    □  Docker im│  Clean 28.6 GB?                                                  │
    □  System lo│  All of it can be rebuilt. Your project files stay as they are.  │
    ■  Go build │                                                                  │
                │  Rust build output   delete the target folder                    │
    Check these │  Docker build cache  docker builder prune -a -f                  │
       Flatpak a│  Go build cache      go clean -cache                             │
       Steam    │                                                                  │
       Docker vo│                                                                  │
                │   Clean   Cancel                               ←→ choose, Enter  │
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
        let shown = lines(&render(&mut a, 100, 28));
        let line = |text: &str| shown.iter().position(|l| l.contains(text));
        assert!(line("Clean 34.0 GB?").is_some() && line("This can't be undone.").is_some(), "{shown:#?}");
        assert!(line("All of it can be rebuilt").is_none());
        let logs = line("System logs         sudo journalctl --vacuum-size=200M").unwrap();
        assert!(shown[logs + 1].contains("│                      Gone for good"), "{shown:#?}");
        assert!(line("This can't be undone. It asks for your password.").is_some());
    }

    #[test]
    fn the_question_starts_on_cancel_when_something_is_gone_for_good() {
        // Docker images and system logs. The other lines rebuild themselves.
        for (line, careful) in [(2, true), (3, true), (4, false)] {
            let mut a = opened(En, items());
            keys(&mut a, KeyCode::Down, line);
            if careful {
                key(&mut a, KeyCode::Char(' '));
            }
            key(&mut a, KeyCode::Enter);
            let effects = key(&mut a, KeyCode::Enter);
            assert_eq!((effects.is_empty(), a.cleanup.cleaning()), (careful, !careful), "line {line}");
            assert!(a.dialog.is_none());
        }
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
            assert!(page.contains("  Gone for good   "), "{page}");
            assert!(page.contains("more lines   ") && !page.contains("/srv/project-30/"), "{page}");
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
            let page = lines(&render(&mut a, 80, 24)).join("\n");
            assert!(notes.iter().all(|n| page.contains(lang.t(n.0, n.1))), "{page}");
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
        assert!(page(&mut a)[0].starts_with("14.5 GB will be freed"));
        assert!(row(&mut a, "Rust").starts_with("□  Rust build output"));
        keys(&mut a, KeyCode::Down, 1);
        key(&mut a, KeyCode::Char(' '));
        keys(&mut a, KeyCode::Down, 3);
        key(&mut a, KeyCode::Char(' '));
        // While sizes are still coming in, one of them may tick its line.
        assert!(page(&mut a)[0].starts_with("Measuring…"));
        a.on_event(Event::Scan(ScanEvent::Done));
        let shown = fixtures::page(&mut a, 80, 24);
        assert_eq!((&shown[0][..], &shown[2][..]), ("Nothing is ticked", "109 GB free now"));
        let shown = fixtures::page(&mut a, 60, 16);
        assert!(shown[0].starts_with("Nothing is ticked") && shown[0].ends_with("109 GB free now"));
        // Nothing to ask then.
        assert!(key(&mut a, KeyCode::Enter).is_empty());
        assert!(a.dialog.is_none());
        assert_eq!(bar(&mut a), "Tick something with Space first");
    }

    #[test]
    fn a_late_size_ticks_its_line_unless_the_user_did_something_else() {
        let mut a = opened(En, vec![item("rust", None, true), item("go", Some(10), true)]);
        assert!(row(&mut a, "rust").starts_with('□'), "an unknown size can't be ticked yet");
        key(&mut a, KeyCode::Char(' '));
        assert_eq!(bar(&mut a), "Still measuring this one");
        send(&mut a, item("rust", Some(5_000_000_000), true));
        assert!(row(&mut a, "rust").starts_with('■'));
        assert!(page(&mut a)[0].starts_with("5.0 GB will be freed"));

        // Unticked by the user: a corrected size must not tick it again.
        key(&mut a, KeyCode::Char(' '));
        send(&mut a, item("rust", Some(6_000_000_000), true));
        let row = row(&mut a, "rust");
        assert!(row.starts_with('□') && row.ends_with("6.0 GB"), "{row}");
    }

    /// The name in every row of the list, and "" for the others.
    fn names(a: &mut App) -> Vec<String> {
        let name = |row: String| row.chars().skip(3).take_while(|c| *c != ' ').collect::<String>();
        fixtures::page(a, 100, 40).into_iter().skip(2).map(name).collect()
    }

    #[test]
    fn lines_are_sorted_until_the_user_moves_and_never_jump_after_that() {
        let look = |key, size| Item { job: None, ..item(key, size, false) };
        let mut a =
            opened(En, vec![look("steam", Some(9)), item("go", None, true), item("npm", Some(7), false)]);
        // They arrive in any order. Without a selection the page puts them into its own, and leaves
        // out what takes no space.
        send(&mut a, item("rust", None, true));
        send(&mut a, item("pip", None, false));
        send(&mut a, item("pip", Some(0), false));
        assert_eq!(names(&mut a)[..7], ["atop", "rust", "go", "npm", "", "ck", "steam"]);

        key(&mut a, KeyCode::Down);
        let before = names(&mut a);
        // Now sizes fill in where the lines are, also when nothing is there.
        send(&mut a, item("rust", Some(0), true));
        send(&mut a, item("go", Some(3_000_000_000), false));
        assert_eq!(names(&mut a), before);
        assert!(row(&mut a, "rust").ends_with("empty") && !row(&mut a, "rust").contains('■'));
        // One that belongs above the selected line goes to the end of its group, others to their place.
        send(&mut a, item("docker-build", Some(5), true));
        send(&mut a, look("flatpak", Some(5)));
        send(&mut a, item("pnpm", Some(5), true));
        let shown = names(&mut a);
        assert_eq!(shown[..9], ["atop", "rust", "go", "npm", "docker-build", "pnpm", "", "ck", "flatpak"]);
        // A line that turns out to be one for the user stays where it is as well.
        send(&mut a, look("npm", Some(8)));
        a.on_event(Event::Scan(ScanEvent::Done));
        assert_eq!(names(&mut a), shown);
        key(&mut a, KeyCode::Char(' '));
        assert!(page(&mut a)[0].starts_with("3.0 GB will be freed"), "go is still selected");
    }

    #[test]
    fn nothing_comes_in_above_a_selected_line_of_the_second_group() {
        let look = |key| Item { job: None, ..item(key, Some(9), false) };
        let mut a = opened(En, vec![item("rust", Some(9), true), look("steam"), look("models")]);
        key(&mut a, KeyCode::End);
        let before = names(&mut a);
        send(&mut a, item("go", Some(5), true));
        send(&mut a, look("flatpak"));
        let shown = names(&mut a);
        assert_eq!(shown[..6], before[..6], "{shown:?}");
        // The new lines are below, and the one that can be cleaned has its title again.
        assert_eq!(shown[6..9], ["flatpak", "", "atop"], "{shown:?}");
        assert_eq!(shown[9], "go");
        // The next search puts everything into its place.
        key(&mut a, KeyCode::Home);
        a.on_event(Event::Scan(ScanEvent::Done));
        key(&mut a, KeyCode::Char('r'));
        assert_eq!(names(&mut a)[..8], ["atop", "rust", "go", "", "ck", "flatpak", "steam", "models"]);
    }

    #[test]
    fn a_new_search_keeps_the_ticks_and_drops_what_is_gone() {
        let list =
            || vec![item("rust", Some(9), true), item("go", Some(8), true), item("npm", Some(7), false)];
        let mut a = opened(En, list());
        a.on_event(Event::Scan(ScanEvent::Done));
        key(&mut a, KeyCode::Char(' '));
        keys(&mut a, KeyCode::Down, 2);
        assert!(key(&mut a, KeyCode::Char('r')).contains(&Effect::Scan));
        assert_eq!(names(&mut a)[..4], ["atop", "rust", "go", "npm"]);
        assert!(row(&mut a, "go").ends_with("measuring…"));
        for item in list().into_iter().filter(|i| i.key != "go") {
            send(&mut a, item);
        }
        a.on_event(Event::Scan(ScanEvent::Done));
        assert!(row(&mut a, "rust").starts_with('□'), "unticked by the user");
        assert!(row(&mut a, "go").ends_with("empty"));
        key(&mut a, KeyCode::Char('r'));
        assert_eq!(names(&mut a)[..4], ["atop", "rust", "npm", ""]);
    }

    #[test]
    fn a_tidy_laptop_gets_a_friendly_sentence() {
        for (lang, text) in [
            (En, "Your laptop is tidy, there is nothing to clean"),
            (Id, "Laptopmu sudah rapi, tidak ada yang perlu dibersihkan"),
        ] {
            for (w, h) in WINDOWS {
                let mut a = opened(lang, vec![item("go", Some(0), true)]);
                assert!(fixtures::page(&mut a, w, h)[0].starts_with(lang.t("Measuring…", "Menghitung…")));
                a.on_event(Event::Scan(ScanEvent::Done));
                let shown = fixtures::page(&mut a, w, h).join(" ");
                let words = shown.split_whitespace().collect::<Vec<_>>().join(" ");
                assert!(words.starts_with(text), "{words}");
                assert!(!fixtures::footer(&mut a, w, h).contains("Enter"));
                for code in [KeyCode::Enter, KeyCode::Char(' '), KeyCode::Right, KeyCode::Down, KeyCode::End]
                {
                    assert!(key(&mut a, code).is_empty() && a.dialog.is_none());
                }
                assert_eq!(
                    fixtures::footer(&mut a, w, h).split("   ").count(),
                    3,
                    "only what is always there"
                );
            }
        }
    }

    #[test]
    fn a_line_for_the_user_can_be_read_but_not_ticked() {
        let mut a = opened(En, items());
        a.on_event(Event::Scan(ScanEvent::Done));
        key(&mut a, KeyCode::End);
        assert!(!footer(&mut a).contains("Space"));
        key(&mut a, KeyCode::Char(' '));
        assert_eq!(bar(&mut a), "Only you can tell what you still need here");
        assert!(page(&mut a)[0].starts_with("28.6 GB will be freed"));
        // Others could be cleaned, but not now, for example because a program is missing.
        let mut a = opened(Id, vec![Item { job: None, ..item("journal", Some(9), false) }]);
        key(&mut a, KeyCode::Char(' '));
        assert_eq!(bar(&mut a), "Belum bisa dibersihkan, tekan → untuk lihat sebabnya");
    }

    /// Tick the system logs too and confirm. Returns the app and what it wants done.
    fn cleaning() -> (App, Vec<Effect>) {
        let mut a = opened(En, items());
        a.on_event(Event::Scan(ScanEvent::Done));
        keys(&mut a, KeyCode::Down, 3);
        key(&mut a, KeyCode::Char(' '));
        key(&mut a, KeyCode::Enter);
        // The question starts on "Cancel".
        key(&mut a, KeyCode::Left);
        let effects = key(&mut a, KeyCode::Enter);
        (a, effects)
    }

    #[test]
    fn cleaning_reports_every_line_and_runs_sudo_last() {
        let (mut a, effects) = cleaning();
        let [Effect::Clean(sent)] = &effects[..] else { panic!("{effects:?}") };
        assert_eq!(sent.iter().map(|i| i.key).collect::<Vec<_>>(), ["rust", "docker-build", "go"]);

        a.on_event(Event::Clean(CleanEvent::Started("rust")));
        assert_eq!(page(&mut a)[0], "Cleaning 1 of 4: Rust build output…");
        assert!(row(&mut a, "Rust build output  ").ends_with("cleaning…"));
        // No second run, no other ticks, and no way out in the middle of it.
        for code in [KeyCode::Enter, KeyCode::Char(' '), KeyCode::Char('q')] {
            assert!(key(&mut a, code).is_empty() && a.dialog.is_none());
            assert_eq!(bar(&mut a), "Still cleaning, please wait");
        }
        assert_eq!(footer(&mut a), "↑↓ select    Tab next page    ? all keys    q quit");
        key(&mut a, KeyCode::Tab);
        assert_eq!(a.page, Page::History);
        finish(&mut a, "rust", Ok(()));
        key(&mut a, KeyCode::BackTab);
        assert_eq!(row(&mut a, "Rust"), "✓  Rust build output        cleaned");
        assert!(page(&mut a)[0].starts_with("19.9 GB will be freed"), "only what is still to come");
        let shown = fixtures::page(&mut a, 80, 24);
        assert!(shown[2].starts_with("123 GB free now") && shown[2].ends_with("143 GB after cleaning"));

        a.on_event(Event::Clean(CleanEvent::Started("docker-build")));
        assert_eq!(page(&mut a)[0], "2 of 4: Docker build cache…", "a narrow list");
        assert_eq!(fixtures::page(&mut a, 80, 24)[0], "Cleaning 2 of 4: Docker build cache…");
        finish(&mut a, "docker-build", Err("Docker is not running".into()));
        assert!(
            row(&mut a, "Docker build cache").starts_with('✗'),
            "it doesn't look as if it is still to come"
        );
        a.on_event(Event::Clean(CleanEvent::Started("go")));
        assert_eq!(page(&mut a)[0], "Cleaning 3 of 4: Go build cache…");
        finish(&mut a, "go", Ok(()));
        assert!(page(&mut a)[0].starts_with("5.4 GB will be freed"), "not the line that failed either");
        let next = a.on_event(Event::Clean(CleanEvent::AllDone));
        assert_eq!(
            next,
            [Effect::CleanInTerminal(vec![("journal", "sudo journalctl --vacuum-size=200M".into())])]
        );
        assert!(!key(&mut a, KeyCode::Char('q')).contains(&Effect::Quit));

        assert_eq!(a.on_event(Event::CleanedInTerminal(vec![("journal", Ok(()))])), [Effect::Read]);
        // 14.1 + 3.8 + 5.4; the line that failed doesn't count.
        assert_eq!(page(&mut a)[0], "23.3 GB freed");
        assert_eq!(bar(&mut a), "▲ Freed 23.3 GB. Docker build cache: docker is not running.");
        assert!(row(&mut a, "System logs").starts_with('✓'));
        let shown = fixtures::page(&mut a, 80, 24);
        assert!(
            shown.iter().any(|l| l.starts_with("✗  Docker build cache   Docker is not running ")),
            "{shown:#?}"
        );
        assert!(shown.iter().any(|l| l.starts_with("✓  Go build cache       3.8 GB freed ")), "{shown:#?}");
        assert_eq!(key(&mut a, KeyCode::Char('q')), [Effect::Quit]);
    }

    #[test]
    fn the_result_says_what_is_free_now_and_what_was_left_alone() {
        let folders = || Work::Delete(vec!["/srv/a/target".into()]);
        let rust = |size| Item {
            job: Some(Job { shown: "delete the target folder".into(), work: folders() }),
            ..item("rust", Some(size), true)
        };
        let why = "Could not delete /srv/a/target";
        let done = |lang, results: [Result<(), String>; 2]| {
            let mut a = opened(lang, vec![rust(5_200_000_000), item("go", Some(3_000_000_000), true)]);
            a.on_event(Event::Scan(ScanEvent::Done));
            keys(&mut a, KeyCode::Enter, 2);
            for (key, result) in ["rust", "go"].into_iter().zip(results) {
                finish(&mut a, key, result);
            }
            a.on_event(Event::Clean(CleanEvent::AllDone));
            a
        };
        let read = |a: &mut App| {
            let mut disk = a.data.disk.clone().unwrap();
            disk.root = Some(Space { total: 493, used: 322_400_000_000, free: 60_000_000_000, pct: 70.0 });
            a.on_event(Event::Reading(Reading::Disk(disk)));
            bar(a)
        };
        let bad = |why: &str| Err(why.to_string());

        let mut a = done(En, [Ok(()), Ok(())]);
        assert_eq!(bar(&mut a), "✓ Freed 8.2 GB.");
        assert_eq!(read(&mut a), "✓ Freed 8.2 GB, now 60.0 GB free.");
        assert_eq!(read(&mut done(Id, [Ok(()), Ok(())])), "✓ 8,2 GB dikosongkan, sisa disk 60,0 GB.");
        // The reason for a folder names it already.
        let shown = read(&mut done(En, [bad(why), Ok(())]));
        assert_eq!(shown, format!("▲ Freed 3.0 GB, now 60.0 GB free. {why}."));
        let shown = read(&mut done(En, [bad(why), bad("Go is busy")]));
        assert_eq!(shown, "✗ Nothing was freed. Not clean yet: rust, go. Select one to see why.");
        // What stands there after that is not replaced by an old result.
        let mut a = done(En, [Ok(()), Ok(())]);
        key(&mut a, KeyCode::Esc);
        assert_eq!(read(&mut a), "");

        // Half of a line is gone.
        let mut a = opened(En, vec![rust(5_200_000_000)]);
        a.on_event(Event::Scan(ScanEvent::Done));
        keys(&mut a, KeyCode::Enter, 2);
        a.on_event(Event::Clean(CleanEvent::Partly(rust(1_200_000_000))));
        finish(&mut a, "rust", bad(why));
        a.on_event(Event::Clean(CleanEvent::AllDone));
        assert_eq!(page(&mut a)[0], "4.0 GB freed");
        assert_eq!(row(&mut a, "rust"), "✗  rust                      1.2 GB");
        assert_eq!(bar(&mut a), format!("▲ Freed 4.0 GB. {why}."));
    }

    #[test]
    fn only_commands_are_said_to_take_long() {
        let started = |lang, key: &'static str, work| {
            let job = Some(Job { shown: "it".into(), work });
            let mut a = opened(lang, vec![Item { job, ..item(key, Some(9), true) }]);
            a.on_event(Event::Scan(ScanEvent::Done));
            keys(&mut a, KeyCode::Enter, 2);
            a.on_event(Event::Clean(CleanEvent::Started(key)));
            (page(&mut a)[0].clone(), bar(&mut a))
        };
        let command = Work::Command(vec!["docker".into()]);
        let (first, text) = started(Id, "docker-build", command);
        assert_eq!((&first[..], &text[..]), ("Membersihkan docker-build…", "Ini bisa makan beberapa menit"));
        let folders = Work::Delete(vec!["/srv/a/target".into()]);
        assert_eq!(started(En, "rust", folders), ("Cleaning rust…".into(), String::new()));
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
            finish(&mut a, key, Ok(()));
        }
        a.on_event(Event::Clean(CleanEvent::AllDone));
        let error = "The command was stopped".to_string();
        a.on_event(Event::CleanedInTerminal(vec![("journal", Err(error))]));
        // Until the disk is read, what was freed is added to the old number.
        let shown = fixtures::page(&mut a, 80, 24);
        assert_eq!((&shown[0][..], &shown[2][..]), ("28.6 GB freed", "138 GB free now"));
        let mut disk = a.data.disk.clone().unwrap();
        disk.root = Some(Space { total: 493, used: 322_400_000_000, free: 137_600_000_000, pct: 70.0 });
        a.on_event(Event::Reading(Reading::Disk(disk)));
        let shown = fixtures::page(&mut a, 80, 24);
        assert_eq!((&shown[0][..], &shown[2][..]), ("28.6 GB freed", "138 GB free now"));
        assert!(shown.iter().any(|l| l.starts_with("✗  System logs          The command was stopped")));
        // A clean line has nothing left to tick.
        key(&mut a, KeyCode::Home);
        key(&mut a, KeyCode::Char(' '));
        assert_eq!(bar(&mut a), "This one is already clean");
        keys(&mut a, KeyCode::Down, 2);
        key(&mut a, KeyCode::Char(' '));
        assert!(page(&mut a)[0].starts_with("8.4 GB will be freed"));
        assert!(row(&mut a, "Docker images").starts_with('■'));
    }

    #[test]
    fn the_footer_only_offers_keys_that_do_something() {
        let rest = "Tab next page    ? all keys    q quit";
        let mut a = opened(En, vec![item("rust", Some(9), true), item("go", Some(8), true)]);
        a.on_event(Event::Scan(ScanEvent::Done));
        assert_eq!(footer(&mut a), format!("↑↓ select    Space tick    Enter clean 2 things    {rest}"));
        assert_eq!(
            fixtures::footer(&mut a, 80, 24),
            "↑↓ select  Space tick  Enter clean 2 things  → open  ? all keys  q quit"
        );
        assert_eq!(fixtures::footer(&mut a, 60, 16), "Space tick  Enter clean  → open  ? all keys  q quit");
        a.resize(100, 28);
        keys(&mut a, KeyCode::Enter, 2);
        finish(&mut a, "rust", Ok(()));
        finish(&mut a, "go", Err("go is not running".into()));
        a.on_event(Event::Clean(CleanEvent::AllDone));
        // Nothing is ticked, and the selected line is clean.
        assert_eq!(footer(&mut a), format!("↑↓ select    {rest}"));
        // The line that failed can be tried again.
        key(&mut a, KeyCode::Down);
        assert_eq!(footer(&mut a), format!("↑↓ select    Space tick    {rest}"));
        key(&mut a, KeyCode::Char(' '));
        assert_eq!(footer(&mut a), format!("↑↓ select    Space tick    Enter clean 1 thing    {rest}"));
        keys(&mut a, KeyCode::Enter, 2);
        finish(&mut a, "go", Ok(()));
        a.on_event(Event::Clean(CleanEvent::AllDone));
        assert_eq!(footer(&mut a), format!("↑↓ select    {rest}"));
        assert!(key(&mut a, KeyCode::Enter).is_empty() && a.dialog.is_none());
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
        let mut a = fixtures::with_checks(a, fixtures::checks());
        let slow = "This may take some minutes. It asks for your password at the end.";
        assert_eq!(bar(&mut a), slow);
        key(&mut a, KeyCode::BackTab);
        assert_eq!(a.page, Page::Health);
        assert!(a.on_event(Event::Clean(CleanEvent::AllDone)).is_empty(), "no prompt over another page");
        assert_eq!(bar(&mut a), "Cleaning needs your password, open Clean up");

        // Nothing is running, so a test can start, and it isn't interrupted either.
        for code in [KeyCode::Enter, KeyCode::Char('4')] {
            assert!(key(&mut a, code).is_empty());
        }
        assert_eq!(key(&mut a, KeyCode::Enter), [Effect::StressTest]);
        assert!(key(&mut a, KeyCode::Tab).is_empty());
        assert!(a.on_event(Event::StressDone(None)).is_empty());

        assert!(key(&mut a, KeyCode::Tab).is_empty(), "the prompt doesn't jump at somebody passing by");
        assert_eq!(bar(&mut a), "The last step needs your password, press Enter");
        assert_eq!(footer(&mut a), "Enter go on    ↑↓ select    Tab next page    ? all keys    q quit");
        assert_eq!(key(&mut a, KeyCode::Enter), [sudo]);
        assert!(key(&mut a, KeyCode::Enter).is_empty(), "only once");
        a.on_event(Event::CleanedInTerminal(vec![("journal", Ok(()))]));
        assert!(page(&mut a)[0].starts_with("5.4 GB freed"));

        // Somebody who wants to leave instead can do that.
        let (mut a, _) = cleaning();
        key(&mut a, KeyCode::Tab);
        assert!(key(&mut a, KeyCode::Char('q')).is_empty(), "still deleting");
        a.on_event(Event::Clean(CleanEvent::AllDone));
        assert_eq!(key(&mut a, KeyCode::Char('q')), [Effect::Quit]);
    }

    #[test]
    fn a_long_error_can_be_read_in_the_details() {
        let why = "The folder is still in use by a program that is running, close it and try again";
        for (w, h) in WINDOWS {
            let mut a = opened(En, vec![item("rust", Some(9), true)]);
            a.resize(w, h);
            keys(&mut a, KeyCode::Enter, 2);
            finish(&mut a, "rust", Err(why.into()));
            a.on_event(Event::Clean(CleanEvent::AllDone));
            key(&mut a, KeyCode::Esc);
            key(&mut a, KeyCode::Right);
            let shown = fixtures::pane(&mut a, w, h).join(" ");
            let words = shown.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(words.contains(&format!("✗ {why} Made again")), "{words}");
        }
        let mut a = opened(En, vec![item("rust", Some(9), true)]);
        keys(&mut a, KeyCode::Enter, 2);
        finish(&mut a, "rust", Err(why.into()));
        let shown = fixtures::page(&mut a, 80, 24);
        assert!(shown.iter().any(|l| l.contains("…  9 B")), "{shown:#?}");
    }

    #[test]
    fn space_never_ticks_a_line_that_is_out_of_view() {
        let keys =
            ["rust", "docker-build", "go", "npm", "pnpm", "pip", "conda", "thumbnails", "trash", "downloads"];
        let mut a = opened(En, keys.map(|k| item(k, Some(1_500_000_000), false)).to_vec());
        a.on_event(Event::Scan(ScanEvent::Done));
        a.resize(60, 16);
        let ticks = |a: &mut App| {
            let shown = lines(&render(a, 60, 16));
            shown.iter().find(|l| l.contains("downloads")).map(|l| l.contains('■'))
        };
        key(&mut a, KeyCode::End);
        assert_eq!(ticks(&mut a), Some(false));
        mouse(&mut a, MouseEventKind::ScrollUp, (10, 8));
        assert_eq!(ticks(&mut a), None);
        key(&mut a, KeyCode::Char(' '));
        assert_eq!(ticks(&mut a), Some(false), "shown first");
        key(&mut a, KeyCode::Char(' '));
        assert_eq!(ticks(&mut a), Some(true));
        // Its own page shows it, whatever the list behind that shows.
        mouse(&mut a, MouseEventKind::ScrollUp, (10, 8));
        key(&mut a, KeyCode::Right);
        key(&mut a, KeyCode::Char(' '));
        key(&mut a, KeyCode::Left);
        key(&mut a, KeyCode::End);
        assert_eq!(ticks(&mut a), Some(false));
    }

    #[test]
    fn a_click_on_the_box_ticks_and_beside_it_only_selects() {
        for (w, h) in WINDOWS {
            let mut a = opened(En, items());
            a.on_event(Event::Scan(ScanEvent::Done));
            a.resize(w, h);
            let total = |a: &mut App| fixtures::page(a, w, h)[0].split(" will").next().unwrap().to_string();
            click(&mut a, Click::Tick(1));
            assert_eq!(total(&mut a), "17.9 GB");
            assert_eq!(a.cleanup.selected_key(), Some("docker-build"));
            click(&mut a, Click::Line(2));
            assert_eq!(total(&mut a), "17.9 GB");
            assert_eq!(a.cleanup.selected_key(), Some("docker-images"));
            // A line without a box says why.
            click(&mut a, Click::Tick(5));
            assert_eq!(fixtures::bar(&mut a, w, h), "Only you can tell what you still need here");
            assert_eq!(total(&mut a), "17.9 GB");
        }
    }

    #[test]
    fn ticking_never_moves_the_list() {
        const KEYS: [&str; 14] = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n"];
        for (w, h) in WINDOWS {
            let mut a = opened(En, KEYS.map(|k| item(k, Some(1_500_000_000), false)).to_vec());
            a.on_event(Event::Scan(ScanEvent::Done));
            a.resize(w, h);
            keys(&mut a, KeyCode::Down, 12);
            keys(&mut a, KeyCode::Up, 3);
            let before = fixtures::page(&mut a, w, h)[1..].join("\n");
            key(&mut a, KeyCode::Char(' '));
            key(&mut a, KeyCode::Char(' '));
            assert_eq!(fixtures::page(&mut a, w, h)[1..].join("\n"), before);
        }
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
            for (w, h) in WINDOWS {
                a.resize(w, h);
                keys(&mut a, KeyCode::End, 1);
                let shown = fixtures::page(&mut a, w, h);
                let last = shown.iter().rfind(|l| !l.is_empty()).unwrap();
                assert!(last.contains("7.3 GB") || last.contains("7,3 GB"), "{shown:#?}");
                for line in shown.iter().filter(|l| l.contains("nnn")) {
                    let cells: Vec<char> = line.chars().collect();
                    assert_eq!(cells[23], ' ', "{line}");
                    assert!(cells.len() <= usize::from(w) - 7, "{line}");
                    assert!(line.rsplit_once("  ").is_some_and(|(l, _)| l.contains("nnn")), "{line}");
                }
                key(&mut a, KeyCode::Home);
                let shown = fixtures::page(&mut a, w, h);
                assert!(
                    shown[..5].iter().any(|l| l.starts_with(lang.t("sehatop can", "Bisa dibersihkan"))),
                    "{shown:#?}"
                );
                // Name and size have a gap between them beside the pane as well.
                let names = shown.iter().filter(|l| l.contains("Docker build cache"));
                names.for_each(|l| {
                    assert!(l.rsplit_once("  ").is_some_and(|(_, size)| size.ends_with("GB")), "{l}")
                });
            }
        }
    }
}
