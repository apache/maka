//! Sound on Apple platforms (`Command::Audio`, `nsh`'s `Sound` and
//! `AudioPlayer`; `docs/dev/audio-design.md`). Shared by macOS and iOS (both
//! backends depend on this crate): AVFoundation is loaded and messaged
//! dynamically, as the video code does.
//!
//! - **Sounds** decode once, at their load, into an `AVAudioPCMBuffer`
//!   (`AVAudioFile` over a temporary file of their bytes, at most the
//!   duration the core allows) on a background queue, so a load never
//!   holds up the main thread's frames, and play from memory: each play is a voice,
//!   an `AVAudioPlayerNode` through an `AVAudioUnitVarispeed` (the rate,
//!   pitch with it) into the engine's mixer. Voices are reused once their
//!   buffer played; past [`MAX_VOICES`] the oldest stops.
//! - **Players** are `AVPlayer`s without a layer, made at their first
//!   preload or play: the load is polled until the item is ready or fails
//!   (a paused player reports no time), the position comes from a periodic
//!   time observer, the end from `AVPlayerItemDidPlayToEndTimeNotification`.
//!
//! Everything is one [`Speaker`] per surface, so per engine (one surface is
//! one engine); it is dropped with the surface. Players live on the main
//! thread. Sounds live on a serial queue of their own ([`Sounds`]): the
//! main thread only hands their commands over, so a play never holds up a
//! frame (making the `AVAudioEngine` opens the output device, starting it
//! and a first play take tens of milliseconds more). The engine is made
//! with the first sound's decode, starts at the first play and stops
//! after two seconds without a playing voice. It starts again when needed
//! (also after a device change). An output that goes away is silence, never an
//! error the app sees: the calls that raise an exception then are made in
//! `sound_calls.m`, which catches it, and the next play starts over. On iOS
//! the first sound changes the default `soloAmbient` session to `ambient`
//! (mixes with other apps' audio, follows the silent switch) and leaves
//! non-default categories alone.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    ffi::CStr,
    ptr,
    ptr::NonNull,
    rc::{Rc, Weak},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use block2::{Block, RcBlock};
use dispatch2::{
    DispatchQoS, DispatchQueue, DispatchQueueAttr, DispatchRetained, GlobalQueueIdentifier,
    MainThreadBound,
};
use nsh_core::{
    EventKind, EventPayload, ROOT_ID,
    audio::{AudioCommand, AudioError, AudioEvent, MAX_VOICES, PROGRESS_INTERVAL, PlayerSettings},
    image::loader::AssetBase,
};
use nsh_engine::EngineControl;
use objc2::{
    Encode, Encoding, MainThreadMarker, msg_send,
    rc::{Allocated, Retained, autoreleasepool},
    runtime::{AnyClass, AnyObject, Bool},
};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSOperationQueue, NSString, NSURL};

const IDLE_DELAY: Duration = Duration::from_secs(2);

// `sound_calls.m`: AVAudioEngine's calls that raise, caught. Each returns null,
// or why it failed (autoreleased).
unsafe extern "C" {
    fn platform_apple_sound_mixer(engine: &AnyObject) -> *const NSString;
    fn platform_apple_sound_start(engine: &AnyObject) -> *const NSString;
    fn platform_apple_sound_attach(
        engine: &AnyObject,
        player: &AnyObject,
        varispeed: &AnyObject,
    ) -> *const NSString;
    fn platform_apple_sound_connect(
        engine: &AnyObject,
        player: &AnyObject,
        varispeed: &AnyObject,
        format: &AnyObject,
    ) -> *const NSString;
    fn platform_apple_sound_play(
        player: &AnyObject,
        buffer: &AnyObject,
        completion: &Block<dyn Fn(isize)>,
    ) -> *const NSString;
}

/// The result of a call in `sound_calls.m`.
///
/// # Safety
///
/// `reason` must be what the call just returned.
unsafe fn caught(reason: *const NSString) -> Result<(), String> {
    // SAFETY: null, or a string the current autorelease pool keeps.
    match unsafe { reason.as_ref() } {
        None => Ok(()),
        Some(reason) => Err(reason.to_string()),
    }
}

/// One engine's sounds and players.
pub struct Speaker {
    /// Shared with the work in flight on their queues.
    sounds: Arc<Sounds>,
    /// On the main thread.
    players: RefCell<HashMap<u32, Rc<Player>>>,
}

impl Default for Speaker {
    fn default() -> Self {
        Speaker {
            sounds: Arc::new(Sounds {
                queue: DispatchQueue::new("nsh.audio.sounds", DispatchQueueAttr::SERIAL),
                state: Mutex::default(),
                loads: Mutex::default(),
            }),
            players: RefCell::default(),
        }
    }
}

/// The sounds of a [`Speaker`]: their plays, stops and unloads run on
/// `queue` in the order the main thread sent them, decodes on a global
/// queue; both take `state`, for seconds when the output does not answer, so
/// the main thread never does: a load takes `loads` only.
struct Sounds {
    queue: DispatchRetained<DispatchQueue>,
    state: Mutex<SoundState>,
    /// Locked after `state` where both are.
    loads: Mutex<Loads>,
}

#[derive(Default)]
struct Loads {
    /// The first load asked for the engine with its decode.
    engine_asked: bool,
    /// The sounds decoding; an unload before the decode finished takes
    /// the id out, and the decoded sound is dropped.
    decoding: HashSet<u32>,
}

#[derive(Default)]
struct SoundState {
    /// Made with the first decode ([`Speaker::load`]), or at the first play
    /// if that comes first.
    engine: Option<Retained<AnyObject>>,
    sounds: HashMap<u32, Decoded>,
    voices: Vec<Voice>,
    next_play: u64,
    idle_since: Option<Instant>,
    idle_timer: bool,
}

// SAFETY: the engine, its nodes and the decoded buffers are used only under
// the mutex, so from one thread at a time; AVAudioEngine, its nodes,
// AVAudioPCMBuffer and AVAudioFormat may be made on one thread and used on
// another.
unsafe impl Send for SoundState {}

impl Sounds {
    fn state(&self) -> std::sync::MutexGuard<'_, SoundState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn loads(&self) -> std::sync::MutexGuard<'_, Loads> {
        self.loads.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs `f` on the sounds' queue, after the commands sent before.
    fn exec(self: &Arc<Self>, f: impl FnOnce(&Arc<Sounds>) + Send + 'static) {
        let sounds = self.clone();
        // The queue's threads drain their pools only now and then:
        // AVFoundation's autoreleased objects go at once.
        self.queue
            .exec_async(move || autoreleasepool(|_| f(&sounds)));
    }
}

/// A sound decoded into memory.
struct Decoded {
    buffer: Retained<AnyObject>,
    format: Retained<AnyObject>,
}

/// A player node and its varispeed, attached to the engine.
struct Voice {
    player: Retained<AnyObject>,
    varispeed: Retained<AnyObject>,
    /// The format it is connected with.
    format: Option<Retained<AnyObject>>,
    /// The sound and serial of its current playback.
    sound: Option<u32>,
    serial: u64,
}

impl Drop for Speaker {
    fn drop(&mut self) {
        for player in self.players.borrow().values() {
            player.close();
        }
        self.sounds.exec(|sounds| {
            let mut state = sounds.state();
            state.idle_since = None;
            for voice in &mut state.voices {
                voice.stop();
            }
            if let Some(engine) = &state.engine {
                // SAFETY: AVAudioEngine's documented API.
                let _: () = unsafe { msg_send![engine, stop] };
            }
        });
    }
}

/// Applies `command` for the engine `control` reports to, `asset:/` URIs
/// resolving against `base`. On the main thread.
pub fn command(
    speaker: &Speaker,
    control: &EngineControl,
    command: &AudioCommand,
    base: Option<&AssetBase>,
) {
    let id = command.id();
    let report = |event| report(control, id, event);
    if !av_foundation() {
        if matches!(
            command,
            AudioCommand::Load { .. } | AudioCommand::Open { .. }
        ) {
            report(failed(
                AudioError::Unavailable,
                "AVFoundation is not available",
            ));
        }
        return;
    }
    match command {
        AudioCommand::Load {
            bytes,
            hint,
            max_duration,
            ..
        } => speaker.load(id, bytes, hint, *max_duration, control),
        // The core reads the bytes here: URLs are the web's.
        AudioCommand::LoadUrl { .. } => {
            report(failed(
                AudioError::NotSupported,
                "sounds are loaded from their bytes here",
            ));
        }
        &AudioCommand::Play { volume, rate, .. } => speaker
            .sounds
            .exec(move |sounds| sounds.play(id, volume, rate)),
        AudioCommand::Stop { .. } => speaker.sounds.exec(move |sounds| sounds.stop(id)),
        AudioCommand::Unload { .. } => speaker.sounds.exec(move |sounds| {
            sounds.stop(id);
            let mut state = sounds.state();
            state.sounds.remove(&id);
            sounds.loads().decoding.remove(&id);
        }),
        AudioCommand::Open { src, settings, .. } => {
            let player = Player::new(id, src, *settings, base, control.clone());
            speaker.players.borrow_mut().insert(id, player);
        }
        AudioCommand::Close { .. } => {
            let player = speaker.players.borrow_mut().remove(&id);
            if let Some(player) = player {
                player.close();
            }
        }
        other => {
            let player = speaker.players.borrow().get(&id).cloned();
            if let Some(player) = player {
                player.apply(other);
            }
        }
    }
}

fn report(control: &EngineControl, id: u32, event: AudioEvent) {
    control.dispatch_event(ROOT_ID, EventKind::Audio, EventPayload::Audio { id, event });
}

fn failed(error: AudioError, message: &str) -> AudioEvent {
    AudioEvent::Failed {
        error,
        message: message.to_owned(),
    }
}

// --- Sounds ------------------------------------------------------------------

/// The file extension `hint` (a file name, a URL or a `data:` URI) names,
/// which AudioToolbox goes by for formats without a header.
fn extension(hint: &str) -> &'static str {
    let hint = hint.to_ascii_lowercase();
    let mime = hint
        .strip_prefix("data:")
        .map(|rest| rest.split([';', ',']).next().unwrap_or_default());
    let name = hint.split(['?', '#']).next().unwrap_or_default();
    let ext = name.rsplit_once('.').map_or("", |(_, ext)| ext);
    match (mime, ext) {
        (Some("audio/mpeg" | "audio/mp3"), _) | (None, "mp3") => "mp3",
        (Some("audio/aac" | "audio/mp4" | "audio/x-m4a" | "audio/m4a"), _)
        | (None, "m4a" | "aac" | "mp4") => "m4a",
        (Some("audio/aiff" | "audio/x-aiff"), _) | (None, "aif" | "aiff") => "aiff",
        (Some("audio/x-caf"), _) | (None, "caf") => "caf",
        (Some("audio/flac"), _) | (None, "flac") => "flac",
        _ => "wav",
    }
}

/// Decodes `bytes` into memory, at most `max` of them: the sound and its
/// `Loaded`.
fn decode(bytes: &[u8], hint: &str, max: Duration) -> Result<(Decoded, AudioEvent), String> {
    // AVAudioFile reads files only: the bytes go to a temporary one, read
    // and removed at once.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "nsh-sound-{}-{n}.{}",
        std::process::id(),
        extension(hint)
    ));
    std::fs::write(&path, bytes).map_err(|e| format!("cannot write the sound: {e}"))?;
    let result = read(&path, max);
    let _ = std::fs::remove_file(&path);
    result
}

fn read(path: &std::path::Path, max: Duration) -> Result<(Decoded, AudioEvent), String> {
    let (Some(file_cls), Some(buffer_cls)) = (class(c"AVAudioFile"), class(c"AVAudioPCMBuffer"))
    else {
        return Err("AVAudioFile is not available".into());
    };
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let mut error: *mut AnyObject = ptr::null_mut();
    // SAFETY: AVAudioFile's and AVAudioPCMBuffer's documented API, sent
    // dynamically; `error` is an out parameter the call may set.
    unsafe {
        let alloc: Allocated<AnyObject> = msg_send![file_cls, alloc];
        let file: Option<Retained<AnyObject>> =
            msg_send![alloc, initForReading: &*url, error: &mut error];
        let Some(file) = file else {
            return Err(describe(error, "the sound cannot be decoded"));
        };
        let format: Retained<AnyObject> = msg_send![&file, processingFormat];
        let rate: f64 = msg_send![&format, sampleRate];
        let channels: u32 = msg_send![&format, channelCount];
        let length: i64 = msg_send![&file, length];
        if rate <= 0.0 || length <= 0 {
            return Err("the sound is empty".into());
        }
        let allowed = (max.as_secs_f64() * rate).ceil() as i64;
        let frames = length.min(allowed).min(i64::from(u32::MAX)) as u32;
        let alloc: Allocated<AnyObject> = msg_send![buffer_cls, alloc];
        let buffer: Option<Retained<AnyObject>> =
            msg_send![alloc, initWithPCMFormat: &*format, frameCapacity: frames];
        let Some(buffer) = buffer else {
            return Err("no memory for the sound".into());
        };
        let read: Bool =
            msg_send![&file, readIntoBuffer: &*buffer, frameCount: frames, error: &mut error];
        if !read.as_bool() {
            return Err(describe(error, "the sound cannot be read"));
        }
        let decoded: u32 = msg_send![&buffer, frameLength];
        let duration = Duration::from_secs_f64(f64::from(decoded) / rate);
        // The processing format is deinterleaved 32-bit floats.
        let bytes = u64::from(decoded) * u64::from(channels) * 4;
        let event = AudioEvent::Loaded {
            duration,
            bytes,
            truncated: length > i64::from(frames),
        };
        Ok((Decoded { buffer, format }, event))
    }
}

/// The localized description of `error` (an `NSError`, or null).
///
/// # Safety
///
/// `error` must be null or an `NSError` the caller owns no reference to
/// (an autoreleased out parameter).
unsafe fn describe(error: *mut AnyObject, fallback: &str) -> String {
    if error.is_null() {
        return fallback.to_owned();
    }
    // SAFETY: the caller's guarantee; `localizedDescription` is NSError's.
    unsafe {
        let description: Retained<NSString> = msg_send![&*error, localizedDescription];
        format!("{fallback}: {description}")
    }
}

/// A new engine with its mixer, which connects it to the output: the costly
/// part of getting sound out (it opens the output device).
fn make_engine() -> Option<Retained<AnyObject>> {
    let cls = class(c"AVAudioEngine")?;
    // SAFETY: AVAudioEngine's documented API.
    let engine: Retained<AnyObject> = unsafe {
        let alloc: Allocated<AnyObject> = msg_send![cls, alloc];
        msg_send![alloc, init]
    };
    // The mixer exists, and is connected to the output, once asked for.
    // SAFETY: an AVAudioEngine.
    if let Err(reason) = unsafe { caught(platform_apple_sound_mixer(&engine)) } {
        log::warn!("the audio engine has no output: {reason}");
        return None;
    }
    Some(engine)
}

impl Speaker {
    /// Decodes `bytes` on a background queue, then keeps the sound and
    /// reports its load, unless it was unloaded in the meantime.
    fn load(
        &self,
        id: u32,
        bytes: &nsh_core::image::ImageData,
        hint: &str,
        max: Duration,
        control: &EngineControl,
    ) {
        let make = {
            let mut loads = self.sounds.loads();
            loads.decoding.insert(id);
            !std::mem::replace(&mut loads.engine_asked, true)
        };
        let sounds = self.sounds.clone();
        let (bytes, hint, control) = (bytes.clone(), hint.to_owned(), control.clone());
        DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
            DispatchQoS::UserInitiated,
        ))
        .exec_async(move || {
            // The queue's threads drain their pools only now and then:
            // NSErrors and AVFoundation's autoreleased objects go at once.
            let decoded = autoreleasepool(|_| decode(&bytes, &hint, max));
            let engine = if make {
                // The session is set before the engine is made.
                session();
                autoreleasepool(|_| make_engine())
            } else {
                None
            };
            let mut state = sounds.state();
            // Unless a play made one first.
            if let Some(engine) = engine
                && state.engine.is_none()
            {
                state.engine = Some(engine);
            }
            if !sounds.loads().decoding.remove(&id) {
                return;
            }
            match decoded {
                Ok((decoded, event)) => {
                    state.sounds.insert(id, decoded);
                    drop(state);
                    report(&control, id, event);
                }
                Err(message) => {
                    drop(state);
                    report(&control, id, failed(AudioError::Decode, &message));
                }
            }
        });
    }
}

impl SoundState {
    /// The engine, made if no load made it yet, and started if needed
    /// (again after the system stopped it); `None` when it cannot start:
    /// the sound is silence.
    fn engine(&mut self) -> Option<Retained<AnyObject>> {
        if self.engine.is_none() {
            // A play before the first decode finished.
            session();
            self.engine = Some(make_engine()?);
        }
        let engine = self.engine.clone()?;
        // SAFETY: AVAudioEngine's documented API.
        let running: Bool = unsafe { msg_send![&engine, isRunning] };
        if !running.as_bool() {
            // A system interruption can leave scheduled buffers behind.
            for voice in &mut self.voices {
                voice.stop();
            }
            // SAFETY: an AVAudioEngine.
            if let Err(reason) = unsafe { caught(platform_apple_sound_start(&engine)) } {
                log::warn!("the audio engine did not start: {reason}");
                self.reset();
                return None;
            }
        }
        Some(engine)
    }

    /// After a call that failed: the engine can say it runs while its output
    /// does not, so it stops, with every voice, and the next play starts it
    /// and connects its voice again.
    fn reset(&mut self) {
        for voice in &mut self.voices {
            voice.stop();
            voice.format = None;
        }
        if let Some(engine) = &self.engine {
            // SAFETY: AVAudioEngine's documented API.
            let _: () = unsafe { msg_send![engine, stop] };
        }
        self.idle_since = None;
    }
}

impl Sounds {
    /// On the sounds' queue.
    fn play(self: &Arc<Self>, id: u32, volume: f32, rate: f32) {
        let mut state = self.state();
        let inner = &mut *state;
        let Some((buffer, format)) = inner
            .sounds
            .get(&id)
            .map(|s| (s.buffer.clone(), s.format.clone()))
        else {
            return;
        };
        let Some(engine) = inner.engine() else {
            return;
        };
        let index = match inner.voices.iter().position(|v| v.sound.is_none()) {
            Some(free) => free,
            None if inner.voices.len() < MAX_VOICES => match Voice::new(&engine) {
                Ok(voice) => {
                    inner.voices.push(voice);
                    inner.voices.len() - 1
                }
                Err(reason) => {
                    log::warn!("a sound did not play: {reason}");
                    inner.reset();
                    return;
                }
            },
            None => {
                // The oldest stops.
                let oldest = (0..inner.voices.len())
                    .min_by_key(|&i| inner.voices[i].serial)
                    .unwrap_or(0);
                inner.voices[oldest].stop();
                oldest
            }
        };
        inner.idle_since = None;
        inner.next_play += 1;
        let serial = inner.next_play;
        let weak = Arc::downgrade(self);
        let queue = self.queue.clone();
        let completion = RcBlock::new(move |_: isize| {
            let weak = weak.clone();
            // Stopping a player inside its completion callback can deadlock.
            queue.exec_async(move || {
                if let Some(sounds) = weak.upgrade() {
                    autoreleasepool(|_| sounds.completed(index, serial));
                }
            });
        });
        let voice = &mut inner.voices[index];
        let played = voice.connect(&engine, format).and_then(|()| {
            voice.sound = Some(id);
            voice.serial = serial;
            // SAFETY: AVAudioPlayerNode's and AVAudioUnitVarispeed's
            // documented API.
            unsafe {
                let _: () = msg_send![&voice.varispeed, setRate: rate];
                let _: () = msg_send![&voice.player, setVolume: volume];
                caught(platform_apple_sound_play(
                    &voice.player,
                    &buffer,
                    &completion,
                ))
            }
        });
        if let Err(reason) = played {
            log::warn!("a sound did not play: {reason}");
            inner.reset();
        }
    }

    /// On the sounds' queue.
    fn stop(self: &Arc<Self>, id: u32) {
        let mut state = self.state();
        for voice in state.voices.iter_mut().filter(|v| v.sound == Some(id)) {
            voice.stop();
        }
        self.schedule_idle(&mut state);
    }

    fn completed(self: &Arc<Self>, index: usize, serial: u64) {
        let mut state = self.state();
        let voice = &mut state.voices[index];
        // A stop or replacement also invokes the old buffer's callback.
        if voice.sound.is_some() && voice.serial == serial {
            voice.stop();
            self.schedule_idle(&mut state);
        }
    }

    fn schedule_idle(self: &Arc<Self>, state: &mut SoundState) {
        if state.voices.iter().any(|v| v.sound.is_some()) {
            return;
        }
        let Some(engine) = &state.engine else { return };
        // SAFETY: AVAudioEngine's documented API.
        let running: Bool = unsafe { msg_send![engine, isRunning] };
        if !running.as_bool() {
            return;
        }
        state.idle_since.get_or_insert_with(Instant::now);
        if !state.idle_timer {
            state.idle_timer = true;
            self.idle_after(IDLE_DELAY);
        }
    }

    fn idle_after(self: &Arc<Self>, delay: Duration) {
        let weak = Arc::downgrade(self);
        let when = dispatch2::DispatchTime::NOW.time(delay.as_nanos() as i64);
        let _ = self.queue.after(when, move || {
            if let Some(sounds) = weak.upgrade() {
                autoreleasepool(|_| sounds.check_idle());
            }
        });
    }

    fn check_idle(self: &Arc<Self>) {
        let mut state = self.state();
        if let Some(since) = state.idle_since {
            let remaining = IDLE_DELAY.saturating_sub(since.elapsed());
            if !remaining.is_zero() {
                self.idle_after(remaining);
                return;
            }
            if let Some(engine) = &state.engine {
                // SAFETY: AVAudioEngine's documented API.
                let _: () = unsafe { msg_send![engine, stop] };
            }
            state.idle_since = None;
        }
        state.idle_timer = false;
    }
}

impl Voice {
    fn new(engine: &AnyObject) -> Result<Voice, String> {
        let (Some(player_cls), Some(varispeed_cls)) =
            (class(c"AVAudioPlayerNode"), class(c"AVAudioUnitVarispeed"))
        else {
            return Err("AVAudioPlayerNode is not available".into());
        };
        // SAFETY: AVAudioEngine's documented API.
        unsafe {
            let alloc: Allocated<AnyObject> = msg_send![player_cls, alloc];
            let player: Retained<AnyObject> = msg_send![alloc, init];
            let alloc: Allocated<AnyObject> = msg_send![varispeed_cls, alloc];
            let varispeed: Retained<AnyObject> = msg_send![alloc, init];
            caught(platform_apple_sound_attach(engine, &player, &varispeed))?;
            Ok(Voice {
                player,
                varispeed,
                format: None,
                sound: None,
                serial: 0,
            })
        }
    }

    fn stop(&mut self) {
        if self.sound.take().is_some() {
            // SAFETY: AVAudioPlayerNode's documented API.
            let _: () = unsafe { msg_send![&self.player, stop] };
        }
    }

    /// Connects the voice for buffers in `format` (the player to the
    /// varispeed, the varispeed to the engine's mixer, which converts), unless
    /// it already is.
    fn connect(&mut self, engine: &AnyObject, format: Retained<AnyObject>) -> Result<(), String> {
        // SAFETY: AVAudioFormat's documented API.
        let same = self
            .format
            .as_ref()
            .is_some_and(|f| unsafe { msg_send![f, isEqual: &*format] });
        if same {
            return Ok(());
        }
        // Until both connections are made.
        self.format = None;
        // SAFETY: the engine, its nodes and an AVAudioFormat.
        unsafe {
            caught(platform_apple_sound_connect(
                engine,
                &self.player,
                &self.varispeed,
                &format,
            ))?;
        }
        self.format = Some(format);
        Ok(())
    }
}

/// On iOS, prefer `ambient` for an otherwise unconfigured session.
fn session() {
    #[cfg(target_os = "ios")]
    {
        static SET: OnceLock<()> = OnceLock::new();
        SET.get_or_init(|| {
            let Some(cls) = class(c"AVAudioSession") else {
                return;
            };
            // SAFETY: AVAudioSession's documented API; the category is the
            // value of `AVAudioSessionCategoryAmbient`.
            unsafe {
                let session: Retained<AnyObject> = msg_send![cls, sharedInstance];
                let current: Retained<NSString> = msg_send![&session, category];
                // Do not replace a host's or video's playback category.
                if !should_set_ambient(&current) {
                    return;
                }
                let category = NSString::from_str("AVAudioSessionCategoryAmbient");
                let mut error: *mut AnyObject = ptr::null_mut();
                let _: Bool = msg_send![&session, setCategory: &*category, error: &mut error];
            }
        });
    }
}

#[cfg(any(target_os = "ios", test))]
fn should_set_ambient(category: &NSString) -> bool {
    category.isEqualToString(&NSString::from_str("AVAudioSessionCategorySoloAmbient"))
}

// --- Players -----------------------------------------------------------------

/// CoreMedia's `CMTime`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

// SAFETY: the layout and encoding of CoreMedia's `CMTime` (`{?=qiIq}`).
unsafe impl Encode for CMTime {
    const ENCODING: Encoding = Encoding::Struct(
        "?",
        &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING],
    );
}

impl CMTime {
    fn from_seconds(seconds: f64) -> Self {
        Self {
            value: (seconds * 600.0).round() as i64,
            timescale: 600,
            flags: 1,
            epoch: 0,
        }
    }

    /// The time, or `None` when invalid or indefinite (a live stream).
    fn duration(&self) -> Option<Duration> {
        if self.flags & 1 == 0 || self.flags & 0x10 != 0 || self.timescale <= 0 || self.value < 0 {
            None
        } else {
            Some(Duration::from_secs_f64(
                self.value as f64 / f64::from(self.timescale),
            ))
        }
    }
}

/// A player and what it reported.
struct Player {
    id: u32,
    url: Option<Retained<NSURL>>,
    control: EngineControl,
    settings: Cell<PlayerSettings>,
    /// Made at the first preload or play.
    player: RefCell<Option<Retained<AnyObject>>>,
    time_observer: RefCell<Option<Retained<AnyObject>>>,
    end_observer: RefCell<
        Option<Retained<objc2::runtime::ProtocolObject<dyn objc2_foundation::NSObjectProtocol>>>,
    >,
    loaded: Cell<bool>,
    failed: Cell<bool>,
    buffering: Cell<bool>,
    /// A play waits for the load.
    wants_play: Cell<bool>,
    playing: Cell<bool>,
    /// The system paused it while it played ([`Self::follow`]).
    held: Cell<bool>,
}

impl Player {
    fn new(
        id: u32,
        src: &str,
        settings: PlayerSettings,
        base: Option<&AssetBase>,
        control: EngineControl,
    ) -> Rc<Player> {
        let url = locate(src, base);
        let player = Rc::new(Player {
            id,
            url,
            control,
            settings: Cell::new(settings),
            player: RefCell::default(),
            time_observer: RefCell::default(),
            end_observer: RefCell::default(),
            loaded: Cell::new(false),
            failed: Cell::new(false),
            buffering: Cell::new(false),
            wants_play: Cell::new(false),
            playing: Cell::new(false),
            held: Cell::new(false),
        });
        if player.url.is_none() {
            player.fail(
                AudioError::NotSupported,
                &format!("{src}: cannot resolve the source"),
            );
        }
        player
    }

    fn report(&self, event: AudioEvent) {
        report(&self.control, self.id, event);
    }

    fn fail(&self, error: AudioError, message: &str) {
        if self.failed.replace(true) {
            return;
        }
        self.playing.set(false);
        self.wants_play.set(false);
        self.report(failed(error, message));
    }

    /// The `AVPlayer`, made (and its load watched) the first time.
    fn player(self: &Rc<Self>) -> Option<Retained<AnyObject>> {
        if let Some(player) = &*self.player.borrow() {
            return Some(player.clone());
        }
        if self.failed.get() {
            return None;
        }
        let (url, cls) = (self.url.as_ref()?, class(c"AVPlayer")?);
        // SAFETY: AVPlayer's documented API.
        let player: Retained<AnyObject> = unsafe { msg_send![cls, playerWithURL: &**url] };
        let settings = self.settings.get();
        // SAFETY: AVPlayer's documented API.
        unsafe {
            let _: () = msg_send![&player, setVolume: settings.volume];
            // The rate is the one asked, when it plays, not 1 then this.
            let _: () = msg_send![&player, setAutomaticallyWaitsToMinimizeStalling: true];
        }
        *self.player.borrow_mut() = Some(player.clone());
        self.observe(&player);
        poll(Rc::downgrade(self), 0);
        Some(player)
    }

    fn observe(self: &Rc<Self>, player: &Retained<AnyObject>) {
        // SAFETY: AVPlayer's documented API.
        let item: Option<Retained<AnyObject>> = unsafe { msg_send![player, currentItem] };
        let weak = Rc::downgrade(self);
        let end = RcBlock::new(move |_: NonNull<NSNotification>| {
            if let Some(this) = weak.upgrade() {
                this.ended();
            }
        });
        // SAFETY: a documented notification, delivered on the main queue;
        // the observer is removed in `close`.
        *self.end_observer.borrow_mut() = Some(unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(&NSString::from_str(
                    "AVPlayerItemDidPlayToEndTimeNotification",
                )),
                item.as_deref(),
                Some(&NSOperationQueue::mainQueue()),
                &end,
            )
        });
        let weak = Rc::downgrade(self);
        let tick = RcBlock::new(move |time: CMTime| {
            let Some(this) = weak.upgrade() else { return };
            this.check();
            if this.playing.get() {
                this.report(AudioEvent::Progress {
                    position: time.duration().unwrap_or_default(),
                    duration: this.duration(),
                });
            }
        });
        let interval = CMTime::from_seconds(PROGRESS_INTERVAL.as_secs_f64());
        // SAFETY: AVPlayer's documented API; a nil queue is the main queue.
        *self.time_observer.borrow_mut() = Some(unsafe {
            msg_send![
                &**player,
                addPeriodicTimeObserverForInterval: interval,
                queue: ptr::null::<AnyObject>(),
                usingBlock: &*tick
            ]
        });
    }

    fn duration(&self) -> Option<Duration> {
        let player = self.player.borrow().clone()?;
        // SAFETY: AVPlayer / AVPlayerItem getters.
        unsafe {
            let item: Option<Retained<AnyObject>> = msg_send![&player, currentItem];
            let duration: CMTime = msg_send![&item?, duration];
            duration.duration()
        }
    }

    /// Reports the load (once), a failure (once), buffering changes and the
    /// system's pauses; starts a play that waited for the load.
    fn check(&self) {
        let Some(player) = self.player.borrow().clone() else {
            return;
        };
        // SAFETY: AVPlayer / AVPlayerItem getters.
        unsafe {
            let item: Option<Retained<AnyObject>> = msg_send![&player, currentItem];
            let Some(item) = item else { return };
            // AVPlayerItemStatus: 1 ready to play, 2 failed.
            let status: isize = msg_send![&item, status];
            if status == 2 {
                let error: *mut AnyObject = msg_send![&item, error];
                let message = describe(error, "the audio failed to load");
                let kind = if self.url.as_ref().is_some_and(|u| {
                    let scheme: Option<Retained<NSString>> = msg_send![&**u, scheme];
                    scheme.is_some_and(|s| s.to_string().starts_with("http"))
                }) {
                    AudioError::Network
                } else {
                    AudioError::Decode
                };
                self.fail(kind, &message);
                return;
            }
            if status == 1 && !self.loaded.replace(true) {
                self.report(AudioEvent::Load {
                    duration: self.duration(),
                });
                if self.wants_play.replace(false) {
                    self.start(&player);
                }
            }
            // Before the buffering: one that plays on may wait for data, which
            // counts only while it plays.
            if let Some(event) = self.follow(&player) {
                self.report(event);
            }
            // AVPlayerTimeControlStatusWaitingToPlayAtSpecifiedRate.
            let control: isize = msg_send![&player, timeControlStatus];
            let waiting = control == 1;
            if self.buffering.replace(waiting) != waiting {
                self.report(AudioEvent::Buffer { buffering: waiting });
            }
        }
    }

    /// What the system did to the player by itself since the last look: it
    /// pauses it when the headphones are unplugged or a call comes in, and
    /// may play it on after the call. The periodic observer runs at both.
    fn follow(&self, player: &AnyObject) -> Option<AudioEvent> {
        // SAFETY: AVPlayer getters.
        let (control, rate, now): (isize, f32, CMTime) = unsafe {
            (
                msg_send![player, timeControlStatus],
                msg_send![player, rate],
                msg_send![player, currentTime],
            )
        };
        // Paused, and asked for no rate: a loop that starts over is paused
        // for a moment too, with its rate. At the end, `ended` reports.
        if self.playing.get() && control == 0 && rate == 0.0 {
            let ended = self
                .duration()
                .zip(now.duration())
                .is_some_and(|(duration, now)| now >= duration);
            if ended {
                return None;
            }
            self.playing.set(false);
            self.held.set(true);
            return Some(AudioEvent::Paused);
        }
        if self.held.get() && rate != 0.0 {
            self.held.set(false);
            self.playing.set(true);
            // The system's rate is the one from before its pause.
            let asked = self.settings.get().rate;
            if rate != asked {
                // SAFETY: AVPlayer's documented API.
                let _: () = unsafe { msg_send![player, setRate: asked] };
            }
            return Some(AudioEvent::Playing);
        }
        None
    }

    fn start(&self, player: &AnyObject) {
        let rate = self.settings.get().rate;
        // SAFETY: AVPlayer's documented API.
        let _: () = unsafe { msg_send![player, playImmediatelyAtRate: rate] };
        self.held.set(false);
        self.playing.set(true);
        self.report(AudioEvent::Playing);
    }

    fn ended(&self) {
        let Some(player) = self.player.borrow().clone() else {
            return;
        };
        if self.settings.get().looped {
            // SAFETY: AVPlayer's documented API.
            unsafe {
                let _: () = msg_send![&player, seekToTime: CMTime::from_seconds(0.0)];
            }
            self.start(&player);
            return;
        }
        self.playing.set(false);
        if let Some(duration) = self.duration() {
            self.report(AudioEvent::Progress {
                position: duration,
                duration: Some(duration),
            });
        }
        self.report(AudioEvent::Ended);
    }

    fn apply(self: &Rc<Self>, command: &AudioCommand) {
        match command {
            AudioCommand::Preload { .. } => {
                let _ = self.player();
            }
            AudioCommand::Resume { .. } => {
                if self.failed.get() {
                    // Told again: try again from scratch.
                    self.close();
                    self.failed.set(false);
                    self.loaded.set(false);
                }
                let Some(player) = self.player() else { return };
                if self.loaded.get() {
                    // At its end: from the start again.
                    if !self.playing.get()
                        && let Some(duration) = self.duration()
                    {
                        // SAFETY: AVPlayer's documented API.
                        let now: CMTime = unsafe { msg_send![&player, currentTime] };
                        if now.duration().is_some_and(|t| t >= duration) {
                            // SAFETY: as above.
                            let _: () = unsafe {
                                msg_send![&player, seekToTime: CMTime::from_seconds(0.0)]
                            };
                        }
                    }
                    self.start(&player);
                } else {
                    self.wants_play.set(true);
                }
            }
            AudioCommand::Pause { .. } => {
                self.wants_play.set(false);
                self.held.set(false);
                if let Some(player) = &*self.player.borrow() {
                    // SAFETY: AVPlayer's documented API.
                    let _: () = unsafe { msg_send![player, pause] };
                }
                if self.playing.replace(false) {
                    self.report(AudioEvent::Paused);
                }
            }
            AudioCommand::Seek { position, .. } => {
                let Some(player) = self.player() else { return };
                let zero = CMTime::from_seconds(0.0);
                // SAFETY: AVPlayer's documented API.
                let _: () = unsafe {
                    msg_send![
                        &player,
                        seekToTime: CMTime::from_seconds(position.as_secs_f64()),
                        toleranceBefore: zero,
                        toleranceAfter: zero
                    ]
                };
                let position = self.duration().map_or(*position, |d| (*position).min(d));
                self.report(AudioEvent::Progress {
                    position,
                    duration: self.duration(),
                });
            }
            AudioCommand::Set { settings, .. } => {
                self.settings.set(*settings);
                if let Some(player) = &*self.player.borrow() {
                    // SAFETY: AVPlayer's documented API.
                    unsafe {
                        let _: () = msg_send![player, setVolume: settings.volume];
                        if self.playing.get() {
                            let _: () = msg_send![player, setRate: settings.rate];
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// Stops the player and stops observing it.
    fn close(&self) {
        let player = self.player.borrow_mut().take();
        if let (Some(player), Some(token)) = (&player, self.time_observer.borrow_mut().take()) {
            // SAFETY: removes the observer this player added.
            let _: () = unsafe { msg_send![player, removeTimeObserver: &*token] };
        }
        if let Some(observer) = self.end_observer.borrow_mut().take() {
            // SAFETY: an observer token of the default center.
            unsafe { NSNotificationCenter::defaultCenter().removeObserver(observer.as_ref()) };
        }
        if let Some(player) = player {
            // SAFETY: AVPlayer's documented API.
            let _: () = unsafe { msg_send![&player, pause] };
        }
        self.held.set(false);
        self.playing.set(false);
    }
}

/// Checks the player every 100 ms until it loaded or failed (for at most a
/// minute): a paused player reports no time to the periodic observer.
fn poll(player: Weak<Player>, attempt: u32) {
    let Some(this) = player.upgrade() else { return };
    if this.player.borrow().is_none() {
        return;
    }
    this.check();
    if this.loaded.get() || this.failed.get() {
        return;
    }
    if attempt >= 600 {
        this.fail(
            AudioError::Network,
            "the audio did not load within a minute",
        );
        return;
    }
    drop(this);
    let mtm = MainThreadMarker::new().expect("main thread");
    let state = MainThreadBound::new(player, mtm);
    let when = dispatch2::DispatchTime::NOW.time(100_000_000);
    let _ = DispatchQueue::main().after(when, move || {
        let mtm = MainThreadMarker::new().expect("main queue");
        poll(state.into_inner(mtm), attempt + 1);
    });
}

/// The URL of `src` (`asset:/` URIs against `base`).
fn locate(src: &str, base: Option<&AssetBase>) -> Option<Retained<NSURL>> {
    if let Some(path) = src.strip_prefix("asset:/") {
        let path = path.trim_start_matches('/');
        return match base? {
            AssetBase::Http(url) => NSURL::URLWithString(&NSString::from_str(&format!(
                "{}/{path}",
                url.trim_end_matches('/')
            ))),
            dirs => dirs
                .file(path)
                .map(|file| NSURL::fileURLWithPath(&NSString::from_str(&file.to_string_lossy()))),
        };
    }
    if src.contains("://") {
        NSURL::URLWithString(&NSString::from_str(src))
    } else if src.is_empty() {
        None
    } else {
        Some(NSURL::fileURLWithPath(&NSString::from_str(src)))
    }
}

fn load(framework: &CStr) -> bool {
    // SAFETY: loads a system framework; the handle is never closed.
    let loaded = !unsafe { libc::dlopen(framework.as_ptr(), libc::RTLD_LAZY) }.is_null();
    if !loaded {
        log::error!("cannot load {}", framework.to_string_lossy());
    }
    loaded
}

fn av_foundation() -> bool {
    static LOADED: OnceLock<bool> = OnceLock::new();
    *LOADED.get_or_init(|| load(c"/System/Library/Frameworks/AVFoundation.framework/AVFoundation"))
}

fn class(name: &CStr) -> Option<&'static AnyClass> {
    AnyClass::get(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_come_from_names_and_media_types() {
        assert_eq!(extension("sounds/click.MP3"), "mp3");
        assert_eq!(extension("https://a.com/x.m4a?v=2"), "m4a");
        assert_eq!(extension("data:audio/mpeg;base64,AA"), "mp3");
        assert_eq!(extension("data:audio/wav,%00"), "wav");
        assert_eq!(extension("click"), "wav");
    }

    #[test]
    fn sounds_only_change_the_default_audio_category() {
        assert!(should_set_ambient(&NSString::from_str(
            "AVAudioSessionCategorySoloAmbient"
        )));
        for category in [
            "AVAudioSessionCategoryAmbient",
            "AVAudioSessionCategoryPlayback",
            "AVAudioSessionCategoryPlayAndRecord",
            "AVAudioSessionCategoryMultiRoute",
            "AVAudioSessionCategoryRecord",
        ] {
            assert!(!should_set_ambient(&NSString::from_str(category)));
        }
    }

    fn standard_format(rate: f64, channels: u32) -> Retained<AnyObject> {
        let cls = class(c"AVAudioFormat").expect("AVFoundation is loaded");
        // SAFETY: AVAudioFormat's documented API.
        unsafe {
            let alloc: Allocated<AnyObject> = msg_send![cls, alloc];
            msg_send![alloc, initStandardFormatWithSampleRate: rate, channels: channels]
        }
    }

    /// A running engine in offline manual rendering mode: it renders into
    /// memory when asked, and nothing reaches an output device.
    fn offline_engine() -> Retained<AnyObject> {
        assert!(av_foundation());
        let cls = class(c"AVAudioEngine").expect("AVFoundation is loaded");
        let format = standard_format(44_100.0, 2);
        // SAFETY: AVAudioEngine's documented API; `error` is an out
        // parameter. The mode is `AVAudioEngineManualRenderingModeOffline`.
        unsafe {
            let alloc: Allocated<AnyObject> = msg_send![cls, alloc];
            let engine: Retained<AnyObject> = msg_send![alloc, init];
            let mut error: *mut AnyObject = ptr::null_mut();
            let offline: Bool = msg_send![
                &engine,
                enableManualRenderingMode: 0isize,
                format: &*format,
                maximumFrameCount: 4096u32,
                error: &mut error
            ];
            assert!(offline.as_bool(), "manual rendering mode");
            let _: Retained<AnyObject> = msg_send![&engine, mainMixerNode];
            let started: Bool = msg_send![&engine, startAndReturnError: &mut error];
            assert!(started.as_bool(), "the offline engine starts");
            engine
        }
    }

    fn silent_sound(frames: u32) -> Decoded {
        silent_sound_with(frames, 1)
    }

    fn silent_sound_with(frames: u32, channels: u32) -> Decoded {
        let format = standard_format(48_000.0, channels);
        let cls = class(c"AVAudioPCMBuffer").unwrap();
        // SAFETY: AVAudioPCMBuffer's API; standard_format is non-interleaved float PCM.
        unsafe {
            let alloc: Allocated<AnyObject> = msg_send![cls, alloc];
            let buffer: Retained<AnyObject> =
                msg_send![alloc, initWithPCMFormat: &*format, frameCapacity: frames];
            let _: () = msg_send![&buffer, setFrameLength: frames];
            let data: *const *mut f32 = msg_send![&buffer, floatChannelData];
            for channel in 0..channels as usize {
                ptr::write_bytes(*data.add(channel), 0, frames as usize);
            }
            Decoded { buffer, format }
        }
    }

    fn running(state: &SoundState) -> bool {
        // SAFETY: AVAudioEngine's documented API.
        let running: Bool = unsafe { msg_send![state.engine.as_ref().unwrap(), isRunning] };
        running.as_bool()
    }

    #[test]
    fn idle_waits_for_the_last_voice_and_a_new_play_cancels_it() {
        let speaker = Speaker::default();
        let sounds = &speaker.sounds;
        {
            let mut state = sounds.state();
            state.engine = Some(offline_engine());
            state.sounds.insert(1, silent_sound(4800));
            state.sounds.insert(2, silent_sound(4800));
        }
        sounds.play(1, 0.0, 1.0);
        sounds.play(2, 0.0, 1.0);
        let (first, second) = {
            let state = sounds.state();
            (state.voices[0].serial, state.voices[1].serial)
        };
        sounds.completed(0, first);
        assert!(sounds.state().idle_since.is_none());
        assert!(running(&sounds.state()));
        sounds.completed(1, second);
        assert!(sounds.state().idle_since.is_some());
        sounds.play(1, 0.0, 1.0);
        // stop() and the old completion must not retire the reused voice.
        sounds.completed(0, first);
        sounds.check_idle();
        {
            let state = sounds.state();
            assert_eq!(state.voices[0].sound, Some(1));
            assert!(state.idle_since.is_none());
            assert!(running(&state));
        }
        sounds.stop(1);
        sounds.state().idle_since = Some(Instant::now() - IDLE_DELAY);
        sounds.check_idle();
        assert!(!running(&sounds.state()));
        sounds.play(2, 0.0, 1.0);
        assert!(running(&sounds.state()));
        assert_eq!(sounds.state().voices[0].sound, Some(2));
    }

    #[test]
    fn stealing_the_oldest_voice_ignores_its_completion() {
        let speaker = Speaker::default();
        let sounds = &speaker.sounds;
        {
            let mut state = sounds.state();
            state.engine = Some(offline_engine());
            state.sounds.insert(1, silent_sound(4800));
            state.sounds.insert(2, silent_sound(4800));
        }
        for _ in 0..MAX_VOICES {
            sounds.play(1, 0.0, 1.0);
        }
        let oldest = sounds.state().voices[0].serial;
        sounds.play(2, 0.0, 1.0);
        sounds.completed(0, oldest);
        let state = sounds.state();
        assert_eq!(state.voices.len(), MAX_VOICES);
        assert_eq!(state.voices[0].sound, Some(2));
        assert!(state.voices[1..].iter().all(|v| v.sound == Some(1)));
        assert!(state.idle_since.is_none());
    }

    fn empty_engine() -> nsh_engine::Engine {
        struct NoSink;
        impl nsh_engine::MountSink for NoSink {
            fn submit(&self, _batch: nsh_core::MountBatch) {}
        }

        #[nsh_core::prelude::component]
        fn Empty() -> impl nsh_core::prelude::IntoElement {
            nsh_core::prelude::view()
        }

        nsh_engine::Engine::start(
            nsh_engine::EngineConfig::new(nsh_engine::App::Rust(nsh_engine::Root::of::<Empty>())),
            || nsh_core::ApproxTextEngine,
            NoSink,
        )
        .expect("engine starts")
    }

    /// A play waits seconds, with `state`, for an output that does not
    /// answer; the main thread's load must not wait with it.
    #[test]
    fn a_load_does_not_wait_for_a_play() {
        assert!(av_foundation());
        let engine = empty_engine();
        let speaker = Speaker::default();
        // No output device here.
        speaker.sounds.loads().engine_asked = true;
        let playing = speaker.sounds.state();
        let bytes = nsh_core::image::ImageData::from(vec![0u8; 4]);
        // Would never return.
        speaker.load(
            1,
            &bytes,
            "a.wav",
            Duration::from_secs(1),
            &engine.control(),
        );
        assert!(speaker.sounds.loads().decoding.contains(&1));
        drop(playing);
    }

    /// AVFoundation raises an exception, which nothing else catches, when the
    /// output went away under a voice: that play is silence, and the next one
    /// starts over.
    #[test]
    fn a_play_that_raises_is_silent_and_the_next_one_plays() {
        // On a disconnected node, a mono buffer raises when it is scheduled
        // (the node's own format is stereo) and a stereo one at its play.
        for channels in [1, 2] {
            let speaker = Speaker::default();
            let sounds = &speaker.sounds;
            {
                let mut state = sounds.state();
                state.engine = Some(offline_engine());
                state.sounds.insert(1, silent_sound_with(4800, channels));
            }
            sounds.play(1, 0.0, 1.0);
            sounds.play(1, 0.0, 1.0);
            let retired = {
                let mut state = sounds.state();
                assert_eq!(state.voices.len(), 2);
                state.voices[0].stop();
                let engine = state.engine.as_ref().unwrap();
                // SAFETY: AVAudioEngine's documented API.
                let _: () =
                    unsafe { msg_send![engine, disconnectNodeOutput: &*state.voices[0].player] };
                state.voices[1].serial
            };

            sounds.play(1, 0.0, 1.0);
            {
                let state = sounds.state();
                assert!(state.voices.iter().all(|v| v.sound.is_none()));
                assert!(!running(&state), "the next play starts the engine again");
            }
            // The completion of the voice stopped with it comes later.
            sounds.completed(1, retired);

            for index in 0..2 {
                sounds.play(1, 0.0, 1.0);
                let state = sounds.state();
                assert!(running(&state));
                assert_eq!(state.voices[index].sound, Some(1));
                // SAFETY: AVAudioPlayerNode's documented API.
                let playing: Bool = unsafe { msg_send![&state.voices[index].player, isPlaying] };
                assert!(playing.as_bool());
            }
        }
    }

    /// The system pauses a player by itself (headphones unplugged, a call):
    /// its state follows, and follows again when the system plays it on.
    #[test]
    fn a_pause_by_the_system_is_reported() {
        assert!(av_foundation());
        let engine = empty_engine();
        let mut settings = PlayerSettings::default();
        settings.volume = 0.0;
        let player = Player::new(1, "file:///none.wav", settings, None, engine.control());
        // Never on the main thread here, so without the observers and the
        // load, which `Player::player` adds; and with nothing to load, whose
        // failure would reset the rate. The calls below are the system's.
        let cls = class(c"AVPlayer").expect("AVFoundation is loaded");
        // SAFETY: AVPlayer's documented API.
        let av: Retained<AnyObject> = unsafe {
            let alloc: Allocated<AnyObject> = msg_send![cls, alloc];
            msg_send![alloc, init]
        };
        let pause = || {
            // SAFETY: as above.
            let _: () = unsafe { msg_send![&av, pause] };
        };
        let play = || {
            // SAFETY: as above.
            let _: () = unsafe { msg_send![&av, playImmediatelyAtRate: 1.0f32] };
        };
        *player.player.borrow_mut() = Some(av.clone());

        player.start(&av);
        assert_eq!(player.follow(&av), None);
        pause();
        assert_eq!(player.follow(&av), Some(AudioEvent::Paused));
        assert_eq!(player.follow(&av), None, "once");
        // A rate set meanwhile does not start it, and counts from then on.
        settings.rate = 2.0;
        player.apply(&AudioCommand::Set { id: 1, settings });
        assert_eq!(player.follow(&av), None);
        play();
        assert_eq!(player.follow(&av), Some(AudioEvent::Playing));
        // SAFETY: as above.
        let rate: f32 = unsafe { msg_send![&av, rate] };
        assert_eq!(rate, 2.0);
        assert_eq!(player.follow(&av), None, "once");

        // The app's own pause is reported by `apply`, and stays.
        player.apply(&AudioCommand::Pause { id: 1 });
        assert_eq!(player.follow(&av), None);
        assert!(!player.held.get());
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires a live audio output device"]
    fn a_sound_completes_stops_and_restarts_on_the_output_device() {
        assert!(av_foundation());
        let speaker = Speaker::default();
        let sounds = &speaker.sounds;
        {
            let mut state = sounds.state();
            state.engine = Some(make_engine().unwrap());
            state.sounds.insert(1, silent_sound(9600));
        }
        let wait_for = |f: &dyn Fn(&SoundState) -> bool| {
            let start = Instant::now();
            while !f(&sounds.state()) {
                assert!(start.elapsed() < Duration::from_secs(5), "audio timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        for iteration in 0..5 {
            let start = Instant::now();
            sounds.queue.exec_sync(|| sounds.play(1, 0.0, 1.0));
            let scheduled = start.elapsed();
            wait_for(&|state| {
                let voice = &state.voices[0];
                // SAFETY: AVAudioNode's and AVAudioPlayerNode's documented API.
                unsafe {
                    let time: Option<Retained<AnyObject>> =
                        msg_send![&voice.player, lastRenderTime];
                    let Some(time) = time else { return false };
                    let player_time: Option<Retained<AnyObject>> =
                        msg_send![&voice.player, playerTimeForNodeTime: &*time];
                    player_time.is_some_and(|t| {
                        let sample: i64 = msg_send![&t, sampleTime];
                        sample > 0
                    })
                }
            });
            eprintln!(
                "play {iteration}: scheduled {scheduled:?}, first render {:?}",
                start.elapsed()
            );
            wait_for(&|state| state.voices.iter().all(|v| v.sound.is_none()));
            let idle_since = {
                let state = sounds.state();
                assert!(
                    running(&state),
                    "the idle grace period keeps the engine warm"
                );
                // SAFETY: AVAudioPlayerNode's documented API.
                let playing: Bool = unsafe { msg_send![&state.voices[0].player, isPlaying] };
                assert!(!playing.as_bool());
                state.idle_since.expect("idle after completion")
            };
            // A second click during the grace period must reuse the warm engine.
            if iteration != 0 {
                wait_for(&|state| !running(state));
                assert!(idle_since.elapsed() >= IDLE_DELAY);
            }
        }
    }

    /// The output of a Mac waking up briefly: the engine says it runs, but
    /// its IO cycle does not come. Here a source node holds it for longer than
    /// the 5 seconds a play waits.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires a live audio output device"]
    fn a_play_without_an_io_cycle_is_silent_and_the_next_one_plays() {
        assert!(av_foundation());
        let speaker = Speaker::default();
        let sounds = &speaker.sounds;
        {
            let engine = make_engine().unwrap();
            let held = Instant::now() + Duration::from_secs(7);
            let format = standard_format(48_000.0, 1);
            let render = RcBlock::new(
                move |silence: NonNull<Bool>,
                      _: *const std::ffi::c_void,
                      _: u32,
                      _: *mut std::ffi::c_void|
                      -> i32 {
                    std::thread::sleep(held.saturating_duration_since(Instant::now()));
                    // SAFETY: the render block's out parameter.
                    unsafe { silence.write(Bool::YES) };
                    0
                },
            );
            // SAFETY: AVAudioSourceNode's and AVAudioEngine's documented API.
            unsafe {
                let alloc: Allocated<AnyObject> =
                    msg_send![class(c"AVAudioSourceNode").unwrap(), alloc];
                let source: Retained<AnyObject> =
                    msg_send![alloc, initWithFormat: &*format, renderBlock: &*render];
                let mixer: Retained<AnyObject> = msg_send![&engine, mainMixerNode];
                let _: () = msg_send![&engine, attachNode: &*source];
                let _: () = msg_send![&engine, connect: &*source, to: &*mixer, format: &*format];
            }
            let mut state = sounds.state();
            state.engine = Some(engine);
            state.sounds.insert(1, silent_sound(9600));
        }
        let start = Instant::now();
        sounds.queue.exec_sync(|| sounds.play(1, 0.0, 1.0));
        eprintln!("without an IO cycle: {:?}", start.elapsed());
        {
            let state = sounds.state();
            assert_eq!(state.voices[0].sound, None);
            assert!(!running(&state));
        }

        let start = Instant::now();
        sounds.queue.exec_sync(|| sounds.play(1, 0.0, 1.0));
        assert_eq!(sounds.state().voices[0].sound, Some(1));
        // Its completion comes once the output played it.
        while sounds.state().voices[0].sound.is_some() {
            assert!(start.elapsed() < Duration::from_secs(5), "audio timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        eprintln!("the next play finished after {:?}", start.elapsed());
    }

    #[test]
    fn a_voice_plays_sounds_with_another_channel_count_in_turn() {
        let engine = offline_engine();
        let mut voice = Voice::new(&engine).expect("a voice");
        let stereo = standard_format(44_100.0, 2);
        let mono = standard_format(24_000.0, 1);
        voice.connect(&engine, stereo.clone()).expect("connects");
        voice.connect(&engine, mono.clone()).expect("reconnects");
        voice.connect(&engine, stereo.clone()).expect("and back");
        let format = voice.format.as_deref().expect("connected");
        // SAFETY: AVAudioFormat's documented API.
        let back: bool = unsafe { msg_send![format, isEqual: &*stereo] };
        assert!(back);
    }
}
