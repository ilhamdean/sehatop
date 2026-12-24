<p>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/banner-dark.png">
    <img src="docs/banner-light.png" width="100%" alt="sehatop checks the health of a Linux laptop. The curve is the CPU temperature during a load test: it jumps from 60°C to 95°C, above the limit of 90°C">
  </picture>
</p>

[![Release](https://img.shields.io/github/v/release/ilhamdean/sehatop?label=release&labelColor=45475a&color=1e66f5)](https://github.com/ilhamdean/sehatop/releases/latest)
[![Tests](https://img.shields.io/github/actions/workflow/status/ilhamdean/sehatop/ci.yml?branch=main&label=tests&labelColor=45475a)](https://github.com/ilhamdean/sehatop/actions/workflows/ci.yml)
[![Built with Rust](https://img.shields.io/badge/built_with-Rust-1e66f5?logo=rust&logoColor=white&labelColor=45475a)](https://www.rust-lang.org)
[![License: MIT](https://img.shields.io/github/license/ilhamdean/sehatop?label=license&labelColor=45475a&color=1e66f5)](LICENSE)

Runs in the terminal. The name comes from *sehat*, Indonesian for healthy.

English · [Bahasa Indonesia](README.id.md)

<p>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/demo-dark.gif">
    <img src="docs/demo-light.gif" width="100%" alt="sehatop lists two problems with the details next to them, frees 28.6 GB on the Clean up page, then shows disk use over two weeks on the History page">
  </picture>
</p>

Problems are at the top of the first page. Select one to see the measurements and what you can do about it. The Clean up page deletes build output and caches, and the History page compares today with earlier days. Press `?` to see all keys.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/ilhamdean/sehatop/main/install.sh | sh
```

[The script](install.sh) downloads one file for x86_64, compares its checksum and puts it in `~/.local/bin`. If you don't have `curl`, write `wget -qO-` instead of `curl -fsSL`. To build it yourself:

```sh
cargo install --git https://github.com/ilhamdean/sehatop
```

You don't need any extra packages. The one exception is the wear of the SSD on older systems such as Ubuntu 22.04 and Debian 12: there sehatop needs `smartmontools`, and offers to install it. SSD wear is only shown for NVMe disks.

## Update

```sh
sehatop update
```

In the app, a new version appears on the Health page under Updates, where you can install it. sehatop downloads it from GitHub with `curl` or `wget`, compares its checksum, and only then replaces the old file. Version 0.2.0 and older can't do this yet, so run the install command again once.

Each time you open the app, it asks GitHub once for the newest version number. The request says nothing about you or your laptop, but as with any website, GitHub sees your IP address. `SEHATOP_NO_UPDATE_CHECK=1` turns this off, and `report`, `json` and `snapshot` never ask.

## What counts as a problem

| Check | Needs attention when |
|---|---|
| Cooling | the CPU reaches 90°C and slows down in a 30-second load test, which you start yourself, runs far below its normal speed in that test although it is cool, or is at 70°C or more while idle. On Intel CPUs also when heat slowed it down for more than 1% of the time since the last start |
| Battery | it holds less than 60% of what it held when new |
| Memory | less than 10% is free, more than 90% of the swap is in use, programs have to wait for memory, or Linux had to kill one |
| Disk | it is 80% full |
| SSD | it is 70% worn, or reports errors |
| WiFi | the adapter crashed 10 times or more in 7 days. Only shown for adapters that report crashes in a way sehatop knows |
| System | a service failed, or the laptop was not shut down properly |
| Linux version | it gets no more security updates. Only shown when the end is less than 60 days away or has passed |

If your laptop doesn't have the hardware or the sensor for a check, that check is not shown.

A problem you can't or don't want to fix now can be put aside with "I know about this". It moves to the end of the list and comes back when it gets worse.

## Cleaning and repairs

- sehatop shows the command and asks before it cleans or repairs anything.
- Only things that come back by themselves are ticked at the start. Old system logs don't. When you tick something like that, the question starts on Cancel.
- `node_modules`, `.next` and `.nuxt` are only offered in projects that nobody has touched for 30 days. `node_modules` also needs a lock file, so that an install brings back the same versions, and it stays when there is a git repository in it or when you changed the code of a package since the last install. `.next` and `.nuxt` stay when the source of the pages is not next to them, as on many servers.
- When sehatop changes a setting, such as the power profile, `u` changes it back.
- Docker volumes, Flatpak apps and Steam games are listed with their size. sehatop never deletes them.
- Commands that need `sudo` ask for your password in the terminal as usual. sehatop doesn't read it.

## Commands

```sh
sehatop             # open the app
sehatop report      # print the result and exit
sehatop json        # print all readings as JSON
sehatop stress      # 30-second CPU load test
sehatop disk        # disk speed test, writes about 3.5 GB
sehatop snapshot    # save today's readings to the history
sehatop update      # install the newest version of sehatop
sehatop --lang id   # Bahasa Indonesia
```

Set `SEHATOP_LANG=id` to always use Indonesian. Rust and web projects are searched in the usual folders such as `~/dev`, `~/code` and `~/projects`; with `SEHATOP_DEV_ROOTS=~/one:~/two` only those are searched. The history is one text file, `~/.local/share/sehatop/history.jsonl`, and what you put aside is next to it in `known.json`.

## Supported laptops

sehatop needs Linux with systemd. I use it on an ASUS TUF F15 with Pop!_OS 24.04. AMD CPUs and the fans in ThinkPad, Dell and HP laptops are supported too, but nobody has tried them yet. If you have one, [open an issue](https://github.com/ilhamdean/sehatop/issues) and say whether it works.

## License

[MIT](LICENSE)
