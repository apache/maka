//! The Text pattern of an input (`ITextProvider`): ranges over the field's
//! text in UTF-16 units, as RichEdit counts them, so that screen readers
//! read the character, word and line at the caret and the selection.
//!
//! Navigation uses logical lines. Geometry follows RichEdit's displayed
//! rows, including soft wraps. A secure field exposes no text.

use std::{cell::Cell, sync::Arc};

use windows::{
    Win32::{
        Foundation::{E_INVALIDARG, E_OUTOFMEMORY},
        System::{
            Com::SAFEARRAY,
            Ole::{SafeArrayCreateVector, SafeArrayDestroy, SafeArrayPutElement},
            Variant::{VARENUM, VARIANT, VT_R8, VT_UNKNOWN},
        },
        UI::Accessibility::*,
    },
    core::{BOOL, BSTR, Error, Interface, Ref, Result, implement},
};

use super::{
    Target, Var, bounds_to_uia_rect, dialog_input_provider, none, not_available, not_supported,
    simple, surface_of, target,
};

mod geometry;

/// What backs a UIA Text pattern: a mounted `Input` view or an active drawn
/// alert dialog's text field.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Source {
    View(nsh_core::NodeId),
    DialogInput(u64),
}

enum Resolved {
    View(Target),
    Dialog(
        std::rc::Rc<crate::surface::Surface>,
        Box<crate::system::DialogAccess>,
    ),
}

fn resolve(key: u64, source: Source) -> Result<Resolved> {
    match source {
        Source::View(id) => Ok(Resolved::View(target(key, id)?)),
        Source::DialogInput(serial) => {
            let surface = surface_of(key)?;
            let dialog =
                crate::system::dialog_access(&surface, serial).ok_or_else(not_available)?;
            if dialog.input.is_none() {
                return Err(not_available());
            }
            Ok(Resolved::Dialog(surface, Box::new(dialog)))
        }
    }
}

/// The field's cached text (UTF-16) and clamped selection.
fn content(resolved: &Resolved) -> (Arc<[u16]>, (u32, u32)) {
    match resolved {
        Resolved::View(t) => {
            crate::text_input::accessible_utf16(&t.view).unwrap_or_else(|| (Arc::from([]), (0, 0)))
        }
        Resolved::Dialog(_, d) => d
            .input
            .as_ref()
            .map(|i| (Arc::from(i.utf16.as_slice()), i.selection))
            .unwrap_or_else(|| (Arc::from([]), (0, 0))),
    }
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

// A field has one page. Jump straight to its edges for document-sized
// units, even when the caret is in the middle of a long input.
fn whole(unit: TextUnit) -> bool {
    !matches!(
        unit,
        TextUnit_Character | TextUnit_Word | TextUnit_Line | TextUnit_Paragraph
    )
}

fn next_start(unit: TextUnit, w: &[u16], i: usize) -> usize {
    if whole(unit) {
        return w.len();
    }
    (i + 1..=w.len())
        .find(|&j| is_start(unit, w, j))
        .unwrap_or(w.len())
}

fn prev_start(unit: TextUnit, w: &[u16], i: usize) -> usize {
    if whole(unit) {
        return 0;
    }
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

/// The Text pattern of an input view or drawn alert dialog text field.
#[implement(ITextProvider)]
pub(super) struct Text {
    pub(super) key: u64,
    pub(super) source: Source,
}

/// A range of an input's text.
#[implement(ITextRangeProvider)]
struct Range {
    key: u64,
    source: Source,
    start: Cell<u32>,
    end: Cell<u32>,
}

fn range(key: u64, source: Source, start: u32, end: u32) -> ITextRangeProvider {
    Range {
        key,
        source,
        start: Cell::new(start),
        end: Cell::new(end.max(start)),
    }
    .into()
}

/// A SAFEARRAY of `ranges`, which UIA frees.
fn ranges(ranges: &[ITextRangeProvider]) -> Result<*mut SAFEARRAY> {
    array(VT_UNKNOWN, ranges.len(), |array| {
        for (i, r) in ranges.iter().enumerate() {
            // SAFETY: live interface pointers, AddRef'd by the VT_UNKNOWN array.
            unsafe { SafeArrayPutElement(array, &(i as i32), r.as_raw())? };
        }
        Ok(())
    })
}

/// Transfer ownership to UIA only once every element was copied.
fn array(
    vt: VARENUM,
    count: usize,
    fill: impl FnOnce(*mut SAFEARRAY) -> Result<()>,
) -> Result<*mut SAFEARRAY> {
    let count = i32::try_from(count).map_err(|_| Error::from_hresult(E_OUTOFMEMORY))?;
    // SAFETY: one dimension, indexed from zero.
    let array = unsafe { SafeArrayCreateVector(vt, 0, count as u32) };
    if array.is_null() {
        return Err(Error::from_hresult(E_OUTOFMEMORY));
    }
    if let Err(err) = fill(array) {
        // SAFETY: the array and any references already stored still belong to us.
        let _ = unsafe { SafeArrayDestroy(array) };
        return Err(err);
    }
    Ok(array)
}

impl ITextProvider_Impl for Text_Impl {
    fn GetSelection(&self) -> Result<*mut SAFEARRAY> {
        let r = resolve(self.key, self.source)?;
        let (_, (a, b)) = content(&r);
        ranges(&[range(self.key, self.source, a.min(b), a.max(b))])
    }

    fn GetVisibleRanges(&self) -> Result<*mut SAFEARRAY> {
        let r = resolve(self.key, self.source)?;
        match &r {
            Resolved::View(t) => {
                // The keyboard sink's own text does not represent the editor's rows.
                if crate::access::is_editor_sink(&t.view.state()) {
                    return ranges(&[self.DocumentRange()?]);
                }
                let (w, _) = content(&r);
                let visible = geometry::visible(t, &w);
                if visible.is_empty() {
                    return ranges(&[range(self.key, self.source, 0, 0)]);
                }
                let providers: Vec<_> = visible
                    .into_iter()
                    .map(|span| range(self.key, self.source, span.start, span.end))
                    .collect();
                ranges(&providers)
            }
            Resolved::Dialog(_, _) => ranges(&[self.DocumentRange()?]),
        }
    }

    fn RangeFromChild(&self, _child: Ref<IRawElementProviderSimple>) -> Result<ITextRangeProvider> {
        Err(not_supported())
    }

    fn RangeFromPoint(&self, point: &UiaPoint) -> Result<ITextRangeProvider> {
        if !point.x.is_finite() || !point.y.is_finite() {
            return Err(E_INVALIDARG.into());
        }
        let r = resolve(self.key, self.source)?;
        let (w, (caret, _)) = content(&r);
        let at = match &r {
            Resolved::View(t) => geometry::at_point(t, &w, point).unwrap_or(caret),
            Resolved::Dialog(_, _) => caret,
        };
        Ok(range(self.key, self.source, at, at))
    }

    fn DocumentRange(&self) -> Result<ITextRangeProvider> {
        let r = resolve(self.key, self.source)?;
        let (w, _) = content(&r);
        Ok(range(self.key, self.source, 0, w.len() as u32))
    }

    fn SupportedTextSelection(&self) -> Result<SupportedTextSelection> {
        Ok(SupportedTextSelection_Single)
    }
}

fn endpoint(e: TextPatternRangeEndpoint, (s, end): (u32, u32)) -> u32 {
    if e == TextPatternRangeEndpoint_Start {
        s
    } else {
        end
    }
}

impl Range_Impl {
    /// Offsets are local to one input. Node ids can repeat on another surface.
    fn same_input(&self, other: Ref<ITextRangeProvider>) -> Result<Option<(u32, u32)>> {
        let r = other.ok()?.cast_object_ref::<Range>()?;
        Ok((r.key == self.key && r.source == self.source).then(|| (r.start.get(), r.end.get())))
    }

    fn text(&self) -> Result<(Resolved, Arc<[u16]>)> {
        let r = resolve(self.key, self.source)?;
        let (w, _) = content(&r);
        // The text may have changed under the range.
        let len = w.len() as u32;
        self.start.set(self.start.get().min(len));
        self.end.set(self.end.get().clamp(self.start.get(), len));
        Ok((r, w))
    }

    fn set(&self, start: usize, end: usize) {
        self.start.set(start as u32);
        self.end.set(end.max(start) as u32);
    }
}

impl ITextRangeProvider_Impl for Range_Impl {
    fn Clone(&self) -> Result<ITextRangeProvider> {
        Ok(range(
            self.key,
            self.source,
            self.start.get(),
            self.end.get(),
        ))
    }

    fn Compare(&self, other: Ref<ITextRangeProvider>) -> Result<BOOL> {
        Ok((self.same_input(other)? == Some((self.start.get(), self.end.get()))).into())
    }

    fn CompareEndpoints(
        &self,
        e: TextPatternRangeEndpoint,
        other: Ref<ITextRangeProvider>,
        oe: TextPatternRangeEndpoint,
    ) -> Result<i32> {
        let a = endpoint(e, (self.start.get(), self.end.get())) as i64;
        let b = endpoint(oe, self.same_input(other)?.ok_or(E_INVALIDARG)?) as i64;
        Ok((a - b).clamp(i32::MIN as i64, i32::MAX as i64) as i32)
    }

    fn ExpandToEnclosingUnit(&self, unit: TextUnit) -> Result<()> {
        let (_, w) = self.text()?;
        let (s, e) = enclosing(unit, &w, self.start.get() as usize);
        self.set(s, e);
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
        let raw_needle: &[u16] = text;
        if raw_needle.is_empty() || raw_needle.len() > e.saturating_sub(s) {
            return none();
        }
        let fold = |c: u16| {
            char::from_u32(c.into())
                .map(|c| c.to_lowercase().next().unwrap_or(c) as u32 as u16)
                .unwrap_or(c)
        };
        let found = if ignore_case.as_bool() {
            let hay: Vec<u16> = w[s..e].iter().copied().map(fold).collect();
            let needle: Vec<u16> = raw_needle.iter().copied().map(fold).collect();
            let mut at =
                (0..=hay.len() - needle.len()).filter(|&i| hay[i..i + needle.len()] == needle[..]);
            if backward.as_bool() {
                at.next_back()
            } else {
                at.next()
            }
        } else {
            let hay = &w[s..e];
            let mut at = (0..=hay.len() - raw_needle.len())
                .filter(|&i| hay[i..i + raw_needle.len()] == *raw_needle);
            if backward.as_bool() {
                at.next_back()
            } else {
                at.next()
            }
        };
        match found {
            Some(i) => Ok(range(
                self.key,
                self.source,
                (s + i) as u32,
                (s + i + raw_needle.len()) as u32,
            )),
            None => none(),
        }
    }

    fn GetAttributeValue(&self, id: UIA_TEXTATTRIBUTE_ID) -> Result<VARIANT> {
        let r = resolve(self.key, self.source)?;
        let var = if id == UIA_IsReadOnlyAttributeId {
            let read_only = match &r {
                Resolved::View(t) => crate::text_input::accessible_flags(&t.view)
                    .is_some_and(|(read_only, _)| read_only),
                Resolved::Dialog(_, _) => false,
            };
            Var::bool(read_only)
        } else {
            // SAFETY: plain call.
            let unknown = unsafe { UiaGetReservedNotSupportedValue()? };
            Var::unknown(&unknown)
        };
        Ok(var.into_raw())
    }

    fn GetBoundingRectangles(&self) -> Result<*mut SAFEARRAY> {
        let (r, w) = self.text()?;
        let values = match &r {
            Resolved::View(t) => geometry::rectangles(t, &w, self.start.get()..self.end.get()),
            Resolved::Dialog(surface, d) => d
                .input
                .as_ref()
                .and_then(|i| i.rect)
                .map(|rect| {
                    let uia = bounds_to_uia_rect(surface, d.window, rect);
                    vec![uia.left, uia.top, uia.width, uia.height]
                })
                .unwrap_or_default(),
        };
        array(VT_R8, values.len(), |array| {
            for (i, value) in values.iter().enumerate() {
                // SAFETY: one f64 per VT_R8 element, copied by SafeArrayPutElement.
                unsafe { SafeArrayPutElement(array, &(i as i32), (value as *const f64).cast())? };
            }
            Ok(())
        })
    }

    fn GetEnclosingElement(&self) -> Result<IRawElementProviderSimple> {
        let r = resolve(self.key, self.source)?;
        match r {
            Resolved::View(t) => Ok(simple(self.key, Some(&t.view))),
            Resolved::Dialog(_, d) => Ok(dialog_input_provider(self.key, d.serial)),
        }
    }

    fn GetText(&self, max: i32) -> Result<BSTR> {
        let (_, w) = self.text()?;
        let (mut s, mut e) = (self.start.get() as usize, self.end.get() as usize);
        if max >= 0 {
            e = e.min(s.saturating_add(max as usize));
        }
        // The limit can split a surrogate pair, and an edit can leave either
        // endpoint inside one. Trim only the returned slice, never the range.
        if s < e && !is_start(TextUnit_Character, &w, s) {
            s += 1;
        }
        if s < e && !is_start(TextUnit_Character, &w, e) {
            e -= 1;
        }
        Ok(BSTR::from_wide(&w[s..e]))
    }

    fn Move(&self, unit: TextUnit, count: i32) -> Result<i32> {
        let (_, w) = self.text()?;
        if count == 0 {
            return Ok(0);
        }
        let degenerate = self.start.get() == self.end.get();
        let start = self.start.get() as usize;
        let from = if !degenerate && count < 0 {
            enclosing(unit, &w, start).0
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
        // A failed Move must leave even a partial unit unchanged.
        if moved == 0 {
            return Ok(0);
        }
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
        let (to, moved) = move_by(unit, &w, at, count);
        self.place(e, to as u32);
        Ok(moved)
    }

    fn MoveEndpointByRange(
        &self,
        e: TextPatternRangeEndpoint,
        other: Ref<ITextRangeProvider>,
        oe: TextPatternRangeEndpoint,
    ) -> Result<()> {
        let to = endpoint(oe, self.same_input(other)?.ok_or(E_INVALIDARG)?);
        self.place(e, to);
        Ok(())
    }

    fn Select(&self) -> Result<()> {
        let r = resolve(self.key, self.source)?;
        match r {
            Resolved::View(t) => {
                crate::text_input::set_selection(&t.view, self.start.get(), self.end.get());
            }
            Resolved::Dialog(surface, d) => {
                let _ = crate::system::set_dialog_input_selection(
                    &surface,
                    d.serial,
                    self.start.get(),
                    self.end.get(),
                );
            }
        }
        Ok(())
    }

    fn AddToSelection(&self) -> Result<()> {
        Err(not_supported())
    }

    fn RemoveFromSelection(&self) -> Result<()> {
        Err(not_supported())
    }

    fn ScrollIntoView(&self, top: BOOL) -> Result<()> {
        let (r, w) = self.text()?;
        if let Resolved::View(t) = &r {
            geometry::scroll_into_view(t, &w, self.start.get()..self.end.get(), top.as_bool());
        }
        Ok(())
    }

    fn GetChildren(&self) -> Result<*mut SAFEARRAY> {
        ranges(&[])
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
mod geometry_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn range_endpoints_belong_to_one_input() {
        let start = TextPatternRangeEndpoint_Start;
        let end = TextPatternRangeEndpoint_End;
        let selection = range(1, Source::View(2), 1, 4);
        // SAFETY: all the ranges are live COM objects on this thread.
        unsafe {
            let original = selection.Clone().unwrap();
            for other in [
                range(1, Source::View(3), 1, 4),
                range(2, Source::View(2), 1, 4),
            ] {
                assert!(!selection.Compare(&other).unwrap().as_bool());
                assert_eq!(
                    selection
                        .CompareEndpoints(start, &other, end)
                        .unwrap_err()
                        .code(),
                    E_INVALIDARG
                );
                assert_eq!(
                    selection
                        .MoveEndpointByRange(start, &other, end)
                        .unwrap_err()
                        .code(),
                    E_INVALIDARG
                );
                assert!(selection.Compare(&original).unwrap().as_bool());
            }
            assert!(selection.CompareEndpoints(start, &original, end).unwrap() < 0);
            selection
                .MoveEndpointByRange(start, &original, end)
                .unwrap();
            assert!(
                selection
                    .Compare(&range(1, Source::View(2), 4, 4))
                    .unwrap()
                    .as_bool()
            );
        }
    }

    pub(super) fn mounted_input(
        text: &str,
    ) -> (std::rc::Rc<crate::surface::Surface>, nsh_core::NodeId) {
        use nsh_core::{MountItem, ROOT_ID, ViewKind};

        use crate::surface::Surface;

        let surface = Surface::new(Default::default());
        let id = 2;
        for item in [
            MountItem::Create {
                id,
                kind: ViewKind::Input,
            },
            MountItem::Insert {
                parent: ROOT_ID,
                child: id,
                before: None,
            },
        ] {
            surface.mounter.borrow_mut().apply(&surface, &item);
        }
        crate::text_input::value(&surface.view(id).unwrap(), text, 0);
        (surface, id)
    }

    #[test]
    fn get_text_keeps_surrogate_pairs_intact() {
        let (surface, id) = mounted_input("xa😀b");
        let span = range(surface.key(), Source::View(id), 1, 5);
        let emoji = range(surface.key(), Source::View(id), 2, 4);
        // SAFETY: calls on live ranges of this thread's mounted input.
        unsafe {
            for (limit, expected) in [(0, ""), (1, "a"), (2, "a"), (3, "a😀"), (-1, "a😀b")] {
                assert_eq!(&span.GetText(limit).unwrap()[..], w(expected));
            }
            assert!(emoji.GetText(1).unwrap().is_empty());
            assert_eq!(&emoji.GetText(2).unwrap()[..], w("😀"));

            // An edit can leave both old endpoints inside surrogate pairs.
            crate::text_input::value(&surface.view(id).unwrap(), "x😀😀b", 0);
            assert!(emoji.GetText(-1).unwrap().is_empty());
        }
    }

    #[test]
    fn move_at_document_boundaries() {
        let (surface, id) = mounted_input("first last");
        let selection = range(surface.key(), Source::View(id), 1, 3);
        let caret = range(surface.key(), Source::View(id), 3, 3);
        // SAFETY: calls on live ranges of this thread's mounted input.
        unsafe {
            assert_eq!(selection.Move(TextUnit_Word, -1).unwrap(), 0);
            assert_eq!(selection.GetText(-1).unwrap().to_string(), "ir");
            assert_eq!(selection.Move(TextUnit_Word, 4).unwrap(), 1);
            assert_eq!(selection.GetText(-1).unwrap().to_string(), "last");
            assert_eq!(selection.Move(TextUnit_Document, -1).unwrap(), 0);
            assert_eq!(selection.GetText(-1).unwrap().to_string(), "last");
            let partial = range(surface.key(), Source::View(id), 7, 9);
            assert_eq!(partial.Move(TextUnit_Word, -1).unwrap(), -1);
            assert_eq!(partial.GetText(-1).unwrap().to_string(), "first ");

            let end = range(surface.key(), Source::View(id), 10, 10);
            assert_eq!(caret.Move(TextUnit_Document, 1).unwrap(), 1);
            assert!(caret.Compare(&end).unwrap().as_bool());
            assert_eq!(caret.Move(TextUnit_Document, 1).unwrap(), 0);
            assert_eq!(caret.Move(TextUnit_Page, -2).unwrap(), -1);
            let start = range(surface.key(), Source::View(id), 0, 0);
            assert!(caret.Compare(&start).unwrap().as_bool());
            caret.ExpandToEnclosingUnit(TextUnit_Document).unwrap();
            assert_eq!(caret.GetText(-1).unwrap().to_string(), "first last");
            let moved = caret
                .MoveEndpointByUnit(TextPatternRangeEndpoint_End, TextUnit_Document, -1)
                .unwrap();
            assert_eq!(moved, -1);
            assert!(caret.Compare(&start).unwrap().as_bool());
        }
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
