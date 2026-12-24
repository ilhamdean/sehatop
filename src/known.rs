//! What the user has put aside with "I know about this": `known.json` next to the history, one note
//! per finding: `{"battery/worn": {"level": "attention", "weight": [44.3], "day": "2026-12-24"}}`.
//!
//! Every change reads the file again and changes only its own notes, so a second window, or a newer
//! sehatop with notes this one doesn't understand, loses nothing.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use chrono::Local;
use rustix::fs::{FlockOperation, flock};
use rustix::io::retry_on_intr;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::checks::{Check, Finding, Level};
use crate::history;

/// The finding as it was when the user put it aside.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub level: Level,
    pub weight: Vec<f64>,
    /// "2026-12-24"
    pub day: String,
}

/// The name of the note about this finding.
fn name(check: &str, finding: &Finding) -> String {
    format!("{check}/{}", finding.reason)
}

/// Notes to write, by name. `None` takes one away.
pub type Edit = Vec<(String, Option<Value>)>;

/// The notes by name.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Known(BTreeMap<String, Note>);

impl Known {
    /// The note that hides this finding of a check. `None` when there is none, or when the finding is
    /// worse than it was then. Something urgent is never hidden.
    pub fn note(&self, check: &str, finding: &Finding) -> Option<&Note> {
        let note = self.0.get(&name(check, finding)).filter(|note| finding.level >= note.level)?;
        let is_worse = finding.weight.iter().zip(&note.weight).any(|((now, step), then)| *now >= then + step);
        (!finding.urgent && !is_worse).then_some(note)
    }

    /// Takes away the notes about problems that are gone, so the next one of the same kind is news
    /// again. A line that is missing or needs something from the user first can't say that.
    pub fn solved(&self, checks: &[Check]) -> Edit {
        let is_gone = |note: &&String| {
            let Some((id, reason)) = note.split_once('/') else { return false };
            // "failed" stands for "failed/cups.service" and all the others.
            let kind = reason.split_once('/').map_or(reason, |(kind, _)| kind);
            checks.iter().filter(|check| check.id == id && check.level != Level::NotChecked).any(|check| {
                !check.not_ruled_out.contains(&kind) && check.findings.iter().all(|f| f.reason != reason)
            })
        };
        self.0.keys().filter(is_gone).map(|note| (note.clone(), None)).collect()
    }

    /// Takes away every note about this check.
    pub fn bring_back(&self, check: &Check) -> Edit {
        let of_check = |note: &&String| note.split_once('/').is_some_and(|(id, _)| id == check.id);
        self.0.keys().filter(of_check).map(|note| (note.clone(), None)).collect()
    }

    /// The findings of these checks were put aside on 24 December.
    #[cfg(test)]
    pub(crate) fn of(checks: &[Check]) -> Known {
        let notes = checks.iter().flat_map(|check| put_aside_on("2026-12-24", check));
        Known::from_file(&notes.filter_map(|(name, note)| Some((name, note?))).collect())
    }

    fn from_file(notes: &Notes) -> Known {
        let read = |(name, note): (&String, &Value)| Some((name.clone(), Note::deserialize(note).ok()?));
        Known(notes.iter().filter_map(read).collect())
    }
}

// ---------------------------------------------------------------- the file

/// As they are in the file, with what this version doesn't understand.
type Notes = Map<String, Value>;

fn my_file() -> PathBuf {
    history::folder().join("known.json")
}

/// Empty when there is no file, or none that can be read.
pub fn load() -> Known {
    load_from(&my_file())
}

fn load_from(file: &Path) -> Known {
    read(file).ok().flatten().map(|notes| Known::from_file(&notes)).unwrap_or_default()
}

/// Notes about everything that is wrong here: the user has seen the whole page.
pub fn put_aside(check: &Check) -> Edit {
    put_aside_on(&Local::now().date_naive().to_string(), check)
}

fn put_aside_on(day: &str, check: &Check) -> Edit {
    let note = |finding: &Finding| {
        let weight = finding.weight.iter().map(|(now, _)| *now).collect();
        let note = Note { level: finding.level, weight, day: day.to_string() };
        (name(check.id, finding), serde_json::to_value(note).ok())
    };
    check.findings.iter().map(note).collect()
}

/// Returns the notes as they are now, and the edit that takes this one back.
pub fn save(edit: Edit) -> io::Result<(Known, Edit)> {
    save_in(&my_file(), edit)
}

/// `None` when the content is damaged. A missing or empty file has no notes.
fn read(file: &Path) -> io::Result<Option<Notes>> {
    match fs::read(file) {
        Ok(bytes) if bytes.trim_ascii().is_empty() => Ok(Some(Notes::new())),
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Some(Notes::new())),
        Err(e) => Err(e),
    }
}

fn save_in(file: &Path, edit: Edit) -> io::Result<(Known, Edit)> {
    // Somebody may keep the real file elsewhere and only link to it.
    let file = &fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    let folder = file.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(folder)?;
    // Another window may save at the same moment.
    let _lock = lock(folder);
    let old = read(file)?;
    if old.is_none() {
        // Nobody can use it as it is, but it is not ours to throw away.
        fs::copy(file, place_for_broken(file))?;
    }
    let mut notes = old.unwrap_or_default();
    let mut back = Vec::new();
    for (name, note) in edit {
        let before = match note {
            Some(note) => notes.insert(name.clone(), note),
            None => notes.remove(&name),
        };
        back.push((name, before));
    }
    // The last one first, in case a name was there twice.
    back.reverse();
    replace(file, &serde_json::to_vec_pretty(&notes)?)?;
    Ok((Known::from_file(&notes), back))
}

/// The folder and not the file, because every change puts a new file in the place of the old one. It
/// is locked until this goes out of scope. Some network disks have no locks, and saving without one
/// is better than not at all.
fn lock(folder: &Path) -> Option<File> {
    let folder = File::open(folder).ok()?;
    retry_on_intr(|| flock(&folder, FlockOperation::LockExclusive)).ok()?;
    Some(folder)
}

/// "known.json.broken", or with a number behind it when there is one already.
fn place_for_broken(file: &Path) -> PathBuf {
    let first = file.with_extension("json.broken");
    let more = (2..).map(|n| file.with_extension(format!("json.broken{n}")));
    let mut places = std::iter::once(first.clone()).chain(more);
    places.find(|place| place.symlink_metadata().is_err()).unwrap_or(first)
}

/// The file has either the old or the new content, also when the laptop goes off in between.
fn replace(file: &Path, content: &[u8]) -> io::Result<()> {
    let new = file.with_extension(format!("{}.tmp", std::process::id()));
    let written = File::create(&new)
        .and_then(|mut to| {
            to.write_all(content)?;
            to.sync_all()
        })
        .and_then(|()| fs::rename(&new, file));
    if written.is_err() {
        let _ = fs::remove_file(&new);
    }
    written
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use super::*;
    use crate::checks::testing::finding;

    /// A folder that doesn't exist yet, as on the first start.
    fn place() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sehatop/known.json");
        (dir, file)
    }

    fn put(file: &Path, check: &Check) -> Known {
        save_in(file, put_aside_on("2026-12-24", check)).unwrap().0
    }

    /// Whether the first finding of this check is hidden.
    fn hides(known: &Known, check: &Check) -> bool {
        known.note(check.id, &check.findings[0]).is_some()
    }

    fn gone(known: &Known, checks: &[Check]) -> Vec<String> {
        known.solved(checks).into_iter().map(|(name, _)| name).collect()
    }

    fn names(file: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(file.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_note_is_saved_read_and_taken_away() {
        let (_dir, file) = place();
        assert_eq!(load_from(&file), Known::default());
        let battery = finding("battery", Level::Attention, "worn", Some((44.3, 5.0)));
        let known = put(&file, &battery);
        assert_eq!(load_from(&file), known);
        let note = Note { level: Level::Attention, weight: vec![44.3], day: "2026-12-24".into() };
        assert_eq!(known.note("battery", &battery.findings[0]), Some(&note));
        let trim = finding("trim", Level::Suggestion, "off", None);
        let known = put(&file, &trim);
        assert!(hides(&known, &trim));

        let (left, _) = save_in(&file, known.bring_back(&battery)).unwrap();
        assert_eq!(load_from(&file), left);
        assert!(!hides(&left, &battery) && hides(&left, &trim));
        assert_eq!(names(&file), ["known.json"], "no temporary file stays");
    }

    #[test]
    fn it_hides_only_the_same_finding_and_only_until_it_is_worse() {
        let (_dir, file) = place();
        let battery = |level, reason, weight| finding("battery", level, reason, Some((weight, 5.0)));
        let known = put(&file, &battery(Level::Suggestion, "worn", 40.0));
        let hidden = |check: &Check| hides(&known, check);
        assert!(hidden(&battery(Level::Suggestion, "worn", 40.0)));
        assert!(hidden(&battery(Level::Suggestion, "worn", 10.0)));
        assert!(hidden(&battery(Level::Suggestion, "worn", 44.9)));
        assert!(!hidden(&battery(Level::Suggestion, "worn", 45.0)), "one step worse");
        assert!(!hidden(&battery(Level::Attention, "worn", 40.0)), "a worse level");
        assert!(!hidden(&battery(Level::Suggestion, "swollen", 40.0)), "another problem");
        let mut urgent = battery(Level::Suggestion, "worn", 40.0);
        urgent.findings[0].urgent = true;
        assert!(!hidden(&urgent));
        assert!(!hidden(&finding("ssd", Level::Suggestion, "worn", Some((40.0, 5.0)))), "another check");
        // From attention to a suggestion it got better.
        let known = put(&file, &battery(Level::Attention, "worn", 40.0));
        assert!(hides(&known, &battery(Level::Suggestion, "worn", 40.0)));
        // A number that is not there now, or was not there then, says nothing about worse.
        assert!(hides(&known, &finding("battery", Level::Attention, "worn", None)));
    }

    #[test]
    fn one_number_that_got_worse_is_enough() {
        let cooling = |heat, slowness| {
            let mut check = finding("cooling", Level::Attention, "slowed-by-heat", Some((heat, 3.0)));
            check.findings[0].weight.push((slowness, 300.0));
            check
        };
        let known = Known::of(&[cooling(98.0, -3500.0)]);
        assert!(hides(&known, &cooling(100.0, -3300.0)));
        assert!(!hides(&known, &cooling(101.0, -3500.0)));
        assert!(!hides(&known, &cooling(90.0, -3200.0)));
    }

    #[test]
    fn what_is_gone_is_forgotten() {
        let (_dir, file) = place();
        put(&file, &finding("wifi", Level::Suggestion, "crashes", None));
        let known = put(&file, &finding("memory", Level::Attention, "ran-out", None));
        let good = |id| finding(id, Level::Good, "", None);
        assert_eq!(
            gone(&known, &[good("wifi"), good("memory"), good("disk")]),
            ["memory/ran-out", "wifi/crashes"]
        );
        // Also when something else is wrong there now.
        assert_eq!(
            gone(&known, &[finding("memory", Level::Attention, "swap-full", None)]),
            ["memory/ran-out"]
        );
        assert_eq!(gone(&known, &[finding("memory", Level::Attention, "ran-out", None)]), [""; 0]);
        // This very problem could not be ruled out.
        let unsure = |not_ruled_out| Check { not_ruled_out, ..good("memory") };
        assert_eq!(gone(&known, &[unsure(vec!["almost-full", "ran-out"])]), [""; 0]);
        assert_eq!(gone(&known, &[unsure(vec!["almost-full"])]), ["memory/ran-out"]);
        // No line, or one that can't tell yet.
        assert_eq!(gone(&known, &[]), [""; 0]);
        assert_eq!(gone(&known, &[finding("wifi", Level::NotChecked, "", None)]), [""; 0]);
    }

    /// Otherwise a laptop with two problems, of which the line shows now one and now the other, would
    /// ask about them again and again.
    #[test]
    fn a_check_can_have_a_note_about_each_of_its_problems() {
        let (_dir, file) = place();
        let cooling = |reason| finding("cooling", Level::Attention, reason, None);
        let (daily, idle) = (cooling("slowed-daily"), cooling("hot-when-idle"));
        put(&file, &daily);
        let known = put(&file, &idle);
        assert!(hides(&known, &daily) && hides(&known, &idle));
        let good = Check { not_ruled_out: vec!["slowed-daily"], ..finding("cooling", Level::Good, "", None) };
        let (left, _) = save_in(&file, known.solved(&[good])).unwrap();
        assert!(hides(&left, &daily) && !hides(&left, &idle));
        // To see the line again, all of them have to go.
        let (left, _) = save_in(&file, known.bring_back(&daily)).unwrap();
        assert_eq!(left, Known::default());
    }

    #[test]
    fn an_edit_can_be_taken_back_exactly() {
        let (_dir, file) = place();
        let battery = |weight| finding("battery", Level::Attention, "worn", Some((weight, 5.0)));
        let before = put(&file, &battery(40.0));
        let edit = put_aside_on("2026-12-25", &battery(46.0));
        let (known, back) = save_in(&file, edit).unwrap();
        assert!(hides(&known, &battery(46.0)));
        // Not only taken away: the note from the day before was there already.
        let (after, again) = save_in(&file, back).unwrap();
        assert_eq!(after, before);
        assert_eq!(save_in(&file, again).unwrap().0, known);
        // The system and the user can have a service with the same name.
        let twice = [put_aside_on("2026-12-26", &battery(47.0)), put_aside_on("2026-12-26", &battery(47.0))];
        let (_, back) = save_in(&file, twice.concat()).unwrap();
        assert_eq!(save_in(&file, back).unwrap().0, known);
    }

    #[test]
    fn damaged_notes_count_as_none_and_are_kept_aside() {
        let battery = finding("battery", Level::Attention, "worn", None);
        for broken in ["{\"battery/worn\": {\"lev", "[1, 2]", "\u{0}\u{0}", "null"] {
            let (_dir, file) = place();
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, broken).unwrap();
            assert_eq!(load_from(&file), Known::default());
            assert_eq!(fs::read_to_string(&file).unwrap(), broken, "reading changes nothing");
            assert!(hides(&put(&file, &battery), &battery));
            assert_eq!(names(&file), ["known.json", "known.json.broken"]);
            let kept = |name: &str| fs::read_to_string(file.with_file_name(name)).unwrap();
            assert_eq!(kept("known.json.broken"), broken);
            // The next time doesn't cost what was kept before.
            for (content, name) in [("two", "known.json.broken2"), ("three", "known.json.broken3")] {
                fs::write(&file, content).unwrap();
                put(&file, &battery);
                assert_eq!(kept(name), content);
            }
            assert_eq!(kept("known.json.broken"), broken);
        }
        // An empty file has nothing worth keeping.
        let (_dir, file) = place();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "\n").unwrap();
        put(&file, &battery);
        assert_eq!(names(&file), ["known.json"]);
    }

    #[test]
    fn notes_this_version_does_not_understand_stay_in_the_file() {
        let (_dir, file) = place();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let newer = r#"{"future": {"until": "2030"}, "disk/filling-up": {"level": "terrible", "day": ""}}"#;
        fs::write(&file, newer).unwrap();
        assert_eq!(load_from(&file), Known::default());
        let battery = finding("battery", Level::Attention, "worn", None);
        let known = put(&file, &battery);
        save_in(&file, known.bring_back(&battery)).unwrap();
        let after: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(after, serde_json::from_str::<Value>(newer).unwrap());
    }

    #[test]
    fn a_file_that_can_not_be_read_or_written_is_an_error_and_stays() {
        // A folder in the place of the file: that fails for root too.
        let (_dir, file) = place();
        fs::create_dir_all(file.join("inside")).unwrap();
        assert_eq!(load_from(&file), Known::default());
        let battery = finding("battery", Level::Attention, "worn", None);
        assert!(save_in(&file, put_aside(&battery)).is_err());
        assert!(file.join("inside").exists());
        assert_eq!(names(&file), ["known.json"]);
    }

    #[test]
    fn a_link_to_the_file_stays_a_link() {
        let (dir, file) = place();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let real = dir.path().join("elsewhere.json");
        fs::write(&real, "{}").unwrap();
        std::os::unix::fs::symlink(&real, &file).unwrap();
        let battery = finding("battery", Level::Attention, "worn", None);
        put(&file, &battery);
        assert!(file.symlink_metadata().unwrap().is_symlink());
        assert!(hides(&load_from(&real), &battery));
    }

    #[test]
    fn two_windows_keep_the_notes_of_each_other() {
        let (_dir, file) = place();
        let check = |id| finding(id, Level::Suggestion, "off", None);
        let (one, other, last) = (check("wifi"), check("trim"), check("graphics"));
        put(&file, &one);
        // The second window started before that and never heard of it.
        put(&file, &other);
        let known = load_from(&file);
        assert!(hides(&known, &one) && hides(&known, &other));

        // Both at the same moment: this one has read the file already and is about to write.
        let folder = lock(file.parent().unwrap()).unwrap();
        let mut notes = read(&file).unwrap().unwrap();
        let second = thread::spawn({
            let (file, last) = (file.clone(), last.clone());
            move || put(&file, &last)
        });
        thread::sleep(Duration::from_millis(50));
        notes.remove("trim/off");
        replace(&file, &serde_json::to_vec(&notes).unwrap()).unwrap();
        drop(folder);
        second.join().unwrap();
        let known = load_from(&file);
        assert!(hides(&known, &one) && !hides(&known, &other) && hides(&known, &last));
        assert_eq!(names(&file), ["known.json"]);
    }
}
