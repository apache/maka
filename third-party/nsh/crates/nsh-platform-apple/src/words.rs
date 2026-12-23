//! Words in Chinese and Japanese text as the system's text views find them
//! (`CFStringTokenizer`, with its dictionaries), for `nsh_core::words`.

use std::{ffi::c_void, ops::Range};

use objc2_core_foundation::{CFRange, CFString};

/// `kCFStringTokenizerUnitWord`.
const UNIT_WORD: usize = 0;
/// `kCFStringTokenizerTokenNone`.
const TOKEN_NONE: usize = 0;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringTokenizerCreate(
        allocator: *const c_void,
        string: *const CFString,
        range: CFRange,
        options: usize,
        locale: *const c_void,
    ) -> *mut c_void;
    fn CFStringTokenizerGoToTokenAtIndex(tokenizer: *mut c_void, index: isize) -> usize;
    fn CFStringTokenizerGetCurrentTokenRange(tokenizer: *mut c_void) -> CFRange;
    fn CFRelease(object: *const c_void);
}

/// Installs the segmenter (once per process).
pub fn install() {
    nsh_core::words::install(word_at);
}

/// The byte range of the word that holds the character at byte `at` of
/// `text`.
fn word_at(text: &str, at: usize) -> Option<Range<usize>> {
    let string = CFString::from_str(text);
    let units: Vec<u16> = text.encode_utf16().collect();
    let index = text[..at].encode_utf16().count();
    let range = unsafe {
        let tokenizer = CFStringTokenizerCreate(
            std::ptr::null(),
            &*string,
            CFRange::new(0, units.len() as isize),
            UNIT_WORD,
            // The current locale's rules; Chinese and Japanese words are
            // found in any.
            std::ptr::null(),
        );
        if tokenizer.is_null() {
            return None;
        }
        let token = CFStringTokenizerGoToTokenAtIndex(tokenizer, index as isize);
        let range = CFStringTokenizerGetCurrentTokenRange(tokenizer);
        CFRelease(tokenizer);
        (token != TOKEN_NONE).then_some(range)?
    };
    let start = usize::try_from(range.location).ok()?;
    let end = start + usize::try_from(range.length).ok()?;
    Some(byte_of(&units, start)?..byte_of(&units, end)?)
}

/// The byte offset of UTF-16 offset `unit` of the text `units` are of
/// (`None` inside a surrogate pair or past the end).
fn byte_of(units: &[u16], unit: usize) -> Option<usize> {
    let head = units.get(..unit)?;
    if unit < units.len() && (0xDC00..0xE000).contains(&units[unit]) {
        return None;
    }
    Some(
        char::decode_utf16(head.iter().copied())
            .map(|c| c.map_or(3, char::len_utf8))
            .sum(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_and_japanese_words() {
        fn word<'a>(text: &'a str, ch: &str) -> Option<&'a str> {
            let at = text.find(ch).unwrap();
            word_at(text, at).map(|r| &text[r])
        }
        assert_eq!(word("选择这一句话", "择"), Some("选择"));
        assert_eq!(word("我喜欢北京天安门", "安"), Some("天安门"));
        assert_eq!(word("今日は良い天気ですね", "良"), Some("良い"));
    }

    #[test]
    fn offsets_past_astral_characters() {
        // 𠀀 is two UTF-16 units and four bytes.
        let text = "𠀀选择";
        let at = text.find('择').unwrap();
        let range = word_at(text, at).unwrap();
        assert!(range.contains(&at));
        assert!(text.is_char_boundary(range.start) && text.is_char_boundary(range.end));
    }
}
