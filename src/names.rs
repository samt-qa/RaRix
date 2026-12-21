//! Member names stored in a legacy code page: ZIP names without the UTF-8 flag and old RAR names
//! without a Unicode form. Nothing in the archive says which code page it was, so the caller
//! picks one, or lets the names themselves tell.

use crate::archive::{Archive, Entry};

/// How names that are not Unicode are read (see [`Archive::set_name_encoding`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum NameEncoding {
    /// Arabic when the names look like it, code page 437 otherwise.
    Auto,
    /// IBM PC (the ZIP default).
    Cp437,
    /// Arabic MS-DOS: what the ZIP support of an Arabic Windows Explorer writes.
    Cp720,
    /// Arabic Windows.
    Cp1256,
}

const CP437: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";
const CP720: &str = "\u{80}\u{81}éâ\u{84}à\u{86}çêëèïî\u{8d}\u{8e}\u{8f}\u{90}\u{651}\u{652}ô¤ـûùءآأؤ£إئابةتثجحخدذرزسشص«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀ضطظعغفµقكلمنهوىي≡\u{64b}\u{64c}\u{64d}\u{64e}\u{64f}\u{650}≈°∙·√ⁿ²■\u{a0}";
const CP1256: &str = "€پ‚ƒ„…†‡ˆ‰ٹ‹Œچژڈگ‘’“”•–—ک™ڑ›œ\u{200c}\u{200d}ں\u{a0}،¢£¤¥¦§¨©ھ«¬\u{ad}®¯°±²³´µ¶·¸¹؛»¼½¾؟ہءآأؤإئابةتثجحخدذرزسشصض×طظعغـفقكàلâمنهوçèéêëىيîï\u{64b}\u{64c}\u{64d}\u{64e}ô\u{64f}\u{650}÷\u{651}ù\u{652}ûü\u{200e}\u{200f}ے";

pub(crate) fn decode(b: &[u8], enc: NameEncoding) -> String {
    let table = match enc {
        NameEncoding::Cp720 => CP720,
        NameEncoding::Cp1256 => CP1256,
        NameEncoding::Cp437 | NameEncoding::Auto => CP437,
    };
    let high: Vec<char> = table.chars().collect();
    b.iter().map(|&c| if c < 0x80 { c as char } else { high[(c - 0x80) as usize] }).collect()
}

fn is_arabic(c: char) -> bool {
    matches!(c, '\u{600}'..='\u{6ff}')
}

/// How much `name` looks like a file name someone typed: letters count for it; symbols, box
/// drawing and words mixing Arabic with Latin letters count against it.
fn score(name: &str) -> i64 {
    let chars: Vec<char> = name.chars().collect();
    let latin = |c: Option<&char>| c.is_some_and(|c| c.is_alphabetic() && !is_arabic(*c));
    let mut s = 0;
    for (i, &c) in chars.iter().enumerate().filter(|(_, c)| !c.is_ascii()) {
        let mixed = latin(i.checked_sub(1).and_then(|k| chars.get(k))) || latin(chars.get(i + 1));
        s += match c {
            _ if is_arabic(c) && mixed => -3,
            _ if is_arabic(c) => 2,
            _ if c.is_alphabetic() => 1,
            _ => -3,
        };
    }
    s
}

/// The code page that makes the most sense of all the names together.
fn detect<'a>(names: impl Iterator<Item = &'a [u8]> + Clone) -> NameEncoding {
    let total = |enc| names.clone().map(|n| score(&decode(n, enc))).sum::<i64>();
    let mut best = (total(NameEncoding::Cp437), NameEncoding::Cp437);
    for enc in [NameEncoding::Cp1256, NameEncoding::Cp720] {
        let s = total(enc);
        if s > best.0.max(0) {
            best = (s, enc);
        }
    }
    best.1
}

impl Archive {
    /// Reads the names that are not Unicode again, as `enc`, and returns the code page used:
    /// `None` when every name is Unicode and nothing changed. Archives open with such names
    /// read as code page 437 (ZIP) or byte by byte (RAR).
    pub fn set_name_encoding(&mut self, enc: NameEncoding) -> Option<NameEncoding> {
        let legacy = |e: &&Entry| e.legacy_name;
        self.entries().iter().find(legacy)?;
        let enc = match enc {
            NameEncoding::Auto => detect(self.entries().iter().filter(legacy).map(|e| e.raw_name.as_slice())),
            e => e,
        };
        for e in self.entries_mut().iter_mut().filter(|e| e.legacy_name) {
            let name = decode(&e.raw_name, enc).replace('\\', "/");
            e.name = if e.is_dir { name.trim_end_matches('/').to_string() } else { name };
        }
        Some(enc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_complete() {
        for t in [CP437, CP720, CP1256] {
            assert_eq!(t.chars().count(), 128);
        }
        assert_eq!(decode(&[0x80, 0xff, b'a'], NameEncoding::Cp437), "Ç\u{a0}a");
    }

    /// `s` in code page `enc`.
    fn encode(s: &str, enc: NameEncoding) -> Vec<u8> {
        s.chars().map(|c| (0..=255u8).find(|&b| decode(&[b], enc) == c.to_string()).unwrap_or_else(|| panic!("{c} in {enc:?}"))).collect()
    }

    #[test]
    fn names_tell_their_code_page() {
        for enc in [NameEncoding::Cp720, NameEncoding::Cp1256] {
            for s in ["تقرير.txt", "صور العائلة/صورة 1.jpg", "فاتورة_2019.pdf", "مشروع نهائي.docx", "قائمة الأسعار.xls"] {
                let raw = encode(s, enc);
                assert_eq!(detect([raw.as_slice()].into_iter()), enc, "{s}");
                assert_eq!(decode(&raw, enc), s);
            }
        }
        for s in ["Müller.txt", "café.txt", "Año nuevo.doc", "Ångström.pdf", "naïve façade.txt"] {
            let raw = encode(s, NameEncoding::Cp437);
            assert_eq!(detect([raw.as_slice()].into_iter()), NameEncoding::Cp437, "{s}");
        }
    }
}
