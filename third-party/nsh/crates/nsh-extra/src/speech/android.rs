//! Speech recognition on Android: `android.speech.SpeechRecognizer`, preferring
//! the API 31+ on-device recognizer (`createOnDeviceSpeechRecognizer`) with
//! `EXTRA_PREFER_OFFLINE`, and falling back cleanly to the system recognition
//! service when on-device recognition is unavailable. Runs on the UI thread,
//! where Android wants it made and called. Its listener is a Java proxy of Rust
//! (`nsh::proxy`), and calls reach the UI thread as `Runnable` proxies posted to
//! the main looper.
//!
//! A session asks for `RECORD_AUDIO` first (`nsh::permissions`, which answers at
//! once once the user decided, and refuses while the app is in the background,
//! where Android gives no microphone); a refusal ends it with `not-allowed`.
//! Interim transcripts come as partial results when the request asks for them,
//! the language as `EXTRA_LANGUAGE`. Stopping it is `stopListening` (the service
//! finishes what it heard), aborting it `cancel`. Without a recognition service
//! (some devices without GMS, most emulator images without Google's app)
//! [`available`] is false and a session ends with `unavailable`. The manifest
//! needs `RECORD_AUDIO` and the query of recognition services, which the crate's
//! metadata declares.
//!
//! The pure parts (recognizer selection and error mapping) build on every target
//! for the module's tests.

use super::SpeechError;

/// First Android API level with `SpeechRecognizer.isOnDeviceRecognitionAvailable`
/// and `SpeechRecognizer.createOnDeviceSpeechRecognizer` (Android 12 / S).
const API_ON_DEVICE_RECOGNITION: i32 = 31;
/// `RecognizerIntent.EXTRA_PREFER_OFFLINE` (Android API 23+).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
const EXTRA_PREFER_OFFLINE: &str = "android.speech.extra.PREFER_OFFLINE";

/// Which `SpeechRecognizer` factory to use on Android.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecognizerKind {
    /// API 31+ `SpeechRecognizer.createOnDeviceSpeechRecognizer`.
    OnDevice,
    /// Legacy / system `SpeechRecognizer.createSpeechRecognizer`.
    Default,
}

/// Runs `setup` for a newly created resource and invokes `cleanup` before
/// propagating any setup failure, preventing native recognizer leaks.
fn finish_setup_or_cleanup<T, E>(setup: Result<T, E>, cleanup: impl FnOnce()) -> Result<T, E> {
    if setup.is_err() {
        cleanup();
    }
    setup
}

/// Chooses the offline-first recognizer strategy from Android SDK level and
/// service availability without hiding unavailable states.
fn select_recognizer(
    sdk: i32,
    on_device_available: bool,
    default_available: bool,
) -> Option<RecognizerKind> {
    if sdk >= API_ON_DEVICE_RECOGNITION && on_device_available {
        Some(RecognizerKind::OnDevice)
    } else if default_available {
        Some(RecognizerKind::Default)
    } else {
        None
    }
}

/// What `SpeechRecognizer`'s error `code` means to the app; `None` for the
/// end of a stop (`stopping`) that `heard` something.
fn speech_error(code: i32, stopping: bool, heard: bool) -> Option<SpeechError> {
    match code {
        // ERROR_SPEECH_TIMEOUT, ERROR_NO_MATCH, and ERROR_CLIENT, which some
        // services answer a stop with.
        5..=7 if stopping && heard => None,
        6 | 7 => Some(SpeechError::NoSpeech),
        // ERROR_NETWORK_TIMEOUT, ERROR_NETWORK, ERROR_SERVER,
        // ERROR_SERVER_DISCONNECTED.
        1 | 2 | 4 | 11 => Some(SpeechError::Network),
        // ERROR_AUDIO.
        3 => Some(SpeechError::AudioCapture),
        // ERROR_INSUFFICIENT_PERMISSIONS.
        9 => Some(SpeechError::NotAllowed),
        // ERROR_RECOGNIZER_BUSY, ERROR_TOO_MANY_REQUESTS: transient
        // contention, not a missing recognition service.
        8 | 10 => Some(SpeechError::Busy),
        // ERROR_LANGUAGE_NOT_SUPPORTED.
        12 => Some(SpeechError::LanguageNotSupported),
        // ERROR_LANGUAGE_UNAVAILABLE: supported language whose offline pack is
        // not downloaded yet.
        13 => Some(SpeechError::ModelUnavailable),
        _ if stopping => None,
        _ => Some(SpeechError::Failed),
    }
}

#[cfg(target_os = "android")]
pub(super) use self::platform::{available, start};

#[cfg(target_os = "android")]
mod platform {
    use std::{
        cell::RefCell,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicU64, Ordering},
        },
    };

    use nsh::{
        jni::{
            JNIEnv,
            errors::Result as JniResult,
            objects::{GlobalRef, JObject, JObjectArray, JString, JValue},
        },
        permissions::{self, Permission, PermissionError},
        proxy::{self, Proxy},
    };

    use super::{
        API_ON_DEVICE_RECOGNITION, EXTRA_PREFER_OFFLINE, RecognizerKind, finish_setup_or_cleanup,
        select_recognizer, speech_error,
    };
    use crate::{
        android::{block_on, context, on_ui, on_ui_after, sdk},
        speech::{Begin, SpeechControl, SpeechError, SpeechRequest, SpeechSink},
    };

    const RECORD_AUDIO: &str = "android.permission.RECORD_AUDIO";
    const RECOGNITION_LISTENER: &str = "android.speech.RecognitionListener";
    const ACTION_RECOGNIZE_SPEECH: &str = "android.speech.action.RECOGNIZE_SPEECH";
    const EXTRA_LANGUAGE_MODEL: &str = "android.speech.extra.LANGUAGE_MODEL";
    const LANGUAGE_MODEL_FREE_FORM: &str = "free_form";
    const EXTRA_LANGUAGE: &str = "android.speech.extra.LANGUAGE";
    const EXTRA_PARTIAL_RESULTS: &str = "android.speech.extra.PARTIAL_RESULTS";
    /// `SpeechRecognizer.RESULTS_RECOGNITION`.
    const RESULTS_RECOGNITION: &str = "results_recognition";

    /// How long after a stop a service that never answers still ends the
    /// session, in milliseconds.
    const STOP_LIMIT_MS: i64 = 3000;

    nsh_core::pooled_thread_local! {
        /// The session running, on the UI thread.
        static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
    }

    /// The session running.
    struct Session {
        id: u64,
        sink: SpeechSink,
        interim: bool,
        recognizer: GlobalRef,
        /// The recognizer's listener, alive as long as the session.
        _listener: Proxy,
        /// `stop()` came: the service finishes what it heard.
        stopping: bool,
        /// The transcript so far.
        text: String,
    }

    pub(in crate::speech) async fn available() -> bool {
        nsh::with_env(any_recognition_available).unwrap_or(false)
    }

    /// Whether either API 31+ on-device recognition or a system recognition
    /// service is available.
    fn any_recognition_available(env: &mut JNIEnv<'_>) -> JniResult<bool> {
        let sdk_int = sdk(env).unwrap_or_else(|error| {
            log::debug!("speech recognition: cannot read Build.VERSION.SDK_INT: {error}");
            let _ = env.exception_clear();
            0
        });
        if sdk_int >= API_ON_DEVICE_RECOGNITION && on_device_recognition_available(env) {
            return Ok(true);
        }
        recognition_available(env)
    }

    /// `SpeechRecognizer.isOnDeviceRecognitionAvailable(context)` (API 31+).
    fn on_device_recognition_available(env: &mut JNIEnv<'_>) -> bool {
        match env
            .call_static_method(
                "android/speech/SpeechRecognizer",
                "isOnDeviceRecognitionAvailable",
                "(Landroid/content/Context;)Z",
                &[JValue::Object(&context())],
            )
            .and_then(|value| value.z())
        {
            Ok(available) => available,
            Err(error) => {
                log::warn!("speech recognition: isOnDeviceRecognitionAvailable failed: {error}");
                let _ = env.exception_clear();
                false
            }
        }
    }

    /// `SpeechRecognizer.isRecognitionAvailable(context)`.
    fn recognition_available(env: &mut JNIEnv<'_>) -> JniResult<bool> {
        env.call_static_method(
            "android/speech/SpeechRecognizer",
            "isRecognitionAvailable",
            "(Landroid/content/Context;)Z",
            &[JValue::Object(&context())],
        )?
        .z()
    }

    pub(in crate::speech) fn start(
        request: SpeechRequest,
        events: SpeechSink,
    ) -> Box<dyn SpeechControl> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let control = Control {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            stop_asked: Arc::default(),
        };
        let (id, stop_asked) = (control.id, control.stop_asked.clone());
        match permissions::state(RECORD_AUDIO) {
            Ok(Permission::Granted) => {
                on_ui(move |env| begin(env, id, request, events, &stop_asked))
            }
            Ok(Permission::Default) => {
                // The prompt answers later: waited for off the caller's thread.
                let asking = permissions::request(&[RECORD_AUDIO]);
                std::thread::spawn(move || match block_on(asking) {
                    Ok(states) if states.first() == Some(&Permission::Granted) => {
                        on_ui(move |env| begin(env, id, request, events, &stop_asked));
                    }
                    Ok(_) => refused(&events),
                    Err(error) => {
                        events.end(Some(permission_error(&error)));
                    }
                });
            }
            Ok(Permission::Undeclared) => {
                log::error!(
                    "speech recognition needs {RECORD_AUDIO} in the app's manifest: \
                     turn nsh-extra's `speech` feature on through `nsh`, which declares it"
                );
                events.end(Some(SpeechError::NotAllowed));
            }
            Ok(_) => refused(&events),
            Err(error) => {
                events.end(Some(permission_error(&error)));
            }
        }
        Box::new(control)
    }

    fn refused(events: &SpeechSink) {
        log::info!("speech recognition: the user does not let the app use the microphone");
        events.end(Some(SpeechError::NotAllowed));
    }

    /// What a permission request that failed means to the session: the app in
    /// the background has no microphone.
    fn permission_error(error: &PermissionError) -> SpeechError {
        log::warn!("speech recognition: the microphone was not asked for: {error}");
        match error {
            PermissionError::NoActivity(_) => SpeechError::NotAllowed,
            _ => SpeechError::Failed,
        }
    }

    /// A session as the module controls it, from any thread: each call is
    /// taken to the UI thread, after the session's start.
    struct Control {
        id: u64,
        /// `stop()` came, maybe before the session started listening.
        stop_asked: Arc<AtomicBool>,
    }

    impl SpeechControl for Control {
        fn stop(&mut self) {
            self.stop_asked.store(true, Ordering::Release);
            let id = self.id;
            on_ui(move |env| stop(env, id));
        }

        fn abort(&mut self) {
            let id = self.id;
            on_ui(move |env| abort(env, id));
        }
    }

    /// Starts listening for session `id`. On the UI thread.
    fn begin(
        env: &mut JNIEnv<'_>,
        id: u64,
        request: SpeechRequest,
        sink: SpeechSink,
        stop_asked: &AtomicBool,
    ) {
        // Aborted, replaced or stopped while the user was asked: decided before
        // the session running is touched, which a stale start must not end.
        match crate::speech::begin_as(&sink, stop_asked.load(Ordering::Acquire)) {
            Begin::Skip => return,
            Begin::End => {
                sink.end(None);
                return;
            }
            Begin::Listen => {}
        }
        // The module ended the one running before it started this one; one
        // left here ends now all the same: the microphone is one.
        if let Some(running) = SESSION.with(|s| s.borrow().as_ref().map(|s| s.id)) {
            finish(env, running, None);
        }
        match open(env, id, &request) {
            Ok(Some((recognizer, listener))) => SESSION.with(|s| {
                *s.borrow_mut() = Some(Session {
                    id,
                    sink,
                    interim: request.interim,
                    recognizer,
                    _listener: listener,
                    stopping: false,
                    text: String::new(),
                })
            }),
            Ok(None) => {
                sink.end(Some(SpeechError::Unavailable));
            }
            Err(error) => {
                log::warn!("speech recognition cannot start: {error}");
                let _ = env.exception_clear();
                sink.end(Some(SpeechError::Failed));
            }
        }
    }

    fn create_recognizer<'local>(
        env: &mut JNIEnv<'local>,
        method: &str,
    ) -> JniResult<Option<JObject<'local>>> {
        let recognizer = env
            .call_static_method(
                "android/speech/SpeechRecognizer",
                method,
                "(Landroid/content/Context;)Landroid/speech/SpeechRecognizer;",
                &[JValue::Object(&context())],
            )?
            .l()?;
        if recognizer.is_null() {
            Ok(None)
        } else {
            Ok(Some(recognizer))
        }
    }

    /// A recognizer listening for session `id`, and its listener; `None`
    /// without a recognition service.
    fn open(
        env: &mut JNIEnv<'_>,
        id: u64,
        request: &SpeechRequest,
    ) -> JniResult<Option<(GlobalRef, Proxy)>> {
        let sdk_int = sdk(env).unwrap_or_else(|error| {
            log::debug!("speech recognition: cannot read Build.VERSION.SDK_INT: {error}");
            let _ = env.exception_clear();
            0
        });
        let on_device_available =
            sdk_int >= API_ON_DEVICE_RECOGNITION && on_device_recognition_available(env);
        let default_available = match recognition_available(env) {
            Ok(available) => available,
            Err(error) => {
                log::warn!("speech recognition: isRecognitionAvailable failed: {error}");
                let _ = env.exception_clear();
                false
            }
        };
        let recognizer = match select_recognizer(sdk_int, on_device_available, default_available) {
            Some(RecognizerKind::OnDevice) => {
                match create_recognizer(env, "createOnDeviceSpeechRecognizer") {
                    Ok(Some(rec)) => Some(rec),
                    Ok(None) => {
                        log::warn!(
                            "speech recognition: createOnDeviceSpeechRecognizer returned null; \
                             falling back to default recognizer"
                        );
                        if default_available {
                            create_recognizer(env, "createSpeechRecognizer")?
                        } else {
                            None
                        }
                    }
                    Err(error) => {
                        log::warn!(
                            "speech recognition: createOnDeviceSpeechRecognizer failed: {error}; \
                             falling back to default recognizer"
                        );
                        let _ = env.exception_clear();
                        if default_available {
                            create_recognizer(env, "createSpeechRecognizer")?
                        } else {
                            None
                        }
                    }
                }
            }
            Some(RecognizerKind::Default) => create_recognizer(env, "createSpeechRecognizer")?,
            None => None,
        };
        let Some(recognizer) = recognizer else {
            return Ok(None);
        };
        let recognizer = env.new_global_ref(recognizer)?;
        let setup = (|| -> JniResult<Proxy> {
            let listener =
                proxy::implement(env, &[RECOGNITION_LISTENER], move |env, method, args| {
                    heard(env, id, method, args)?;
                    Ok(None)
                })?;
            env.call_method(
                &recognizer,
                "setRecognitionListener",
                "(Landroid/speech/RecognitionListener;)V",
                &[JValue::Object(listener.as_obj())],
            )?;
            let intent = intent(env, request)?;
            env.call_method(
                &recognizer,
                "startListening",
                "(Landroid/content/Intent;)V",
                &[JValue::Object(&intent)],
            )?;
            Ok(listener)
        })();
        let listener = finish_setup_or_cleanup(setup, || {
            let _ = env.exception_clear();
            destroy_recognizer(env, &recognizer);
        })?;
        Ok(Some((recognizer, listener)))
    }

    /// The recognition intent of `request`: free-form dictation, offline-first,
    /// in its language, with partial results when it asks for them.
    fn intent<'local>(
        env: &mut JNIEnv<'local>,
        request: &SpeechRequest,
    ) -> JniResult<JObject<'local>> {
        let action = env.new_string(ACTION_RECOGNIZE_SPEECH)?;
        let intent = env.new_object(
            "android/content/Intent",
            "(Ljava/lang/String;)V",
            &[JValue::Object(&action)],
        )?;
        let put_string = |env: &mut JNIEnv<'local>, key: &str, value: &str| -> JniResult<()> {
            let key = env.new_string(key)?;
            let value = env.new_string(value)?;
            env.call_method(
                &intent,
                "putExtra",
                "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;",
                &[JValue::Object(&key), JValue::Object(&value)],
            )?;
            Ok(())
        };
        let put_bool = |env: &mut JNIEnv<'local>, key: &str, value: bool| -> JniResult<()> {
            let key = env.new_string(key)?;
            env.call_method(
                &intent,
                "putExtra",
                "(Ljava/lang/String;Z)Landroid/content/Intent;",
                &[JValue::Object(&key), JValue::Bool(value.into())],
            )?;
            Ok(())
        };
        put_string(env, EXTRA_LANGUAGE_MODEL, LANGUAGE_MODEL_FREE_FORM)?;
        if let Some(lang) = &request.lang {
            put_string(env, EXTRA_LANGUAGE, lang)?;
        }
        put_bool(env, EXTRA_PARTIAL_RESULTS, request.interim)?;
        put_bool(env, EXTRA_PREFER_OFFLINE, true)?;
        Ok(intent)
    }

    /// The listener's `method` with `args` for session `id`. On the UI thread.
    fn heard(
        env: &mut JNIEnv<'_>,
        id: u64,
        method: &str,
        args: &JObjectArray<'_>,
    ) -> JniResult<()> {
        let Some(sink) = SESSION.with(|s| {
            s.borrow()
                .as_ref()
                .filter(|s| s.id == id)
                .map(|s| s.sink.clone())
        }) else {
            return Ok(());
        };
        match method {
            "onReadyForSpeech" => {
                sink.start();
            }
            "onPartialResults" => {
                let interim = SESSION.with(|s| s.borrow().as_ref().is_some_and(|s| s.interim));
                if let Some(text) = transcript(env, args)?.filter(|t| !t.is_empty())
                    && interim
                {
                    remember(id, &text);
                    sink.result(text, false);
                }
            }
            "onResults" => {
                let text = match transcript(env, args)? {
                    Some(text) => text,
                    None => SESSION
                        .with(|s| s.borrow().as_ref().map(|s| s.text.clone()))
                        .unwrap_or_default(),
                };
                if text.is_empty() {
                    finish(env, id, Some(SpeechError::NoSpeech));
                } else {
                    sink.result(text, true);
                    finish(env, id, None);
                }
            }
            "onError" => {
                let code = match env.get_object_array_element(args, 0) {
                    Ok(code) if !code.is_null() => {
                        env.call_method(&code, "intValue", "()I", &[])?.i()?
                    }
                    _ => 0,
                };
                let (stopping, text) = SESSION
                    .with(|s| s.borrow().as_ref().map(|s| (s.stopping, s.text.clone())))
                    .unwrap_or_default();
                log::debug!("speech recognition ended: error {code}");
                let error = speech_error(code, stopping, !text.is_empty());
                // A stop that heard something ends with it, final.
                if error.is_none() && !text.is_empty() {
                    sink.result(text, true);
                }
                finish(env, id, error);
            }
            // `onBeginningOfSpeech`, `onRmsChanged`, `onBufferReceived`,
            // `onEndOfSpeech`, `onEvent`, the language detection callbacks:
            // nothing the app is told.
            _ => {}
        }
        Ok(())
    }

    /// The best transcript of the `Bundle` that is `args`' first, if any.
    fn transcript(env: &mut JNIEnv<'_>, args: &JObjectArray<'_>) -> JniResult<Option<String>> {
        if args.is_null() {
            return Ok(None);
        }
        let bundle = env.get_object_array_element(args, 0)?;
        if bundle.is_null() {
            return Ok(None);
        }
        let key = env.new_string(RESULTS_RECOGNITION)?;
        let list = env
            .call_method(
                &bundle,
                "getStringArrayList",
                "(Ljava/lang/String;)Ljava/util/ArrayList;",
                &[JValue::Object(&key)],
            )?
            .l()?;
        if list.is_null() || env.call_method(&list, "size", "()I", &[])?.i()? == 0 {
            return Ok(None);
        }
        let best = env
            .call_method(&list, "get", "(I)Ljava/lang/Object;", &[JValue::Int(0)])?
            .l()?;
        if best.is_null() {
            return Ok(None);
        }
        Ok(Some(env.get_string(&JString::from(best))?.into()))
    }

    /// Keeps `text` as session `id`'s transcript so far.
    fn remember(id: u64, text: &str) {
        SESSION.with(|s| {
            if let Some(session) = s.borrow_mut().as_mut().filter(|s| s.id == id) {
                session.text = text.to_owned();
            }
        });
    }

    /// Stops listening to session `id`: the service finishes what it heard.
    /// On the UI thread.
    fn stop(env: &mut JNIEnv<'_>, id: u64) {
        let recognizer = SESSION.with(|s| {
            let mut s = s.borrow_mut();
            let session = s.as_mut().filter(|s| s.id == id)?;
            session.stopping = true;
            Some(session.recognizer.clone())
        });
        let Some(recognizer) = recognizer else {
            return;
        };
        if let Err(error) = env.call_method(&recognizer, "stopListening", "()V", &[]) {
            log::warn!("speech recognition cannot stop: {error}");
            let _ = env.exception_clear();
        }
        // A service that never answers still ends the session.
        on_ui_after(STOP_LIMIT_MS, move |env| {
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
                finish(env, id, None);
            }
        });
    }

    /// Ends session `id` at once; the module already ended its sink. On the
    /// UI thread.
    fn abort(env: &mut JNIEnv<'_>, id: u64) {
        if let Some(session) = take(id) {
            close(env, &session, "cancel");
        }
    }

    /// Ends session `id`, reporting its end (with `error`). On the UI thread.
    fn finish(env: &mut JNIEnv<'_>, id: u64, error: Option<SpeechError>) {
        if let Some(session) = take(id) {
            close(env, &session, "stopListening");
            session.sink.end(error);
        }
    }

    fn take(id: u64) -> Option<Session> {
        SESSION.with(|s| {
            let mut s = s.borrow_mut();
            if s.as_ref().is_some_and(|s| s.id == id) {
                s.take()
            } else {
                None
            }
        })
    }

    fn destroy_recognizer(env: &mut JNIEnv<'_>, recognizer: &GlobalRef) {
        if let Err(error) = env.call_method(recognizer, "destroy", "()V", &[]) {
            log::warn!("speech recognition: recognizer destroy failed: {error}");
            let _ = env.exception_clear();
        }
    }

    /// Ends `session`'s recognition with `how` (`cancel`, `stopListening`) and
    /// always releases its recognizer, even if stopping threw a Java exception.
    fn close(env: &mut JNIEnv<'_>, session: &Session, how: &str) {
        if let Err(error) = env.call_method(&session.recognizer, how, "()V", &[]) {
            log::warn!("speech recognition: recognizer {how} failed: {error}");
            let _ = env.exception_clear();
        }
        destroy_recognizer(env, &session.recognizer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizer_selection_prefers_on_device_on_api_31_plus() {
        assert_eq!(
            select_recognizer(31, true, true),
            Some(RecognizerKind::OnDevice)
        );
        assert_eq!(
            select_recognizer(34, true, false),
            Some(RecognizerKind::OnDevice)
        );
        assert_eq!(
            select_recognizer(31, false, true),
            Some(RecognizerKind::Default)
        );
        assert_eq!(select_recognizer(31, false, false), None);
        // Below API 31, never pick the API 31+ on-device recognizer.
        assert_eq!(
            select_recognizer(30, true, true),
            Some(RecognizerKind::Default)
        );
        assert_eq!(select_recognizer(30, true, false), None);
        assert_eq!(select_recognizer(29, false, false), None);
    }

    #[test]
    fn errors() {
        assert_eq!(speech_error(7, false, false), Some(SpeechError::NoSpeech));
        assert_eq!(speech_error(7, true, true), None);
        assert_eq!(speech_error(7, true, false), Some(SpeechError::NoSpeech));
        assert_eq!(speech_error(2, false, true), Some(SpeechError::Network));
        assert_eq!(speech_error(9, false, false), Some(SpeechError::NotAllowed));
        assert_eq!(
            speech_error(12, false, false),
            Some(SpeechError::LanguageNotSupported)
        );
        assert_eq!(
            speech_error(13, false, false),
            Some(SpeechError::ModelUnavailable)
        );
        assert_eq!(speech_error(8, false, false), Some(SpeechError::Busy));
        assert_eq!(speech_error(10, false, false), Some(SpeechError::Busy));
        assert_eq!(speech_error(99, false, false), Some(SpeechError::Failed));
        assert_eq!(speech_error(99, true, false), None);
    }

    #[test]
    fn setup_failure_triggers_recognizer_cleanup_once() {
        let mut destroyed = 0;
        let err: Result<(), &str> = finish_setup_or_cleanup(Err("startListening failed"), || {
            destroyed += 1;
        });
        assert_eq!(err, Err("startListening failed"));
        assert_eq!(destroyed, 1);

        let mut destroyed_ok = 0;
        let ok: Result<&str, &str> = finish_setup_or_cleanup(Ok("listener"), || {
            destroyed_ok += 1;
        });
        assert_eq!(ok, Ok("listener"));
        assert_eq!(destroyed_ok, 0);
    }
}
