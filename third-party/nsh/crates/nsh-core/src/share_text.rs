//! Text another app shares to this app (Android's share sheet sends
//! `ACTION_SEND` with `EXTRA_TEXT`).
//!
//! A share is text plus the subject the sender named; the app hears it as
//! `Application.on("openText", ...)` (TS) or
//! [`next_open_text`](crate::element::next_open_text) (Rust), also the one
//! that launched the app. Only the platforms that take shared text report
//! it: today Android, whose activity the share sheet starts. A share that
//! carries files too reports them apart
//! ([`crate::file_type`]), as [`crate::file_type::FILE_SCHEME`] URLs, so
//! each kind of a share reaches the listener for it.
//!
//! The platform reports a share as the root's
//! [`EventKind::ShareText`](crate::EventKind::ShareText), with the keys
//! [`TEXT`] and [`SUBJECT`]. Untrusted input: the text is another app's,
//! kept as it came, bounded to [`MAX_TEXT`] bytes of text and
//! [`MAX_SUBJECT`] of subject, at most [`MAX_PENDING`] shares kept while the
//! app listens for none.

/// The most bytes of text taken from one share: a longer text is cut.
pub const MAX_TEXT: usize = 100_000;

/// The most bytes of a subject taken; a longer one is cut.
pub const MAX_SUBJECT: usize = 512;

/// The most shares kept while no listener takes them: past it the oldest
/// goes.
pub const MAX_PENDING: usize = 16;

/// The payload key of [`EventKind::ShareText`](crate::EventKind::ShareText):
/// the text.
pub const TEXT: &str = "text";

/// The payload key of [`EventKind::ShareText`](crate::EventKind::ShareText):
/// the subject, `""` for none.
pub const SUBJECT: &str = "subject";

/// Text another app shared, with the subject the sender gave it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SharedText {
    /// The shared text, never empty.
    pub text: String,
    /// The sender's subject (a title, a page's title), `""` for none.
    pub subject: String,
}

impl SharedText {
    /// A share of `text` under `subject`, the leading and trailing
    /// whitespace of each dropped and each cut to [`MAX_TEXT`] and
    /// [`MAX_SUBJECT`] bytes; `None` when no text is left, which reports
    /// nothing.
    pub fn new(text: impl Into<String>, subject: impl Into<String>) -> Option<Self> {
        let text = cut(text.into(), MAX_TEXT);
        let text = text.trim().to_owned();
        if text.is_empty() {
            return None;
        }
        let subject = cut(subject.into(), MAX_SUBJECT);
        Some(Self {
            text,
            subject: subject.trim().to_owned(),
        })
    }

    /// The share a platform's [`EventKind::ShareText`](crate::EventKind::ShareText)
    /// payload carries: the keys [`TEXT`] and [`SUBJECT`], other keys
    /// ignored. `None` for a payload without text.
    pub fn from_payload(payload: &crate::EventPayload) -> Option<Self> {
        let crate::EventPayload::Map(entries) = payload else {
            return None;
        };
        let mut text = String::new();
        let mut subject = String::new();
        for (key, value) in entries {
            let crate::PayloadValue::Str(value) = value else {
                continue;
            };
            match *key {
                TEXT => text = value.clone(),
                SUBJECT => subject = value.clone(),
                _ => {}
            }
        }
        Self::new(text, subject)
    }
}

/// `s` cut to at most `max` bytes at a character boundary.
fn cut(mut s: String, max: usize) -> String {
    if s.len() > max {
        let mut end = max;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_keeps_its_text_and_subject() {
        let share = SharedText::new("  Hello  ", " A page ").unwrap();
        assert_eq!(share.text, "Hello");
        assert_eq!(share.subject, "A page");
    }

    #[test]
    fn a_share_without_text_reports_nothing() {
        assert_eq!(SharedText::new(" \n ", "subject"), None);
        assert_eq!(SharedText::new("", ""), None);
    }

    #[test]
    fn text_is_cut_at_a_character_boundary() {
        let share = SharedText::new("é".repeat(MAX_TEXT), "").unwrap();
        assert_eq!(share.text.len(), MAX_TEXT);
        let share = SharedText::new("a".repeat(MAX_TEXT + 10), "").unwrap();
        assert_eq!(share.text.len(), MAX_TEXT);
    }

    #[test]
    fn a_payload_names_its_keys() {
        let payload = crate::EventPayload::Map(vec![
            (TEXT, crate::PayloadValue::Str("hi".into())),
            (SUBJECT, crate::PayloadValue::Str("a title".into())),
            ("extra", crate::PayloadValue::Bool(true)),
        ]);
        let share = SharedText::from_payload(&payload).unwrap();
        assert_eq!(share.text, "hi");
        assert_eq!(share.subject, "a title");
        assert_eq!(
            SharedText::from_payload(&crate::EventPayload::Map(vec![])),
            None
        );
    }
}
