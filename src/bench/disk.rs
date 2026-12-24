//! The disk speed test: six short `fio` runs on one temporary file.

use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{DISK_TESTS, Speed, round1, wait_until};
use crate::lang::Lang;
use crate::util::{self, Group};

const TEST_FILE: &str = "sehatop-disk-test.bin";
/// The test itself writes less than half of this. The rest keeps the system working meanwhile.
const FREE_NEEDED: u64 = 8_000_000_000;
/// Lets the SSD finish its own work, so one test doesn't slow down the next.
const PAUSE: Duration = Duration::from_secs(2);
/// A test runs for 6 seconds. The first one also writes the file, which takes a minute at the
/// 20 MB/s of a slow memory card. After this long the disk is stuck.
const LONGEST_TEST: Duration = Duration::from_secs(180);

/// How fio sends several requests at once, best first. libaio keeps the results comparable with the
/// older tool, but some distributions have it in a package of its own. io_uring does the same job.
/// The engines that are always there (sync, psync) send one request after another, which would show
/// a much slower disk.
const ENGINES: [&str; 2] = ["libaio", "io_uring"];

struct Test {
    mode: &'static str,
    block: &'static str,
    /// Requests waiting at the same time, per job.
    depth: u32,
    jobs: u32,
    /// Most that each job writes, in MiB. Keeps the whole test light for the SSD.
    write_limit: Option<u32>,
}

/// In the order of `DISK_TESTS`, with the settings of the older tool.
const TESTS: [Test; 6] = [
    Test { mode: "read", block: "1M", depth: 8, jobs: 1, write_limit: None },
    Test { mode: "randread", block: "4k", depth: 32, jobs: 4, write_limit: None },
    Test { mode: "randread", block: "4k", depth: 1, jobs: 1, write_limit: None },
    Test { mode: "write", block: "1M", depth: 8, jobs: 1, write_limit: Some(1024) },
    Test { mode: "randwrite", block: "4k", depth: 32, jobs: 4, write_limit: Some(64) },
    Test { mode: "randwrite", block: "4k", depth: 1, jobs: 1, write_limit: Some(1024) },
];

/// Run the six `fio` tests. `on_result` gets the index into `DISK_TESTS`. Returns the `data` of
/// a `disk` history entry, or a sentence for the user when it can't run.
pub fn disk_speed(
    cancel: &AtomicBool,
    lang: Lang,
    mut on_result: impl FnMut(usize, Option<Speed>),
) -> Result<Value, String> {
    if !util::has("fio") {
        let text = (
            "The disk test needs fio. Install it with your package manager.",
            "Tes disk butuh fio. Pasang lewat package manager kamu.",
        );
        return Err(lang.t(text.0, text.1).to_string());
    }
    let folder = util::home().join(".cache/sehatop");
    let _file = TestFile::create(&folder, lang)?;
    enough_room(&folder, lang)?;
    let engine = engine(&util::run(&["fio", "--enghelp"], Duration::from_secs(10)).stdout);
    let mut results = serde_json::Map::new();
    let disk = disk_of(&folder);
    let (mut others, mut watched) = (0, Duration::ZERO);
    for (i, test) in TESTS.iter().enumerate() {
        if i > 0 {
            let (begin, before) = (Instant::now(), disk.as_deref().and_then(moved));
            if !wait_until(begin + PAUSE, cancel) {
                break;
            }
            if let Some((before, after)) = before.zip(disk.as_deref().and_then(moved)) {
                others += after.saturating_sub(before);
                watched += begin.elapsed();
            }
        }
        let output = run_fio(test, engine, &folder, cancel);
        // Stopped halfway, so there is no result, which is not the same as a failed test.
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let speed = output.as_deref().ok().and_then(parse_fio);
        // What stops the first test stops all of them, such as a missing engine or a file system
        // without direct access. fio knows the reason.
        if i == 0 && speed.is_none() {
            return Err(cannot_run(&output.err().unwrap_or_default(), lang));
        }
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

/// The first of `ENGINES` in the output of `fio --enghelp`. If it has neither, fio says so itself.
fn engine(list: &str) -> &'static str {
    let listed = |name: &&str| list.lines().any(|line| line.trim() == *name);
    ENGINES.into_iter().find(listed).unwrap_or(ENGINES[0])
}

/// `words` is what fio wrote. Its first line has the reason, the others follow from it.
fn cannot_run(words: &str, lang: Lang) -> String {
    let reason = words.lines().map(str::trim).find(|line| !line.is_empty());
    match reason.map(|line| line.strip_prefix("fio: ").unwrap_or(line)) {
        Some(reason) => lang.t(
            format!("fio could not run the disk test: {reason}"),
            format!("fio tidak bisa menjalankan tes disk: {reason}"),
        ),
        None => {
            lang.t("fio could not run the disk test.", "fio tidak bisa menjalankan tes disk.").to_string()
        }
    }
}

fn enough_room(folder: &Path, lang: Lang) -> Result<(), String> {
    // Unknown is no reason to stop: fio itself stops when the disk is full.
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

/// The file `fio` reads and writes. Removed when it goes out of scope, so also after a panic.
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

fn arguments(test: &Test, engine: &str) -> Vec<String> {
    let mut args = vec![
        "--name=sehatop".to_string(),
        // Only the name: in a longer path fio would take a colon as the start of another file.
        format!("--filename={TEST_FILE}"),
        "--size=1G".to_string(),
        "--direct=1".to_string(),
        format!("--ioengine={engine}"),
        format!("--rw={}", test.mode),
        format!("--bs={}", test.block),
        format!("--iodepth={}", test.depth),
        format!("--numjobs={}", test.jobs),
        // As processes, fio's jobs leave our process group and would outlive a cancelled test.
        "--thread".to_string(),
        "--group_reporting".to_string(),
        "--runtime=5".to_string(),
        "--output-format=json".to_string(),
    ];
    match test.write_limit {
        Some(limit) => args.push(format!("--io_size={limit}M")),
        None => args.extend(["--time_based".to_string(), "--ramp_time=1".to_string()]),
    }
    args
}

/// Its output. When it failed, what it wrote about that; nothing when it was stopped.
fn run_fio(test: &Test, engine: &str, folder: &Path, cancel: &AtomicBool) -> Result<String, String> {
    let mut command = Command::new("fio");
    command.args(arguments(test, engine)).current_dir(folder).env("LC_ALL", "C");
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut fio = Group::spawn(&mut command).map_err(|e| e.to_string())?;
    let (output, errors) = (fio.stdout().map(read_all), fio.stderr().map(read_all));
    let deadline = Instant::now() + LONGEST_TEST;
    while !fio.ended() {
        if Instant::now() > deadline || !wait_until(Instant::now() + Duration::from_millis(100), cancel) {
            return Err(String::new());
        }
    }
    let ok = fio.finish().is_some_and(|status| status.success());
    // It has ended, so the rest of its output arrives at once.
    let text = |from: Option<Receiver<String>>| {
        from.and_then(|rx| rx.recv_timeout(Duration::from_secs(5)).ok()).unwrap_or_default()
    };
    if ok { Ok(text(output)) } else { Err(text(errors)) }
}

/// Read in a thread, or fio would wait for us as soon as the pipe is full.
fn read_all(mut pipe: impl Read + Send + 'static) -> Receiver<String> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        let _ = tx.send(String::from_utf8_lossy(&bytes).into_owned());
    });
    rx
}

/// The result of the direction that did something. fio may print notes before the JSON.
fn parse_fio(text: &str) -> Option<Speed> {
    let json = &text[text.find('{')?..];
    let output = serde_json::Deserializer::from_str(json).into_iter::<Value>().next()?.ok()?;
    let job = output.get("jobs")?.get(0)?;
    let used = |side: &&Value| side["io_bytes"].as_f64().is_some_and(|bytes| bytes > 0.0);
    let side = ["read", "write"].iter().filter_map(|name| job.get(name)).find(used)?;
    let latency = |name: &str| side[name]["mean"].as_f64().filter(|ns| *ns > 0.0);
    Some(Speed {
        // fio reports KiB/s, so this is MiB/s although it is shown as MB/s. The older tool stored
        // it like this, and a better unit would look like a faster disk in the history.
        mb_s: round1(side["bw"].as_f64()? / 1024.0),
        iops: side["iops"].as_f64()?.round(),
        lat_us: latency("clat_ns").or_else(|| latency("lat_ns")).map(|ns| round1(ns / 1000.0)),
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::super::DISK_TEST_WRITES_GB;
    use super::*;

    const READ: &str = r#"fio: a note before the result
{
  "fio version" : "fio-3.36",
  "jobs" : [
    {
      "jobname" : "sehatop",
      "read" : {
        "io_bytes" : 10737418240, "bw" : 2187264, "iops" : 2136.4321,
        "clat_ns" : { "min" : 100, "max" : 900000, "mean" : 3712345.678 }
      },
      "write" : { "io_bytes" : 0, "bw" : 0, "iops" : 0.0, "clat_ns" : { "mean" : 0.0 } }
    }
  ]
}
"#;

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
    fn fio_results_are_read_from_the_side_that_worked() {
        let speed = parse_fio(READ).unwrap();
        assert_eq!(speed, Speed { mb_s: 2136.0, iops: 2136.0, lat_us: Some(3712.3) });
        let write = r#"{"jobs":[{"read":{"io_bytes":0,"bw":0,"iops":0},
            "write":{"io_bytes":4096,"bw":512,"iops":127.6,"lat_ns":{"mean":7800.0}}}]}"#;
        assert_eq!(parse_fio(write), Some(Speed { mb_s: 0.5, iops: 128.0, lat_us: Some(7.8) }));
        let plain = r#"{"jobs":[{"read":{"io_bytes":4096,"bw":1024,"iops":1.0}}]} and more"#;
        assert_eq!(parse_fio(plain), Some(Speed { mb_s: 1.0, iops: 1.0, lat_us: None }));
    }

    #[test]
    fn broken_fio_output_gives_no_result() {
        let cut = &READ[..READ.len() / 2];
        let idle = r#"{"jobs":[{"read":{"io_bytes":0},"write":{"io_bytes":0}}]}"#;
        for text in ["", "fio: engine not found", "{", "{}", r#"{"jobs":[]}"#, r#"{"jobs":7}"#, cut, idle] {
            assert_eq!(parse_fio(text), None, "{text}");
        }
    }

    #[test]
    fn libaio_is_used_where_fio_has_it() {
        let list = |names: &str| format!("Available IO engines:\n\t{}\n", names.replace(' ', "\n\t"));
        assert_eq!(engine(&list("io_uring io_uring_cmd libaio sync")), "libaio");
        assert_eq!(engine(&list("io_uring_cmd io_uring sync psync")), "io_uring");
        // io_uring_cmd is something else. fio then says itself what is missing.
        assert_eq!(engine(&list("io_uring_cmd sync")), "libaio");
        assert_eq!(engine(""), "libaio");
        assert!(arguments(&TESTS[0], "io_uring").contains(&"--ioengine=io_uring".to_string()));
    }

    #[test]
    fn the_reason_comes_from_fio() {
        let words = "\nfio: engine libaio not loadable\nfio: failed to load engine\n";
        assert_eq!(
            cannot_run(words, Lang::En),
            "fio could not run the disk test: engine libaio not loadable"
        );
        assert_eq!(cannot_run("Killed", Lang::Id), "fio tidak bisa menjalankan tes disk: Killed");
        assert_eq!(cannot_run(" \n", Lang::En), "fio could not run the disk test.");
    }

    #[test]
    fn settings_match_the_labels_and_the_promised_amount() {
        let mut written = 1024;
        for (test, (key, label, _)) in TESTS.iter().zip(DISK_TESTS) {
            assert_eq!(test.mode.contains("write"), label.starts_with("Write"), "{key}");
            assert_eq!(test.write_limit.is_some(), label.starts_with("Write"), "{key}");
            assert_eq!(test.block == "1M", label.contains("large"), "{key}");
            assert!(key.contains(&format!("Q{}", test.depth)), "{key}");
            written += test.write_limit.unwrap_or(0) * test.jobs;
        }
        assert!(f64::from(written) * 1_048_576.0 <= DISK_TEST_WRITES_GB * 1e9);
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
