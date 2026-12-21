//! The decoder of WOFF and WOFF2 fonts, which [`super::font_data`] runs
//! before a text engine registers one. Runtimes link it; with the feature
//! `woff-gate` (the web runtime's) one gets it from a gate ([`set_decoder`])
//! and may ask for it when a font first needs it ([`set_requester`]).

use std::cell::Cell;

/// What decodes a WOFF or WOFF2 file into the TrueType or OpenType data it
/// holds ([`decode`]).
pub type Decode = fn(&[u8]) -> Result<Vec<u8>, String>;

/// The decoder a runtime starts with: linked, on every target, unless the
/// feature `woff-gate` leaves it to a gate.
#[cfg(not(feature = "woff-gate"))]
const LINKED: Option<Decode> = Some(decode);
#[cfg(feature = "woff-gate")]
const LINKED: Option<Decode> = None;

crate::pooled_thread_local! {
    /// The decoder this runtime has ([`LINKED`], or what [`set_decoder`] set).
    static DECODER: Cell<Option<Decode>> = const { Cell::new(LINKED) };
    /// What asks the platform for the decoder ([`set_requester`]).
    static REQUESTER: Cell<Option<fn()>> = const { Cell::new(None) };
    /// What the platform was asked for and has not answered yet.
    static REQUESTED: Cell<Requested> = const { Cell::new(Requested::No) };
}

/// What the platform was asked for and has not answered yet.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Requested {
    /// Nothing.
    No,
    /// The decoder, ahead of a font still downloading that names a WOFF
    /// or WOFF2 file ([`request_ahead`]): no font waits for it yet.
    Ahead,
    /// The decoder, which a font waits for ([`request_if_missing`]).
    Waited,
}

/// The most a WOFF file's tables may declare they hold: what `wuff` lets a
/// WOFF2 file hold, which it checks itself before it decompresses.
const MAX_WOFF_TABLES: u64 = 128 * 1024 * 1024;

/// Sets the decoder of this runtime's WOFF and WOFF2 fonts ([`decode`]):
/// the web runtime's gate for it does, so that `wuff` and brotli's
/// dictionary are linked only where fonts need them.
pub fn set_decoder(decode: Decode) {
    DECODER.with(|d| d.set(Some(decode)));
}

/// Sets what asks the platform for the decoder the first time a font needs
/// it (or a font that will, [`request_ahead`]) and this runtime has none.
/// The platform answers with [`take_request`], once the decoder is set or
/// did not load.
pub fn set_requester(request: fn()) {
    REQUESTER.with(|r| r.set(Some(request)));
}

/// Ends the request for the decoder ([`set_requester`]): the platform
/// answered it, [`set_decoder`] ran or the decoder did not load. Returns
/// whether a font waited for it: the platform then calls the core's
/// `fonts_changed`, which registers (or refuses) the fonts that waited. A
/// font that needs the decoder later asks again.
pub fn take_request() -> bool {
    REQUESTED.with(|r| r.replace(Requested::No)) == Requested::Waited
}

/// The decoder this runtime has.
pub(crate) fn decoder() -> Option<Decode> {
    DECODER.with(Cell::get)
}

/// Whether `data` is a WOFF or WOFF2 file.
pub(crate) fn is_woff(data: &[u8]) -> bool {
    matches!(data.get(..4), Some(b"wOFF" | b"wOF2"))
}

/// Whether `url` names a WOFF or WOFF2 file: its path, without the query
/// and fragment, ends in `.woff` or `.woff2`.
pub(crate) fn names_woff(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    path.rsplit_once('.').is_some_and(|(_, extension)| {
        extension.eq_ignore_ascii_case("woff") || extension.eq_ignore_ascii_case("woff2")
    })
}

/// Asks the platform for the decoder when font file `data` needs it and
/// this runtime has none yet but can ask for it (once until the platform
/// answers). Returns whether the font must wait for it.
pub(crate) fn request_if_missing(data: &[u8]) -> bool {
    if !is_woff(data) || decoder().is_some() {
        return false;
    }
    match REQUESTED.with(Cell::get) {
        Requested::Waited => true,
        // Asked ahead of this font: it waits for that load.
        Requested::Ahead => {
            REQUESTED.with(|r| r.set(Requested::Waited));
            true
        }
        Requested::No => request(Requested::Waited),
    }
}

/// Asks the platform for the decoder ahead of a font that is still
/// downloading and names a WOFF or WOFF2 file ([`names_woff`]), so that
/// the two load at once: when the font arrives and needs it,
/// [`request_if_missing`] finds that request rather than starting one.
/// Nothing when this runtime has the decoder or it was asked for already.
pub(crate) fn request_ahead() {
    if decoder().is_none() && REQUESTED.with(Cell::get) == Requested::No {
        request(Requested::Ahead);
    }
}

/// Asks the platform for the decoder, noting it as `requested`; whether it
/// could.
fn request(requested: Requested) -> bool {
    let Some(request) = REQUESTER.with(Cell::get) else {
        return false;
    };
    REQUESTED.with(|r| r.set(requested));
    request();
    true
}

/// Whether the decoder was asked for a waiting font and has not come yet:
/// fonts waiting for it keep waiting.
pub(crate) fn loading() -> bool {
    decoder().is_none() && REQUESTED.with(Cell::get) == Requested::Waited
}

/// The TrueType or OpenType data a WOFF or WOFF2 file holds, decompressed
/// (WOFF2's transformed glyph tables rebuilt). What [`set_decoder`] takes.
pub fn decode(data: &[u8]) -> Result<Vec<u8>, String> {
    let unwrapped = match data.get(..4) {
        Some(b"wOFF") => {
            // `wuff` reserves the size each table declares before inflating
            // it, so a few bytes could otherwise ask for gigabytes; and it
            // copies a table that is not smaller compressed at its compressed
            // size, so tables sharing one block of data could copy it past
            // what their sizes add up to.
            if let Some(size) = woff_tables_size(data)?.filter(|&size| size > MAX_WOFF_TABLES) {
                return Err(format!(
                    "the WOFF font's tables declare {size} bytes, more than a font may hold \
                     ({MAX_WOFF_TABLES})"
                ));
            }
            wuff::decompress_woff1(data)
        }
        Some(b"wOF2") => wuff::decompress_woff2(data),
        _ => return Err("not a WOFF or WOFF2 font".to_owned()),
    };
    unwrapped.map_err(|e| format!("the WOFF font does not decompress: {e:?}"))
}

/// The sizes a WOFF file's table directory declares, summed (`None` for a
/// directory cut short, which `wuff` rejects): after the 44-byte header,
/// 20 bytes a table, its `compLength` at 8 and `origLength` at 12. A table
/// larger compressed than it is, which the format does not allow, is an
/// error.
pub(super) fn woff_tables_size(data: &[u8]) -> Result<Option<u64>, String> {
    let field = |at: usize| Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?));
    let Some(tables) = data.get(12..14) else {
        return Ok(None);
    };
    let mut size = 0;
    for table in 0..usize::from(u16::from_be_bytes([tables[0], tables[1]])) {
        let at = 44 + table * 20;
        let (Some(compressed), Some(length)) = (field(at + 8), field(at + 12)) else {
            return Ok(None);
        };
        if compressed > length {
            return Err(format!(
                "the WOFF font's table {table} is larger compressed ({compressed} bytes) than it is \
                 ({length})"
            ));
        }
        size += u64::from(length);
    }
    Ok(Some(size))
}

/// What a test sets this thread's decoder state to: `decoder`, nothing
/// asked yet, and `requester`.
#[cfg(test)]
pub(crate) fn reset_for_test(decoder: Option<Decode>, requester: Option<fn()>) {
    DECODER.with(|d| d.set(decoder));
    REQUESTER.with(|r| r.set(requester));
    REQUESTED.with(|r| r.set(Requested::No));
}
