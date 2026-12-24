<p>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/banner-dark.png">
    <img src="docs/banner-light.png" width="100%" alt="sehatop mengecek kesehatan laptop Linux. Kurvanya suhu CPU saat tes beban: melonjak dari 60°C ke 95°C, di atas batas 90°C">
  </picture>
</p>

[![Release](https://img.shields.io/github/v/release/ilhamdean/sehatop?label=release&labelColor=45475a&color=1e66f5)](https://github.com/ilhamdean/sehatop/releases/latest)
[![Tests](https://img.shields.io/github/actions/workflow/status/ilhamdean/sehatop/ci.yml?branch=main&label=tests&labelColor=45475a)](https://github.com/ilhamdean/sehatop/actions/workflows/ci.yml)
[![Built with Rust](https://img.shields.io/badge/built_with-Rust-1e66f5?logo=rust&logoColor=white&labelColor=45475a)](https://www.rust-lang.org)
[![License: MIT](https://img.shields.io/github/license/ilhamdean/sehatop?label=license&labelColor=45475a&color=1e66f5)](LICENSE)

Mengecek kesehatan laptop Linux dari terminal.

[English](README.md) · Bahasa Indonesia

<p>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/demo-dark.gif">
    <img src="docs/demo-light.gif" width="100%" alt="sehatop menampilkan dua masalah dengan detail di sebelahnya, mengosongkan 28,6 GB di halaman Bersihkan, lalu menampilkan pemakaian disk dua minggu di halaman Riwayat">
  </picture>
</p>

Masalah ada di bagian atas halaman pertama. Pilih salah satunya untuk melihat hasil pengukuran dan apa yang bisa dilakukan. Halaman Bersihkan menghapus hasil build dan cache, dan halaman Riwayat membandingkan hari ini dengan hari-hari sebelumnya. Tekan `?` untuk melihat semua tombol.

## Pasang

```sh
curl -fsSL https://raw.githubusercontent.com/ilhamdean/sehatop/main/install.sh | sh
```

[Skripnya](install.sh) mengunduh satu file untuk x86_64, mencocokkan checksum-nya, lalu menaruhnya di `~/.local/bin`. Kalau tidak punya `curl`, tulis `wget -qO-` sebagai ganti `curl -fsSL`. Kalau mau build sendiri:

```sh
cargo install --git https://github.com/ilhamdean/sehatop
```

Kamu tidak perlu memasang paket tambahan. Pengecualiannya cuma keausan SSD di sistem yang lebih lama seperti Ubuntu 22.04 dan Debian 12: di sana sehatop butuh `smartmontools`, dan menawarkan untuk memasangnya. Keausan SSD hanya tampil untuk disk NVMe.

Tampilannya berbahasa Inggris. Untuk bahasa Indonesia, jalankan `sehatop --lang id`.

## Pembaruan

```sh
sehatop update
```

Di dalam aplikasi, versi baru muncul di halaman Kondisi pada baris Pembaruan, dan bisa langsung dipasang dari situ. sehatop mengunduhnya dari GitHub lewat `curl` atau `wget`, mencocokkan checksum-nya, baru kemudian mengganti file yang lama. Versi 0.2.0 ke bawah belum punya fitur ini, jadi jalankan sekali lagi perintah pasang di atas.

Setiap kali dibuka, aplikasi bertanya sekali ke GitHub soal nomor versi terbaru. Permintaan itu tidak berisi apa pun tentang kamu atau laptopmu, tapi seperti saat membuka situs lain, GitHub melihat alamat IP-mu. Untuk mematikannya, atur `SEHATOP_NO_UPDATE_CHECK=1`. Perintah `report`, `json`, dan `snapshot` tidak pernah bertanya.

## Apa yang dianggap masalah

| Pemeriksaan | Perlu perhatian kalau |
|---|---|
| Pendinginan | CPU mencapai 90°C dan melambat saat tes beban 30 detik, yang kamu mulai sendiri, jauh lebih pelan dari kecepatan normalnya di tes itu padahal tidak panas, atau suhunya 70°C ke atas saat laptop tidak dipakai. Di CPU Intel juga kalau panas membuatnya melambat lebih dari 1% waktu sejak terakhir dinyalakan |
| Baterai | kapasitasnya di bawah 60% dari saat baru |
| Memori | sisa di bawah 10%, lebih dari 90% swap terpakai, program harus menunggu memori, atau Linux terpaksa mematikan program |
| Disk | terisi 80% |
| SSD | keausannya 70%, atau melaporkan error |
| WiFi | adapternya macet 10 kali atau lebih dalam 7 hari. Hanya tampil untuk adapter yang catatan macetnya dikenali sehatop |
| Sistem | ada layanan yang gagal, atau laptop pernah mati tidak normal |
| Versi Linux | tidak dapat pembaruan keamanan lagi. Hanya tampil kalau batasnya kurang dari 60 hari lagi atau sudah lewat |

Kalau laptopmu tidak punya perangkat atau sensor untuk satu pemeriksaan, pemeriksaan itu tidak ditampilkan.

Masalah yang belum bisa atau belum mau kamu perbaiki bisa disisihkan dengan "Aku sudah tahu". Barisnya pindah ke akhir daftar, dan muncul lagi kalau memburuk.

## Pembersihan dan perbaikan

- sehatop menampilkan perintahnya dan bertanya dulu sebelum membersihkan atau memperbaiki apa pun.
- Yang tercentang dari awal hanya yang nanti muncul lagi dengan sendirinya. Log sistem lama tidak. Kalau kamu mencentang yang seperti itu, pilihan awal di pertanyaannya adalah Batal.
- `node_modules`, `.next`, dan `.nuxt` hanya ditawarkan di proyek yang sudah 30 hari tidak disentuh. Untuk `node_modules` harus ada lock file juga, supaya install ulangnya memasang versi yang sama. Folder itu dibiarkan kalau di dalamnya ada repositori git, atau kalau kamu mengubah kode paketnya sejak install terakhir. `.next` dan `.nuxt` dibiarkan kalau kode sumber halamannya tidak ada di sebelahnya, seperti di banyak server.
- Kalau sehatop mengubah pengaturan, misalnya profil daya, tombol `u` mengembalikannya.
- Volume Docker, aplikasi Flatpak, dan game Steam ditampilkan ukurannya. sehatop tidak pernah menghapusnya.
- Perintah yang butuh `sudo` meminta password di terminal seperti biasa. sehatop tidak membacanya.

## Perintah

```sh
sehatop             # buka aplikasinya
sehatop report      # tampilkan hasil lalu selesai
sehatop json        # tampilkan semua data sebagai JSON
sehatop stress      # tes beban CPU 30 detik
sehatop disk        # tes kecepatan disk, menulis sekitar 3,5 GB
sehatop snapshot    # simpan data hari ini ke riwayat
sehatop update      # pasang versi terbaru sehatop
sehatop --lang id   # Bahasa Indonesia
```

Supaya selalu berbahasa Indonesia, atur `SEHATOP_LANG=id`. Proyek Rust dan web dicari di folder yang umum seperti `~/dev`, `~/code`, dan `~/projects`; dengan `SEHATOP_DEV_ROOTS=~/satu:~/dua` hanya folder pilihanmu yang dicari. Riwayat disimpan di satu file teks, `~/.local/share/sehatop/history.jsonl`, dan yang kamu sisihkan ada di sebelahnya, di `known.json`.

## Laptop yang didukung

sehatop butuh Linux dengan systemd. Aku memakainya di ASUS TUF F15 dengan Pop!_OS 24.04. CPU AMD serta kipas laptop ThinkPad, Dell, dan HP juga didukung, tapi belum ada yang mencobanya. Kalau kamu punya salah satunya, [buka issue](https://github.com/ilhamdean/sehatop/issues) dan ceritakan jalan atau tidak.

## Lisensi

[MIT](LICENSE)
