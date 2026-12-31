// SPDX-License-Identifier: MIT
//! What a file write changes in an existing file, line by line.
use std::fmt::Write as _;

/// Lines and characters a permission question shows before it only counts the rest.
const SHOWN_LINES: usize = 40;
const SHOWN_CHARS: usize = 400;
/// Characters shown before the first difference of a long line.
const LEAD: usize = 40;
/// With more removed and new lines than this, a file is not compared line by line.
const CHANGES: usize = 2_000;

/// Removed (`false`) and new (`true`) lines next to each other, the removed ones first.
type Hunk<'a> = Vec<(bool, &'a str)>;

/// The changed lines in the order of the file and the number of unchanged ones, or nothing
/// when too much changed. This is Myers' shortest edit script.
fn compare<'a>(before: &'a str, after: &'a str) -> Option<(Vec<Hunk<'a>>, usize)> {
    let (old, new): (Vec<_>, Vec<_>) = (before.lines().collect(), after.lines().collect());
    // The furthest old line reached on every diagonal, one row for each number of changes.
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let reach = |rows: &[Vec<usize>], changes: usize, at: usize| {
        // Row `d` holds the diagonals -d, -d + 2, ... d.
        let Some(last) = changes.checked_sub(1).map(|d| &rows[d]) else {
            return (0, false);
        };
        let insert = at == 0 || (at < changes && last[at - 1] < last[at]);
        if insert { (last[at], true) } else { (last[at - 1] + 1, false) }
    };
    'search: loop {
        let changes = rows.len();
        if changes > CHANGES {
            return None;
        }
        let mut row = Vec::with_capacity(changes + 1);
        for at in 0..=changes {
            let (mut x, _) = reach(&rows, changes, at);
            // Diagonal is x - y = 2 * at - changes.
            let mut y = x + changes - 2 * at;
            while x < old.len() && y < new.len() && old[x] == new[y] {
                x += 1;
                y += 1;
            }
            row.push(x);
            if x >= old.len() && y >= new.len() {
                rows.push(row);
                break 'search;
            }
        }
        rows.push(row);
    }
    let mut lines = Vec::new();
    let mut at = rows.last()?.len() - 1;
    for changes in (1..rows.len()).rev() {
        let (x, insert) = reach(&rows, changes, at);
        let y = x + changes - 2 * at;
        // The change that leads to this diagonal, with its place in both files.
        lines.push(if insert {
            (x, y - 1, true, new[y - 1])
        } else {
            (x - 1, y, false, old[x - 1])
        });
        at -= usize::from(!insert);
    }
    lines.reverse();
    let kept = old.len() - lines.iter().filter(|line| !line.2).count();
    let mut hunks: Vec<Hunk> = Vec::new();
    let mut next = None;
    for (x, y, added, line) in lines {
        if next != Some((x, y)) {
            hunks.push(Vec::new());
        }
        next = Some(if added { (x, y + 1) } else { (x + 1, y) });
        hunks.last_mut()?.push((added, line));
    }
    for hunk in &mut hunks {
        hunk.sort_by_key(|line| line.0);
    }
    Some((hunks, kept))
}

/// Spells out characters that could hide or reorder part of a line, from `skip` on.
fn visible(line: &str, skip: usize) -> String {
    let mut out = String::from(if skip > 0 { "…" } else { "" });
    for (at, ch) in line.chars().skip(skip).enumerate() {
        if at == SHOWN_CHARS {
            out.push('…');
            break;
        }
        if (ch.is_control() && ch != '\t')
            || matches!(ch, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
        {
            out.extend(ch.escape_unicode());
        } else {
            out.push(ch);
        }
    }
    out
}

/// Where to start a long line so that its difference from the lines it replaces is seen.
fn start(hunk: &Hunk, (added, line): (bool, &str)) -> usize {
    hunk.iter()
        .filter(|(other, _)| *other != added)
        .map(|(_, other)| line.chars().zip(other.chars()).take_while(|(a, b)| a == b).count())
        .filter(|same| *same >= SHOWN_CHARS)
        .min()
        .map_or(0, |same| same - LEAD)
}

/// What a write does to an existing file, for the person who decides.
pub(crate) struct Description {
    pub(crate) text: String,
    /// Whether any line leaves the file.
    pub(crate) removes: bool,
}

/// The lines that leave an existing file and the new ones.
pub(crate) fn describe(path: &str, before: &str, after: &str) -> Description {
    let path = visible(path, 0);
    let Some((hunks, kept)) = compare(before, after) else {
        return Description {
            text: format!(
                "Changes {path}. Too many lines change to compare them one by one. Lines before: {}, after: {}.",
                before.lines().count(),
                after.lines().count()
            ),
            removes: true,
        };
    };
    let count = |new: bool| hunks.iter().flatten().filter(|line| line.0 == new).count();
    let (removed, added) = (count(false), count(true));
    let mut text = format!(
        "Changes {path}. Lines removed: {removed}, new: {added}, unchanged: {kept}."
    );
    if before.contains("\r\n") != after.contains("\r\n") || (hunks.is_empty() && before != after) {
        text.push_str(" Line endings change.");
    }
    let lines = hunks.iter().flat_map(|hunk| hunk.iter().map(move |line| (hunk, *line)));
    for (hunk, line) in lines.take(SHOWN_LINES) {
        text.push_str(if line.0 { "\n+ " } else { "\n− " });
        text.push_str(&visible(line.1, start(hunk, line)));
    }
    if removed + added > SHOWN_LINES {
        let more = removed + added - SHOWN_LINES;
        let _ = write!(text, "\n… and {more} more changed lines");
    }
    Description {
        text,
        removes: removed > 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(path: &str, before: &str, after: &str) -> String {
        describe(path, before, after).text
    }

    #[test]
    fn a_changed_file_shows_its_lines() {
        assert_eq!(
            told("a.txt", "Milk\nEggs\nTea 2\nJam", "Milk\nTea 3\nJam"),
            "Changes a.txt. Lines removed: 2, new: 1, unchanged: 2.\n− Eggs\n− Tea 2\n+ Tea 3"
        );
        let line = |end: &str| format!("{}{end}", "x".repeat(900));
        let shown = told("a.txt", &line("12 euros"), &line("21 euros"));
        assert!(shown.contains("x12 euros\n") && shown.ends_with("x21 euros"), "{shown}");
        let many = |a: usize, b: usize| {
            (0..5000)
                .map(|at| format!("{at}{}\n", if at == a || at == b { "!" } else { "" }))
                .collect::<String>()
        };
        assert_eq!(
            told("a.txt", &many(9999, 9999), &many(1, 4990)),
            "Changes a.txt. Lines removed: 2, new: 2, unchanged: 4998.\n− 1\n+ 1!\n− 4990\n+ 4990!"
        );
        assert!(told("a.txt", &many(0, 0), &"new\n".repeat(3000)).ends_with("before: 5000, after: 3000."));
    }
}
