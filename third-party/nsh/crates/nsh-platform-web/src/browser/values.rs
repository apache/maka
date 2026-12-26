//! Owned browser value handles. A slot ID includes its generation; it is
//! meaningful only to this Wasm instance's browser host.
use std::mem::ManuallyDrop;

use nsh_core::{
    element::{JsPrimitive, PropError},
    js::host::{HostInput, HostList},
};

pub(super) const EXCEPTION: u32 = u32::MAX;
#[link(wasm_import_module = "nsh_browser")]
unsafe extern "C" {
    fn value(op: u32, a: u32, b: u32, c: u32, number: f64) -> f64;
}

pub(super) fn invoke(op: u32, a: u32, b: u32, c: u32, number: f64) -> f64 {
    // SAFETY: the player installs the matching import. Pointers supplied
    // by callers name live slices for this synchronous invocation only.
    unsafe { value(op, a, b, c, number) }
}

#[derive(Debug)]
pub(super) struct Value(pub u32);
impl Clone for Value {
    fn clone(&self) -> Self {
        if self.0 >= 4 {
            invoke(16, self.0, 0, 0, 0.0);
        }
        Self(self.0)
    }
}
impl Drop for Value {
    fn drop(&mut self) {
        if self.0 >= 4 {
            invoke(17, self.0, 0, 0, 0.0);
        }
    }
}
impl Value {
    pub(super) fn into_raw(self) -> u32 {
        let id = self.0;
        std::mem::forget(self);
        id
    }
    pub(super) fn borrowed(id: u32) -> Self {
        if id >= 4 {
            invoke(16, id, 0, 0, 0.0);
        }
        Self(id)
    }
    pub(super) fn checked(id: f64) -> Result<Self, PropError> {
        if id as u32 == EXCEPTION {
            // Extract a message in one guarded browser operation. Reading a
            // thrown object's `message` can itself throw; never recurse here.
            let text = invoke(38, 0, 0, 0, 0.0) as u32;
            let message = if text == EXCEPTION {
                "browser value operation failed".into()
            } else {
                Self(text)
                    .as_string()
                    .unwrap_or_else(|| "browser value operation failed".into())
            };
            Err(PropError(message))
        } else {
            Ok(Self(id as u32))
        }
    }
    pub(super) fn length(&self) -> Result<Option<usize>, PropError> {
        let n = invoke(7, self.0, 0, 0, 0.0);
        if n == EXCEPTION as f64 {
            return Self::checked(n).map(|_| None);
        }
        Ok((!n.is_nan()).then_some(n as usize))
    }
    pub(super) fn kind(&self) -> u32 {
        // The host gives `undefined`, `null` and the booleans these IDs and no
        // others.
        match self.0 {
            id @ 0..=1 => id,
            2 | 3 => 2,
            id => invoke(0, id, 0, 0, 0.0) as u32,
        }
    }
    pub(super) fn number(n: f64) -> Self {
        Self(invoke(18, 0, 0, 0, n) as u32)
    }
    pub(super) fn string(s: &str) -> Result<Self, PropError> {
        Self::checked(invoke(19, 0, s.as_ptr() as u32, s.len() as u32, 0.0))
    }
    pub(super) fn from_json(json: &str) -> Result<Self, PropError> {
        Self::checked(invoke(53, 0, json.as_ptr() as u32, json.len() as u32, 0.0))
    }
    pub(super) fn to_json_bytes(&self, max_entries: usize) -> Result<Vec<u8>, PropError> {
        let mut buf: Vec<u8> = Vec::with_capacity(512);
        let n = loop {
            let n = invoke(
                54,
                self.0,
                buf.as_mut_ptr() as u32,
                buf.capacity() as u32,
                max_entries as f64,
            );
            if n == EXCEPTION as f64 {
                return Self::checked(n).map(|_| Vec::new());
            }
            if n >= 0.0 {
                break host_len(n, buf.capacity())?;
            }
            buf.reserve_exact(-n as usize);
        };
        // SAFETY: `host_len` checked that `n` is at most `buf.capacity()`;
        // the host wrote those first `n` UTF-8 JSON bytes in this call.
        unsafe { buf.set_len(n) };
        Ok(buf)
    }
    pub(super) fn bytes(bytes: &[u8]) -> Result<Self, PropError> {
        Self::checked(invoke(
            20,
            0,
            bytes.as_ptr() as u32,
            bytes.len() as u32,
            0.0,
        ))
    }
    pub(super) fn object() -> Result<Self, PropError> {
        Self::checked(invoke(23, 0, 0, 0, 0.0))
    }
    pub(super) fn array(items: impl IntoIterator<Item = Self>) -> Result<Self, PropError> {
        let ids: Vec<u32> = items.into_iter().map(Self::into_raw).collect();
        // One call makes the array and releases the items.
        Self::checked(invoke(21, 0, ids.as_ptr() as u32, ids.len() as u32, 0.0))
    }
    /// The array `[a, b]`.
    pub(super) fn pair(a: u32, b: u32) -> Result<Self, PropError> {
        Self::checked(invoke(57, a, b, 0, 0.0))
    }
    /// The number at `i` of the array this is.
    pub(super) fn number_at(&self, i: usize) -> Option<f64> {
        let n = invoke(58, self.0, i as u32, 0, 0.0);
        (!n.is_nan()).then_some(n)
    }
    pub(super) fn set(&self, key: &str, value: &Self) -> Result<(), PropError> {
        let key = Self::string(key)?;
        Self::checked(invoke(24, self.0, key.0, value.0, 0.0))?;
        Ok(())
    }
    pub(super) fn get(&self, key: &str) -> Result<Self, PropError> {
        Self::checked(invoke(
            9,
            self.0,
            key.as_ptr() as u32,
            key.len() as u32,
            0.0,
        ))
    }
    pub(super) fn index(&self, i: usize) -> Result<Self, PropError> {
        Self::checked(invoke(8, self.0, i as u32, 0, 0.0))
    }
    pub(super) fn keys(&self) -> Result<Vec<String>, PropError> {
        let joined = Self::checked(invoke(50, self.0, 0, 0, 0.0))?;
        if let Some(joined) = joined.as_string() {
            if joined.is_empty() {
                return Ok(Vec::new());
            }
            return Ok(joined.split('\0').map(str::to_owned).collect());
        }
        let keys = Self::checked(invoke(10, self.0, 0, 0, 0.0))?;
        let n = keys.length()?.unwrap_or(0);
        (0..n)
            .map(|i| keys.index(i).map(|v| v.as_string().unwrap_or_default()))
            .collect()
    }
    /// The items of the array this is (`entries`: the fields of the object
    /// this is, with their keys) as primitives, read in one call: the host
    /// packs them (see `values.js` op 49), retried once with the room it
    /// asks for. `None`: not an array.
    pub(super) fn primitives(
        &self,
        entries: bool,
    ) -> Result<Option<Vec<(String, JsPrimitive)>>, PropError> {
        let mut packed: Vec<u8> = Vec::with_capacity(512);
        let n = loop {
            let n = invoke(
                49,
                self.0,
                packed.as_mut_ptr() as u32,
                packed.capacity() as u32,
                f64::from(u8::from(entries)),
            );
            if n.is_nan() {
                return Ok(None);
            }
            if n == EXCEPTION as f64 {
                return Self::checked(n).map(|_| None);
            }
            if n >= 0.0 {
                break host_len(n, packed.capacity())?;
            }
            packed.reserve_exact(-n as usize);
        };
        // SAFETY: `host_len` checked that `n` is at most `packed.capacity()`;
        // the host wrote those first `n` bytes in the call that returned it.
        unsafe { packed.set_len(n) };
        unpack(&packed, entries).map(Some)
    }
    pub(super) fn call(&self, this: &Self, args: &Self) -> Result<Self, PropError> {
        Self::checked(invoke(26, self.0, this.0, args.0, 0.0))
    }
    /// Calls this with no `this` and no arguments.
    pub(super) fn call0(&self) -> Result<Self, PropError> {
        Self::checked(invoke(56, self.0, 0, 0, 0.0))
    }
    /// Calls this with no `this` and one argument, without an array for it.
    pub(super) fn call1(&self, a: &Self) -> Result<Self, PropError> {
        Self::checked(invoke(56, self.0, a.0, 0, 1.0))
    }
    /// Calls this with no `this` and two arguments, without an array for them.
    pub(super) fn call2(&self, a: &Self, b: &Self) -> Result<Self, PropError> {
        Self::checked(invoke(56, self.0, a.0, b.0, 2.0))
    }
    pub(super) fn read_bytes(&self) -> Option<Vec<u8>> {
        let n = invoke(5, self.0, 0, 0, 0.0);
        if n.is_nan() || n == EXCEPTION as f64 {
            return None;
        }
        let mut bytes = vec![0; n as usize];
        invoke(
            6,
            self.0,
            bytes.as_mut_ptr() as u32,
            bytes.len() as u32,
            0.0,
        );
        Some(bytes)
    }
}
impl HostInput for Value {
    fn is_nullish(&self) -> bool {
        self.0 < 2
    }
    fn is_object(&self) -> bool {
        self.0 >= 4 && matches!(self.kind(), 5..=7)
    }
    fn as_bool(&self) -> Option<bool> {
        matches!(self.0, 2 | 3).then_some(self.0 == 3)
    }
    fn as_number(&self) -> Option<f64> {
        if self.0 < 4 {
            return None;
        }
        let n = invoke(2, self.0, 0, 0, 0.0);
        // Not a number, or one that reads as a failure does.
        if (n.is_nan() || n == EXCEPTION as f64) && self.kind() != 3 {
            return None;
        }
        Some(n)
    }
    fn as_string(&self) -> Option<String> {
        if self.0 < 4 {
            return None;
        }
        // One call encodes the string into the buffer, which most names and
        // short values fit; one too small gets the string's length in UTF-16
        // units back, negated. Most text takes a byte per unit, and none
        // takes more than three.
        let mut short = [0u8; 64];
        let written = invoke(4, self.0, short.as_mut_ptr() as u32, 64, 0.0);
        if written.is_nan() || written == EXCEPTION as f64 {
            return None;
        }
        if written >= 0.0 {
            let written = host_len(written, short.len()).ok()?;
            return std::str::from_utf8(&short[..written])
                .ok()
                .map(str::to_owned);
        }
        let units = -written as usize;
        let mut bytes: Vec<u8> = Vec::with_capacity(units);
        loop {
            let written = invoke(
                4,
                self.0,
                bytes.as_mut_ptr() as u32,
                bytes.capacity() as u32,
                0.0,
            );
            if written >= 0.0 && written != EXCEPTION as f64 {
                let written = host_len(written, bytes.capacity()).ok()?;
                // SAFETY: `host_len` checked that `written` is at most
                // `bytes.capacity()`; the host wrote those bytes in this call.
                unsafe { bytes.set_len(written) };
                return String::from_utf8(bytes).ok();
            }
            if written.is_nan() || written >= 0.0 || bytes.capacity() >= units * 3 {
                return None;
            }
            bytes.reserve_exact(units * 3);
        }
    }
    fn field(&self, key: &str) -> Option<Self> {
        self.get(key).ok()
    }
    fn as_list(&self) -> Option<Self::List> {
        (self.kind() == 5).then(|| self.clone())
    }
    type List = Self;
    fn entries(&self) -> Vec<(String, Self)> {
        self.keys()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|k| self.get(&k).ok().map(|v| (k, v)))
            .collect()
    }
    fn truthy(&self) -> bool {
        match self.kind() {
            0 | 1 => false,
            2 => self.as_bool().unwrap_or(false),
            3 => self.as_number().is_some_and(|n| n != 0.0 && !n.is_nan()),
            4 => invoke(3, self.0, 0, 0, 0.0) != 0.0,
            _ => true,
        }
    }
    fn animated_node(&self) -> Option<u32> {
        self.get("__av").ok()?.as_number().map(|v| v as u32)
    }
    fn node(&self) -> Option<u32> {
        let id = invoke(14, self.0, 0, 0, 0.0) as u32;
        (id != 0).then_some(id)
    }
}
impl HostList for Value {
    type Item = Self;
    fn len(&self) -> usize {
        self.length().ok().flatten().unwrap_or(0)
    }
    fn item(&self, index: usize) -> Option<Self> {
        self.index(index).ok()
    }
}

/// The most arguments a call into Rust takes (`nsh_browser_call`).
pub(super) const ARGS: usize = 6;

/// The arguments of one call from the page, borrowed: the page puts and
/// releases their handles, so one Rust only reads costs no reference count.
/// What Rust keeps is cloned. An argument not given is `undefined`.
pub(super) struct Args([ManuallyDrop<Value>; ARGS]);
impl Args {
    /// `ids` must stay retained by the page until the call returns.
    pub(super) fn borrowed(ids: [u32; ARGS]) -> Self {
        Self(ids.map(|id| ManuallyDrop::new(Value(id))))
    }
    pub(super) fn index(&self, i: usize) -> Result<&Value, PropError> {
        self.0
            .get(i)
            .map(|value| &**value)
            .ok_or_else(|| PropError("the call takes no such argument".into()))
    }
}

/// A length the browser host returned for a buffer of `capacity` bytes: a
/// whole number in `0..=capacity`, or an error. Checked before `set_len`,
/// since a wrong length would expose uninitialized or foreign memory.
fn host_len(n: f64, capacity: usize) -> Result<usize, PropError> {
    if n.is_finite() && n >= 0.0 && n.fract() == 0.0 && n <= capacity as f64 {
        Ok(n as usize)
    } else {
        Err(PropError(format!(
            "browser host returned length {n} for a {capacity}-byte buffer"
        )))
    }
}

/// The `len` bytes of `packed` from `at`, advancing `at` past them.
fn take<'a>(packed: &'a [u8], at: &mut usize, len: usize) -> Result<&'a [u8], PropError> {
    let bytes = at
        .checked_add(len)
        .and_then(|end| packed.get(*at..end))
        .ok_or_else(|| PropError("browser host packed a truncated value list".into()))?;
    *at += len;
    Ok(bytes)
}

/// What op 49 packed: a little-endian u32 count, then per value (after its
/// key, for entries) a tag (0 other, 1 false, 2 true, 3 number, 4 string,
/// 5 date) and its payload (f64; a u32 length and UTF-8).
fn unpack(packed: &[u8], entries: bool) -> Result<Vec<(String, JsPrimitive)>, PropError> {
    let mut at = 0;
    let u32_at = |at: &mut usize| {
        take(packed, at, 4).map(|b| u32::from_le_bytes(b.try_into().unwrap_or_default()) as usize)
    };
    let count = u32_at(&mut at)?;
    let text = |at: &mut usize, len: usize| {
        take(packed, at, len).map(|b| String::from_utf8_lossy(b).into_owned())
    };
    let float = |at: &mut usize| {
        take(packed, at, 8).map(|b| f64::from_le_bytes(b.try_into().unwrap_or_default()))
    };
    // Every value takes at least its tag byte, so a larger count is truncated
    // input that `take` rejects; do not preallocate for it.
    let mut out = Vec::with_capacity(count.min(packed.len()));
    for _ in 0..count {
        let key = if entries {
            let len = u32_at(&mut at)?;
            text(&mut at, len)?
        } else {
            String::new()
        };
        let tag = take(packed, &mut at, 1)?[0];
        let value = match tag {
            1 => JsPrimitive::Bool(false),
            2 => JsPrimitive::Bool(true),
            3 => JsPrimitive::Number(float(&mut at)?),
            4 => {
                let len = u32_at(&mut at)?;
                JsPrimitive::String(text(&mut at, len)?)
            }
            5 => JsPrimitive::Date(float(&mut at)?),
            _ => JsPrimitive::Other,
        };
        out.push((key, value));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_len_accepts_lengths_within_capacity() {
        assert_eq!(host_len(0.0, 0), Ok(0));
        assert_eq!(host_len(512.0, 512), Ok(512));
    }

    #[test]
    fn host_len_rejects_out_of_bounds_lengths() {
        for n in [513.0, -1.0, 1.5, f64::NAN, f64::INFINITY, EXCEPTION as f64] {
            assert!(host_len(n, 512).is_err(), "{n} accepted");
        }
    }

    #[test]
    fn unpack_reads_packed_values() {
        let mut packed = 2u32.to_le_bytes().to_vec();
        packed.extend([1, 0, 0, 0, b'a', 3]);
        packed.extend(2.5f64.to_le_bytes());
        packed.extend([1, 0, 0, 0, b'b', 4, 2, 0, 0, 0, b'h', b'i']);
        assert_eq!(
            unpack(&packed, true),
            Ok(vec![
                ("a".into(), JsPrimitive::Number(2.5)),
                ("b".into(), JsPrimitive::String("hi".into())),
            ])
        );
    }

    #[test]
    fn unpack_rejects_out_of_bounds_lengths() {
        // A string length past the end of the buffer.
        let mut packed = 1u32.to_le_bytes().to_vec();
        packed.extend([4, 0xff, 0xff, 0xff, 0xff, b'x']);
        assert!(unpack(&packed, false).is_err());
        // A count with no values after it.
        assert!(unpack(&u32::MAX.to_le_bytes(), false).is_err());
        // Too short for the count itself.
        assert!(unpack(&[1, 0], false).is_err());
    }
}
