//! Steps the user does by hand. Written for somebody who has never opened a laptop.

use super::Action;
use crate::lang::Lang;

/// Both languages of every step stand together, so none can be missing in one of them.
fn steps<const N: usize>(lang: Lang, pairs: [(&str, &str); N]) -> Vec<String> {
    pairs.into_iter().map(|(en, id)| lang.t(en, id).to_string()).collect()
}

pub(super) fn clean_dust(lang: Lang) -> Action {
    let steps = steps(
        lang,
        [
            (
                "Shut the laptop down, unplug the charger, and let it cool for 15 minutes.",
                "Matikan laptop, cabut charger, lalu tunggu 15 menit sampai dingin.",
            ),
            (
                "Look up how the bottom cover of your model comes off. Work on a hard table, not on carpet.",
                "Cari cara membuka penutup bawah untuk model laptopmu. Kerjakan di meja, jangan di karpet.",
            ),
            (
                "Take the cover off. If you can reach the battery plug inside, disconnect it first.",
                "Buka penutupnya. Kalau konektor baterai di dalam bisa dijangkau, lepas dulu.",
            ),
            (
                "Hold each fan still with a finger or a cotton bud. A fan that is blown around can break.",
                "Tahan tiap kipas dengan jari atau cotton bud. Kipas yang berputar kencang karena tiupan bisa rusak.",
            ),
            (
                "Blow the dust out of the fans and the metal fins in short bursts. Hold the air can \
                 upright. Don't use a vacuum cleaner.",
                "Tiup debu dari kipas dan sirip logamnya sebentar-sebentar. Pegang kaleng udaranya \
                 tegak. Jangan pakai penyedot debu.",
            ),
            (
                "Connect the battery again, close the cover, and run the test in sehatop again.",
                "Pasang lagi konektor baterai, tutup penutupnya, lalu tes ulang di sehatop.",
            ),
            (
                "Stop if a screw or a clip won't move. A repair shop does this quickly.",
                "Berhenti kalau ada sekrup atau klip yang macet. Tukang servis bisa mengerjakannya dengan cepat.",
            ),
        ],
    );
    Action::guide(lang.t("Clean the dust from the fans", "Bersihkan debu di kipas"), lang, steps)
}

pub(super) fn thermal_paste(lang: Lang) -> Action {
    let steps = steps(
        lang,
        [
            (
                "Clean the dust first and test again. New paste is only worth it if that didn't help.",
                "Bersihkan debu dulu lalu tes ulang. Ganti pasta hanya kalau itu belum cukup.",
            ),
            (
                "Buy paste that does not conduct electricity. Never use liquid metal: a drop of it can \
                 destroy the laptop.",
                "Beli pasta yang tidak menghantarkan listrik. Jangan pakai liquid metal: setetes saja \
                 bisa merusak laptop.",
            ),
            (
                "Shut the laptop down, unplug the charger, open the bottom cover, and disconnect the \
                 battery plug inside if possible.",
                "Matikan laptop, cabut charger, buka penutup bawah, dan lepas konektor baterai di \
                 dalam kalau bisa.",
            ),
            (
                "Loosen the screws of the heatsink a little at a time, in the order of the numbers \
                 next to them. Lift it off without force.",
                "Kendurkan sekrup heatsink sedikit demi sedikit, sesuai urutan angka di sebelahnya. \
                 Angkat tanpa dipaksa.",
            ),
            (
                "Wipe the old paste off with a lint-free cloth and pure alcohol. Leave the soft pads \
                 on the other chips where they are.",
                "Lap pasta lama dengan kain yang tidak berbulu dan alkohol murni. Biarkan bantalan \
                 empuk di chip lain tetap di tempatnya.",
            ),
            (
                "Put a drop of paste the size of a grain of rice on the chip, or a thin line if the \
                 chip is long.",
                "Taruh pasta sebesar butir beras di atas chip, atau segaris tipis kalau chipnya panjang.",
            ),
            (
                "Put the heatsink back, tighten the screws evenly, connect the battery, close the \
                 cover, and test again.",
                "Pasang lagi heatsink, kencangkan sekrup merata, sambungkan baterai, tutup \
                 penutupnya, lalu tes ulang.",
            ),
            (
                "Not sure, or still under warranty? Let a repair shop do it.",
                "Ragu, atau masih garansi? Serahkan ke tukang servis.",
            ),
        ],
    );
    Action::guide(lang.t("Replace the thermal paste", "Ganti pasta termal"), lang, steps)
}

/// For a CPU that is held back by something other than heat. The likeliest and easiest step first.
pub(super) fn free_the_cpu(lang: Lang) -> Action {
    let steps = steps(
        lang,
        [
            (
                "Use the charger that came with the laptop, or one with at least as many watts. The \
                 number is printed on it. Most phone chargers are too weak.",
                "Pakai charger bawaan laptop, atau yang watt-nya minimal sama. Angkanya tertulis di \
                 chargernya. Charger HP biasanya kurang kuat.",
            ),
            (
                "Plug it straight into the laptop, not through a dock, a monitor or an adapter.",
                "Colok langsung ke laptop, jangan lewat dock, monitor, atau adapter.",
            ),
            (
                "Still slow? Unplug the charger, shut the laptop down, and hold the power button for 30 \
                 seconds. This resets the power control. Your files stay as they are.",
                "Masih lambat? Cabut charger, matikan laptop, lalu tahan tombol power selama 30 detik. \
                 Ini me-reset pengatur dayanya. File-filemu tetap aman.",
            ),
            (
                "Plug the charger in again and start the laptop.",
                "Colok lagi chargernya, lalu nyalakan laptop.",
            ),
            (
                "Look for a BIOS update on the support page of the maker, under the exact model name. \
                 Leave the charger plugged in while it installs.",
                "Cari pembaruan BIOS di halaman dukungan pembuat laptop, sesuai nama modelnya persis. \
                 Biarkan charger tetap tercolok selama pemasangan.",
            ),
            (
                "Run the test in sehatop again, best after each step, so you see which one helped.",
                "Tes ulang di sehatop, sebaiknya setelah tiap langkah, supaya tahu mana yang berhasil.",
            ),
            (
                "Nothing helped? Let a repair shop check the charger, its port and the battery.",
                "Tetap lambat? Minta tukang servis memeriksa charger, colokannya, dan baterainya.",
            ),
        ],
    );
    let label = lang.t("Find out what holds the CPU back", "Cari tahu apa yang menahan CPU");
    Action::guide(label, lang, steps)
}

pub(super) fn replace_battery(model: Option<&str>, lang: Lang) -> Action {
    let which = match model {
        Some(model) => lang.t(
            format!(
                "Look for a battery with the model number {model}. Compare it with the label on the \
                 battery itself before you buy. In a laptop with two batteries, this is the more worn one."
            ),
            format!(
                "Cari baterai dengan nomor model {model}. Cocokkan dulu dengan label di baterainya \
                 sebelum membeli. Kalau laptopmu punya dua baterai, ini yang lebih aus."
            ),
        ),
        None => lang
            .t(
                "Find the model number on the label of the battery, or in the manual of your laptop.",
                "Cari nomor modelnya di label baterai, atau di buku manual laptopmu.",
            )
            .to_string(),
    };
    let mut all = steps(
        lang,
        [
            (
                "Look for swelling first: a raised touchpad, a bottom cover that bulges, or a laptop \
                 that wobbles on a flat table. If you see that, stop using and charging the laptop at \
                 once and take it to a repair shop.",
                "Cek dulu apakah baterainya menggembung: touchpad terangkat, penutup bawah melengkung, \
                 atau laptop goyang di meja yang rata. Kalau iya, langsung berhenti memakai dan \
                 mengecas laptop, lalu bawa ke tukang servis.",
            ),
            (
                "Buy an original battery or one from a known brand. Very cheap ones often hold less \
                 than the label says.",
                "Beli baterai asli atau dari merek yang dikenal. Yang sangat murah sering tidak \
                 sebesar yang tertulis di label.",
            ),
            (
                "Shut the laptop down, unplug the charger, open the bottom cover, and pull the battery \
                 plug out with your fingers, not with metal.",
                "Matikan laptop, cabut charger, buka penutup bawah, lalu lepas konektor baterai dengan \
                 jari, jangan dengan benda logam.",
            ),
            (
                "Take the old battery out without bending or piercing it. If it is glued in, let a \
                 repair shop do it.",
                "Keluarkan baterai lama tanpa menekuk atau menusuknya. Kalau dilem, serahkan ke tukang \
                 servis.",
            ),
            (
                "Put the new one in, close the cover, and charge it to full once.",
                "Pasang yang baru, tutup penutupnya, lalu isi sampai penuh sekali.",
            ),
            (
                "Bring the old battery to a collection point. It must not go in the household waste.",
                "Bawa baterai lama ke tempat pengumpulan limbah elektronik. Jangan dibuang ke tempat \
                 sampah biasa.",
            ),
        ],
    );
    all.insert(1, which);
    Action::guide(lang.t("Replace the battery", "Ganti baterai"), lang, all)
}

pub(super) fn steady_wifi(lang: Lang) -> Action {
    let steps = steps(
        lang,
        [
            (
                "Shut the laptop down completely and wait 10 seconds before you turn it on. A restart \
                 often keeps the adapter powered, so it stays in its broken state.",
                "Matikan laptop sepenuhnya, tunggu 10 detik, baru nyalakan lagi. Kalau cuma restart, \
                 adapter sering tetap dialiri listrik, jadi masalahnya terbawa.",
            ),
            (
                "Install the waiting updates. They often bring newer firmware for the adapter.",
                "Pasang pembaruan yang tersedia. Sering ada firmware baru untuk adapternya.",
            ),
            (
                "If it began after an update, choose the older kernel in the boot menu and use it for \
                 a day.",
                "Kalau mulainya setelah pembaruan, pilih kernel lama di menu boot dan pakai sehari.",
            ),
            (
                "Use a network cable or a USB WiFi adapter when you can't have the connection drop.",
                "Pakai kabel jaringan atau adapter WiFi USB saat koneksi tidak boleh putus.",
            ),
            (
                "If nothing helps, replace the WiFi card. Check first that yours isn't soldered on, \
                 and which cards your laptop accepts.",
                "Kalau tetap begitu, ganti kartu WiFi-nya. Cek dulu apakah kartunya tidak disolder, \
                 dan kartu apa yang cocok untuk laptopmu.",
            ),
        ],
    );
    Action::guide(lang.t("Make the WiFi steady again", "Bikin WiFi stabil lagi"), lang, steps)
}

pub(super) fn save_data(lang: Lang) -> Action {
    let steps = steps(
        lang,
        [
            (
                "Copy the files you can't lose to another disk or an online storage now, before you \
                 try anything else.",
                "Salin file yang tidak boleh hilang ke disk lain atau penyimpanan online sekarang, \
                 sebelum mencoba yang lain.",
            ),
            (
                "Open a few of the copies to see that they work.",
                "Buka beberapa salinannya untuk memastikan isinya bagus.",
            ),
            (
                "Put off large downloads, installs and disk tests until the files are safe.",
                "Tunda unduhan besar, pemasangan aplikasi, dan tes disk sampai file-filemu aman.",
            ),
            (
                "Look here again tomorrow. If the errors keep coming, the disk is failing.",
                "Cek lagi di sini besok. Kalau errornya terus muncul, disknya memang mulai rusak.",
            ),
            (
                "Replace the disk. If it is still under warranty, ask the seller first.",
                "Ganti disknya. Kalau masih garansi, tanya dulu ke penjualnya.",
            ),
        ],
    );
    Action::guide(lang.t("Save your files first", "Amankan file-filemu dulu"), lang, steps)
}
