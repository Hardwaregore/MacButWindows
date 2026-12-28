//! Option characters of the US Mac layout, and the five dead keys. Table from Unicode CLDR 42 `en-t-k0-osx.xml`.
use crate::key::{KeyEvent, Mods, Vk, vk};

/// (set-1 scan code, option, option+shift, option+caps lock). From Unicode CLDR 42 keyboards/osx/en-t-k0-osx.xml.
pub static OPTION: [(u8, char, char, char); 48] = [
    (0x29, '`', '`', '`'), // `  dead
    (0x2B, '«', '»', '«'), // \
    (0x39, '\u{A0}', '\u{A0}', '\u{A0}'), // space
    (0x02, '¡', '⁄', '¡'), // 1
    (0x03, '™', '€', '™'), // 2
    (0x04, '£', '‹', '£'), // 3
    (0x05, '¢', '›', '¢'), // 4
    (0x06, '∞', 'ﬁ', '∞'), // 5
    (0x07, '§', 'ﬂ', '§'), // 6
    (0x08, '¶', '‡', '¶'), // 7
    (0x09, '•', '°', '•'), // 8
    (0x0A, 'ª', '·', 'ª'), // 9
    (0x0B, 'º', '‚', 'º'), // 0
    (0x0C, '–', '—', '–'), // -
    (0x0D, '≠', '±', '≠'), // =
    (0x10, 'œ', 'Œ', 'Œ'), // q
    (0x11, '∑', '„', '∑'), // w
    (0x12, '´', '´', '´'), // e  dead
    (0x13, '®', '‰', '®'), // r
    (0x14, '†', 'ˇ', '†'), // t
    (0x15, '¥', 'Á', 'Á'), // y
    (0x16, '¨', '¨', '¨'), // u  dead
    (0x17, 'ˆ', 'ˆ', 'ˆ'), // i  dead
    (0x18, 'ø', 'Ø', 'Ø'), // o
    (0x19, 'π', '∏', '∏'), // p
    (0x1A, '“', '”', '“'), // [
    (0x1B, '‘', '’', '‘'), // ]
    (0x1E, 'å', 'Å', 'Å'), // a
    (0x1F, 'ß', 'Í', 'Í'), // s
    (0x20, '∂', 'Î', 'Î'), // d
    (0x21, 'ƒ', 'Ï', 'Ï'), // f
    (0x22, '©', '˝', '©'), // g
    (0x23, '˙', 'Ó', 'Ó'), // h
    (0x24, '∆', 'Ô', 'Ô'), // j
    (0x25, '˚', '\u{F8FF}', '˚'), // k
    (0x26, '¬', 'Ò', 'Ò'), // l
    (0x27, '…', 'Ú', '…'), // ;
    (0x28, 'æ', 'Æ', 'Æ'), // '
    (0x2C, 'Ω', '¸', 'Ω'), // z
    (0x2D, '≈', '˛', '≈'), // x
    (0x2E, 'ç', 'Ç', 'Ç'), // c
    (0x2F, '√', '◊', '√'), // v
    (0x30, '∫', 'ı', 'ı'), // b
    (0x31, '˜', '˜', '˜'), // n  dead
    (0x32, 'µ', 'Â', 'Â'), // m
    (0x33, '≤', '¯', '≤'), // ,
    (0x34, '≥', '˘', '≥'), // .
    (0x35, '÷', '¿', '÷'), // /
];
/// Scan codes that are dead keys on the plain option (or option+caps) layer. NOT dead with shift.
pub static DEAD: [u8; 5] = [0x29, 0x12, 0x16, 0x17, 0x31];
pub fn compose(accent: char, base: char) -> Option<char> {
    let (from, to) = match accent {
        '`' => (" aAeEiIoOuU", "`àÀèÈìÌòÒùÙ"),
        '´' => (" aAeEiIoOuU", "´áÁéÉíÍóÓúÚ"),
        '¨' => (" aAeEiIoOuUyY", "¨äÄëËïÏöÖüÜÿŸ"),
        'ˆ' => (" aAeEiIoOuU", "ˆâÂêÊîÎôÔûÛ"),
        '˜' => (" aAnNoO", "˜ãÃñÑõÕ"),
        _ => return None,
    };
    from.chars().position(|c| c == base).and_then(|i| to.chars().nth(i))
}

/// Up to two UTF-16 units, then optionally the pressed key itself.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Typed {
    NotOurs,
    /// Nothing visible happened: a dead key is waiting, or was cancelled.
    Quiet,
    Text { units: [u16; 2], len: u8, then_key: bool },
}
fn text(a: char, b: Option<char>, then_key: bool) -> Typed {
    // Every character in the tables is one UTF-16 unit (tested below).
    Typed::Text { units: [a as u16, b.map_or(0, |c| c as u16)], len: 1 + b.is_some() as u8, then_key }
}

#[derive(Clone, Copy, Default)]
pub struct OptKeys { pending: Option<(char, u64)> }
impl OptKeys {
    pub fn is_pending(&self) -> bool { self.pending.is_some() }
    pub fn reset(&mut self) { self.pending = None; }
    /// Key-down of a non-modifier key without cmd or ctrl. `option` means "option is held and types characters here".
    pub fn key(&mut self, ev: &KeyEvent, option: bool, mods: Mods, caps: bool, focus: u64) -> Typed {
        let shift = mods.has(Mods::SHIFT);
        let hit = if option && !ev.extended { OPTION.iter().find(|e| e.0 == ev.scan) } else { None };
        let pending = self.pending.take().filter(|p| p.1 == focus).map(|p| p.0);
        if let Some(e) = hit {
            if !shift && DEAD.contains(&e.0) { self.pending = Some((e.1, focus)); return pending.map_or(Typed::Quiet, |a| text(a, None, false)); }
            let c = if shift { e.2 } else if caps { e.3 } else { e.1 };
            return match pending { Some(a) => text(a, Some(c), false), None => text(c, None, false) };
        }
        let Some(a) = pending else { return Typed::NotOurs };
        if ev.vk == vk::BACK || ev.vk == vk::ESC { return Typed::Quiet }
        let base = match ev.vk { vk::SPACE => Some(' '), Vk(k @ b'A'..=b'Z') => Some(if shift != caps { k as char } else { k.to_ascii_lowercase() as char }), _ => None };
        match base.and_then(|b| compose(a, b)) { Some(c) => text(c, None, false), None => text(a, None, true) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn one_unit_each() { for e in OPTION { for c in [e.1, e.2, e.3] { assert_eq!(c.len_utf16(), 1); } } }
}
