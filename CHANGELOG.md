# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), versions follow [Semantic Versioning](https://semver.org/).

## [0.4.0] - UNRELEASED

The list stays on the left and the details open next to it, and there are five new things it can tell or do.

### Added
- In a window of 100 columns or more, the details of the selected line are shown on the right. In a smaller one, Enter opens them as a page, as before.
- `?` shows all keys. The mouse works too: click a line, a page or an action, and scroll.
- After an action, a line at the bottom says what changed. Where it can be changed back, `u` does that.
- The load test finds a CPU that is held back although it is cool, for example by a weak charger. Until now this was called "Stays cool under heavy work".
- On Intel CPUs, the Cooling line needs no test any more to find heat problems: the CPU counts how long heat has slowed it down since the last start.
- A line for a Linux version that gets no more security updates, or soon won't, with the steps to move to a newer one.
- Clean up finds `node_modules` and the build folders of Next.js and Nuxt in projects that nobody has touched for 30 days. It leaves them alone when they hold a git repository, packages you changed yourself, or a build without its source.
- Clean up shows every folder it would delete with its size, and how much space is free afterwards.
- The History page opens all notes with Enter.
- After a disk speed test, sehatop says whether the disk is slower than in the test before.
- "Charge to 100% again" takes a charge limit away.
- "I know about this" puts a problem aside until it gets worse.

### Changed
- The right and left arrow keys go into the details and back, Tab changes the page, and a number key does the action with that number.
- Clean up leaves a project alone when a running program or container uses anything in it, and not only its build folder.
- The question before a cleaning starts on Cancel when something in it doesn't come back by itself. An Enter that is still held down no longer answers a question.
- When something fails, sehatop says why. Before a command that needs your password, it says that nothing appears while you type.
- What could not be read is no longer shown as fine.
- `sehatop json` also has the end of support, the base speed of the CPU and how long heat slowed it down.

### Fixed
- On laptops with system76-power, such as those with Pop!_OS, "Use the Balanced power profile" and its undo no longer leave the screen and the keyboard light darker than before.

## [0.3.0] - 2026-12-24

sehatop no longer asks you to install other programs, and it can update itself.

### Added
- `sehatop update` installs the newest version. In the app, a new version appears under Updates on the Health page.
- The app asks GitHub for the newest version number when it opens. `SEHATOP_NO_UPDATE_CHECK=1` turns this off.

### Changed
- The wear of the SSD is shown right away, without a password and without `smartmontools`. This needs udisks2 2.10 or newer, which most desktops have. On older systems `smartmontools` is still needed, and sehatop now says so before you choose the action and offers to install it.
- The health of the SSD is saved to the history once a week, and the History page compares its wear with about a month ago.
- The disk speed test no longer needs `fio`. It uses the same settings as before, so new results can be compared with old ones. The app doesn't offer it any more for an SSD that is worn or wears out fast, because it writes 3.5 GB.
- Long messages are shown completely instead of being cut off.

## [0.2.0] - 2026-12-24

The tool is now called `sehatop` and is rewritten in Rust. It is one file and no longer needs Python.

### Added
- Three pages instead of seven tabs: Health, Clean up and History. Every problem opens a page with its measurements and what to do about it.
- English is the default language. Indonesian: `--lang id` or `SEHATOP_LANG=id`.
- Updates from dnf and pacman, WiFi crashes of Intel, Qualcomm, Realtek (rtw88) and Broadcom adapters, disks behind LUKS or LVM.
- The question before a cleaning names every folder that is deleted.
- The load test says when the CPU was already hot before it started, and the disk test when other programs were using the disk.

### Changed
- All checks run at the same time, and every line appears as soon as it is known.
- The history moves to `~/.local/share/sehatop/`. The old file is copied at the first start and stays where it is.
- Disk use is counted the way `df` does, so it can read a few points higher than before.
- Swap only needs attention from 90% on. A half full swap is normal on Linux.

### Fixed
- Messages of the NVIDIA driver no longer count as the laptop running out of memory.
- The remaining life of the SSD is estimated from two health readings instead of the writes since the last boot.

## [0.1.0] - 2026-12-09

Rilis pertama.

### Ditambahkan
- Tampilan interaktif dengan 7 tab: Ringkasan, CPU & Suhu, Disk & SSD, Baterai & Daya, Bersih-bersih, Log, Riwayat.
- Perintah `report`, `json`, `stress`, `disk`, dan `snapshot`.
- Temuan dan saran otomatis untuk disk, SSD, baterai, CPU, daya, GPU, RAM, log, update, dan Docker.
- Tes beban CPU dan tes kecepatan disk (fio), dengan hasil yang dibandingkan dengan tes sebelumnya.
- Bersih-bersih untuk data yang bisa dibuat ulang (cache build, cache paket, folder `target/` Rust, image Docker).
- Riwayat JSONL untuk tren baterai, umur SSD, dan hasil tes.
- Dukungan suhu CPU Intel (`coretemp`) dan AMD (`k10temp`, `zenpower`), serta kipas dari driver asus, thinkpad, dell_smm, hp, dan applesmc.

[0.4.0]: https://github.com/ilhamdean/sehatop/releases/tag/v0.4.0
[0.3.0]: https://github.com/ilhamdean/sehatop/releases/tag/v0.3.0
[0.2.0]: https://github.com/ilhamdean/sehatop/releases/tag/v0.2.0
[0.1.0]: https://github.com/ilhamdean/sehatop/releases/tag/v0.1.0
