//! Command line entry point. Without a command it opens the app.

use std::io::{IsTerminal, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use clap::{Parser, Subcommand};
use sehatop::lang::Lang;
use sehatop::{bench, checks, collect, history, known, report, ui, update};

/// Checks the health of a Linux laptop. Without a command it opens the app.
#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// Language of the output [default: $SEHATOP_LANG or en]
    #[arg(long, global = true, value_enum)]
    lang: Option<Lang>,
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print the result and exit
    Report,
    /// Print every reading as JSON
    Json,
    /// Load the CPU for 30 seconds and see if it overheats
    Stress {
        /// How long to load the CPU
        #[arg(short, long, default_value_t = 30, value_parser = clap::value_parser!(u64).range(5..=600))]
        seconds: u64,
    },
    /// Test the disk speed (writes about 3.5 GB)
    Disk,
    /// Save today's numbers to the history, for a timer
    Snapshot,
    /// Update sehatop to the newest version
    Update,
}

fn main() -> ExitCode {
    let args = Args::parse();
    let from_env = || match std::env::var("SEHATOP_LANG").as_deref() {
        Ok("id") => Lang::Id,
        _ => Lang::En,
    };
    let lang = args.lang.unwrap_or_else(from_env);
    match execute(args.command, lang) {
        Ok(()) => ExitCode::SUCCESS,
        // `sehatop report | head` closes the pipe early; that is not an error.
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("sehatop: {e}");
            ExitCode::FAILURE
        }
    }
}

fn execute(command: Option<Cmd>, lang: Lang) -> std::io::Result<()> {
    let mut out = std::io::stdout();
    match command {
        None => ui::run(lang),
        Some(Cmd::Report) => {
            let data = collect::collect_all();
            let found = checks::evaluate(&data, &history::load(), &known::load(), lang);
            let color = out.is_terminal() && std::env::var_os("NO_COLOR").is_none();
            out.write_all(report::render(&data, &found, lang, color).as_bytes())
        }
        Some(Cmd::Json) => {
            let data = collect::collect_all();
            let entries = history::load();
            let all = serde_json::json!({
                "snapshot": data,
                "smart_last": history::latest(&entries, "smart"),
            });
            writeln!(out, "{}", serde_json::to_string_pretty(&all)?)
        }
        Some(Cmd::Snapshot) => {
            let data = collect::collect_all();
            if let Some(smart) = history::smart_due(&history::load(), &data) {
                history::append("smart", smart)?;
            }
            let entry = history::append("snapshot", history::snapshot(&data))?;
            writeln!(out, "{} {}", lang.t("Saved", "Tersimpan"), entry.ts)
        }
        Some(Cmd::Stress { seconds }) => stress(seconds, lang),
        Some(Cmd::Disk) => disk(lang),
        Some(Cmd::Update) => update_sehatop(lang),
    }
}

/// Set by Ctrl+C (or a closed terminal), so a test can stop its load and remove its file first.
fn stop_flag() -> std::io::Result<Arc<AtomicBool>> {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let flag = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGTERM, SIGHUP] {
        signal_hook::flag::register(signal, flag.clone())?;
    }
    Ok(flag)
}

fn stopped(lang: Lang) -> std::io::Error {
    std::io::Error::other(lang.t("stopped, nothing was saved", "dihentikan, tidak ada yang disimpan"))
}

fn stress(seconds: u64, lang: Lang) -> std::io::Result<()> {
    let cancel = stop_flag()?;
    let mut out = std::io::stdout();
    let head = lang.t(["second", "temp", "MHz", "watts", "fan"], ["detik", "suhu", "MHz", "watt", "kipas"]);
    writeln!(out, "{:>6} {:>7} {:>7} {:>7} {:>7}", head[0], head[1], head[2], head[3], head[4])?;
    let show = |v: Option<f64>, digits| v.map_or("-".to_string(), |v| lang.num(v, digits));
    let mut cooling = false;
    let result = bench::cpu_stress(seconds, bench::COOLDOWN_SECONDS, &cancel, |s| {
        if s.t.round() > seconds as f64 {
            // The table is about the load. Without a word the rest would look like a program that hangs.
            if !std::mem::replace(&mut cooling, true) {
                let text = lang.t("Cooling down for a few seconds", "Mendinginkan sebentar");
                let _ = writeln!(out, "{text}");
            }
            return;
        }
        let temp = s.temp_c.map_or("-".to_string(), |v| format!("{}°C", lang.num(v, 0)));
        let row =
            format!("{:>6.0} {temp:>7} {:>7} {:>7} {:>7}", s.t, show(s.mhz, 0), show(s.w, 1), show(s.fan, 0));
        // The reader went away (`sehatop stress | head`): stop the load too.
        if writeln!(out, "{row}").is_err() {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    if cancel.load(Ordering::Relaxed) {
        return Err(stopped(lang));
    }
    history::append("stress", serde_json::to_value(&result)?)?;
    writeln!(out, "\n{}", bench::verdict(&result, lang))
}

fn disk(lang: Lang) -> std::io::Result<()> {
    let cancel = stop_flag()?;
    let mut out = std::io::stdout();
    let gb = lang.num(bench::DISK_TEST_WRITES_GB, 1);
    writeln!(
        out,
        "{}",
        lang.t(
            format!("Writing about {gb} GB, takes about a minute"),
            format!("Menulis sekitar {gb} GB, sekitar satu menit"),
        )
    )?;
    let data = bench::disk_speed(&cancel, lang, |i, speed| {
        let (_, en, id) = bench::DISK_TESTS[i];
        let value =
            speed.map_or(lang.t("failed", "gagal").to_string(), |s| format!("{} MB/s", lang.num(s.mb_s, 0)));
        if writeln!(out, "  {:<34} {value:>12}", lang.t(en, id)).is_err() {
            cancel.store(true, Ordering::Relaxed);
        }
    })
    .map_err(std::io::Error::other)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(stopped(lang));
    }
    let verdict = bench::disk_verdict(&data, &history::load(), lang);
    history::append("disk", data)?;
    writeln!(out, "\n{verdict}")
}

fn update_sehatop(lang: Lang) -> std::io::Result<()> {
    let failed = |why: update::Trouble| std::io::Error::other(why.text(lang));
    let cancel = stop_flag()?;
    let mut out = std::io::stdout();
    let (old, new) = (update::RUNNING, update::newest(&cancel).map_err(failed)?);
    if new <= old {
        let text = lang
            .t(format!("sehatop {old} is the newest version"), format!("sehatop {old} sudah versi terbaru"));
        return writeln!(out, "{text}");
    }
    let start = lang.t(
        format!("Downloading sehatop {new}, you have {old}"),
        format!("Mengunduh sehatop {new}, punyamu {old}"),
    );
    writeln!(out, "{start}")?;
    let new = update::install(new, &std::env::current_exe()?, &cancel).map_err(failed)?;
    writeln!(
        out,
        "{}",
        lang.t(format!("sehatop {new} is installed"), format!("sehatop {new} sudah terpasang"))
    )
}
