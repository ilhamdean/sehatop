//! Reading which files a repository holds, without git: the file `.git/index`.
//!
//! The format is described in `man gitformat-index`. Only what is needed to find the paths is read
//! here. Version 4 is not rare, `feature.manyFiles` turns it on, so it is read as well.

/// Is this path, or something below it, part of the repository? `path` is relative to its top.
/// `None` when the index is of a kind that can't be read here, or is damaged.
pub(super) fn holds(index: &[u8], path: &[u8]) -> Option<bool> {
    // The index doesn't say whether its hashes are SHA-1 or SHA-256. With the wrong length the
    // names don't fit theirs and the end is not where it has to be.
    [20, 32].into_iter().find_map(|hash| holds_with(hash, index, path))
}

fn holds_with(hash: usize, index: &[u8], path: &[u8]) -> Option<bool> {
    let number = |at: usize| Some(u32::from_be_bytes(*index.get(at..)?.first_chunk()?));
    let version = number(4)?;
    if !index.starts_with(b"DIRC") || !(2..=4).contains(&version) {
        return None;
    }
    let mut found = false;
    let mut name: Vec<u8> = Vec::new();
    let mut at = 12;
    for _ in 0..number(8)? {
        let start = at;
        // Ten numbers about the file and its hash come first.
        at += 40 + hash;
        let flags = u16::from_be_bytes(*index.get(at..)?.first_chunk()?);
        let more_flags = flags & 0x4000 != 0;
        at += if more_flags { 4 } else { 2 };
        let mut shared = 0;
        if version == 4 {
            // Only what differs from the name before is stored, after the number of bytes to cut
            // off that one.
            let cut = variable_number(index, &mut at, name.len())?;
            shared = name.len() - cut;
        }
        name.truncate(shared);
        let rest = index.get(at..)?;
        name.extend(&rest[..rest.iter().position(|b| *b == 0)?]);
        at += name.len() - shared + 1;
        if version < 4 {
            // Filled up with zeros to a multiple of eight bytes.
            at = start + (at - start).next_multiple_of(8);
        }
        // The length is stored too, up to 4095. If it differs, something was misread.
        if usize::from(flags & 0xfff) != name.len().min(0xfff) {
            return None;
        }
        // The folder itself is listed when it is a link or a submodule.
        found |= name.strip_prefix(path).is_some_and(|below| below.is_empty() || below[0] == b'/');
    }
    // What follows may be ignored if its name starts with a capital letter. Otherwise the list above
    // is not complete: "link" says that most files are listed in another file, and "sdir" that
    // whole folders are listed as one.
    let end = index.len().checked_sub(hash)?;
    while at < end {
        if !index[at].is_ascii_uppercase() {
            return None;
        }
        at = at.saturating_add(8).saturating_add(number(at + 4)? as usize);
    }
    (at == end).then_some(found)
}

/// Seven bits in every byte, and the highest bit says that another one follows. Not more than `most`.
fn variable_number(index: &[u8], at: &mut usize, most: usize) -> Option<usize> {
    let mut value = 0;
    loop {
        let byte = *index.get(*at)?;
        *at += 1;
        value += usize::from(byte & 0x7f);
        if value > most {
            return None;
        }
        if byte & 0x80 == 0 {
            return Some(value);
        }
        // One more, so that no number can be written in two ways.
        value = (value + 1) << 7;
    }
}

/// An index of version 2 with these files, the way git writes it.
#[cfg(test)]
pub(super) fn fake_index(paths: &[&str]) -> Vec<u8> {
    let mut index = [b"DIRC\0\0\0\x02".as_slice(), &(paths.len() as u32).to_be_bytes()].concat();
    for path in paths {
        index.extend([0; 60]);
        index.extend((path.len() as u16).to_be_bytes());
        index.extend(path.as_bytes());
        index.resize(index.len() + 8 - (62 + path.len()) % 8, 0);
    }
    index.extend([0; 20]);
    index
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: [u8; 20] = [7; 20];

    fn header(version: u8, entries: u8) -> Vec<u8> {
        [b"DIRC".as_slice(), &[0, 0, 0, version], &[0, 0, 0, entries]].concat()
    }

    /// The part of an entry before its name. The numbers are not zero, to notice when they are
    /// taken for something else.
    fn entry(hash: usize, flags: [u8; 2]) -> Vec<u8> {
        [vec![1; 40 + hash], flags.to_vec()].concat()
    }

    /// next.config.js, node_modules/a/i.js and package.json as git writes them in version 4.
    fn version_4() -> Vec<u8> {
        [
            header(4, 3),
            entry(20, [0, 14]),
            b"\x00next.config.js\0".to_vec(),
            // Without the last 13 letters the name before is "n".
            entry(20, [0, 19]),
            b"\x0dode_modules/a/i.js\0".to_vec(),
            entry(20, [0, 12]),
            b"\x13package.json\0".to_vec(),
        ]
        .concat()
    }

    fn with(index: &[u8], rest: &[&[u8]]) -> Vec<u8> {
        [index, &rest.concat(), &HASH].concat()
    }

    #[test]
    fn plain_names_are_found_in_version_2_and_3() {
        let index = fake_index(&["docs/node_modules.md", "node_modules/a/i.js", "web/app.js"]);
        assert_eq!(holds(&index, b"node_modules"), Some(true));
        assert_eq!(holds(&index, b"web/node_modules"), Some(false));
        assert_eq!(holds(&index, b"docs/node_modules"), Some(false));
        assert_eq!(holds(&index, b"modules"), Some(false));
        assert_eq!(holds(&fake_index(&[]), b"node_modules"), Some(false));
        // A submodule or a symlink is listed under the name of the folder itself.
        assert_eq!(holds(&fake_index(&["web/.next"]), b"web/.next"), Some(true));
        // Names of every length, so that every number of zeros after them comes up.
        for length in 1..20 {
            let index = fake_index(&[&"x".repeat(length), "z/node_modules/a"]);
            assert_eq!(holds(&index, b"z/node_modules"), Some(true), "{length}");
        }
        // Version 3 has room for more flags, here for a file outside of a sparse checkout.
        let more = [entry(20, [0x40, 14]), b"\x40\0node_modules/a\0\0".to_vec()].concat();
        assert_eq!(holds(&with(&header(3, 1), &[&more]), b"node_modules"), Some(true));
    }

    #[test]
    fn shortened_names_are_found_in_version_4() {
        let index = with(&version_4(), &[]);
        assert_eq!(holds(&index, b"node_modules"), Some(true));
        assert_eq!(holds(&index, b"package.json"), Some(true));
        assert_eq!(holds(&index, b"ode_modules"), Some(false));
        assert_eq!(holds(&index, b".next"), Some(false));
        // 200 letters to cut off need two bytes.
        let long = [
            header(4, 2),
            entry(20, [0, 202]),
            [b"\0a/", "x".repeat(200).as_bytes(), b"\0"].concat(),
            entry(20, [0, 16]),
            b"\x80\x48node_modules/a\0".to_vec(),
        ];
        assert_eq!(holds(&with(&long.concat(), &[]), b"a/node_modules"), Some(true));
    }

    #[test]
    fn hashes_may_be_longer() {
        let index = [
            header(4, 2),
            entry(32, [0, 14]),
            b"\0next.config.js\0".to_vec(),
            entry(32, [0, 19]),
            b"\x0dode_modules/a/i.js\0".to_vec(),
            b"TREE\0\0\0\x02ab".to_vec(),
            vec![7; 32],
        ]
        .concat();
        assert_eq!(holds(&index, b"node_modules"), Some(true));
        assert_eq!(holds(&index, b".next"), Some(false));
    }

    #[test]
    fn an_index_that_leaves_files_out_is_not_trusted() {
        for index in [version_4(), header(2, 0)] {
            let optional: [&[u8]; 2] = [b"TREE\0\0\0\x03abc", b"UNTR\0\0\0\0"];
            assert_eq!(holds(&with(&index, &optional), b".next"), Some(false));
            // Split index, sparse index, and what may come one day.
            for name in [b"link", b"sdir", b"next"] {
                let needed = [name.as_slice(), &[0, 0, 0, 1, 9]].concat();
                assert_eq!(holds(&with(&index, &[optional[0], &needed]), b".next"), None);
                assert_eq!(holds(&with(&index, &[&needed, optional[1]]), b"node_modules"), None);
            }
        }
    }

    #[test]
    fn a_damaged_or_unknown_index_is_not_trusted() {
        let whole = with(&version_4(), &[]);
        assert_eq!(holds(&whole, b".next"), Some(false));
        for length in 0..whole.len() {
            assert_eq!(holds(&whole[..length], b".next"), None, "{length}");
        }
        assert_eq!(holds(&with(&header(5, 0), &[]), b".next"), None);
        assert_eq!(holds(&with(b"text\0\0\0\x02\0\0\0\0", &[]), b".next"), None);
        // More to cut off than the name before has, and a length that doesn't fit the name.
        let cut = [entry(20, [0, 1]), b"\x01a\0".to_vec()].concat();
        assert_eq!(holds(&with(&header(4, 1), &[&cut]), b".next"), None);
        let length = [entry(20, [0, 9]), b"\0a\0".to_vec()].concat();
        assert_eq!(holds(&with(&header(4, 1), &[&length]), b".next"), None);
    }
}
