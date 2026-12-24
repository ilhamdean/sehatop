//! The disk speed test: six short tests that read or write one temporary file.

use std::fs::{File, OpenOptions};
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::panic::resume_unwind;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use rustix::fs::{FallocateFlags, OFlags};
use serde_json::Value;

use super::{DISK_TESTS, Speed, round1, wait_until};
use crate::lang::Lang;
use crate::util;

const TEST_FILE: &str = "sehatop-disk-test.bin";
/// The test itself writes less than half of this. The rest keeps the system working meanwhile.
const FREE_NEEDED: u64 = 8_000_000_000;
/// Filling the file takes a minute at the 20 MB/s of a slow memory card. After this long the disk
/// is stuck.
const LONGEST_FILL: Duration = Duration::from_secs(180);

/// Sizes in bytes.
const MIB: u64 = 1 << 20;
const LARGE: u64 = MIB;
const SMALL: u64 = 4096;
/// Direct access needs memory, places and sizes in multiples of this. No common disk needs more.
const PAGE: usize = 4096;

struct Test {
    /// Bytes per request.
    block: u64,
    /// All over the file instead of one block after the other.
    random: bool,
    /// Each has one request waiting. The disk sees as many at a time as with one thread that hands
    /// in several, and this needs nothing but the standard library.
    threads: u32,
    /// Most bytes to write, which keeps the whole test light for the SSD. `None` reads.
    write_limit: Option<u64>,
}

/// In the order of `DISK_TESTS`, with the settings of the older tool.
const TESTS: [Test; 6] = [
    Test { block: LARGE, random: false, threads: 8, write_limit: None },
    Test { block: SMALL, random: true, threads: 128, write_limit: None },
    Test { block: SMALL, random: true, threads: 1, write_limit: None },
    Test { block: LARGE, random: false, threads: 8, write_limit: Some(1024 * MIB) },
    Test { block: SMALL, random: true, threads: 128, write_limit: Some(256 * MIB) },
    Test { block: SMALL, random: true, threads: 1, write_limit: Some(1024 * MIB) },
];

/// How large the file is and how long a test takes. Our own tests use less.
struct Scale {
    file_size: u64,
    /// The start of a read test, which doesn't count: the disk may have to wake up first. A write
    /// test has none, or it would reach its limit before anything was measured.
    ramp: Duration,
    /// After this and the ramp, no new request starts.
    time: Duration,
    /// Lets the SSD finish its own work, so one test doesn't slow down the next.
    pause: Duration,
    /// Go past the memory of the system, which would answer much faster than the disk.
    direct: bool,
}

const FULL: Scale = Scale {
    file_size: 1024 * MIB,
    ramp: Duration::from_secs(1),
    time: Duration::from_secs(5),
    pause: Duration::from_secs(2),
    direct: true,
};

/// Run the six tests. `on_result` gets the index into `DISK_TESTS`. Returns the `data` of a `disk`
/// history entry, or a sentence for the user when it can't run.
pub fn disk_speed(
    cancel: &AtomicBool,
    lang: Lang,
    on_result: impl FnMut(usize, Option<Speed>),
) -> Result<Value, String> {
    let folder = util::home().join(".cache/sehatop");
    let file = TestFile::create(&folder, lang)?;
    enough_room(&folder, lang)?;
    run_tests(&file, &FULL, cancel, lang, on_result)
}

fn run_tests(
    path: &TestFile,
    scale: &Scale,
    cancel: &AtomicBool,
    lang: Lang,
    mut on_result: impl FnMut(usize, Option<Speed>),
) -> Result<Value, String> {
    let file = open(&path.0, scale.direct).map_err(|e| cannot_run(&e, lang))?;
    fill(&file, scale, cancel).map_err(|e| cannot_run(&e, lang))?;
    let mut results = serde_json::Map::new();
    let disk = path.0.parent().and_then(disk_of);
    let (mut others, mut watched) = (0, Duration::ZERO);
    for (i, test) in TESTS.iter().enumerate() {
        if i > 0 {
            let (begin, before) = (Instant::now(), disk.as_deref().and_then(moved));
            if !wait_until(begin + scale.pause, cancel) {
                break;
            }
            if let Some((before, after)) = before.zip(disk.as_deref().and_then(moved)) {
                others += after.saturating_sub(before);
                watched += begin.elapsed();
            }
        }
        let done = run(&file, scale, test, cancel);
        // Stopped halfway, so there is no result, which is not the same as a failed test.
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let speed = match done {
            Ok(done) => done.speed(test.block),
            // What stops the first test stops all of them.
            Err(e) if i == 0 => return Err(cannot_run(&e, lang)),
            Err(_) => None,
        };
        on_result(i, speed);
        let value = speed.and_then(|s| serde_json::to_value(s).ok());
        results.insert(DISK_TESTS[i].0.to_string(), value.unwrap_or(Value::Null));
    }
    // Nothing of ours runs during the pauses, so what the disk does then is the work of others.
    let others = (!watched.is_zero()).then(|| round1(others as f64 / 1e6 / watched.as_secs_f64()));
    Ok(serde_json::json!({
        "tests": results,
        "cancelled": cancel.load(Ordering::Relaxed),
        "others_mb_s": others,
    }))
}

/// Less than this is the normal background work of a system.
const OTHERS_BUSY_MB_S: f64 = 10.0;

/// What to know about the result of `disk_speed`.
pub fn disk_verdict(data: &Value, lang: Lang) -> String {
    if data["others_mb_s"].as_f64().is_some_and(|speed| speed >= OTHERS_BUSY_MB_S) {
        return lang
            .t(
                "Other programs were using the disk too, so it may be faster than this. Close them, then \
                 test again.",
                "Program lain juga sedang memakai disk, jadi aslinya mungkin lebih cepat dari ini. Tutup \
                 dulu, lalu tes lagi.",
            )
            .to_string();
    }
    lang.t("The test is finished.", "Tesnya sudah selesai.").to_string()
}

/// The counters of the disk that holds this folder. btrfs has none under this number.
fn disk_of(folder: &Path) -> Option<PathBuf> {
    let device = std::fs::metadata(folder).ok()?.dev();
    let (major, minor) = (rustix::fs::major(device), rustix::fs::minor(device));
    whole_disk(Path::new(&format!("/sys/dev/block/{major}:{minor}")))
}

/// A partition lies inside the folder of its disk. The whole disk counts, because swap often has a
/// partition of its own and slows down the others.
fn whole_disk(device: &Path) -> Option<PathBuf> {
    let device = device.canonicalize().ok()?;
    let disk = if device.join("partition").exists() { device.parent()? } else { &device };
    let counters = disk.join("stat");
    counters.exists().then_some(counters)
}

/// Bytes read and written since the start of the system.
fn moved(counters: &Path) -> Option<u64> {
    parse_moved(&util::read(counters)?)
}

/// The third number counts what was read, the seventh what was written, in units of 512 bytes.
fn parse_moved(counters: &str) -> Option<u64> {
    let number = |i| counters.split_whitespace().nth(i)?.parse::<u64>().ok();
    Some((number(2)? + number(6)?) * 512)
}

fn cannot_run(error: &io::Error, lang: Lang) -> String {
    // Our requests are always valid, so this is how a file system refuses direct access.
    if error.kind() == io::ErrorKind::InvalidInput {
        let text = (
            "The disk speed can't be measured here, because your home folder doesn't allow direct access to \
             the disk. This can happen when the folder is encrypted or on a network.",
            "Kecepatan disk tidak bisa diukur di sini, karena folder home kamu tidak mengizinkan akses \
             langsung ke disk. Ini bisa terjadi kalau foldernya dienkripsi atau ada di jaringan.",
        );
        return lang.t(text.0, text.1).to_string();
    }
    lang.t(format!("The disk test could not run: {error}"), format!("Tes disk tidak bisa jalan: {error}"))
}

fn enough_room(folder: &Path, lang: Lang) -> Result<(), String> {
    // Unknown is no reason to stop: the test itself stops when the disk is full.
    let Ok(disk) = rustix::fs::statvfs(folder) else { return Ok(()) };
    let free = disk.f_bavail.saturating_mul(disk.f_frsize);
    if free >= FREE_NEEDED {
        return Ok(());
    }
    let (needed, free) = (lang.size(FREE_NEEDED), lang.size(free));
    Err(lang.t(
        format!("The disk test needs {needed} of free space, only {free} is left."),
        format!("Tes disk butuh ruang kosong {needed}, sisanya hanya {free}."),
    ))
}

/// The file that the tests read and write. Removed when it goes out of scope, so also after a panic.
struct TestFile(PathBuf);

impl TestFile {
    fn create(folder: &Path, lang: Lang) -> Result<TestFile, String> {
        let path = folder.join(TEST_FILE);
        let failed = |e: std::io::Error| {
            let shown = util::tilde(&path);
            lang.t(
                format!("The test file {shown} could not be created ({e})."),
                format!("File tes {shown} tidak bisa dibuat ({e})."),
            )
        };
        std::fs::create_dir_all(folder).map_err(failed)?;
        match path.symlink_metadata() {
            Ok(meta) if !meta.is_file() => {
                let shown = util::tilde(&path);
                return Err(lang.t(
                    format!("Something else is in the place of the test file {shown}. Move it away first."),
                    format!("Ada hal lain di tempat file tes {shown}. Pindahkan dulu."),
                ));
            }
            // Left by a test that was killed. Never written to again: a hard link would lead the
            // test into another file.
            Ok(_) => std::fs::remove_file(&path).map_err(failed)?,
            Err(_) => {}
        }
        // Fails when something appeared at this path in the meantime.
        std::fs::File::create_new(&path).map_err(failed)?;
        Ok(TestFile(path))
    }
}

impl Drop for TestFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn open(path: &Path, direct: bool) -> io::Result<File> {
    let direct = if direct { OFlags::DIRECT } else { OFlags::empty() };
    let flags = OFlags::NOFOLLOW | direct;
    OpenOptions::new().read(true).write(true).custom_flags(flags.bits() as i32).open(path)
}

/// Write the whole file once. The disk would not really read the parts that were never written.
fn fill(file: &File, scale: &Scale, cancel: &AtomicBool) -> io::Result<()> {
    // Keeps the file in one piece. Where the file system can't do that, writing makes the room.
    let _ = rustix::fs::fallocate(file, FallocateFlags::empty(), 0, scale.file_size);
    let whole = Test { block: LARGE, random: false, threads: 8, write_limit: Some(scale.file_size) };
    let done = run(file, &Scale { time: LONGEST_FILL, ..*scale }, &whole, cancel)?;
    match done.requests * LARGE == scale.file_size {
        // What the disk has left to do would slow down the first test.
        true => file.sync_all(),
        false if cancel.load(Ordering::Relaxed) => Ok(()),
        false => Err(io::ErrorKind::TimedOut.into()),
    }
}

/// More than enough to start 128 threads. All of them begin at the same moment then, and starting
/// them is not measured.
const HEAD_START: Duration = Duration::from_millis(50);
/// The usual 2 MiB for each of 128 threads would be a waste.
const STACK: usize = 128 * 1024;

/// Run one test. Returns when all its threads have ended, also after a panic in one of them. A
/// request that the disk never answers can't be stopped by anybody, so this waits for it too.
fn run(file: &File, scale: &Scale, test: &Test, cancel: &AtomicBool) -> io::Result<Done> {
    let shared = Shared { file, scale, test, cancel, started: AtomicU64::new(0), failed: OnceLock::new() };
    let begin = Instant::now() + HEAD_START;
    let done = thread::scope(|scope| {
        let start = |_| {
            let thread = thread::Builder::new().stack_size(STACK);
            thread.spawn_scoped(scope, || shared.work(begin)).map_err(|e| shared.failed.set(e)).ok()
        };
        let threads: Vec<_> = (0..test.threads).map_while(start).collect();
        let each = threads.into_iter().map(|t| t.join().unwrap_or_else(|panic| resume_unwind(panic)));
        each.fold(Done::default(), Done::plus)
    });
    shared.failed.into_inner().map_or(Ok(done), Err)
}

/// What the threads of one test share.
struct Shared<'a> {
    file: &'a File,
    scale: &'a Scale,
    test: &'a Test,
    cancel: &'a AtomicBool,
    /// How many requests were started.
    started: AtomicU64,
    /// The first error. The other threads stop then.
    failed: OnceLock<io::Error>,
}

impl Shared<'_> {
    /// One request after another, until the time is over or enough was written.
    fn work(&self, begin: Instant) -> Done {
        let writes = self.test.write_limit.is_some();
        let from = begin + if writes { Duration::ZERO } else { self.scale.ramp };
        let end = from + self.scale.time;
        let random = RandomState::new();
        let mut memory = vec![0; self.test.block as usize + PAGE];
        // Also before reading, because the first use of new memory takes time.
        scramble(&mut memory, 8, &random, u64::MAX);
        let block = aligned(&mut memory);
        let mut done = Done::default();
        thread::sleep(begin.saturating_duration_since(Instant::now()));
        while !self.cancel.load(Ordering::Relaxed) && self.failed.get().is_none() {
            let turn = self.started.fetch_add(1, Ordering::Relaxed);
            if self.test.write_limit.is_some_and(|limit| turn >= limit / self.test.block) {
                break;
            }
            if writes {
                scramble(block, PAGE, &random, turn);
            }
            let place = self.place(turn, &random);
            let start = Instant::now();
            let result = match writes {
                true => self.file.write_all_at(block, place),
                false => self.file.read_exact_at(block, place),
            };
            if let Err(e) = result {
                let _ = self.failed.set(e);
                break;
            }
            let now = Instant::now();
            if now >= from {
                done = done.plus(Done { requests: 1, waited: now - start, time: now - from });
            }
            // Looked at last, so that there is a result even when everything is slow.
            if now >= end {
                break;
            }
        }
        done
    }

    /// Where in the file a request goes. After the last block comes the first again.
    fn place(&self, turn: u64, random: &RandomState) -> u64 {
        let number = if self.test.random { random.hash_one(turn) } else { turn };
        number % (self.scale.file_size / self.test.block) * self.test.block
    }
}

/// The part of `memory` that starts at a multiple of `PAGE`. It is one `PAGE` shorter.
fn aligned(memory: &mut [u8]) -> &mut [u8] {
    let (start, size) = (memory.as_ptr().align_offset(PAGE), memory.len() - PAGE);
    &mut memory[start..start + size]
}

/// Put 8 random bytes at every `step`, others in every `turn`. Some disks and file systems compress
/// data or store equal pages only once, which would look like a faster disk.
fn scramble(memory: &mut [u8], step: usize, random: &RandomState, turn: u64) {
    for (i, part) in memory.chunks_exact_mut(step).enumerate() {
        part[..8].copy_from_slice(&random.hash_one((turn, i)).to_le_bytes());
    }
}

/// What was measured.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Done {
    requests: u64,
    /// The time of every request, added up.
    waited: Duration,
    /// Until the last request was done, without the ramp.
    time: Duration,
}

impl Done {
    /// Together with what was done at the same time.
    fn plus(self, other: Done) -> Done {
        Done {
            requests: self.requests + other.requests,
            waited: self.waited + other.waited,
            time: self.time.max(other.time),
        }
    }

    fn speed(&self, block: u64) -> Option<Speed> {
        let iops = self.requests as f64 / self.time.as_secs_f64();
        (self.requests > 0).then(|| Speed {
            // This is MiB/s although it is shown as MB/s. The older tool stored it like this, and a
            // better unit would look like a faster disk in the history.
            mb_s: round1(iops * block as f64 / MIB as f64),
            iops: iops.round(),
            lat_us: Some(round1(self.waited.as_secs_f64() * 1e6 / self.requests as f64)),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use super::super::DISK_TEST_WRITES_GB;
    use super::*;

    /// Without direct access, which not every temporary folder allows.
    const TINY: Scale = Scale {
        file_size: 4 * MIB,
        ramp: Duration::from_millis(5),
        time: Duration::from_millis(30),
        pause: Duration::ZERO,
        direct: false,
    };
    static GO: AtomicBool = AtomicBool::new(false);
    const LONG: Duration = Duration::from_secs(60);

    /// A test file in a temporary folder, which is removed with the first value.
    fn test_file() -> (tempfile::TempDir, TestFile) {
        let dir = tempfile::tempdir().unwrap();
        let file = TestFile::create(dir.path(), Lang::En).unwrap();
        (dir, file)
    }

    fn filled() -> (tempfile::TempDir, TestFile, File) {
        let (dir, path) = test_file();
        let file = open(&path.0, false).unwrap();
        fill(&file, &TINY, &GO).unwrap();
        (dir, path, file)
    }

    #[test]
    fn a_disk_that_others_use_is_not_judged() {
        let stat = "  201 5 4000 77 300 9 6000 88 0 120 165 0 0 0 0 0 0";
        assert_eq!(parse_moved(stat), Some(10_000 * 512));
        assert_eq!(parse_moved("201 5"), None);
        let text = |others: Value| disk_verdict(&serde_json::json!({ "others_mb_s": others }), Lang::En);
        assert!(text(serde_json::json!(265.0)).starts_with("Other programs were using the disk too"));
        for quiet in [serde_json::json!(2.5), Value::Null] {
            assert_eq!(text(quiet), "The test is finished.");
        }
    }

    #[test]
    fn a_partition_is_counted_with_its_whole_disk() {
        let sys = tempfile::tempdir().unwrap();
        let disk = sys.path().canonicalize().unwrap().join("nvme0n1");
        let part = disk.join("nvme0n1p3");
        std::fs::create_dir_all(&part).unwrap();
        for file in [disk.join("stat"), part.join("stat"), part.join("partition")] {
            std::fs::write(file, "3").unwrap();
        }
        let link = sys.path().join("259:3");
        std::os::unix::fs::symlink(&part, &link).unwrap();
        assert_eq!(whole_disk(&link), Some(disk.join("stat")));
        assert_eq!(whole_disk(&disk), Some(disk.join("stat")));
        assert_eq!(whole_disk(&sys.path().join("0:45")), None);
    }

    #[test]
    fn every_test_gives_a_result() {
        let (_dir, file) = test_file();
        let mut seen = Vec::new();
        let data = run_tests(&file, &TINY, &GO, Lang::En, |i, speed| seen.push((i, speed))).unwrap();
        assert_eq!(data["cancelled"], false);
        assert_eq!(seen.len(), TESTS.len());
        for (i, (index, speed)) in seen.into_iter().enumerate() {
            let speed = speed.unwrap();
            assert_eq!(index, i);
            assert!(speed.mb_s > 0.0 && speed.iops > 0.0 && speed.lat_us > Some(0.0), "{i}: {speed:?}");
            assert_eq!(data["tests"][DISK_TESTS[i].0], serde_json::to_value(speed).unwrap());
        }
    }

    #[test]
    fn requests_and_their_times_fit_the_length_of_the_test() {
        let (_dir, _path, file) = filled();
        for test in &TESTS {
            let begin = Instant::now();
            let done = run(&file, &TINY, test, &GO).unwrap();
            assert!(done.requests > 0);
            assert!(done.time <= begin.elapsed());
            // No thread waits longer than the test takes.
            assert!(done.waited <= (done.time + TINY.ramp) * test.threads, "{done:?}");
        }
    }

    #[test]
    fn speed_is_shown_in_the_units_of_the_older_tool() {
        let one =
            Done { requests: 1000, waited: Duration::from_millis(3712), time: Duration::from_millis(400) };
        let both = one.plus(Done { time: Duration::from_millis(500), ..one });
        let speed = |mb_s| Some(Speed { mb_s, iops: 4000.0, lat_us: Some(3712.0) });
        assert_eq!((both.speed(LARGE), both.speed(SMALL)), (speed(4000.0), speed(15.6)));
        assert_eq!(Done::default().speed(LARGE), None);
    }

    #[test]
    fn filling_leaves_no_holes_and_no_equal_pages() {
        let (_dir, path, _file) = filled();
        let bytes = fs::read(&path.0).unwrap();
        assert_eq!(bytes.len() as u64, TINY.file_size);
        let pages: HashSet<&[u8]> = bytes.chunks(PAGE).collect();
        assert_eq!(pages.len(), bytes.len() / PAGE);
        // A hole reads as zeros.
        assert!(!pages.contains([0; PAGE].as_slice()));
    }

    #[test]
    fn writing_stops_exactly_at_the_limit() {
        let (_dir, path, file) = filled();
        let before = fs::read(&path.0).unwrap();
        // Half of the file is written once, the rest is left alone.
        let half = Test { block: SMALL, random: false, threads: 8, write_limit: Some(TINY.file_size / 2) };
        let done = run(&file, &Scale { time: LONG, ..TINY }, &half, &GO).unwrap();
        assert_eq!(done.requests * SMALL, TINY.file_size / 2);
        let after = fs::read(&path.0).unwrap();
        let changed: Vec<bool> = before.chunks(PAGE).zip(after.chunks(PAGE)).map(|(a, b)| a != b).collect();
        let (first, rest) = changed.split_at(changed.len() / 2);
        assert!(first.iter().all(|changed| *changed));
        assert!(rest.iter().all(|changed| !changed));
        let written: HashSet<&[u8]> = after.chunks(PAGE).take(first.len()).collect();
        assert_eq!(written.len(), first.len());
    }

    #[test]
    fn requests_stay_inside_the_file() {
        let (_dir, _path, file) = filled();
        let place = |test, turn, random: &RandomState| {
            let (started, failed) = (AtomicU64::new(0), OnceLock::new());
            Shared { file: &file, scale: &TINY, test, cancel: &GO, started, failed }.place(turn, random)
        };
        let random = RandomState::new();
        let places: HashSet<u64> = (0..50_000).map(|turn| place(&TESTS[1], turn, &random)).collect();
        assert!(places.iter().all(|place| place % SMALL == 0 && *place < TINY.file_size));
        // The whole file is used, also the last block.
        assert_eq!(places.len() as u64, TINY.file_size / SMALL);
        let places: Vec<u64> = (0..6).map(|turn| place(&TESTS[0], turn, &random) / MIB).collect();
        assert_eq!(places, [0, 1, 2, 3, 0, 1]);
    }

    #[test]
    fn memory_is_aligned_for_direct_access() {
        for size in [SMALL, LARGE] {
            let mut memory = vec![0; size as usize + PAGE];
            let block = aligned(&mut memory);
            assert_eq!((block.len() as u64, block.as_ptr().align_offset(PAGE)), (size, 0));
        }
    }

    #[test]
    fn stopping_ends_a_long_test_and_is_no_error() {
        let (_dir, file) = test_file();
        let (scale, cancel) = (Scale { ramp: LONG, time: LONG, ..TINY }, AtomicBool::new(false));
        let begin = Instant::now();
        let data = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(200));
                cancel.store(true, Ordering::Relaxed);
            });
            run_tests(&file, &scale, &cancel, Lang::En, |_, _| panic!("nothing was finished"))
        });
        assert!(begin.elapsed() < LONG / 2);
        let data = data.unwrap();
        assert_eq!((&data["cancelled"], &data["tests"]), (&Value::Bool(true), &serde_json::json!({})));
    }

    #[test]
    fn stopping_between_two_tests_keeps_what_was_measured() {
        let (_dir, file) = test_file();
        let cancel = AtomicBool::new(false);
        let stop = |_, _| cancel.store(true, Ordering::Relaxed);
        let data = run_tests(&file, &TINY, &cancel, Lang::En, stop).unwrap();
        assert_eq!(data["cancelled"], true);
        assert_eq!(data["tests"].as_object().unwrap().len(), 1);
    }

    #[test]
    fn the_first_error_ends_the_test_and_is_the_reason() {
        let (_dir, path, _file) = filled();
        let read_only = File::open(&path.0).unwrap();
        let begin = Instant::now();
        let error = run(&read_only, &Scale { time: LONG, ..TINY }, &TESTS[4], &GO).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(9));
        assert!(begin.elapsed() < LONG / 2);
        assert_eq!(fill(&read_only, &TINY, &GO).unwrap_err().raw_os_error(), Some(9));
        // Nothing can run without the file.
        fs::remove_file(&path.0).unwrap();
        let none = |_, _| panic!("there is no result");
        let text = run_tests(&path, &TINY, &GO, Lang::En, none).unwrap_err();
        assert_eq!(text, "The disk test could not run: No such file or directory (os error 2)");
        let text = run_tests(&path, &TINY, &GO, Lang::Id, none).unwrap_err();
        assert_eq!(text, "Tes disk tidak bisa jalan: No such file or directory (os error 2)");
    }

    #[test]
    fn a_later_error_fails_only_its_own_test() {
        let (_dir, path) = test_file();
        let mut worked = Vec::new();
        // An empty file can't be read any more, but it can be written again.
        run_tests(&path, &TINY, &GO, Lang::En, |i, speed| {
            worked.push(speed.is_some());
            if i == 0 {
                fs::write(&path.0, "").unwrap();
            }
        })
        .unwrap();
        assert_eq!(worked, [true, false, false, true, true, true]);
    }

    #[test]
    fn a_folder_without_direct_access_is_explained() {
        let refused = io::Error::from_raw_os_error(22);
        assert!(cannot_run(&refused, Lang::En).contains("doesn't allow direct access"));
        assert!(cannot_run(&refused, Lang::Id).contains("tidak mengizinkan akses langsung"));
    }

    #[test]
    fn a_panic_in_a_thread_goes_on_and_leaves_no_file() {
        let (dir, file) = test_file();
        // An empty file has no place for a request, so looking for one panics.
        let scale = Scale { file_size: 0, ..TINY };
        let result = catch_unwind(AssertUnwindSafe(move || {
            let file = file;
            run_tests(&file, &scale, &GO, Lang::En, |_, _| {})
        }));
        assert!(result.is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn settings_match_the_labels_and_the_promised_amount() {
        let mut written = FULL.file_size;
        for (test, (key, label, _)) in TESTS.iter().zip(DISK_TESTS) {
            assert_eq!(test.write_limit.is_some(), label.starts_with("Write"), "{key}");
            assert_eq!(test.block == LARGE, label.contains("large"), "{key}");
            assert_eq!(test.random, key.contains("acak"), "{key}");
            // Q32T4 means that each of 4 jobs has 32 requests waiting.
            let waiting = key.rsplit('Q').next().unwrap().split('T').map(|n| n.parse::<u32>().unwrap());
            assert_eq!(test.threads, waiting.product::<u32>(), "{key}");
            written += test.write_limit.unwrap_or(0);
        }
        assert!(written as f64 <= DISK_TEST_WRITES_GB * 1e9);
    }

    #[test]
    fn the_test_file_is_removed_also_after_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("cache/sehatop");
        let result = std::panic::catch_unwind(|| {
            let _file = TestFile::create(&folder, Lang::En).unwrap();
            assert!(folder.join(TEST_FILE).is_file());
            panic!("on purpose");
        });
        assert!(result.is_err());
        assert!(!folder.join(TEST_FILE).exists());
    }

    #[test]
    fn a_leftover_file_is_replaced_and_not_written_to() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("precious"), "keep me").unwrap();
        fs::hard_link(dir.path().join("precious"), dir.path().join(TEST_FILE)).unwrap();
        let file = TestFile::create(dir.path(), Lang::En).unwrap();
        assert_eq!(fs::metadata(&file.0).unwrap().len(), 0);
        fs::write(&file.0, "test data").unwrap();
        drop(file);
        assert_eq!(fs::read_to_string(dir.path().join("precious")).unwrap(), "keep me");
    }

    #[test]
    fn anything_but_a_file_in_its_place_is_refused_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(TEST_FILE);
        fs::write(dir.path().join("precious"), "keep me").unwrap();
        symlink(dir.path().join("precious"), &path).unwrap();
        assert!(TestFile::create(dir.path(), Lang::En).is_err());
        assert!(path.is_symlink());
        assert_eq!(fs::read_to_string(dir.path().join("precious")).unwrap(), "keep me");
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(TestFile::create(dir.path(), Lang::En).is_err());
        assert!(path.is_dir());
    }
}
