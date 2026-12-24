//! All keys in plain words. It lies on top of everything, and any key puts it away.

use ratatui::style::{Modifier, Style};

use super::canvas::Canvas;
use super::text::width;
use crate::lang::Lang;

/// Space inside the frame, and between the keys and what they do.
const PAD: u16 = 3;
const GAP: u16 = 3;

type Line = (&'static str, &'static str);

/// Moving around, doing something, and the app itself.
fn groups(lang: Lang) -> [Vec<Line>; 3] {
    [
        vec![
            ("↑ ↓", lang.t("move up and down", "ke atas dan ke bawah")),
            (
                "→ Enter",
                lang.t("open a line, or do what is selected", "buka baris, atau jalankan yang dipilih"),
            ),
            ("← Esc", lang.t("go back", "kembali")),
            ("PgUp PgDn", lang.t("a screen up or down", "satu layar ke atas atau ke bawah")),
            ("Home End", lang.t("to the start or the end", "ke awal atau ke akhir")),
        ],
        vec![
            ("1-9", lang.t("do what has this number", "jalankan yang bernomor itu")),
            (
                lang.t("Space", "Spasi"),
                lang.t("on Clean up: tick, then Enter cleans", "di Bersihkan: centang, lalu Enter"),
            ),
            ("u", lang.t("undo what was just changed", "batalkan perubahan terakhir")),
            ("r", lang.t("read everything again", "baca ulang semuanya")),
        ],
        vec![
            ("Tab Shift+Tab", lang.t("next or previous page", "halaman berikutnya atau sebelumnya")),
            ("?", lang.t("all keys", "semua tombol")),
            ("q", lang.t("quit", "keluar")),
        ],
    ]
}

pub fn draw(c: &mut Canvas) {
    let lang = c.lang;
    let title = lang.t("All keys", "Semua tombol");
    let mouse =
        lang.t("Hold Shift to select text with the mouse", "Tahan Shift untuk menyeleksi teks dengan mouse");
    let groups = groups(lang);
    let widest = |part: fn(&Line) -> &str| {
        groups.iter().flatten().map(|line| width(part(line)) as u16).max().unwrap_or(0)
    };
    let keys = widest(|line| line.0) + GAP;
    let w = (keys + widest(|line| line.1)).max(width(mouse) as u16) + 2 * PAD;
    let lines: usize = groups.iter().map(Vec::len).sum();
    // Frame, title and the last sentence. Blank rows only where the window has room for them:
    // between the groups, and then inside the frame.
    let least = lines as u16 + 4;
    let gap = u16::from(c.height() >= least + groups.len() as u16);
    let pad = u16::from(c.height() >= least + groups.len() as u16 + 3);
    let h = least + gap * groups.len() as u16 + pad * 3;

    let (left, top) = (c.width().saturating_sub(w) / 2, c.height().saturating_sub(h) / 2);
    let (muted, blue) = (c.theme.muted(), c.theme.blue().add_modifier(Modifier::BOLD));
    c.clear(left, top, w, h);
    c.frame(left, top, w, h, muted);
    let (x, mut y) = (left + PAD, top + 1 + pad);
    c.put(x, y, title, Style::new().add_modifier(Modifier::BOLD));
    y += 1 + pad;
    for group in &groups {
        for (key, what) in group {
            c.put(x, y, key, blue);
            c.put(x + keys, y, what, Style::new());
            y += 1;
        }
        y += gap;
    }
    c.put(x, y, mouse, muted);
}
