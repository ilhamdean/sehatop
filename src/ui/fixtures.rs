//! Made-up checks, trends and items for the tests of the app, with the numbers of the design.

use std::time::Duration;

use chrono::NaiveDate;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use serde_json::json;

use super::app::{App, Effect};
use super::drawn::Click;
use super::frame::draw;
use super::layout::{Focus, Layout};
use super::theme::Theme;
use crate::checks::{Action, ActionKind, Change, Check, Detail, Level, Measurement};
use crate::clean::{Item, Job, Work};
use crate::history::{self, Entry, Trend};
use crate::lang::Lang;
use crate::model::{self, Release};
use crate::update::Version;

/// An app that has read everything, with nothing on its pages yet.
pub fn app(lang: Lang) -> App {
    let mut app = App::new(lang, Theme::mixed((30, 30, 46), (205, 214, 244)), Vec::new());
    app.data = model::sample();
    app.resize(100, 28);
    app
}

pub fn with_checks(mut app: App, checks: Vec<Check>) -> App {
    app.set_checks(checks, "2 things need attention".into());
    app
}

/// Someone looks at the window, and presses this key a second later.
pub fn key(app: &mut App, code: KeyCode) -> Vec<Effect> {
    if let Some(dialog) = &mut app.dialog {
        dialog.shown(app.clock);
    }
    app.clock += Duration::from_secs(1);
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE))
}

pub fn keys(app: &mut App, code: KeyCode, times: usize) {
    for _ in 0..times {
        key(app, code);
    }
}

/// Select this check and give the keys to its details.
pub fn open(app: &mut App, id: &str) {
    let ids = app.check_ids();
    let index = ids.iter().position(|i| *i == id).expect("a check of the fixtures");
    app.focus = Focus::List;
    app.select_check(app.selected.at(&ids).with_line(index));
    key(app, KeyCode::Right);
}

/// Draw one frame, the way the runtime does.
pub fn render(app: &mut App, width: u16, height: u16) -> Buffer {
    app.resize(width, height);
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    let mut drawn = None;
    terminal.draw(|frame| drawn = Some(draw(app, frame))).unwrap();
    app.on_screen(drawn.unwrap());
    terminal.backend().buffer().clone()
}

/// Something with the mouse at this place of the last frame, a second later.
pub fn mouse(app: &mut App, kind: MouseEventKind, (column, row): (u16, u16)) -> Vec<Effect> {
    app.clock += Duration::from_secs(1);
    app.on_mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE })
}

/// Look at the window as it is now and click on this.
pub fn click(app: &mut App, what: Click) -> Vec<Effect> {
    render(app, app.width, app.height);
    let place = app.drawn.place(what).unwrap_or_else(|| panic!("{what:?} is not on the screen"));
    mouse(app, MouseEventKind::Down(MouseButton::Left), place.into())
}

/// The text of every row, without blanks at the end.
pub fn lines(buffer: &Buffer) -> Vec<String> {
    let width = usize::from(buffer.area.width);
    let row = |cells: &[ratatui::buffer::Cell]| cells.iter().map(|c| c.symbol()).collect::<String>();
    buffer.content.chunks(width).map(|cells| row(cells).trim_end().to_string()).collect()
}

/// The rows in this part of the next frame.
fn part(app: &mut App, width: u16, height: u16, area: fn(&Layout) -> Rect) -> Vec<String> {
    let buffer = render(app, width, height);
    let area = area(&app.layout());
    let row = |y| (area.left()..area.right()).map(|x| buffer[(x, y)].symbol()).collect::<String>();
    (area.top()..area.bottom()).map(|y| row(y).trim_end().to_string()).collect()
}

/// Everything between header and footer, or the list when a pane stands beside it.
pub fn page(app: &mut App, width: u16, height: u16) -> Vec<String> {
    part(app, width, height, Layout::list)
}

/// The details of the selected line, in the pane or as a page.
pub fn pane(app: &mut App, width: u16, height: u16) -> Vec<String> {
    part(app, width, height, Layout::pane)
}

pub fn footer(app: &mut App, width: u16, height: u16) -> String {
    part(app, width, height, |layout| layout.footer).concat()
}

/// "↓ 4 more lines": how many are below, if something says so.
pub fn more(shown: &[String]) -> Option<usize> {
    let note = shown.iter().find_map(|row| row.split_once("↓ ")).map(|(_, note)| note)?;
    let (count, words) = note.split_once(' ')?;
    let words = words.trim_end_matches([' ', '│']);
    ["more line", "more lines", "baris lagi"].contains(&words).then(|| count.parse().unwrap())
}

/// The line above the footer, however many rows it takes.
pub fn bar(app: &mut App, width: u16, height: u16) -> String {
    let rows = part(app, width, height, |layout| layout.bar);
    rows.iter().map(|row| row.trim()).collect::<Vec<_>>().join(" ")
}

/// The whole screen as one text that starts and ends with a line break.
pub fn screen(mut app: App, width: u16, height: u16) -> String {
    format!("\n{}\n", lines(&render(&mut app, width, height)).join("\n"))
}

fn check(id: &'static str, level: Level, texts: [&str; 3], meter: Option<f64>) -> Check {
    let [name, sentence, value] = texts.map(String::from);
    let detail = Detail { title: format!("{name}: {sentence}"), ..Detail::default() };
    Check {
        id,
        level,
        urgent: false,
        name,
        sentence,
        value,
        meter,
        reason: "",
        not_ruled_out: vec![],
        weight: None,
        detail,
    }
}

fn action(label: &str, hint: &str, kind: ActionKind) -> Action {
    Action { label: label.into(), hint: hint.into(), kind }
}

pub fn checks() -> Vec<Check> {
    use Level::{Attention, Good, Suggestion};
    let mut cooling =
        check("cooling", Attention, ["Cooling", "Gets hot under heavy work", "95°C"], Some(0.95));
    cooling.detail = cooling_detail();
    let mut boot =
        check("boot", Suggestion, ["Boot partition", "Needs a one-time repair", "not clean"], None);
    boot.detail.actions = vec![action(
        "Repair it",
        "asks for your password",
        ActionKind::Terminal {
            command: "sudo fsck.vfat -a /dev/nvme0n1p1".into(),
            note: "Repairs the boot partition.".into(),
        },
    )];
    let mut ssd = check("ssd", Good, ["SSD", "Wear is still low", "23% worn"], Some(0.23));
    ssd.detail.actions = vec![
        action("Test the disk speed", "about a minute", ActionKind::DiskTest),
        action(
            "Read the SSD's health log",
            "asks for your password",
            ActionKind::ReadSmart { device: "/dev/nvme0".into() },
        ),
    ];
    let mut updates =
        check("updates", Suggestion, ["Updates", "Some apps can be updated", "5 updates"], None);
    updates.detail.actions =
        vec![action("Update sehatop to 0.3.1", "from GitHub", ActionKind::UpdateSehatop(release()))];
    vec![
        cooling,
        check("battery", Attention, ["Battery", "Holds much less than when new", "56% of new"], Some(0.56)),
        check("power", Suggestion, ["Power profile", "Makes the laptop hot and loud", "Performance"], None),
        boot,
        updates,
        check("memory", Good, ["Memory", "Enough room, 6.9 GB free", "55%"], Some(0.55)),
        check("disk", Good, ["Disk", "Enough room, 109 GB free", "76%"], Some(0.76)),
        ssd,
        check("wifi", Good, ["WiFi", "Stable for the last 7 days", "0 crashes"], None),
        check("system", Good, ["System", "All services are running", "0 failed"], None),
    ]
}

pub fn release() -> Release {
    Release { version: Version::parse("0.3.1").unwrap(), file: "/usr/local/bin/sehatop".into() }
}

fn cooling_detail() -> Detail {
    let measured = |name: &str, value: &str, note: &str, hot| Measurement {
        name: name.into(),
        value: value.into(),
        note: note.into(),
        hot,
    };
    let guide = |title: &str| ActionKind::Guide {
        title: title.into(),
        steps: vec![
            "Shut the laptop down and unplug the charger.".into(),
            "Hold the fan still with a finger and blow the dust out with short bursts of air.".into(),
            "Start the laptop and test again.".into(),
        ],
    };
    let change = Change {
        commands: vec![["system76-power", "profile", "balanced"].map(String::from).to_vec()],
        done: "The power profile changed from Performance to Balanced.".into(),
        undo: None,
    };
    Detail {
        title: "Cooling: gets hot under heavy work".into(),
        text: "The CPU reaches 95°C, then slows itself down so it won't get hotter. \
               Heavy work such as builds takes longer."
            .into(),
        actions: vec![
            action("Use the Balanced power profile", "applies right away", ActionKind::Apply(change)),
            action("Clean the dust from the fans", "open guide", guide("Clean the dust from the fans")),
            action("Replace the thermal paste", "open guide", guide("Replace the thermal paste")),
            action("Test again", "30 seconds", ActionKind::StressTest),
        ],
        measurements: vec![
            measured("Temperature under load", "95°C", "should stay below 90°C", true),
            measured("CPU speed under load", "3,400 MHz", "should reach 4,100 MHz", true),
            measured("Temperature now", "63°C", "normal", false),
            measured("Last tested", "9 Dec", "", false),
        ],
        temperature_limit: Some(90.0),
    }
}

/// A line that `true` would clean, named after its key.
pub fn item(key: &'static str, size: Option<u64>, ticked: bool) -> Item {
    let job = Job { shown: "true".into(), work: Work::Command(vec!["true".into()]) };
    Item {
        key,
        name: key.into(),
        note: "Rebuilt automatically".into(),
        about: "Made again when it is needed.".into(),
        size,
        job: Some(job),
        ticked,
        folders: Vec::new(),
    }
}

pub fn items() -> Vec<Item> {
    let gb = |tenths: u64| Some(tenths * 100_000_000);
    let clean = |key, name: &str, note: &str, size, shown: &str, ticked| {
        let work = match shown.starts_with("sudo") {
            true => Work::Terminal(shown.into()),
            false => Work::Command(vec!["true".into()]),
        };
        let job = Some(Job { shown: shown.into(), work });
        Item { name: name.into(), note: note.into(), job, ..item(key, size, ticked) }
    };
    let look = |key, name: &str, note: &str, size| Item {
        name: name.into(),
        note: note.into(),
        job: None,
        ..item(key, size, false)
    };
    let rebuilt = "Rebuilt on the next build";
    vec![
        clean("rust", "Rust build output", rebuilt, gb(141), "delete the target folder", true),
        clean("docker-build", "Docker build cache", rebuilt, gb(107), "docker builder prune -a -f", true),
        clean(
            "docker-images",
            "Docker images",
            "Gone until downloaded or built again",
            gb(84),
            "docker image prune -a -f",
            false,
        ),
        clean("journal", "System logs", "Gone for good", gb(54), "sudo journalctl --vacuum-size=200M", false),
        clean("go", "Go build cache", "Rebuilt automatically", gb(38), "go clean -cache", true),
        look("flatpak", "Flatpak apps", "Remove unused ones in your app store", gb(156)),
        look("steam", "Steam", "Remove games in Steam", None),
        look("docker-volumes", "Docker volumes", "May hold databases from old projects", gb(73)),
    ]
}

/// Two weeks of snapshots, one check of the SSD and one load test, seen on 23 December.
pub fn trends_in(lang: Lang) -> Vec<Trend> {
    let used = [62., 61., 60., 61., 63., 62., 64., 66., 65., 68., 70., 72., 74.];
    let entry = |day: usize, kind: &str, data| Entry {
        ts: format!("2026-12-{day:02}T09:30:00+08:00"),
        kind: kind.into(),
        data,
        source: None,
    };
    let mut entries = vec![
        entry(8, "smart", json!({"percentage_used": 23})),
        entry(9, "stress", json!({"max_temp_c": 95})),
    ];
    entries.extend(used.iter().zip(10..).map(|(used, day)| {
        // Nobody read the battery on the 12th.
        let battery = (day != 12).then_some(55.7);
        entry(day, "snapshot", json!({"disk_used_pct": used, "disk_total": 1, "battery_health_pct": battery}))
    }));
    let today = NaiveDate::from_ymd_opt(2026, 12, 23).unwrap();
    history::trends_on(&entries, &model::sample(), lang, today)
}

pub fn trends() -> Vec<Trend> {
    trends_in(Lang::En)
}

pub fn notes() -> Vec<(String, String)> {
    [
        ("12 Dec", "Load test stopped early"),
        ("9 Dec", "Load test reached 95°C, sehatop installed"),
        ("8 Dec", "SSD check: 23% worn"),
        ("7 Dec", "Disk test"),
    ]
    .map(|(day, text)| (day.into(), text.into()))
    .to_vec()
}
