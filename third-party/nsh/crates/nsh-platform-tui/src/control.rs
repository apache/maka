//! Terminal control characters in text drawn into Cells.

use std::borrow::Cow;

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// `grapheme` as it may be drawn into terminal Cells: a control character
/// has no shape of its own, and the terminal would act on it instead of
/// drawing it. It keeps its Cells, blank. Text whose line breaks are
/// intentional is split into rows before it is drawn.
pub(crate) fn cell_text(grapheme: &str) -> Cow<'_, str> {
    if grapheme.chars().any(char::is_control) {
        Cow::Owned(" ".repeat(grapheme.width()))
    } else {
        Cow::Borrowed(grapheme)
    }
}

/// `text` with every control-containing grapheme replaced as
/// [`cell_text`] replaces it, borrowing it when there is nothing to replace.
pub(crate) fn cell_string(text: &str) -> Cow<'_, str> {
    if !text.chars().any(char::is_control) {
        return Cow::Borrowed(text);
    }
    let mut cleaned = String::with_capacity(text.len());
    for grapheme in text.graphemes(true) {
        cleaned.push_str(&cell_text(grapheme));
    }
    Cow::Owned(cleaned)
}
