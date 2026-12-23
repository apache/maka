//! Speech recognition on macOS and iOS: the Speech framework's
//! `SFSpeechRecognizer` fed by the microphone through an `AVAudioEngine`
//! tap. Speech and AVFoundation are loaded dynamically; iOS also links
//! AVFAudio for its notification names.
//!
//! A session asks for speech recognition, then for the microphone (the
//! system's prompts, the first time; the app's `Info.plist` must explain
//! both: `NSSpeechRecognitionUsageDescription` and
//! `NSMicrophoneUsageDescription`, which `nsh` adds from the crate's
//! metadata when the feature is on), listens, and reports to the session's
//! sink. Sessions run on the main thread, where the module's calls are
//! taken: one at a time, the microphone is one.

use std::{
    cell::{Cell, RefCell},
    ffi::CStr,
    ptr,
    sync::OnceLock,
};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::{
    msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyClass, AnyObject, Bool},
};
use objc2_foundation::NSString;

use super::{Begin, SpeechControl, SpeechError, SpeechRequest, SpeechSink};

#[cfg(target_os = "ios")]
pub(super) mod ios;

/// The usage descriptions the system requires before it asks the user.
const USAGE_KEYS: [&str; 2] = [
    "NSSpeechRecognitionUsageDescription",
    "NSMicrophoneUsageDescription",
];

/// `SFSpeechRecognizerAuthorizationStatusAuthorized`.
const AUTHORIZED: isize = 3;

nsh_core::pooled_thread_local! {
    /// The session running, on the main thread.
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
    /// The id the next session takes, on the main thread.
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

/// The session running.
struct Session {
    id: u64,
    request: SpeechRequest,
    sink: SpeechSink,
    /// Set once it listens; `None` while the user is asked.
    audio: Option<Audio>,
    /// `stop()` came: the recognizer finishes what it heard.
    stopping: bool,
    /// Only macOS can use an interim transcript when the recognizer stops.
    #[cfg(target_os = "macos")]
    text: String,
}

/// What a listening session holds.
struct Audio {
    // Drop observers before the engine and restore the session last.
    #[cfg(target_os = "ios")]
    _observers: ios::Observers,
    engine: Retained<AnyObject>,
    input: Retained<AnyObject>,
    request: Retained<AnyObject>,
    task: Option<Retained<AnyObject>>,
    /// Keeps the recognizer while its task runs.
    _recognizer: Retained<AnyObject>,
    #[cfg(target_os = "ios")]
    _session: ios::AudioSession,
}

/// Whether the frameworks load: the system recognizes speech. Whether the
/// user allows it is asked when a session starts.
pub(super) async fn available() -> bool {
    frameworks() && AnyClass::get(c"SFSpeechRecognizer").is_some()
}

/// Starts a session on the main thread, reporting to `events`.
pub(super) fn start(request: SpeechRequest, events: SpeechSink) -> Box<dyn SpeechControl> {
    let control = Control::default();
    let id = control.id.clone();
    main(move || {
        let session = NEXT.with(|next| {
            let session = next.get();
            next.set(session + 1);
            session
        });
        *id.lock().unwrap_or_else(|e| e.into_inner()) = Some(session);
        begin(session, request, events);
    });
    Box::new(control)
}

/// A session as the module controls it, from any thread: each call is
/// taken to the main thread, after the session's start.
#[derive(Default)]
struct Control {
    /// The session's id, once it started on the main thread.
    id: std::sync::Arc<std::sync::Mutex<Option<u64>>>,
}

impl Control {
    /// Runs `f` with the session's id on the main thread.
    fn on_main(&self, f: impl FnOnce(u64) + Send + 'static) {
        let id = self.id.clone();
        main(move || {
            if let Some(id) = *id.lock().unwrap_or_else(|e| e.into_inner()) {
                f(id);
            }
        });
    }
}

impl SpeechControl for Control {
    fn stop(&mut self) {
        self.on_main(stop);
    }

    fn abort(&mut self) {
        self.on_main(abort);
    }
}

fn begin(id: u64, request: SpeechRequest, sink: SpeechSink) {
    // Ended before it reached the main thread: decided before the session
    // running is touched, which a stale start must not end. A stop comes
    // after the start on the main queue, so none was asked yet.
    if super::begin_as(&sink, false) != Begin::Listen {
        return;
    }
    // The module ended the one running before it started this one; one
    // left here ends now all the same: the microphone is one.
    if let Some(running) = SESSION.with(|s| s.borrow().as_ref().map(|s| s.id)) {
        finish(running, None);
    }
    if !frameworks() {
        sink.end(Some(SpeechError::Unavailable));
        return;
    }
    if !usage_described() {
        log::error!(
            "speech recognition needs NSSpeechRecognitionUsageDescription and \
             NSMicrophoneUsageDescription in the app's Info.plist"
        );
        sink.end(Some(SpeechError::NotAllowed));
        return;
    }
    SESSION.with(|s| {
        *s.borrow_mut() = Some(Session {
            id,
            request,
            sink,
            audio: None,
            stopping: false,
            #[cfg(target_os = "macos")]
            text: String::new(),
        })
    });
    let Some(recognizer) = AnyClass::get(c"SFSpeechRecognizer") else {
        finish(id, Some(SpeechError::Unavailable));
        return;
    };
    // The handler runs on a queue of the framework's.
    let handler = RcBlock::new(move |status: isize| {
        main(move || {
            if status != AUTHORIZED {
                finish(id, Some(SpeechError::NotAllowed));
                return;
            }
            ask_microphone(id);
        });
    });
    // SAFETY: Speech's documented class method (iOS 10, macOS 10.15),
    // taking a block of the authorization status (an NSInteger).
    unsafe {
        let _: () = msg_send![recognizer, requestAuthorization: &*handler];
    }
}

/// Asks for the microphone, then listens.
fn ask_microphone(id: u64) {
    let Some(check) = SESSION.with_borrow(|s| {
        let _current = s.as_ref().filter(|s| s.id == id)?;
        // Avoid prompting for a microphone we cannot use. Check the actual
        // recognizer again after the permission sheet, before opening audio.
        #[cfg(target_os = "ios")]
        return Some(recognizer(&_current.request).map(drop));
        #[cfg(not(target_os = "ios"))]
        Some(Ok(()))
    }) else {
        return;
    };
    if let Err(error) = check {
        finish(id, Some(error));
        return;
    }
    let Some(device) = AnyClass::get(c"AVCaptureDevice") else {
        finish(id, Some(SpeechError::AudioCapture));
        return;
    };
    let handler = RcBlock::new(move |granted: Bool| {
        let granted = granted.as_bool();
        main(move || {
            if granted {
                listen(id);
            } else {
                finish(id, Some(SpeechError::NotAllowed));
            }
        });
    });
    // `AVMediaTypeAudio`'s value.
    let audio = NSString::from_str("soun");
    // SAFETY: AVFoundation's documented class method, taking a media type
    // and a block of whether the user granted it.
    unsafe {
        let _: () = msg_send![
            device,
            requestAccessForMediaType: &*audio,
            completionHandler: &*handler
        ];
    }
}

/// Starts the microphone and the recognizer for session `id`.
fn listen(id: u64) {
    let Some((request, sink, stopping)) = SESSION.with(|s| {
        s.borrow()
            .as_ref()
            .filter(|s| s.id == id)
            .map(|s| (s.request.clone(), s.sink.clone(), s.stopping))
    }) else {
        return;
    };
    if stopping {
        finish(id, None);
        return;
    }
    match open(id, &request) {
        Ok(audio) => {
            SESSION.with(|s| {
                if let Some(session) = s.borrow_mut().as_mut().filter(|s| s.id == id) {
                    session.audio = Some(audio);
                }
            });
            sink.start();
        }
        Err(error) => finish(id, Some(error)),
    }
}

fn recognizer(request: &SpeechRequest) -> Result<Retained<AnyObject>, SpeechError> {
    let recognizer_class = AnyClass::get(c"SFSpeechRecognizer").ok_or(SpeechError::Unavailable)?;
    // SAFETY: documented Speech and NSLocale API, on the main thread.
    unsafe {
        let alloc: Allocated<AnyObject> = msg_send![recognizer_class, alloc];
        let recognizer: Option<Retained<AnyObject>> = match &request.lang {
            Some(lang) => {
                let locale_class = AnyClass::get(c"NSLocale").ok_or(SpeechError::Failed)?;
                let tag = NSString::from_str(lang);
                let locale: Retained<AnyObject> =
                    msg_send![locale_class, localeWithLocaleIdentifier: &*tag];
                msg_send![alloc, initWithLocale: &*locale]
            }
            None => msg_send![alloc, init],
        };
        let recognizer = recognizer.ok_or(SpeechError::LanguageNotSupported)?;
        let available: bool = msg_send![&recognizer, isAvailable];
        if !available {
            return Err(SpeechError::Unavailable);
        }
        #[cfg(target_os = "ios")]
        {
            // Speech ignores requiresOnDeviceRecognition on unsupported recognizers.
            let local: bool = msg_send![&recognizer, supportsOnDeviceRecognition];
            if !local {
                return Err(SpeechError::LanguageNotSupported);
            }
        }
        Ok(recognizer)
    }
}

/// The recognizer and the microphone listening for session `id`.
fn open(id: u64, request: &SpeechRequest) -> Result<Audio, SpeechError> {
    let (Some(request_class), Some(engine_class), Some(queue_class)) = (
        AnyClass::get(c"SFSpeechAudioBufferRecognitionRequest"),
        AnyClass::get(c"AVAudioEngine"),
        AnyClass::get(c"NSOperationQueue"),
    ) else {
        return Err(SpeechError::Unavailable);
    };
    // SAFETY: the Speech and AVFoundation documented API, sent dynamically
    // on the main thread; every object is checked before it is used.
    unsafe {
        let recognizer = recognizer(request)?;
        // Results come on the main thread, where the session is.
        let main_queue: Retained<AnyObject> = msg_send![queue_class, mainQueue];
        let _: () = msg_send![&recognizer, setQueue: &*main_queue];

        let buffers: Retained<AnyObject> = msg_send![request_class, new];
        #[cfg(target_os = "ios")]
        let _: () = msg_send![&buffers, setRequiresOnDeviceRecognition: true];
        let _: () = msg_send![&buffers, setShouldReportPartialResults: request.interim];
        let punctuation: bool =
            msg_send![&buffers, respondsToSelector: objc2::sel!(setAddsPunctuation:)];
        if punctuation {
            let _: () = msg_send![&buffers, setAddsPunctuation: true];
        }

        #[cfg(target_os = "ios")]
        let session = ios::AudioSession::record()?;
        let engine: Retained<AnyObject> = msg_send![engine_class, new];
        #[cfg(target_os = "ios")]
        let observers = session.observe(&engine, move || {
            // Engine notifications run on an internal queue. Synchronous
            // teardown there can deadlock; finish also checks the session id.
            main(move || finish(id, Some(SpeechError::AudioCapture)));
        });
        let input: Retained<AnyObject> = msg_send![&engine, inputNode];
        let format: Option<Retained<AnyObject>> = msg_send![&input, outputFormatForBus: 0usize];
        let format = format.ok_or(SpeechError::AudioCapture)?;
        let rate: f64 = msg_send![&format, sampleRate];
        let channels: u32 = msg_send![&format, channelCount];
        if rate <= 0.0 || channels == 0 {
            // No microphone.
            return Err(SpeechError::AudioCapture);
        }
        // The tap runs on an audio thread: it holds its own reference.
        let tap_request = buffers.clone();
        let tap = RcBlock::new(move |buffer: *mut AnyObject, _when: *mut AnyObject| {
            if let Some(buffer) = buffer.as_ref() {
                let _: () = msg_send![&tap_request, appendAudioPCMBuffer: buffer];
            }
        });
        let _: () = msg_send![
            &input,
            installTapOnBus: 0usize,
            bufferSize: 1024u32,
            format: &*format,
            block: &*tap
        ];
        let _: () = msg_send![&engine, prepare];
        let mut error: *mut AnyObject = ptr::null_mut();
        let started: bool = msg_send![&engine, startAndReturnError: &mut error];
        if !started {
            let _: () = msg_send![&input, removeTapOnBus: 0usize];
            return Err(SpeechError::AudioCapture);
        }

        let handler = RcBlock::new(move |result: *mut AnyObject, error: *mut AnyObject| {
            recognized(id, result.as_ref(), error.as_ref());
        });
        let task: Option<Retained<AnyObject>> = msg_send![
            &recognizer,
            recognitionTaskWithRequest: &*buffers,
            resultHandler: &*handler
        ];
        let audio = Audio {
            #[cfg(target_os = "ios")]
            _observers: observers,
            engine,
            input,
            request: buffers,
            task,
            _recognizer: recognizer,
            #[cfg(target_os = "ios")]
            _session: session,
        };
        #[cfg(target_os = "ios")]
        if audio.task.is_none() {
            silence(&audio);
            return Err(SpeechError::Failed);
        }
        Ok(audio)
    }
}

/// The recognizer's `result` or `error` for session `id`.
///
/// # Safety
///
/// `result` is an `SFSpeechRecognitionResult` and `error` an `NSError`; on
/// the main thread.
unsafe fn recognized(id: u64, result: Option<&AnyObject>, error: Option<&AnyObject>) {
    let Some(sink) = SESSION.with(|s| {
        s.borrow()
            .as_ref()
            .filter(|s| s.id == id)
            .map(|s| s.sink.clone())
    }) else {
        return;
    };
    if let Some(result) = result {
        // SAFETY: SFSpeechRecognitionResult's documented API.
        let (text, is_final) = unsafe {
            let transcription: Retained<AnyObject> = msg_send![result, bestTranscription];
            let text: Retained<NSString> = msg_send![&transcription, formattedString];
            let is_final: bool = msg_send![result, isFinal];
            (text.to_string(), is_final)
        };
        #[cfg(target_os = "macos")]
        SESSION.with(|s| {
            if let Some(session) = s.borrow_mut().as_mut().filter(|s| s.id == id) {
                session.text = text.clone();
            }
        });
        sink.result(text, is_final);
        if is_final {
            finish(id, None);
            return;
        }
    }
    if let Some(error) = error {
        // SAFETY: NSError's documented API.
        let (domain, code) = unsafe {
            let domain: Retained<NSString> = msg_send![error, domain];
            let code: isize = msg_send![error, code];
            (domain.to_string(), code)
        };
        log::debug!("speech recognition ended: {domain} {code}");
        let stopping = SESSION.with(|s| {
            s.borrow()
                .as_ref()
                .is_some_and(|s| s.id == id && s.stopping)
        });
        let error = speech_error(&domain, code, stopping);
        // Only macOS treats cancellation as a final result.
        #[cfg(target_os = "macos")]
        if error.is_none() {
            let text = SESSION.with(|s| {
                s.borrow()
                    .as_ref()
                    .filter(|s| s.id == id)
                    .map(|s| s.text.clone())
            });
            if let Some(text) = text.filter(|t| !t.is_empty()) {
                sink.result(text, true);
            }
        }
        finish(id, error);
    }
}

/// What the recognizer's error `domain` / `code` means to the app.
fn speech_error(domain: &str, code: isize, stopping: bool) -> Option<SpeechError> {
    match (domain, code) {
        // Nothing was said (1110), or not enough to recognize (203).
        ("kAFAssistantErrorDomain", 1110 | 203) => Some(SpeechError::NoSpeech),
        // On iOS our own abort already detached the session. A cancellation
        // that reaches us is a failure, never a final transcript.
        #[cfg(target_os = "macos")]
        ("kAFAssistantErrorDomain", 216 | 209 | 301) | ("kLSRErrorDomain", 301) => None,
        // Siri and Dictation are off, or the user turned them off.
        ("kAFAssistantErrorDomain", 1700) | ("kLSRErrorDomain", 201) => {
            Some(SpeechError::NotAllowed)
        }
        // The language's model is not on the device.
        ("kLSRErrorDomain", 102) => Some(SpeechError::LanguageNotSupported),
        ("NSURLErrorDomain", _) | ("kAFAssistantErrorDomain", 1107) => Some(SpeechError::Network),
        _ if stopping && cfg!(target_os = "macos") => None,
        _ => Some(SpeechError::Failed),
    }
}

/// Stops listening to session `id`: the recognizer finishes what it heard.
fn stop(id: u64) {
    let listening = SESSION.with(|s| {
        let mut s = s.borrow_mut();
        let Some(session) = s.as_mut().filter(|s| s.id == id) else {
            return false;
        };
        #[cfg(target_os = "ios")]
        if session.stopping {
            return false;
        }
        session.stopping = true;
        if let Some(audio) = &session.audio {
            // SAFETY: AVAudioEngine's and the request's documented API.
            unsafe { silence(audio) };
            true
        } else {
            false
        }
    });
    if listening {
        // A recognizer that never answers still ends the session.
        later(3000, move || stop_timeout(id));
    }
}

fn stop_timeout(id: u64) {
    #[cfg(target_os = "ios")]
    finish(id, Some(SpeechError::Failed));
    #[cfg(target_os = "macos")]
    {
        let text = SESSION.with(|s| {
            s.borrow()
                .as_ref()
                .filter(|s| s.id == id)
                .map(|s| (s.text.clone(), s.sink.clone()))
        });
        if let Some((text, sink)) = text {
            if !text.is_empty() {
                sink.result(text, true);
            }
            finish(id, None);
        }
    }
}

/// Ends session `id` at once; the module already ended its sink.
fn abort(id: u64) {
    let session = SESSION.with(|s| {
        let mut s = s.borrow_mut();
        if s.as_ref().is_some_and(|s| s.id == id) {
            s.take()
        } else {
            None
        }
    });
    if let Some(session) = session {
        close(session);
    }
}

/// Ends session `id`, reporting its end (with `error`).
fn finish(id: u64, error: Option<SpeechError>) {
    let session = SESSION.with(|s| {
        let mut s = s.borrow_mut();
        if s.as_ref().is_some_and(|s| s.id == id) {
            s.take()
        } else {
            None
        }
    });
    if let Some(session) = session {
        let sink = session.sink.clone();
        close(session);
        sink.end(error);
    }
}

/// Turns the microphone off and drops the recognition.
fn close(session: Session) {
    if let Some(audio) = session.audio {
        // SAFETY: the documented API of the objects the session made.
        unsafe {
            // On iOS, stop() already called silence; removing the tap twice is invalid.
            if cfg!(target_os = "macos") || !session.stopping {
                silence(&audio);
            }
            if let Some(task) = &audio.task {
                let _: () = msg_send![task, cancel];
            }
        }
    }
}

/// Stops the microphone and ends the request's audio.
///
/// # Safety
///
/// On the main thread.
unsafe fn silence(audio: &Audio) {
    // SAFETY: on iOS stop/close remove the installed tap exactly once.
    // A hardware configuration change can already have stopped the engine.
    unsafe {
        let running: bool = msg_send![&audio.engine, isRunning];
        if running {
            let _: () = msg_send![&audio.engine, stop];
        }
        if running || cfg!(target_os = "ios") {
            let _: () = msg_send![&audio.input, removeTapOnBus: 0usize];
        }
        let _: () = msg_send![&audio.request, endAudio];
    }
}

/// Runs `f` on the main thread, after what was queued there before.
fn main(f: impl FnOnce() + Send + 'static) {
    DispatchQueue::main().exec_async(f);
}

/// Runs `f` on the main thread after `ms` milliseconds.
fn later(ms: u64, f: impl FnOnce() + Send + 'static) {
    let when = dispatch2::DispatchTime::NOW.time(ms as i64 * 1_000_000);
    if let Err(err) = DispatchQueue::main().after(when, f) {
        log::warn!("speech: cannot schedule a timer: {err:?}");
    }
}

/// Whether Speech and AVFoundation are loaded (they are not linked).
fn frameworks() -> bool {
    static LOADED: OnceLock<bool> = OnceLock::new();
    *LOADED.get_or_init(|| {
        load(c"/System/Library/Frameworks/Speech.framework/Speech")
            && load(c"/System/Library/Frameworks/AVFoundation.framework/AVFoundation")
    })
}

fn load(framework: &CStr) -> bool {
    // SAFETY: loads a system framework; the handle is never closed.
    let loaded = !unsafe { libc::dlopen(framework.as_ptr(), libc::RTLD_LAZY) }.is_null();
    if !loaded {
        log::error!("cannot load {}", framework.to_string_lossy());
    }
    loaded
}

/// Whether the app's `Info.plist` explains why it records and recognizes
/// speech, which the system requires before it asks the user (it ends an
/// app that asks without). An executable without a bundle (the macOS
/// development host) gets generic explanations: the terminal that runs it
/// is who the system asks for.
fn usage_described() -> bool {
    use objc2_foundation::NSBundle;
    let bundle = NSBundle::mainBundle();
    let missing: Vec<&str> = USAGE_KEYS
        .into_iter()
        .filter(|key| {
            bundle
                .objectForInfoDictionaryKey(&NSString::from_str(key))
                .is_none()
        })
        .collect();
    if missing.is_empty() {
        return true;
    }
    let bare = cfg!(target_os = "macos") && {
        let path = bundle.bundlePath().to_string();
        !path.ends_with(".app")
    };
    if !bare {
        return false;
    }
    let Some(info) = bundle.infoDictionary() else {
        return false;
    };
    // SAFETY: `isKindOfClass:` takes any class; `setObject:forKey:` is sent
    // only to a mutable dictionary, with string keys and values.
    unsafe {
        let Some(mutable) = AnyClass::get(c"NSMutableDictionary") else {
            return false;
        };
        let is_mutable: bool = msg_send![&*info, isKindOfClass: mutable];
        if !is_mutable {
            return false;
        }
        let why = NSString::from_str("The app you are developing recognizes what you say.");
        for key in missing {
            let _: () = msg_send![&*info, setObject: &*why, forKey: &*NSString::from_str(key)];
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors() {
        let error = |domain, code| speech_error(domain, code, false);
        assert_eq!(
            error("kAFAssistantErrorDomain", 1110),
            Some(SpeechError::NoSpeech)
        );
        #[cfg(target_os = "macos")]
        assert_eq!(error("kAFAssistantErrorDomain", 216), None);
        #[cfg(target_os = "ios")]
        for (domain, code) in [
            ("kAFAssistantErrorDomain", 216),
            ("kAFAssistantErrorDomain", 209),
            ("kAFAssistantErrorDomain", 301),
            ("kLSRErrorDomain", 301),
        ] {
            for stopping in [false, true] {
                assert_eq!(
                    speech_error(domain, code, stopping),
                    Some(SpeechError::Failed)
                );
            }
        }
        assert_eq!(error("kLSRErrorDomain", 201), Some(SpeechError::NotAllowed));
        assert_eq!(
            error("kLSRErrorDomain", 102),
            Some(SpeechError::LanguageNotSupported)
        );
        assert_eq!(error("NSURLErrorDomain", -1009), Some(SpeechError::Network));
        assert_eq!(error("SomeDomain", 1), Some(SpeechError::Failed));
        #[cfg(target_os = "ios")]
        assert_eq!(
            speech_error("SomeDomain", 1, true),
            Some(SpeechError::Failed)
        );
        #[cfg(target_os = "macos")]
        assert_eq!(speech_error("SomeDomain", 1, true), None);
    }

    #[cfg(target_os = "ios")]
    #[test]
    fn stop_timeout_fails_only_the_matching_session_without_a_final_result() {
        use std::task::{Context, Poll, Waker};

        use super::super::{SpeechEvent, channel};

        let (sink, mut events) = channel();
        sink.result("interim", false);
        SESSION.set(Some(Session {
            id: 2,
            request: SpeechRequest::default(),
            sink,
            audio: None,
            stopping: true,
        }));
        let mut cx = Context::from_waker(Waker::noop());
        stop_timeout(1);
        assert_eq!(
            events.poll_next(&mut cx),
            Poll::Ready(Some(SpeechEvent::Result {
                text: "interim".into(),
                is_final: false,
            }))
        );
        assert_eq!(events.poll_next(&mut cx), Poll::Pending);
        stop_timeout(2);
        assert_eq!(
            events.poll_next(&mut cx),
            Poll::Ready(Some(SpeechEvent::End {
                error: Some(SpeechError::Failed),
            }))
        );
        assert_eq!(events.poll_next(&mut cx), Poll::Ready(None));
    }
}
