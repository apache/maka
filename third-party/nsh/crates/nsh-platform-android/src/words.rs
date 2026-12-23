//! Words in Chinese and Japanese text as the system's text views find them
//! (`BreakIterator`, with its dictionaries), for `nsh_core::words`.

use std::ops::Range;

use jni::{
    objects::{JClass, JValue},
    signature::{Primitive, ReturnType},
    sys::jvalue,
};

use crate::java::{java, try_with_env};

/// The byte range of the word that holds the character at byte `at` of
/// `text` (`TextLayouts.wordAt`).
pub(crate) fn word_at(text: &str, at: usize) -> Option<Range<usize>> {
    let index = text[..at].encode_utf16().count() as i32;
    let packed = try_with_env(|env| {
        let j = java();
        let string = env.new_string(text)?;
        let args: [jvalue; 2] = [
            JValue::Object(&string).as_jni(),
            JValue::Int(index).as_jni(),
        ];
        // SAFETY: matches the signature checked in `java::init`.
        unsafe {
            env.call_static_method_unchecked(
                <&JClass<'_>>::from(j.text.as_obj()),
                j.text_word_at,
                ReturnType::Primitive(Primitive::Long),
                &args,
            )
        }?
        .j()
    })
    .ok()?;
    if packed < 0 {
        return None;
    }
    let (start, end) = ((packed >> 32) as usize, (packed & 0xFFFF_FFFF) as usize);
    Some(byte_of(text, start)?..byte_of(text, end)?)
}

/// The byte offset of UTF-16 offset `unit` of `text` (`None` inside a
/// surrogate pair or past the end).
fn byte_of(text: &str, unit: usize) -> Option<usize> {
    let mut units = 0;
    for (i, c) in text.char_indices() {
        if units == unit {
            return Some(i);
        }
        if units > unit {
            return None;
        }
        units += c.len_utf16();
    }
    (units == unit).then_some(text.len())
}
