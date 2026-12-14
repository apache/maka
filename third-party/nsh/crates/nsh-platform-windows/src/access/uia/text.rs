//! The Text pattern of an input (`ITextProvider`): ranges over the field's
//! text in UTF-16 units, as RichEdit counts them, so that screen readers
//! read the character, word and line at the caret and the selection.
//!
//! Lines are the text's own (split at line breaks), not the field's
//! wrapped rows; a secure field exposes no text.

use std::cell::Cell;

use windows::{
    Win32::{
        Foundation::E_OUTOFMEMORY,
        System::{Com::SAFEARRAY, Ole::SafeArrayCreateVector, Variant::VARIANT},
        System::{Ole::SafeArrayPutElement, Variant::VT_R8},
        UI::Accessibility::*,
    },
    core::{AsImpl, BOOL, BSTR, Error, Interface, Ref, Result, implement},
};

use super::{Target, Var, none, not_supported, simple, target};

/// The field's text (UTF-16) and selection.
fn content(t: &Target) -> (Vec<u16>, (u32, u32)) {
    let v = crate::text_input::accessible_value(&t.view).unwrap_or_default();
    let text: Vec<u16> = v.text.encode_utf16().collect();
    let len = text.len() as u32;
    let (a, b) = v.selection;
    (text, (a.min(len), b.min(len)))
}

/// Whether offset `i` starts a `unit` in `w` (0 and the end always do).
fn is_start(unit: TextUnit, w: &[u16], i: usize) -> bool {
    if i == 0 || i >= w.len() {
        return true;
    }
    let brk = |c: u16| c == u16::from(b'\n') || c == u16::from(b'\r');
    let space = |c: u16| char::from_u32(c.into()).is_some_and(char::is_whitespace);
    match unit {
        TextUnit_Character => !(0xDC00..0xE000).contains(&w[i]),
        TextUnit_Word => brk(w[i - 1]) || (!space(w[i]) && space(w[i - 1])),
        TextUnit_Line | TextUnit_Paragraph => {
            // `\r\n` is one break.
            brk(w[i - 1]) && !(w[i - 1] == u16::from(b'\r') && w[i] == u16::from(b'\n'))
        }
        _ => false,
    }
}

fn next_start(unit: TextUnit, w: &[u16], i: usize) -> usize {
    (i + 1..=w.len())
        .find(|&j| is_start(unit, w, j))
        .unwrap_or(w.len())
}

fn prev_start(unit: TextUnit, w: &[u16], i: usize) -> usize {
    (0..i.min(w.len()))
        .rev()
        .find(|&j| is_start(unit, w, j))
        .unwrap_or(0)
}

/// The unit around offset `i`.
fn enclosing(unit: TextUnit, w: &[u16], i: usize) -> (usize, usize) {
    let i = i.min(w.len());
    let start = if is_start(unit, w, i) && i < w.len() {
        i
    } else {
        prev_start(unit, w, i)
    };
    let start = if i == w.len() && i > 0 && !is_start(unit, w, i - 1) {
        prev_start(unit, w, i)
    } else {
        start
    };
    (start, next_start(unit, w, start))
}

/// Moves an endpoint at `i` by `count` unit boundaries; the boundary
/// reached and how many it moved.
fn move_by(unit: TextUnit, w: &[u16], mut i: usize, count: i32) -> (usize, i32) {
    let mut moved = 0;
    if count > 0 {
        while moved < count && i < w.len() {
            i = next_start(unit, w, i);
            moved += 1;
        }
    } else {
        while moved > count && i > 0 {
            i = prev_start(unit, w, i);
            moved -= 1;
        }
    }
    (i, moved)
}

/// The Text pattern of input `id`.
#[implement(ITextProvider)]
pub(super) struct Text {
    pub(super) key: u64,
    pub(super) id: nsh_core::NodeId,
}

/// A range of an input's text.
#[implement(ITextRangeProvider)]
struct Range {
    key: u64,
    id: nsh_core::NodeId,
    start: Cell<u32>,
    end: Cell<u32>,
}

fn range(key: u64, id: nsh_core::NodeId, start: u32, end: u32) -> ITextRangeProvider {
    Range {
        key,
        id,
        start: Cell::new(start),
        end: Cell::new(end.max(start)),
    }
    .into()
}

/// A SAFEARRAY of `ranges`, which UIA frees.
fn ranges(ranges: &[ITextRangeProvider]) -> Result<*mut SAFEARRAY> {
    // SAFETY: a new array, filled with live interface pointers (AddRef'd).
    unsafe {
        let array = SafeArrayCreateVector(
            windows::Win32::System::Variant::VT_UNKNOWN,
            0,
            ranges.len() as u32,
        );
        if array.is_null() {
            return Err(Error::from_hresult(E_OUTOFMEMORY));
        }
        for (i, r) in ranges.iter().enumerate() {
            SafeArrayPutElement(array, &(i as i32), r.as_raw())?;
        }
        Ok(array)
    }
}

fn empty_array(vt: windows::Win32::System::Variant::VARENUM) -> Result<*mut SAFEARRAY> {
    // SAFETY: an empty array.
    let array = unsafe { SafeArrayCreateVector(vt, 0, 0) };
    if array.is_null() {
        Err(Error::from_hresult(E_OUTOFMEMORY))
    } else {
        Ok(array)
    }
}

impl ITextProvider_Impl for Text_Impl {
    fn GetSelection(&self) -> Result<*mut SAFEARRAY> {
        let t = target(self.key, self.id)?;
        let (_, (a, b)) = content(&t);
        ranges(&[range(self.key, self.id, a.min(b), a.max(b))])
    }

    fn GetVisibleRanges(&self) -> Result<*mut SAFEARRAY> {
        ranges(&[self.DocumentRange()?])
    }

    fn RangeFromChild(&self, _child: Ref<IRawElementProviderSimple>) -> Result<ITextRangeProvider> {
        Err(not_supported())
    }

    fn RangeFromPoint(&self, _point: &UiaPoint) -> Result<ITextRangeProvider> {
        let t = target(self.key, self.id)?;
        let (_, (a, _)) = content(&t);
        Ok(range(self.key, self.id, a, a))
    }

    fn DocumentRange(&self) -> Result<ITextRangeProvider> {
        let t = target(self.key, self.id)?;
        let (w, _) = content(&t);
        Ok(range(self.key, self.id, 0, w.len() as u32))
    }

    fn SupportedTextSelection(&self) -> Result<SupportedTextSelection> {
        Ok(SupportedTextSelection_Single)
    }
}

/// Our own range behind `r` (UIA hands back the ranges it got from us).
fn ours(r: Ref<ITextRangeProvider>) -> Result<(u32, u32)> {
    let r = r.ok()?;
    // SAFETY: UIA passes server-side providers back unwrapped: every range
    // it has from this provider is a `Range`.
    let r: &Range = unsafe { r.as_impl() };
    Ok((r.start.get(), r.end.get()))
}

fn endpoint(e: TextPatternRangeEndpoint, (s, end): (u32, u32)) -> u32 {
    if e == TextPatternRangeEndpoint_Start {
        s
    } else {
        end
    }
}

impl Range_Impl {
    fn text(&self) -> Result<(Target, Vec<u16>)> {
        let t = target(self.key, self.id)?;
        let (w, _) = content(&t);
        // The text may have changed under the range.
        let len = w.len() as u32;
        self.start.set(self.start.get().min(len));
        self.end.set(self.end.get().clamp(self.start.get(), len));
        Ok((t, w))
    }

    fn set(&self, start: usize, end: usize) {
        self.start.set(start as u32);
        self.end.set(end.max(start) as u32);
    }

    fn whole(unit: TextUnit) -> bool {
        !matches!(
            unit,
            TextUnit_Character | TextUnit_Word | TextUnit_Line | TextUnit_Paragraph
        )
    }
}

impl ITextRangeProvider_Impl for Range_Impl {
    fn Clone(&self) -> Result<ITextRangeProvider> {
        Ok(range(self.key, self.id, self.start.get(), self.end.get()))
    }

    fn Compare(&self, other: Ref<ITextRangeProvider>) -> Result<BOOL> {
        Ok((ours(other)? == (self.start.get(), self.end.get())).into())
    }

    fn CompareEndpoints(
        &self,
        e: TextPatternRangeEndpoint,
        other: Ref<ITextRangeProvider>,
        oe: TextPatternRangeEndpoint,
    ) -> Result<i32> {
        let a = endpoint(e, (self.start.get(), self.end.get())) as i64;
        let b = endpoint(oe, ours(other)?) as i64;
        Ok((a - b).clamp(i32::MIN as i64, i32::MAX as i64) as i32)
    }

    fn ExpandToEnclosingUnit(&self, unit: TextUnit) -> Result<()> {
        let (_, w) = self.text()?;
        if Self::whole(unit) {
            self.set(0, w.len());
        } else {
            let (s, e) = enclosing(unit, &w, self.start.get() as usize);
            self.set(s, e);
        }
        Ok(())
    }

    fn FindAttribute(
        &self,
        _id: UIA_TEXTATTRIBUTE_ID,
        _val: &VARIANT,
        _backward: BOOL,
    ) -> Result<ITextRangeProvider> {
        none()
    }

    fn FindText(
        &self,
        text: &BSTR,
        backward: BOOL,
        ignore_case: BOOL,
    ) -> Result<ITextRangeProvider> {
        let (_, w) = self.text()?;
        let (s, e) = (self.start.get() as usize, self.end.get() as usize);
        let fold = |c: u16| {
            if ignore_case.as_bool() {
                char::from_u32(c.into())
                    .map(|c| c.to_lowercase().next().unwrap_or(c) as u32 as u16)
                    .unwrap_or(c)
            } else {
                c
            }
        };
        let hay: Vec<u16> = w[s..e].iter().copied().map(fold).collect();
        let needle: Vec<u16> = text.to_string().encode_utf16().map(fold).collect();
        if needle.is_empty() || needle.len() > hay.len() {
            return none();
        }
        let mut at =
            (0..=hay.len() - needle.len()).filter(|&i| hay[i..i + needle.len()] == needle[..]);
        let found = if backward.as_bool() {
            at.next_back()
        } else {
            at.next()
        };
        match found {
            Some(i) => Ok(range(
                self.key,
                self.id,
                (s + i) as u32,
                (s + i + needle.len()) as u32,
            )),
            None => none(),
        }
    }

    fn GetAttributeValue(&self, id: UIA_TEXTATTRIBUTE_ID) -> Result<VARIANT> {
        let t = target(self.key, self.id)?;
        let var = if id == UIA_IsReadOnlyAttributeId {
            let v = crate::text_input::accessible_value(&t.view).unwrap_or_default();
            Var::bool(v.read_only)
        } else {
            // SAFETY: plain call.
            let unknown = unsafe { UiaGetReservedNotSupportedValue()? };
            Var::unknown(&unknown)
        };
        Ok(var.into_raw())
    }

    fn GetBoundingRectangles(&self) -> Result<*mut SAFEARRAY> {
        empty_array(VT_R8)
    }

    fn GetEnclosingElement(&self) -> Result<IRawElementProviderSimple> {
        let t = target(self.key, self.id)?;
        Ok(simple(self.key, Some(&t.view)))
    }

    fn GetText(&self, max: i32) -> Result<BSTR> {
        let (_, w) = self.text()?;
        let (s, mut e) = (self.start.get() as usize, self.end.get() as usize);
        if max >= 0 {
            e = e.min(s + max as usize);
        }
        Ok(BSTR::from_wide(&w[s..e]))
    }

    fn Move(&self, unit: TextUnit, count: i32) -> Result<i32> {
        let (_, w) = self.text()?;
        if count == 0 {
            return Ok(0);
        }
        let degenerate = self.start.get() == self.end.get();
        if Self::whole(unit) {
            return Ok(0);
        }
        let (start, _) = enclosing(unit, &w, self.start.get() as usize);
        let from = if count > 0 || degenerate {
            self.start.get() as usize
        } else {
            start
        };
        let (at, moved) = if !degenerate && count > 0 {
            // A non-degenerate range moves only onto units that exist: never
            // onto the end of the text.
            let (mut at, mut moved) = (from, 0);
            while moved < count {
                let next = next_start(unit, &w, at);
                if next >= w.len() {
                    break;
                }
                at = next;
                moved += 1;
            }
            (at, moved)
        } else {
            move_by(unit, &w, from, count)
        };
        if degenerate {
            self.set(at, at);
        } else {
            let (s, e) = enclosing(unit, &w, at);
            self.set(s, e);
        }
        Ok(moved)
    }

    fn MoveEndpointByUnit(
        &self,
        e: TextPatternRangeEndpoint,
        unit: TextUnit,
        count: i32,
    ) -> Result<i32> {
        let (_, w) = self.text()?;
        let at = endpoint(e, (self.start.get(), self.end.get())) as usize;
        let (to, moved) = if Self::whole(unit) {
            if count > 0 && at < w.len() {
                (w.len(), 1)
            } else if count < 0 && at > 0 {
                (0, -1)
            } else {
                (at, 0)
            }
        } else {
            move_by(unit, &w, at, count)
        };
        self.place(e, to as u32);
        Ok(moved)
    }

    fn MoveEndpointByRange(
        &self,
        e: TextPatternRangeEndpoint,
        other: Ref<ITextRangeProvider>,
        oe: TextPatternRangeEndpoint,
    ) -> Result<()> {
        let to = endpoint(oe, ours(other)?);
        self.place(e, to);
        Ok(())
    }

    fn Select(&self) -> Result<()> {
        let t = target(self.key, self.id)?;
        crate::text_input::set_selection(&t.view, self.start.get(), self.end.get());
        Ok(())
    }

    fn AddToSelection(&self) -> Result<()> {
        Err(not_supported())
    }

    fn RemoveFromSelection(&self) -> Result<()> {
        Err(not_supported())
    }

    fn ScrollIntoView(&self, _top: BOOL) -> Result<()> {
        Ok(())
    }

    fn GetChildren(&self) -> Result<*mut SAFEARRAY> {
        empty_array(windows::Win32::System::Variant::VT_UNKNOWN)
    }
}

impl Range_Impl {
    /// Puts endpoint `e` at `to`, moving the other one along when they
    /// would cross.
    fn place(&self, e: TextPatternRangeEndpoint, to: u32) {
        if e == TextPatternRangeEndpoint_Start {
            self.start.set(to);
            if self.end.get() < to {
                self.end.set(to);
            }
        } else {
            self.end.set(to);
            if self.start.get() > to {
                self.start.set(to);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn units() {
        let t = w("ab cd\nef");
        assert_eq!(enclosing(TextUnit_Word, &t, 1), (0, 3));
        assert_eq!(enclosing(TextUnit_Word, &t, 4), (3, 6));
        assert_eq!(enclosing(TextUnit_Line, &t, 2), (0, 6));
        assert_eq!(enclosing(TextUnit_Line, &t, 7), (6, 8));
        assert_eq!(enclosing(TextUnit_Line, &t, 8), (6, 8));
        assert_eq!(enclosing(TextUnit_Character, &t, 8), (7, 8));
        assert_eq!(move_by(TextUnit_Character, &t, 0, 3), (3, 3));
        assert_eq!(move_by(TextUnit_Word, &t, 8, -2), (3, -2));
        assert_eq!(move_by(TextUnit_Line, &t, 0, 5), (8, 2));
        let crlf = w("a\r\nb");
        assert!(!is_start(TextUnit_Line, &crlf, 2));
        assert!(is_start(TextUnit_Line, &crlf, 3));
    }
}
