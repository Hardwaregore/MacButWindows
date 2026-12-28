//! Turns the start of a file into lines that can be drawn.

/// At most 2 MB of the file.
#[derive(Debug)]
pub struct Document { pub lines: Vec<String>, /** The file goes on. */ pub cut: bool }

const TAB: usize = 4;

/// `more`: the file is longer than `bytes`. `ansi` decodes the PC's own code page.
/// None: not text. Order: byte order mark, UTF-8, then the PC's own code page. Zero bytes without a mark mean "not text".
pub fn read(bytes: &[u8], more: bool, ansi: impl Fn(&[u8]) -> String) -> Option<Document> {
    let text = match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ if bytes.contains(&0) => return None,
        _ => match std::str::from_utf8(bytes) {
            Ok(s) => s.to_owned(),
            // The end of what we read may lie in the middle of a letter.
            Err(e) if more && e.error_len().is_none() => String::from_utf8_lossy(&bytes[..e.valid_up_to()]).into_owned(),
            // Here everything would be a letter of some kind, also a picture. Control characters give that away.
            Err(_) if bytes.iter().any(|b| *b < 0x20 && !b"\t\n\r\x08\x0C\x1A\x1B".contains(b)) => return None,
            Err(_) => ansi(bytes),
        },
    };
    if text.contains('\0') { return None }
    // Before 2001 the Mac ended its lines with a carriage return alone.
    let lines = if text.contains('\n') { text.lines().map(visible).collect() } else { text.split_terminator('\r').map(visible).collect() };
    Some(Document { lines, cut: more })
}
fn utf16(bytes: &[u8], join: impl Fn([u8; 2]) -> u16) -> String {
    char::decode_utf16(bytes.as_chunks::<2>().0.iter().map(|b| join(*b))).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
}
/// Tabs become spaces, other control characters go.
fn visible(line: &str) -> String {
    let mut to = String::with_capacity(line.len());
    let mut column = 0;
    for c in line.chars() {
        if c == '\t' {
            let n = TAB - column % TAB;
            to.extend(std::iter::repeat_n(' ', n));
            column += n;
        } else if !c.is_control() {
            to.push(c);
            column += width(c);
        }
    }
    to
}
/// Chinese, Japanese and Korean letters and emoji take two columns.
fn width(c: char) -> usize {
    let wide = matches!(c as u32, 0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE6F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 | 0x1F300..=0x1FAFF | 0x20000..=0x3FFFD);
    if wide { 2 } else { 1 }
}

/// How many columns suit this text: 100, or up to 200 if that is enough for every line, because a table or wide code is hard to read with broken lines.
pub(super) fn columns(lines: &[String]) -> usize {
    let most = lines.iter().filter(|l| l.len() > 100).map(|l| l.chars().map(width).sum()).fold(100, usize::max);
    if most <= 200 { most } else { 100 }
}

/// A piece of a line that fits into the window: `lines[line][from..to]`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Row { pub line: usize, pub from: usize, pub to: usize }

/// Breaks long lines, after a space if there is one not too far back.
pub(super) fn wrap(lines: &[String], columns: usize) -> Vec<Row> {
    let columns = columns.max(2);
    let mut rows = Vec::with_capacity(lines.len());
    for (line, text) in lines.iter().enumerate() {
        // No letter takes more columns than bytes. Most lines are done here, which matters while the user drags an edge.
        if text.len() <= columns { rows.push(Row { line, from: 0, to: text.len() }); continue }
        let (mut from, mut used, mut space) = (0, 0, None);
        for (i, c) in text.char_indices() {
            if used + width(c) > columns {
                let to = space.filter(|(_, used)| *used > columns / 2).map_or(i, |(after, _)| after);
                rows.push(Row { line, from, to });
                (from, used, space) = (to, text[to..i].chars().map(width).sum(), None);
            }
            used += width(c);
            if c == ' ' { space = Some((i + 1, used)) }
        }
        rows.push(Row { line, from, to: text.len() });
    }
    rows
}

/// The row with this letter.
pub(super) fn find(rows: &[Row], line: usize, from: usize) -> usize { rows.partition_point(|r| (r.line, r.from) <= (line, from)).saturating_sub(1) }

#[cfg(test)]
mod tests {
    use super::*;
    fn lines(bytes: &[u8]) -> Option<Vec<String>> { read(bytes, false, |b| b.iter().map(|b| *b as char).collect()).map(|d| d.lines) }

    #[test] fn encodings() {
        for (bytes, want) in [
            (&b"one\ntwo\r\nthree"[..], Some(&["one", "two", "three"][..])), (b"one\n\ntwo\n", Some(&["one", "", "two"])), (b"one\rtwo\r", Some(&["one", "two"])), (b"", Some(&[])), (b"\n", Some(&[""])),
            ("Größe ☃ 日本".as_bytes(), Some(&["Größe ☃ 日本"])), (b"\xEF\xBB\xBFwith mark", Some(&["with mark"])), (b"\xEF\xBB\xBFbad \xFF", Some(&["bad \u{FFFD}"])),
            (b"\xFF\xFEH\0\xE4\0\n\0!\0", Some(&["Hä", "!"])), (b"\xFE\xFF\0H\0\xE4", Some(&["Hä"])), (b"\xFF\xFE\x3D\xD8\x42\xDE", Some(&["🙂"])), (b"\xFF\xFE\x3D\xD8x\0", Some(&["\u{FFFD}x"])), (b"\xFF\xFEa\0b", Some(&["a"])),
            (b"Gr\xF6\xDFe\t1", Some(&["Größe   1"])), (b"\x80\x1b[0m", Some(&["[0m"])),
            (b"PK\x03\x04\0\0", None), (b"a\0b", None), (b"\xFF\xFEa\0\0\0", None), (b"\xFF\xD8\xFF\xE0\x10JFIF", None), (b"\x01\xF6", None),
        ] { assert_eq!(lines(bytes), want.map(|w| w.iter().map(|s| s.to_string()).collect::<Vec<_>>()), "{bytes:?}") }
    }
    #[test] fn a_letter_cut_in_two_is_not_another_encoding() {
        let ansi = |_: &[u8]| -> String { "wrong".into() };
        let text = "abc 日本".as_bytes();
        for n in 5..10 { if n == 7 { continue } let d = read(&text[..n], true, ansi).unwrap(); assert_eq!(d.lines, [if n < 7 { "abc " } else { "abc 日" }], "{n}"); assert!(d.cut); }
        assert_eq!(read(&text[..5], false, ansi).unwrap().lines, ["wrong"], "at the real end it is an error");
        assert_eq!(read(b"ab\xFFcd", true, ansi).unwrap().lines, ["wrong"]);
        assert!(!read(text, false, ansi).unwrap().cut);
    }
    #[test] fn tabs_and_control_characters() { for (from, to) in [("\ta\tbc\tdefg\th", "    a   bc  defg    h"), ("日\tx", "日  x"), ("a\u{8}\u{7F}\u{85}b", "ab"), ("", "")] { assert_eq!(visible(from), to) } }

    #[test] fn tables_get_wider_rows_and_prose_does_not() {
        for (longest, want) in [(0, 100), (99, 100), (100, 100), (101, 101), (140, 140), (200, 200), (201, 100), (5000, 100)] { assert_eq!(columns(&["short".into(), "x".repeat(longest), String::new()]), want) }
        assert_eq!(columns(&[]), 100); assert_eq!(columns(&["日".repeat(40)]), 100, "120 bytes, 80 columns"); assert_eq!(columns(&["日".repeat(60)]), 120);
    }

    fn wrapped(text: &str, columns: usize) -> Vec<String> { let l = [text.to_owned()]; wrap(&l, columns).iter().map(|r| l[r.line][r.from..r.to].to_owned()).collect() }
    #[test] fn long_lines_are_broken_between_words() {
        assert_eq!(wrapped("the quick brown fox", 10), ["the quick ", "brown fox"]);
        assert_eq!(wrapped("a verylongwordwithoutspace", 10), ["a verylong", "wordwithou", "tspace"], "the space is too far back");
        assert_eq!(wrapped("0123456789", 10), ["0123456789"]); assert_eq!(wrapped("0123456789x", 10), ["0123456789", "x"]); assert_eq!(wrapped("", 10), [""]);
        assert_eq!(wrapped("日本語日本語", 5), ["日本", "語日", "本語"]); assert_eq!(wrapped("abc", 0), ["ab", "c"]);
        // Nothing is lost, nothing is too long.
        let text = "Lorem ipsum 日本語 dolor sit amet, consectetur_adipiscing_elit sed do 🙂🙂🙂 eiusmod tempor".repeat(20);
        for columns in 2..90 { let rows = wrapped(&text, columns); assert_eq!(rows.concat(), text); assert!(rows.iter().all(|r| !r.is_empty() && r.chars().map(width).sum::<usize>() <= columns), "{columns}") }
        let two = wrap(&["a".into(), "".into(), "bcd".into()], 2); assert_eq!(two, [Row { line: 0, from: 0, to: 1 }, Row { line: 1, from: 0, to: 0 }, Row { line: 2, from: 0, to: 2 }, Row { line: 2, from: 2, to: 3 }]);
    }
}
