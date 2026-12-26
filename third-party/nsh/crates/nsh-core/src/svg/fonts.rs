//! The fonts of an SVG's text: usvg's own choice of them, with what it finds
//! out about the installed faces remembered.
//!
//! For a character the text's font lacks, usvg opens every installed face and
//! reads its character map until one has it, again for each piece of text
//! (about 5 ms with 750 faces). A map with 600 Chinese labels in a Latin font
//! took 1.5 s, and a small file of characters no font has took several.
//! [`Fonts`] picks the same face, but goes through the installed ones only a
//! few times in a process, whatever the documents ask for.
//!
//! usvg also takes a copy of the whole file for each face a document uses. A
//! 100 KB SVG that names every installed family held 1.6 GB this way.
//! [`Fonts`] gives everyone the same copy of a file, and [`DocumentFonts`]
//! stops a document from asking for ever more files, or trying ever more
//! fonts.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    panic,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak},
};

use resvg::usvg::{
    Font, FontData, FontKey, FontResolver, FontdbResolver,
    fontdb::{Database, FaceInfo, ID, Source, Stretch, Style, Weight},
};
use skrifa::{FontRef, charmap::Charmap};

/// How often the faces are gone through for single characters before
/// [`Coverage`] is made. Making it takes as long as about five times, too much
/// work for a document with an emoji or an arrow in it.
const SEARCHES: usize = 4;

/// How often they may be gone through until what is found is no longer
/// remembered, should [`Coverage`] take that long.
const REMEMBERED_SEARCHES: usize = 64;

/// The thread that makes [`Coverage`].
const INDEX_THREAD: &str = "nsh-svg-fonts";

/// How many bytes of font files a document may hold beside its largest one,
/// and still ask for another: seven weights of a Chinese font. The largest
/// does not count, as one emoji may need a file of more than this.
///
/// Apple's fonts are larger (PingFang 75 MB, Songti 64 MB, Korean 53 MB), and
/// one document with all of them is nothing unusual.
const MAX_BYTES: usize = if APPLE { 320 << 20 } else { 128 << 20 };

/// How many bytes it may hold to look for the rest of a cluster (a mark on a
/// letter, an emoji joined to another) whose first character it can draw.
/// usvg does not tell what is missing, so any of the fonts with that first
/// character may be the one.
const MAX_CLUSTER_BYTES: usize = MAX_BYTES + (32 << 20);

/// The size of a file that may be read up to [`MAX_CLUSTER_BYTES`] too: most
/// fonts without Chinese, Japanese or Korean. Text in one would otherwise be
/// drawn with the Latin letters of a Chinese font. Helvetica Neue is 4 MB.
const SMALL_FILE: u64 = if APPLE { 8 << 20 } else { 2 << 20 };

const APPLE: bool = cfg!(target_vendor = "apple");

/// How many more fonts a document may try where [`USUAL_TRIES`] did not help.
///
/// usvg asks for the first character of a missing glyph's cluster. For a
/// letter with a mark no font has, that is the letter, so it tries every font
/// with the letter (600 here), again for each such text. This is enough for
/// 50 of those texts, and takes about 0.6 s if they are short.
const MAX_TRIES: usize = 1 << 15;

/// The most fonts text with several scripts needs.
const USUAL_TRIES: usize = 8;

/// Selects fonts as [`FontdbResolver`] does, for every document of the
/// process.
pub(super) struct Fonts {
    load: fn() -> Arc<Database>,
    /// Picks the face of a font description.
    usvg: FontdbResolver,
    known: Arc<Known>,
    /// The font files some document holds. Nothing here keeps one in memory.
    files: Mutex<HashMap<PathBuf, Arc<Mutex<Weak<FontFile>>>>>,
}

/// The bytes of a font file.
type FontFile = Vec<u8>;

/// What is known of the characters of the faces.
#[derive(Default)]
struct Known {
    searches: Mutex<Searches>,
    coverage: OnceLock<Coverage>,
}

/// The first fallbacks, looked for one at a time.
#[derive(Default)]
struct Searches {
    /// The character, the faces already used and the face found.
    found: Vec<(char, Vec<FontKey>, Option<FontKey>)>,
    /// The faces read and remembered so far, which bounds `found`.
    spent: usize,
    /// Whether a thread fills the [`Coverage`], and whether it is done.
    indexing: bool,
    indexed: bool,
}

impl Known {
    fn coverage(&self, db: &Database) -> &Coverage {
        self.coverage.get_or_init(|| Coverage::new(db.len()))
    }

    fn index(&self, db: &Database) {
        self.coverage(db).fill(db);
        let mut searches = lock(&self.searches);
        searches.indexed = true;
        searches.found = Vec::new();
    }
}

impl Fonts {
    /// Fonts of the database `load` returns, always the same one, asked for
    /// when text first needs a font.
    pub(super) fn new(load: fn() -> Arc<Database>) -> Self {
        Self {
            load,
            usvg: FontdbResolver::new(load),
            known: Arc::default(),
            files: Mutex::default(),
        }
    }

    /// The font file at `path`: the copy a document already holds, or a new
    /// one. It is read rather than mapped, as a mapped file that is truncated
    /// kills the process.
    fn file(&self, path: &Path) -> Option<Arc<FontFile>> {
        let file = lock(&self.files)
            .entry(path.to_owned())
            .or_default()
            .clone();
        // Held while reading: another thread that needs the file waits for it.
        let mut file = lock(&file);
        if let Some(data) = file.upgrade() {
            return Some(data);
        }
        let data = Arc::new(std::fs::read(path).ok()?);
        *file = Arc::downgrade(&data);
        Some(data)
    }

    /// Has a thread fill the [`Coverage`], once. It takes tens of
    /// milliseconds, and the caller may be the UI thread, which asks an inline
    /// SVG for its size.
    fn index(&self) {
        if std::mem::replace(&mut lock(&self.known.searches).indexing, true) {
            return;
        }
        let (load, known) = (self.load, self.known.clone());
        let thread = std::thread::Builder::new().name(INDEX_THREAD.into());
        if thread.spawn(move || known.index(&load())).is_err() {
            // Without a thread it is better late than never: a document may
            // look for thousands of characters.
            self.known.index(&(self.load)());
        }
    }

    /// The face usvg falls back to for `c`, which those in `used` lack.
    fn fallback(&self, db: &Database, c: char, used: &[FontKey]) -> Option<FontKey> {
        // No lock is held while reading faces: that may take milliseconds.
        let known = lock(&self.known.searches)
            .found
            .iter()
            .find(|search| search.0 == c && search.1 == used)
            .map(|search| search.2);
        // The file is read again: it may be another one, or gone.
        if let Some(found) = known
            && found.is_none_or(|key| {
                face(db, key).is_some_and(|face| has_char(db, face.id, c) == Some(true))
            })
        {
            return found;
        }
        let coverage = self.known.coverage(db);
        let mut read = used.len();
        let mut all_read = true;
        let found = candidates(db, used).find(|(key, face)| {
            if !coverage.may_have(*key, c) {
                return false;
            }
            read += 1;
            let has = has_char(db, face.id, c);
            all_read &= has.is_some();
            has == Some(true)
        });
        let found = found.map(|(key, _)| key);
        let mut searches = lock(&self.known.searches);
        if !searches.indexed {
            searches.spent += read;
            // A file that cannot be read now may be readable later.
            if all_read && searches.spent <= REMEMBERED_SEARCHES * db.len() {
                searches.found.push((c, used.to_vec(), found));
            }
            let index = searches.spent >= SEARCHES * db.len();
            drop(searches);
            if index {
                self.index();
            }
        }
        found
    }
}

/// [`Fonts`] for one document, which holds the files its text is drawn with.
///
/// Once they take [`MAX_BYTES`], text is drawn with the faces of the files
/// already there. Another one is read only for a character none of them has,
/// or, up to [`MAX_CLUSTER_BYTES`], if it is small or for a cluster none of
/// them has whole.
pub(super) struct DocumentFonts<'a> {
    fonts: &'a Fonts,
    max_bytes: usize,
    max_cluster_bytes: usize,
    small_file: u64,
    max_tries: usize,
    held: Mutex<Held>,
}

#[derive(Default)]
struct Held {
    files: HashMap<PathBuf, Arc<FontFile>>,
    bytes: usize,
    /// The bytes of the largest file.
    largest: usize,
    /// The faces given out, in order.
    faces: Vec<HeldFace>,
    /// The face last picked for a font description.
    picked: Option<FontKey>,
    /// The face each description would have, of those that have another
    /// one's instead.
    replaced: HashMap<Font, FontKey>,
    /// The fonts tried after the usual ones.
    tries: usize,
}

struct HeldFace {
    key: FontKey,
    file: FontData,
    look: Look,
    /// Whether a description asked for it. A fallback may be a font of emoji,
    /// which has digits too.
    picked: bool,
}

/// What makes one face look like another.
type Look = (Style, Stretch, Weight);

fn look(face: &FaceInfo) -> Look {
    (face.style, face.stretch, face.weight)
}

impl HeldFace {
    fn has(&self, c: char) -> bool {
        // Looked up in the copy that is held: the file may be another one now.
        charmap(self.file.as_bytes(), self.file.index).is_some_and(|m| m.map(c).is_some())
    }
}

impl Held {
    fn beside_largest(&self) -> usize {
        self.bytes - self.largest
    }

    /// The face to use for one that would look like `look`.
    fn stand_in(&self, (style, stretch, weight): Look) -> Option<FontKey> {
        let picked = self.faces.iter().filter(|face| face.picked);
        let closest = picked.min_by_key(|face| {
            let (other_style, other_stretch, other_weight) = face.look;
            (
                other_style != style,
                other_stretch != stretch,
                other_weight.0.abs_diff(weight.0),
            )
        });
        closest.map(|face| face.key)
    }
}

impl<'a> DocumentFonts<'a> {
    pub(super) fn new(fonts: &'a Fonts) -> Self {
        Self {
            fonts,
            max_bytes: MAX_BYTES,
            max_cluster_bytes: MAX_CLUSTER_BYTES,
            small_file: SMALL_FILE,
            max_tries: MAX_TRIES,
            held: Mutex::default(),
        }
    }

    /// Whether the document may use a face: its file is in memory, or there
    /// is room for it.
    fn may_load(&self, held: &Held, face: &FaceInfo) -> bool {
        let bytes = held.beside_largest();
        bytes < self.max_bytes
            || match &face.source {
                Source::File(path) => {
                    held.files.contains_key(path)
                        || bytes < self.max_cluster_bytes
                            && std::fs::metadata(path)
                                .is_ok_and(|file| file.len() <= self.small_file)
                }
                _ => true,
            }
    }
}

impl FontResolver for DocumentFonts<'_> {
    fn select_font(&self, font: &Font) -> Option<FontKey> {
        let key = self.fonts.usvg.select_font(font)?;
        let db = &*(self.fonts.load)();
        let face = face(db, key)?;
        let mut held = lock(&self.held);
        if !self.may_load(&held, face)
            && let Some(other) = held.stand_in(look(face))
        {
            held.replaced.insert(font.clone(), key);
            return Some(other);
        }
        held.picked = Some(key);
        if let Some(face) = held.faces.iter_mut().find(|face| face.key == key) {
            face.picked = true;
        }
        Some(key)
    }

    fn select_fallback(&self, c: char, font: &Font, used: &[FontKey]) -> Option<FontKey> {
        let mut held = lock(&self.held);
        if used.len() > USUAL_TRIES {
            held.tries += 1;
            if held.tries > self.max_tries {
                return None;
            }
        }
        let db = &*(self.fonts.load)();
        let key = match held.replaced.get(font) {
            None => self.fonts.fallback(db, c, used)?,
            // As if the face had been there: it comes first, and its style
            // decides which others may follow.
            Some(&wanted) => {
                let id = face(db, wanted)?.id;
                if !used.contains(&wanted) && has_char(db, id, c) == Some(true) {
                    wanted
                } else {
                    self.fonts.fallback(db, c, &[&[wanted], used].concat())?
                }
            }
        };
        if self.may_load(&held, face(db, key)?) {
            return Some(key);
        }
        self.fonts.index();
        let coverage = self.fonts.known.coverage(db);
        let having = |tried| {
            held.faces.iter().find(|face| {
                used.contains(&face.key) == tried && coverage.may_have(face.key, c) && face.has(c)
            })
        };
        match having(false) {
            Some(face) => Some(face.key),
            None if having(true).is_none() => Some(key),
            // The text has `c`, so what follows it in its cluster is missing.
            None => (held.beside_largest() < self.max_cluster_bytes).then_some(key),
        }
    }

    fn load(&self, key: FontKey) -> Option<FontData> {
        let db = &*(self.fonts.load)();
        let face = face(db, key)?;
        let mut held = lock(&self.held);
        let data: Arc<dyn AsRef<[u8]> + Send + Sync> = match &face.source {
            Source::File(path) => match held.files.get(path) {
                Some(data) => data.clone(),
                None => {
                    let data = self.fonts.file(path)?;
                    held.bytes += data.len();
                    held.largest = held.largest.max(data.len());
                    held.files.insert(path.clone(), data.clone());
                    data
                }
            },
            // In memory for good.
            Source::Binary(data) | Source::SharedFile(_, data) => data.clone(),
        };
        let file = FontData {
            data,
            index: face.index,
        };
        let picked = held.picked == Some(key);
        held.faces.push(HeldFace {
            key,
            file: file.clone(),
            look: look(face),
            picked,
        });
        Some(file)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The faces usvg 0.51 tries after those in `used`, in its order
/// (`FontdbResolver::select_fallback`; a test compares the choices): each
/// other one that shares something of the first one's style.
fn candidates<'a>(
    db: &'a Database,
    used: &'a [FontKey],
) -> impl Iterator<Item = (FontKey, &'a FaceInfo)> {
    let base = used.first().and_then(|key| face(db, *key));
    db.faces()
        .enumerate()
        .map(|(i, face)| (FontKey(i as u64), face))
        .filter(move |(key, face)| {
            base.is_some_and(|base| {
                base.style == face.style
                    || base.weight == face.weight
                    || base.stretch == face.stretch
            }) && !used.contains(key)
        })
}

/// The face usvg gave `key` to: a [`FontdbResolver`]'s keys count the
/// database's faces.
fn face(db: &Database, key: FontKey) -> Option<&FaceInfo> {
    db.faces().nth(usize::try_from(key.0).ok()?)
}

/// Whether a face has `c`, read from its file; `None` if it cannot be read.
fn has_char(db: &Database, id: ID, c: char) -> Option<bool> {
    with_charmap(db, id, |charmap| charmap.map(c).is_some())
}

fn with_charmap<T>(db: &Database, id: ID, f: impl FnOnce(&Charmap) -> T) -> Option<T> {
    db.with_face_data(id, |data, index| Some(f(&charmap(data, index)?)))?
}

fn charmap(file: &[u8], index: u32) -> Option<Charmap<'_>> {
    Some(Charmap::new(&FontRef::from_index(file, index).ok()?))
}

/// The characters each installed face has. Its size depends on the fonts
/// alone (about 100 KB for 750 faces, most of which share a set with others:
/// the weights of a family), so nothing in it is ever dropped.
///
/// It lists what a font's character map does in order and for glyphs the font
/// has. A malformed map may answer for more, which text then does without.
struct Coverage {
    /// In the database's order. A face not reached yet, or whose file could
    /// not be read, has none and is read each time.
    faces: Box<[OnceLock<CharSet>]>,
}

/// Characters as the 256-character pages that have some, in order, a bit for
/// each character.
type CharSet = Arc<[(u32, [u32; 8])]>;

impl Coverage {
    fn new(faces: usize) -> Self {
        Self {
            faces: (0..faces).map(|_| OnceLock::new()).collect(),
        }
    }

    /// Reads all faces. Searches use each as soon as it is known.
    fn fill(&self, db: &Database) {
        let mut sets = HashSet::<CharSet>::new();
        for (known, face) in self.faces.iter().zip(db.faces()) {
            // A font that makes the reading panic is one that cannot be read.
            let set = || with_charmap(db, face.id, char_set);
            if let Ok(Some(set)) = panic::catch_unwind(panic::AssertUnwindSafe(set)) {
                let set = sets.get(&set).cloned().unwrap_or(set);
                sets.insert(set.clone());
                known.get_or_init(|| set);
            }
        }
    }

    fn may_have(&self, face: FontKey, c: char) -> bool {
        let Some(set) = self.faces[face.0 as usize].get() else {
            return true;
        };
        let c = c as u32;
        set.binary_search_by_key(&(c >> 8), |(page, _)| *page)
            .is_ok_and(|i| set[i].1[(c >> 5 & 7) as usize] & 1 << (c & 31) != 0)
    }
}

/// The characters `charmap` maps.
fn char_set(charmap: &Charmap) -> CharSet {
    let mut pages = BTreeMap::<u32, [u32; 8]>::new();
    let mut add = |page, bits: [u32; 8]| {
        let all = pages.entry(page).or_default();
        all.iter_mut()
            .zip(bits)
            .for_each(|(all, bits)| *all |= bits);
    };
    // A symbol font's characters answer for the first 256 too, which its
    // mappings do not list.
    let symbols = if charmap.is_symbol() { 0..256 } else { 0..0 };
    let symbols = symbols.filter(|&c| charmap.map(c).is_some());
    // They come in order: a page is added once it is complete.
    let (mut page, mut bits) = (0, [0; 8]);
    for c in charmap.mappings().map(|(c, _)| c).chain(symbols) {
        if c >> 8 != page {
            add(page, bits);
            (page, bits) = (c >> 8, [0; 8]);
        }
        bits[(c >> 5 & 7) as usize] |= 1 << (c & 31);
    }
    add(page, bits);
    pages
        .into_iter()
        .filter(|(_, bits)| *bits != [0; 8])
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::{
        LazyLock,
        atomic::{AtomicUsize, Ordering::Relaxed},
    };

    use resvg::usvg::{self, fontdb::Language};

    use super::*;

    /// A font with a character map alone: `ranges` in a Unicode subtable, or
    /// in a symbol one.
    fn font_file(symbol: bool, ranges: &[(u32, u32)]) -> Vec<u8> {
        let mut font = Vec::new();
        let length = 12 + 16 + 12 + 16 + 12 * ranges.len() as u32;
        let u16s = |font: &mut Vec<u8>, values: &[u16]| {
            font.extend(values.iter().flat_map(|v| v.to_be_bytes()));
        };
        let u32s = |font: &mut Vec<u8>, values: &[u32]| {
            font.extend(values.iter().flat_map(|v| v.to_be_bytes()));
        };
        u32s(&mut font, &[0x0001_0000]);
        u16s(&mut font, &[1, 16, 0, 0]);
        font.extend(b"cmap");
        u32s(&mut font, &[0, 28, length - 28]);
        u16s(&mut font, &[0, 1, 3, if symbol { 0 } else { 10 }]);
        u32s(&mut font, &[12]);
        u16s(&mut font, &[12, 0]);
        u32s(&mut font, &[length - 40, 0, ranges.len() as u32]);
        for &(first, last) in ranges {
            u32s(&mut font, &[first, last, 1]);
        }
        assert_eq!(font.len() as u32, length);
        font
    }

    fn add_face(db: &mut Database, source: Source, style: Style, weight: Weight, stretch: Stretch) {
        db.push_face_info(FaceInfo {
            id: ID::dummy(),
            source,
            index: 0,
            families: vec![("Test".into(), Language::English_UnitedStates)],
            post_script_name: "Test".into(),
            style,
            weight,
            stretch,
            monospaced: false,
        });
    }

    /// A font description, which only usvg can make: that of a text with
    /// `attributes`.
    fn description(attributes: &str) -> Font {
        struct Capture(Mutex<Option<Font>>);
        impl FontResolver for Capture {
            fn select_font(&self, font: &Font) -> Option<FontKey> {
                *self.0.lock().unwrap() = Some(font.clone());
                None
            }
            fn select_fallback(&self, _: char, _: &Font, _: &[FontKey]) -> Option<FontKey> {
                None
            }
            fn load(&self, _: FontKey) -> Option<FontData> {
                None
            }
        }
        let capture = Capture(Mutex::default());
        let resolvers = usvg::Resolvers {
            font: &capture,
            ..usvg::Resolvers::default()
        };
        let doc =
            format!(r#"<svg xmlns="http://www.w3.org/2000/svg"><text {attributes}>a</text></svg>"#);
        usvg::Tree::from_str(&doc, &usvg::Options::default(), &resolvers).unwrap();
        let font = capture.0.lock().unwrap().take();
        font.expect("the text asks for a font")
    }

    fn wait_for_index(fonts: &Fonts) {
        let start = std::time::Instant::now();
        while !lock(&fonts.known.searches).indexed {
            assert!(
                start.elapsed().as_secs() < 60,
                "the index thread never finished"
            );
            std::thread::yield_now();
        }
    }

    fn random(state: &mut u32) -> u32 {
        *state ^= *state << 13;
        *state ^= *state >> 17;
        *state ^= *state << 5;
        *state
    }

    #[test]
    fn svg_font_fallback_picks_the_face_usvg_picks() {
        static DB: LazyLock<Arc<Database>> = LazyLock::new(|| {
            let mut db = Database::new();
            let mut state = 7;
            for i in 0..80 {
                // Ranges in one page, over pages, and symbols (U+F000 on).
                let symbol = i % 8 == 3;
                let mut first = if symbol { 0xF000 } else { 0 };
                let ranges: Vec<_> = (0..random(&mut state) % 6)
                    .map(|_| {
                        let start = first + random(&mut state) % 400;
                        let end = start + random(&mut state) % 300;
                        first = end + 1;
                        (start, end)
                    })
                    .collect();
                let pick = random(&mut state) as usize;
                add_face(
                    &mut db,
                    Source::Binary(Arc::new(font_file(symbol, &ranges))),
                    [Style::Normal, Style::Italic, Style::Oblique][pick % 3],
                    [Weight::NORMAL, Weight::BOLD, Weight::THIN][pick / 3 % 3],
                    [Stretch::Normal, Stretch::Condensed][pick / 9 % 2],
                );
            }
            Arc::new(db)
        });
        let font = &description("");
        let fonts = Fonts::new(|| DB.clone());
        let usvg = FontdbResolver::new(|| DB.clone());
        let mut state = 11;
        let mut found = 0;
        for i in 0..20_000 {
            let c = random(&mut state) % 0x900 + if i % 9 == 0 { 0xF000 } else { 0 };
            let c = char::from_u32(c).unwrap();
            let used: Vec<_> = (0..1 + random(&mut state) % 8)
                .map(|_| FontKey(u64::from(random(&mut state) % 80)))
                .collect();
            let face = usvg.select_fallback(c, font, &used);
            assert_eq!(fonts.fallback(&DB, c, &used), face, "{c:?} after {used:?}");
            found += usize::from(face.is_some());
        }
        assert!((5_000..19_000).contains(&found), "{found} have a face");
        assert_eq!(fonts.fallback(&DB, 'a', &[]), None);
    }

    #[test]
    fn svg_safety_font_fallback_reads_the_faces_a_bounded_number_of_times() {
        const FACES: usize = 50;
        static READS: AtomicUsize = AtomicUsize::new(0);
        struct Counted(Vec<u8>);
        impl AsRef<[u8]> for Counted {
            fn as_ref(&self) -> &[u8] {
                READS.fetch_add(1, Relaxed);
                &self.0
            }
        }
        static DB: LazyLock<Arc<Database>> = LazyLock::new(|| {
            let mut db = Database::new();
            for i in 0..FACES as u32 {
                let file = font_file(false, &[(0x4E00 + i, 0x4E00 + i)]);
                add_face(
                    &mut db,
                    Source::Binary(Arc::new(Counted(file))),
                    Style::Normal,
                    Weight::NORMAL,
                    Stretch::Normal,
                );
            }
            Arc::new(db)
        });
        let fonts = Fonts::new(|| DB.clone());
        let reads = |c: char| {
            let before = READS.load(Relaxed);
            let found = fonts.fallback(&DB, c, &[FontKey(0)]);
            (found, READS.load(Relaxed) - before)
        };
        let last = '\u{4E31}';
        // No face has it: all but the used one are read, once.
        assert_eq!(reads('\u{E000}'), (None, FACES - 1));
        assert_eq!(reads('\u{E000}'), (None, 0));
        // One has it: later it alone is read, in case its file is gone.
        assert_eq!(reads(last), (Some(FontKey(49)), FACES - 1));
        assert_eq!(reads(last), (Some(FontKey(49)), 1));
        // After a few searches, all faces are read once more for an index.
        let before = READS.load(Relaxed);
        for c in ('\u{F0000}'..).take(SEARCHES - 2) {
            assert_eq!(reads(c).0, None);
        }
        wait_for_index(&fonts);
        let searches = (SEARCHES - 2) * (FACES - 1);
        assert_eq!(READS.load(Relaxed) - before, searches + FACES);
        // Whatever comes next, no other face is read.
        for c in '\u{F0000}'..'\u{F4000}' {
            assert_eq!(reads(c), (None, 0));
        }
        assert_eq!(reads(last), (Some(FontKey(49)), 1));
        assert!(lock(&fonts.known.searches).found.is_empty());
    }

    /// The UI thread sizes inline SVGs: it must not wait for the index.
    #[test]
    fn svg_font_fallback_does_not_wait_for_the_index() {
        static GATE: Mutex<()> = Mutex::new(());
        static WAITING: AtomicUsize = AtomicUsize::new(0);
        struct Gated(Vec<u8>);
        impl AsRef<[u8]> for Gated {
            fn as_ref(&self) -> &[u8] {
                if std::thread::current().name() == Some(INDEX_THREAD) {
                    let first = WAITING.fetch_add(1, Relaxed) == 0;
                    drop(lock(&GATE));
                    // One of the fonts cannot be read there.
                    if first {
                        panic::resume_unwind(Box::new(()));
                    }
                }
                &self.0
            }
        }
        static DB: LazyLock<Arc<Database>> = LazyLock::new(|| {
            let mut db = Database::new();
            for range in [(0x20, 0x7E), (0x4E00, 0x9FFF)] {
                add_face(
                    &mut db,
                    Source::Binary(Arc::new(Gated(font_file(false, &[range])))),
                    Style::Normal,
                    Weight::NORMAL,
                    Stretch::Normal,
                );
            }
            Arc::new(db)
        });
        let fonts = Fonts::new(|| DB.clone());
        let find = |c| fonts.fallback(&DB, c, &[FontKey(0)]);
        let gate = lock(&GATE);
        for c in ('\u{4E00}'..).take(1000) {
            assert_eq!(find(c), Some(FontKey(1)));
        }
        while WAITING.load(Relaxed) == 0 {
            std::thread::yield_now();
        }
        assert_eq!(find('中'), Some(FontKey(1)));
        assert_eq!(find('\u{E000}'), None);
        let searches = lock(&fonts.known.searches).found.len();
        assert!(searches <= REMEMBERED_SEARCHES, "{searches} are remembered");
        assert!(!lock(&fonts.known.searches).indexed);
        drop(gate);
        wait_for_index(&fonts);
        let known = fonts.known.coverage(&DB).faces.iter();
        assert_eq!(known.filter(|set| set.get().is_some()).count(), 1);
        assert_eq!(find('中'), Some(FontKey(1)));
        assert_eq!(find('\u{E000}'), None);
    }

    #[test]
    fn svg_font_fallback_passes_over_a_font_file_that_is_gone() {
        static FILE: LazyLock<std::path::PathBuf> = LazyLock::new(|| {
            std::env::temp_dir().join(format!("nsh-svg-fallback-{}.ttf", std::process::id()))
        });
        static DB: LazyLock<Arc<Database>> = LazyLock::new(|| {
            let mut db = Database::new();
            let han = font_file(false, &[(0x4E00, 0x9FFF)]);
            std::fs::write(&*FILE, &han).unwrap();
            for source in [
                Source::Binary(Arc::new(font_file(false, &[(0x20, 0x7E)]))),
                Source::File(FILE.clone()),
                Source::Binary(Arc::new(han)),
            ] {
                add_face(
                    &mut db,
                    source,
                    Style::Normal,
                    Weight::NORMAL,
                    Stretch::Normal,
                );
            }
            Arc::new(db)
        });
        // One that remembers a search, and one that knows all characters.
        let few = Fonts::new(|| DB.clone());
        let many = Fonts::new(|| DB.clone());
        let find = |fonts: &Fonts, c| fonts.fallback(&DB, c, &[FontKey(0)]);
        assert_eq!(find(&few, '中'), Some(FontKey(1)));
        for c in ('\u{4E00}'..).take(20) {
            assert_eq!(find(&many, c), Some(FontKey(1)));
        }
        wait_for_index(&many);
        assert!(!lock(&few.known.searches).indexing);
        std::fs::remove_file(&*FILE).unwrap();
        assert_eq!(find(&few, '中'), Some(FontKey(2)));
        assert_eq!(find(&many, '中'), Some(FontKey(2)));
        // Neither remembers a file that is away for a while as an empty one.
        let (few_late, many_late) = (Fonts::new(|| DB.clone()), Fonts::new(|| DB.clone()));
        assert_eq!(find(&few_late, '中'), Some(FontKey(2)));
        for c in ('\u{E000}'..).take(20).chain(['中']) {
            find(&many_late, c);
        }
        wait_for_index(&many_late);
        assert!(!lock(&few_late.known.searches).indexing);
        std::fs::write(&*FILE, font_file(false, &[(0x4E00, 0x9FFF)])).unwrap();
        for fonts in [&few, &many, &few_late, &many_late] {
            assert_eq!(find(fonts, '中'), Some(FontKey(1)));
        }
        std::fs::remove_file(&*FILE).unwrap();
    }

    /// On this machine's fonts: text in scripts the preferred font lacks is
    /// drawn as usvg alone draws it.
    #[test]
    fn svg_font_fallback_draws_the_pixels_usvg_draws() {
        let mut doc = String::from(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="300" font-size="14">"#,
        );
        let texts = [
            "中文地图",
            "漢字かな",
            "한국어",
            "مرحبا بالعالم",
            "שלום",
            "नमस्ते",
            "😀👍🏽👨‍👩‍👧",
            "a中b文c",
            "→⇒∀∑",
            "中\u{E999}文",
        ];
        for (i, text) in texts.iter().enumerate() {
            let y = 20 + 28 * i;
            for (x, attributes) in [
                (0, r#"font-family="Arial""#),
                (130, r#"font-family="serif" font-weight="700""#),
                (260, r#"font-family="monospace" font-style="italic""#),
            ] {
                doc += &format!(r#"<text x="{x}" y="{y}" {attributes}>{text}</text>"#);
            }
        }
        doc += "</svg>";
        let draw = |font: &dyn FontResolver| {
            let resolvers = usvg::Resolvers {
                font,
                ..super::super::resolvers()
            };
            let options = usvg::Options::default();
            let tree = super::super::parse_with(doc.as_bytes(), &options, &resolvers).unwrap();
            super::super::draw(&tree, 800.0, super::super::MAX_SIDE)
                .unwrap()
                .pixels
        };
        let usvg = FontdbResolver::new(|| super::super::SYSTEM_FONTS.clone());
        let fonts = Fonts::new(|| super::super::SYSTEM_FONTS.clone());
        assert!(
            draw(&DocumentFonts {
                max_bytes: usize::MAX,
                ..DocumentFonts::new(&fonts)
            }) == draw(&usvg),
            "the drawings differ"
        );
    }

    /// The files of `fonts` in memory, and their bytes.
    fn in_memory(fonts: &Fonts) -> (usize, usize) {
        let files = lock(&fonts.files);
        let files = files.values().filter_map(|file| lock(file).upgrade());
        files.fold((0, 0), |(n, bytes), file| (n + 1, bytes + file.len()))
    }

    #[test]
    fn svg_safety_font_files_are_held_once_and_up_to_a_limit() {
        const SIZE: usize = 1000;
        const FILES: u32 = 20;
        static DIR: LazyLock<PathBuf> = LazyLock::new(|| {
            std::env::temp_dir().join(format!("nsh-svg-font-files-{}", std::process::id()))
        });
        // Files of two faces: all have 'a', and each a character of its own.
        static DB: LazyLock<Arc<Database>> = LazyLock::new(|| {
            std::fs::create_dir_all(&*DIR).unwrap();
            let mut db = Database::new();
            db.set_serif_family("Test");
            for i in 0..FILES {
                let own = 0x4E00 + i;
                let mut file = font_file(false, &[(0x61, 0x61), (own, own)]);
                file.resize(SIZE, 0);
                let path = DIR.join(format!("{i}.ttc"));
                std::fs::write(&path, file).unwrap();
                let (style, weight, stretch) = match i {
                    12 => (Style::Normal, Weight::BOLD, Stretch::Normal),
                    13 => (Style::Normal, Weight::BLACK, Stretch::Normal),
                    15 => (Style::Italic, Weight::BOLD, Stretch::Condensed),
                    16 => (Style::Italic, Weight::THIN, Stretch::Condensed),
                    _ => (Style::Normal, Weight::NORMAL, Stretch::Normal),
                };
                for _ in 0..2 {
                    add_face(&mut db, Source::File(path.clone()), style, weight, stretch);
                }
            }
            Arc::new(db)
        });
        let fonts = Fonts::new(|| DB.clone());
        let [normal, bold, black, italic, thin] = [
            "",
            r#"font-weight="700""#,
            r#"font-weight="900""#,
            r#"font-style="italic" font-weight="700" font-stretch="condensed""#,
            r#"font-style="italic" font-weight="100" font-stretch="condensed""#,
        ]
        .map(description);
        let document = || DocumentFonts {
            max_bytes: 4 * SIZE,
            max_cluster_bytes: 5 * SIZE,
            small_file: 0,
            max_tries: 5,
            ..DocumentFonts::new(&fonts)
        };
        let pick = |doc: &DocumentFonts, font| doc.select_font(font).unwrap().0;
        let fall_back = |doc: &DocumentFonts, c, font, used: &[u64]| {
            let used: Vec<_> = used.iter().copied().map(FontKey).collect();
            doc.select_fallback(c, font, &used).map(|key| key.0)
        };
        let load = |doc: &DocumentFonts, key| doc.load(FontKey(key)).unwrap();

        // The faces of a file, and the documents of the process, share it.
        let (one, other) = (document(), document());
        let data = [load(&one, 0), load(&one, 1), load(&other, 0)].map(|font| font.data);
        assert!(data.iter().all(|file| Arc::ptr_eq(file, &data[0])));
        assert_eq!(in_memory(&fonts), (1, SIZE));
        drop((one, other));
        assert_eq!(in_memory(&fonts), (1, SIZE), "a tree still has it");
        drop(data);
        assert_eq!(in_memory(&fonts), (0, 0), "nothing keeps it");

        // Four files beside the largest, two of them for descriptions.
        let doc = document();
        load(&doc, 2);
        for (font, key) in [(&normal, 0), (&bold, 24)] {
            assert_eq!(pick(&doc, font), key);
            load(&doc, key);
        }
        load(&doc, 4);
        assert_eq!(fall_back(&doc, 'a', &normal, &[0]), Some(1));
        assert_eq!(fall_back(&doc, '\u{4E03}', &normal, &[0]), Some(6));
        assert_eq!(pick(&doc, &black), 26);
        load(&doc, 6);
        assert_eq!(in_memory(&fonts), (5, 5 * SIZE));

        // No room is left: the closest face of a description stands in.
        assert_eq!(pick(&doc, &normal), 0);
        assert_eq!(pick(&doc, &black), 24);
        assert_eq!(pick(&doc, &thin), 0);
        assert_eq!(pick(&doc, &italic), 24);
        // The faces that are there come first for a character.
        assert_eq!(fall_back(&doc, 'a', &normal, &[0]), Some(1));
        let there: Vec<_> = (0..8).collect();
        assert_eq!(fall_back(&doc, 'a', &normal, &there), Some(24));
        assert_eq!(fall_back(&doc, '\u{4E02}', &normal, &[0]), Some(4));
        // With all of them tried, it is not 'a' that is missing: one more file
        // may be read for the rest of the cluster.
        let mut there = [&there[..], &[24]].concat();
        assert_eq!(fall_back(&doc, 'a', &normal, &there), Some(8));
        // Another file is read for a character that none of them has: the
        // file replaced, or one that may follow it but not the stand-in.
        assert_eq!(fall_back(&doc, '\u{4E09}', &normal, &[0]), Some(18));
        assert_eq!(fall_back(&doc, '\u{4E0F}', &italic, &[0]), Some(30));
        assert_eq!(fall_back(&doc, '\u{4E10}', &italic, &[0]), Some(32));
        assert_eq!(fall_back(&doc, '\u{4E10}', &normal, &[0]), None);
        load(&doc, 18);
        assert_eq!(fall_back(&doc, '\u{4E09}', &normal, &[0]), Some(18));
        assert_eq!(in_memory(&fonts), (6, 6 * SIZE));
        there.push(18);
        assert_eq!(fall_back(&doc, 'a', &normal, &there), None);
        // One that none has does not vanish, whatever is there.
        assert_eq!(fall_back(&doc, '\u{4E05}', &normal, &[0]), Some(10));

        // The tries after the usual ones are bounded: two were above.
        let many: Vec<_> = (0..=USUAL_TRIES as u64).map(|i| 6 + i).collect();
        for _ in 0..3 {
            assert_eq!(fall_back(&doc, '\u{4E09}', &normal, &many), Some(18));
        }
        assert_eq!(fall_back(&doc, '\u{4E09}', &normal, &many), None);
        assert_eq!(fall_back(&doc, '\u{4E09}', &normal, &many[1..]), Some(18));
        // A small file is read for a description up to the later limit.
        drop(doc);
        let mut doc = document();
        doc.small_file = SIZE as u64;
        for (key, black_face) in [(0, 26), (2, 26), (4, 26), (6, 26), (8, 26), (10, 0)] {
            assert_eq!(pick(&doc, &normal), 0);
            load(&doc, key);
            assert_eq!(pick(&doc, &black), black_face, "after {key}");
        }
        // A face that came as a fallback stands in too, once it was asked for.
        drop(doc);
        let doc = document();
        assert_eq!(pick(&doc, &normal), 0);
        for key in [0, 24] {
            load(&doc, key);
        }
        assert_eq!(pick(&doc, &bold), 24);
        for key in [2, 4, 6] {
            load(&doc, key);
        }
        assert_eq!(pick(&doc, &black), 24);

        drop(doc);
        assert_eq!(in_memory(&fonts), (0, 0));
        std::fs::remove_dir_all(&*DIR).unwrap();
    }

    /// An emoji's file may be larger than all others together.
    #[test]
    fn svg_font_files_leave_room_beside_a_large_one() {
        let fonts = Fonts::new(|| Arc::new(Database::new()));
        let doc = DocumentFonts::new(&fonts);
        let mut db = Database::new();
        let file = Source::File("other.ttf".into());
        add_face(
            &mut db,
            file,
            Style::Normal,
            Weight::NORMAL,
            Stretch::Normal,
        );
        let other = db.faces().next().unwrap();
        for (bytes, largest, room) in [
            (190 << 20, 190 << 20, true),
            (MAX_BYTES + (189 << 20), 190 << 20, true),
            (MAX_BYTES + (190 << 20), 190 << 20, false),
            (MAX_BYTES, 20 << 20, true),
            (MAX_BYTES + (20 << 20), 20 << 20, false),
        ] {
            let held = Held {
                bytes,
                largest,
                ..Held::default()
            };
            assert_eq!(doc.may_load(&held, other), room, "{bytes} bytes");
        }
    }

    /// On this machine's fonts: a document that names all of them.
    #[test]
    fn svg_safety_text_in_every_font_holds_a_bounded_number_of_bytes() {
        let db = &super::super::SYSTEM_FONTS;
        let mut doc =
            String::from(r#"<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9">"#);
        let mut largest = 0;
        for face in db.faces() {
            if let Source::File(path) = &face.source {
                largest = largest.max(std::fs::metadata(path).map_or(0, |file| file.len()));
            }
            let family = &face.families[0].0;
            if !family.contains(['&', '<', '"', '\'', ',']) {
                let weight = face.weight.0;
                doc +=
                    &format!(r#"<text font-family="'{family}'" font-weight="{weight}">a</text>"#);
            }
        }
        doc += "</svg>";
        let fonts = Fonts::new(|| super::super::SYSTEM_FONTS.clone());
        let document = DocumentFonts::new(&fonts);
        let resolvers = usvg::Resolvers {
            font: &document,
            ..super::super::resolvers()
        };
        super::super::parse_with(doc.as_bytes(), &usvg::Options::default(), &resolvers).unwrap();
        // The document keeps what it loaded until it is dropped.
        let (_, bytes) = in_memory(&fonts);
        assert!(
            bytes < MAX_CLUSTER_BYTES + 2 * largest as usize,
            "{bytes} bytes"
        );
        drop(resolvers);
        drop(document);
        assert_eq!(in_memory(&fonts), (0, 0));
    }
}
