# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), versions follow [Semantic Versioning](https://semver.org/).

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

[0.3.0]: https://github.com/ilhamdean/sehatop/releases/tag/v0.3.0
[0.2.0]: https://github.com/ilhamdean/sehatop/releases/tag/v0.2.0
[0.1.0]: https://github.com/ilhamdean/sehatop/releases/tag/v0.1.0
