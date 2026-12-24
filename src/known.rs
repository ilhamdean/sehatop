//! What the user has put aside with "I know about this": `known.json` next to the history, one note
//! per finding: `{"battery/worn": {"level": "attention", "weight": 44.3, "day": "2026-12-24"}}`.
//!
//! Every change reads the file again and changes a single note, so a second window, or a newer
//! sehatop with notes this one doesn't understand, loses nothing.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use chrono::Local;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::checks::{Check, Level};
use crate::history;

/// The finding as it was when the user put it aside.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub level: Level,
    pub weight: Option<f64>,
    /// "2026-12-24"
    pub day: String,
}

impl Note {
    fn about(check: &Check, day: String) -> Note {
        let weight = check.weight.map(|(weight, _)| weight);
        Note { level: check.level, weight, day }
    }
}

/// The note about this finding has this name. One check can have several of them: which of its
/// problems the line shows may change back and forth, and none of them is news every time.
pub fn note_name(check: &Check) -> String {
    format!("{}/{}", check.id, check.reason)
}

/// The notes by name.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Known(BTreeMap<String, Note>);

impl Known {
    /// The note that hides this finding. `None` when there is none, or when the finding is worse than
    /// it was then.
    pub fn note(&self, check: &Check) -> Option<&Note> {
        let note = self.0.get(&note_name(check)).filter(|note| check.level >= note.level)?;
        let is_worse = check.weight.zip(note.weight).is_some_and(|((now, step), then)| now >= then + step);
        (check.can_be_put_aside() && !is_worse).then_some(note)
    }

    /// The notes about problems that are gone, so the next one of the same kind is news again. Only a
    /// good line can say that, and not about what it can't rule out.
    pub fn solved(&self, checks: &[Check]) -> Vec<String> {
        let is_solved = |note: &&String| {
            let Some((id, reason)) = note.split_once('/') else { return false };
            let is_gone = |check: &Check| {
                check.id == id && check.level == Level::Good && !check.not_ruled_out.contains(&reason)
            };
            checks.iter().any(is_gone)
        };
        self.0.keys().filter(is_solved).cloned().collect()
    }

    /// These findings were put aside on 24 December.
    #[cfg(test)]
    pub(crate) fn of(checks: &[Check]) -> Known {
        let note = |check: &Check| (note_name(check), Note::about(check, "2026-12-24".into()));
        Known(checks.iter().map(note).collect())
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

pub fn put_aside(check: &Check) -> io::Result<Known> {
    put_aside_in(&my_file(), check, Local::now().date_naive().to_string())
}

fn put_aside_in(file: &Path, check: &Check, day: String) -> io::Result<Known> {
    let note = serde_json::to_value(Note::about(check, day))?;
    change(file, |notes| drop(notes.insert(note_name(check), note)))
}

/// Forget the notes with these names.
pub fn forget(names: &[String]) -> io::Result<Known> {
    forget_in(&my_file(), names)
}

fn forget_in(file: &Path, names: &[String]) -> io::Result<Known> {
    change(file, |notes| notes.retain(|name, _| !names.contains(name)))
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

fn change(file: &Path, edit: impl FnOnce(&mut Notes)) -> io::Result<Known> {
    // Somebody may keep the real file elsewhere and only link to it.
    let file = &fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let old = read(file)?;
    if old.is_none() {
        // Nobody can use it as it is, but it is not ours to throw away.
        fs::copy(file, file.with_extension("json.broken"))?;
    }
    let mut notes = old.unwrap_or_default();
    edit(&mut notes);
    replace(file, &serde_json::to_vec_pretty(&notes)?)?;
    Ok(Known::from_file(&notes))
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
    use super::*;
    use crate::checks::testing::finding;

    /// A folder that doesn't exist yet, as on the first start.
    fn place() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sehatop/known.json");
        (dir, file)
    }

    fn put(file: &Path, check: &Check) -> Known {
        put_aside_in(file, check, "2026-12-24".into()).unwrap()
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
    fn a_note_is_saved_read_and_forgotten() {
        let (_dir, file) = place();
        assert_eq!(load_from(&file), Known::default());
        let battery = finding("battery", Level::Attention, "worn", Some((44.3, 5.0)));
        let known = put(&file, &battery);
        assert_eq!(load_from(&file), known);
        let note = Note { level: Level::Attention, weight: Some(44.3), day: "2026-12-24".into() };
        assert_eq!(known.note(&battery), Some(&note));
        let trim = finding("trim", Level::Suggestion, "off", None);
        assert!(put(&file, &trim).note(&trim).is_some());

        let left = forget_in(&file, &[note_name(&battery)]).unwrap();
        assert_eq!(load_from(&file), left);
        assert!(left.note(&battery).is_none() && left.note(&trim).is_some());
        assert_eq!(names(&file), ["known.json"], "no temporary file stays");
    }

    #[test]
    fn it_hides_only_the_same_finding_and_only_until_it_is_worse() {
        let (_dir, file) = place();
        let battery = |level, reason, weight| finding("battery", level, reason, Some((weight, 5.0)));
        let known = put(&file, &battery(Level::Suggestion, "worn", 40.0));
        let hides = |check: &Check| known.note(check).is_some();
        assert!(hides(&battery(Level::Suggestion, "worn", 40.0)));
        assert!(hides(&battery(Level::Suggestion, "worn", 10.0)));
        assert!(hides(&battery(Level::Suggestion, "worn", 44.9)));
        assert!(!hides(&battery(Level::Suggestion, "worn", 45.0)), "one step worse");
        assert!(!hides(&battery(Level::Attention, "worn", 40.0)), "a worse level");
        assert!(!hides(&battery(Level::Suggestion, "swollen", 40.0)), "another problem");
        let mut urgent = battery(Level::Suggestion, "worn", 40.0);
        urgent.urgent = true;
        assert!(!hides(&urgent));
        assert!(!hides(&finding("ssd", Level::Suggestion, "worn", Some((40.0, 5.0)))), "another check");
        // Something that is good or can't be checked is not hidden behind an old note.
        for level in [Level::NotChecked, Level::Good] {
            assert!(!hides(&battery(level, "worn", 40.0)));
        }
        // From attention to a suggestion it got better.
        let known = put(&file, &battery(Level::Attention, "worn", 40.0));
        assert!(known.note(&battery(Level::Suggestion, "worn", 40.0)).is_some());
        // A number that is not there now, or was not there then, says nothing about worse.
        assert!(known.note(&finding("battery", Level::Attention, "worn", None)).is_some());
    }

    #[test]
    fn only_a_good_check_is_solved() {
        let (_dir, file) = place();
        put(&file, &finding("wifi", Level::Suggestion, "crashes", None));
        let known = put(&file, &finding("memory", Level::Attention, "ran-out", None));
        let good = |id| finding(id, Level::Good, "", None);
        assert_eq!(
            known.solved(&[good("wifi"), good("memory"), good("disk")]),
            ["memory/ran-out", "wifi/crashes"]
        );
        // Good for now, but this very problem could not be ruled out.
        let unsure = |not_ruled_out| Check { not_ruled_out, ..good("memory") };
        assert_eq!(known.solved(&[unsure(vec!["almost-full", "ran-out"])]), [""; 0]);
        assert_eq!(known.solved(&[unsure(vec!["almost-full"])]), ["memory/ran-out"]);
        assert_eq!(known.solved(&[]), [""; 0]);
        for level in [Level::Attention, Level::NotChecked, Level::Known] {
            assert_eq!(known.solved(&[finding("wifi", level, "", None)]), [""; 0]);
        }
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
        assert!(known.note(&daily).is_some() && known.note(&idle).is_some());
        let good = Check { not_ruled_out: vec!["slowed-daily"], ..finding("cooling", Level::Good, "", None) };
        let left = forget_in(&file, &known.solved(&[good])).unwrap();
        assert!(left.note(&daily).is_some() && left.note(&idle).is_none());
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
            assert!(put(&file, &battery).note(&battery).is_some());
            assert_eq!(names(&file), ["known.json", "known.json.broken"]);
            let kept = fs::read_to_string(file.with_extension("json.broken")).unwrap();
            assert_eq!(kept, broken);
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
        put(&file, &battery);
        forget_in(&file, &[note_name(&battery)]).unwrap();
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
        assert!(put_aside_in(&file, &battery, String::new()).is_err());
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
        assert!(load_from(&real).note(&battery).is_some());
    }

    #[test]
    fn two_windows_keep_the_notes_of_each_other() {
        let (_dir, file) = place();
        let (one, other) = (
            finding("wifi", Level::Suggestion, "crashes", None),
            finding("trim", Level::Suggestion, "off", None),
        );
        put(&file, &one);
        // The second window started before that and never heard of it.
        put(&file, &other);
        let known = load_from(&file);
        assert!(known.note(&one).is_some() && known.note(&other).is_some());
    }
}
