# sehatop: notes for agents

Checks the health of a Linux laptop from the terminal. Rust, Ratatui, one binary. English by default, Indonesian with `--lang id`. Public repo: `README.md` (English) and `README.id.md` stay in sync.

## Layout
- `src/model.rs`: everything that was read, as plain data. What a laptop may lack is an `Option`. Field names are the JSON names of `sehatop json`.
- `src/collect/`: read-only collectors, one thread each. Parsers are pure functions; sysfs roots can be injected.
- `src/checks/`: turns readings into the lines of the Health page. Every rule and every sentence about health lives here, none in the UI.
- `src/clean/`: finds and deletes things that take up space. The only code that deletes files. `git_index.rs` reads `.git/index` without git; what it can't read counts as committed.
- `src/bench/`: CPU load test and disk speed test. The disk test keeps the settings of the `fio` runs it replaced, because the history compares both.
- `src/brightness.rs`: puts the screen and keyboard light back after `system76-power`, which dims them with some profiles.
- `src/update.rs`: finds and installs a newer release. The only code that talks to GitHub. Only a parsed `Version` goes into an address, never text from the network.
- `src/history.rs`: append-only `history.jsonl`, trends and notes. `src/known.rs`: what the user put aside, `known.json` next to it.
- `src/ui/`: app state, drawing, and a small runtime that owns the terminal. `src/report.rs`: the same lines as plain text.
- `src/lang.rs`: `lang.t("English", "Indonesia")` keeps both texts side by side.

## Rules
- Collectors only read. Never wake the NVIDIA GPU: ask `nvidia-smi` only when `runtime_status` is already `active`.
- Missing hardware, tools and permissions are normal. They become `None` and the line is left out, never an error and never a made-up zero.
- Every threshold has its reason in a comment. "Out of memory" in the kernel log counts only when a program was killed: the NVIDIA driver and container limits print similar lines.
- SSD life is estimated from the difference between two SMART readings, never from one boot's write rate.
- Cleaning touches only what can be rebuilt or downloaded again, plus old logs and the trash, which are never ticked for the user. Docker volumes, stopped containers, models, Flatpak and Steam are listed, never deleted. A path is checked again right before it is deleted, and symlinks are never followed.
- `node_modules` and web builds are offered only in projects untouched for 30 days, with a lock file that names the package, or with their source beside them. A repository or changed code in `node_modules` keeps it. What can't be found out counts as used.
- A line of the Health page holds all its findings, the worst one first. Every finding has a `reason`, and a `weight` when it can get worse, so "I know about this" can bring it back. What a check couldn't judge goes into `not_ruled_out`: a note is only forgotten when its problem is really gone.
- Every step that changes a setting carries the command that takes it back, unless the earlier value isn't known. The setting is read again right before the change.
- No action may need a program that the user has to find and install first. If there is no way around one, the line says so before the action is chosen and offers the install command.
- Root goes through `sudo` in the real terminal, after a dialog that shows the command. Never store, pipe or ask for a password.
- Tests that heat the CPU or write to the disk ask first, and leave no process or file behind, also after a panic.
- History lines are never rewritten. Lines with `source` were measured by hand and are baselines.
- UI: a list on the left and the details of the selected line on the right on every page; below 100 columns the details are a page of their own. Plain sentences, few keys, the terminal's own colours. A question ignores Enter and clicks right after it opens. No illustrations, gauges or decoration. Everything fits 80x24; charts are dropped first when the terminal is short.
- No personal paths or project names in code, tests, screenshots or the demo GIF.

## Commands
- `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check`. Tests need no hardware, root or network, and only touch temporary folders.
- `cargo run -- report` reads the real machine. `stress` heats it and `disk` writes about 3.5 GB, so ask first.
- A `v*` tag builds the static binary and publishes it as the release asset `sehatop`, with `sehatop.sha256` and `version`. `sehatop update` in every installed version reads these three, and `install.sh` the first two, so never rename them. The README runs `install.sh` from `main`, so a change there is live as soon as it is merged.
