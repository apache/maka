/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

#[cfg(windows)]
mod pcm;
#[cfg(windows)]
mod wasapi;

use super::{ApplicationClient, Client, Owner, execute};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use nsh_core::prelude::*;
#[cfg(target_os = "macos")]
use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
#[cfg(target_os = "macos")]
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "macos")]
type Capture = Result<Option<String>, String>;
#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn maka_has_dictation_key() -> bool;
    fn maka_input_devices(
        context: *mut c_void,
        append: extern "C" fn(*mut c_void, *const c_char, *const c_char),
    );
    fn maka_record_stop(
        path: *const c_char,
        context: *mut c_void,
        done: Option<extern "C" fn(*mut c_void, f64)>,
    );
    fn maka_record_sample(
        path: *const c_char,
        context: *mut c_void,
        done: extern "C" fn(*mut c_void, f64),
    );
    fn maka_record_message(
        path: *const c_char,
        uid: *const c_char,
        model_connection: bool,
        quick_launcher: bool,
        context: *mut c_void,
        done: extern "C" fn(*mut c_void, *const c_char, *const c_char),
    );
}

#[cfg(target_os = "macos")]
extern "C" fn captured(context: *mut c_void, key: *const c_char, error: *const c_char) {
    // The sheet calls back exactly once. Its strings stay alive for this call.
    unsafe {
        let sender = Box::from_raw(context.cast::<oneshot::Sender<Capture>>());
        let string = |p| CStr::from_ptr(p).to_string_lossy().into_owned();
        let _ = sender.send(if !error.is_null() {
            Err(string(error))
        } else {
            Ok((!key.is_null()).then(|| string(key)))
        });
    }
}

#[cfg(target_os = "macos")]
extern "C" fn sampled(context: *mut c_void, value: f64) {
    // Native calls once for each queued sample or stop, including after cancellation.
    let sender = unsafe { Box::from_raw(context.cast::<oneshot::Sender<f64>>()) };
    let _ = sender.send(value);
}

pub(super) fn microphones() -> Vec<serde_json::Value> {
    #[cfg(target_os = "macos")]
    {
        extern "C" fn append(context: *mut c_void, uid: *const c_char, name: *const c_char) {
            // The synchronous enumeration lends these two strings for the callback.
            unsafe {
                let devices = &mut *context.cast::<Vec<serde_json::Value>>();
                devices.push(serde_json::json!({
                    "id": CStr::from_ptr(uid).to_string_lossy(),
                    "name": CStr::from_ptr(name).to_string_lossy(),
                }));
            }
        }
        let mut devices = Vec::new();
        unsafe {
            maka_input_devices((&raw mut devices).cast(), append);
        }
        devices
    }
    #[cfg(windows)]
    {
        wasapi::microphones()
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    Vec::new()
}

pub(super) fn legacy_key() -> bool {
    #[cfg(target_os = "macos")]
    unsafe {
        maka_has_dictation_key()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

fn cancel_recording(
    recorded: &AtomicBool,
    cancelled: &CancellationToken,
    wav_path: &std::path::Path,
    stop: impl FnOnce(),
) {
    let was_cancelled = cancelled.is_cancelled();
    cancelled.cancel();
    let was_recorded = recorded.swap(false, Ordering::AcqRel);
    if !was_cancelled && !was_recorded {
        stop();
    }
    let _ = std::fs::remove_file(wav_path);
}

async fn finish_audio<S, SFut, T, TFut>(
    wav_path: &std::path::Path,
    recorded: &AtomicBool,
    cancelled: &CancellationToken,
    stop_recording: S,
    transcribe_audio: T,
) -> Result<String, String>
where
    S: FnOnce() -> SFut,
    SFut: std::future::Future<Output = Result<bool, String>>,
    T: FnOnce(Vec<u8>) -> TFut,
    TFut: std::future::Future<Output = Result<String, String>>,
{
    if cancelled.is_cancelled() {
        return Err("Dictation cancelled".into());
    }
    if !recorded.load(Ordering::Acquire) {
        let stopped = tokio::select! {
            biased;
            _ = cancelled.cancelled() => return Err("Dictation cancelled".into()),
            result = stop_recording() => result?,
        };
        if !stopped {
            return Err("dictation.error.no_audio_recorded".into());
        }
        if cancelled.is_cancelled() {
            return Err("Dictation cancelled".into());
        }
        let has_audio = tokio::fs::metadata(wav_path)
            .await
            .is_ok_and(|meta| meta.is_file() && meta.len() > 0);
        if !has_audio {
            return Err("dictation.error.no_audio_recorded".into());
        }
        recorded.store(true, Ordering::Release);
    }
    tokio::select! {
        biased;
        _ = cancelled.cancelled() => Err("Dictation cancelled".into()),
        result = async {
            let wav = tokio::fs::read(wav_path)
                .await
                .map_err(|e| e.to_string())?;
            transcribe_audio(wav).await
        } => result,
    }
}

#[class]
pub struct MessageDictation {
    owner: Arc<Owner>,
    source: ApplicationClient,
    model: OnceLock<(Client, serde_json::Value)>,
    directory: Arc<tempfile::TempDir>,
    #[cfg(target_os = "macos")]
    path: CString,
    #[cfg(windows)]
    capture: Arc<wasapi::Recorder>,
    key: OnceLock<String>,
    recorded: Arc<AtomicBool>,
    cancelled: CancellationToken,
}

impl MessageDictation {
    pub(super) fn new(owner: Arc<Owner>, source: ApplicationClient) -> Result<Self, String> {
        let directory = tempfile::tempdir().map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        let path = CString::new(
            directory
                .path()
                .join("speech.wav")
                .as_os_str()
                .as_encoded_bytes(),
        )
        .map_err(|e| e.to_string())?;
        Ok(Self {
            owner,
            source,
            model: OnceLock::new(),
            directory: Arc::new(directory),
            #[cfg(target_os = "macos")]
            path,
            #[cfg(windows)]
            capture: Arc::default(),
            key: OnceLock::new(),
            recorded: Arc::new(AtomicBool::new(false)),
            cancelled: CancellationToken::new(),
        })
    }
    fn stop(&self) {
        #[cfg(windows)]
        self.capture.cancel();
        #[cfg(target_os = "macos")]
        unsafe {
            maka_record_stop(self.path.as_ptr(), std::ptr::null_mut(), None)
        };
    }
}

impl Drop for MessageDictation {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[class]
impl MessageDictation {
    pub async fn start(
        this: Instance<Self>,
        connection: Option<serde_json::Value>,
        quick_launcher: Option<bool>,
    ) -> Result<bool, String> {
        #[cfg(any(target_os = "macos", windows))]
        {
            // NSH installs the storage context for async engine tasks.
            let prefix =
                this.with(|r| format!("dictation.{}.", r.owner.client().source().state_domain));
            if nsh_core::storage::Storage::get_item(&format!("{prefix}enabled")).as_deref()
                != Some("true")
            {
                return Err("dictation.error.off".into());
            }
            let device = nsh_core::storage::Storage::get_item(&format!("{prefix}microphone"))
                .unwrap_or_default();
            #[cfg(target_os = "macos")]
            let device = CString::new(device).map_err(|_| "Invalid microphone identifier")?;
            #[cfg(windows)]
            if connection.is_none() {
                return Err("dictation.error.model_connection_required".into());
            }
            #[cfg(target_os = "macos")]
            let model_connection = connection.is_some();
            if let Some(connection) = connection {
                let (owner, source) = this.with(|r| (r.owner.clone(), r.source.clone()));
                let client =
                    execute(owner.clone(), async move { source.resolve(&owner).await }).await?;
                this.with(|r| {
                    r.model
                        .set((client, connection))
                        .map_err(|_| "Already recording")
                })?;
            }
            #[cfg(windows)]
            {
                let _ = quick_launcher;
                let ready = this.with(|r| {
                    if r.cancelled.is_cancelled() {
                        return Err("Dictation cancelled".into());
                    }
                    r.capture.start(device)
                })?;
                if let Err(e) = ready.await.unwrap_or_else(|e| Err(e.to_string())) {
                    this.with(|r| r.capture.cancel());
                    return Err(e);
                }
                this.with(|r| {
                    if r.cancelled.is_cancelled() {
                        return Ok(false);
                    }
                    r.key
                        .set("model".into())
                        .map_err(|_| "dictation.error.already_active")?;
                    Ok(true)
                })
            }
            #[cfg(target_os = "macos")]
            {
                let (tx, rx) = oneshot::channel::<Capture>();
                this.with(|recording| {
                    if recording.cancelled.is_cancelled() {
                        return Err("Dictation cancelled".to_string());
                    }
                    // The native callback owns tx until the permission or recording request resolves.
                    unsafe {
                        maka_record_message(
                            recording.path.as_ptr(),
                            device.as_ptr(),
                            model_connection,
                            quick_launcher.unwrap_or(false),
                            Box::into_raw(Box::new(tx)).cast(),
                            captured,
                        )
                    };
                    Ok(())
                })?;
                let key = rx.await.map_err(|e| e.to_string())??;
                this.with(|recording| {
                    let Some(key) = key else { return Ok(false) };
                    if recording.cancelled.is_cancelled() {
                        return Ok(false);
                    }
                    recording
                        .key
                        .set(key)
                        .map_err(|_| "Already recording".to_string())?;
                    Ok(true)
                })
            }
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = (this, connection, quick_launcher);
            Err("dictation.error.macos_required".into())
        }
    }

    pub async fn level(this: Instance<Self>) -> Result<f64, String> {
        #[cfg(target_os = "macos")]
        {
            let (tx, rx) = oneshot::channel::<f64>();
            this.with(|r| unsafe {
                maka_record_sample(r.path.as_ptr(), Box::into_raw(Box::new(tx)).cast(), sampled)
            });
            rx.await.map_err(|e| e.to_string())
        }
        #[cfg(windows)]
        {
            this.with(|r| r.capture.level())
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = this;
            Ok(-1.0)
        }
    }

    pub fn cancel(&self) {
        cancel_recording(
            &self.recorded,
            &self.cancelled,
            &self.directory.path().join("speech.wav"),
            || self.stop(),
        );
    }

    pub async fn finish(this: Instance<Self>) -> Result<String, String> {
        let (owner, directory, key, model, recorded, cancelled, path) = this.with(|r| {
            (
                r.owner.clone(),
                r.directory.clone(),
                r.key.get().cloned(),
                r.model.get().cloned(),
                r.recorded.clone(),
                r.cancelled.clone(),
                #[cfg(target_os = "macos")]
                r.path.clone(),
                #[cfg(windows)]
                r.capture.clone(),
                #[cfg(not(any(target_os = "macos", windows)))]
                (),
            )
        });
        let key = key.ok_or("Recording has not started")?;
        execute(owner, async move {
            let wav_path = directory.path().join("speech.wav");
            #[cfg(windows)]
            let (destination, stop_cancelled) = (wav_path.clone(), cancelled.clone());
            finish_audio(
                &wav_path,
                &recorded,
                &cancelled,
                || async move {
                    #[cfg(target_os = "macos")]
                    {
                        // Wait until the input queue has stopped and the WAV is finalized.
                        let (tx, rx) = oneshot::channel::<f64>();
                        unsafe {
                            maka_record_stop(
                                path.as_ptr(),
                                Box::into_raw(Box::new(tx)).cast(),
                                Some(sampled),
                            )
                        };
                        Ok(rx.await.map_err(|e| e.to_string())? >= 0.0)
                    }
                    #[cfg(windows)]
                    {
                        tokio::task::spawn_blocking(move || {
                            let result = path.finish(&destination);
                            // Cancellation can race WAV publication after the async waiter exits.
                            if stop_cancelled.is_cancelled() {
                                let _ = std::fs::remove_file(&destination);
                            }
                            result
                        })
                        .await
                        .map_err(|e| e.to_string())?
                    }
                    #[cfg(not(any(target_os = "macos", windows)))]
                    {
                        let () = path;
                        Ok(true)
                    }
                },
                |wav| async move {
                    if let Some((client, connection)) = model {
                        let payload = tokio::task::spawn_blocking(move || {
                            let encoded = STANDARD.encode(wav);
                            if connection
                                .get("localNative")
                                .and_then(serde_json::Value::as_bool)
                                == Some(true)
                            {
                                let mut obj = serde_json::json!({
                                    "localNative": true,
                                    "audio": encoded,
                                });
                                if let Some(model_id) = connection
                                    .get("modelId")
                                    .and_then(serde_json::Value::as_str)
                                    .filter(|s| !s.trim().is_empty())
                                {
                                    obj["model"] = serde_json::Value::String(model_id.to_owned());
                                }
                                obj
                            } else {
                                serde_json::json!({
                                    "connection": connection,
                                    "audio": encoded,
                                })
                            }
                        })
                        .await
                        .map_err(|err| format!("Dictation payload encoding failed: {err}"))?;
                        let result = client
                            .query("settings", "transcribeDictation", payload)
                            .await
                            .map_err(|e| e.to_string())?;
                        result
                            .as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| "Missing transcript".into())
                    } else {
                        transcribe(wav, &key).await
                    }
                },
            )
            .await
        })
        .await
    }
}

async fn transcribe(wav: Vec<u8>, key: &str) -> Result<String, String> {
    use reqwest::{
        Client,
        multipart::{Form, Part},
        redirect::Policy,
    };
    let file = Part::bytes(wav)
        .file_name("speech.wav")
        .mime_str("audio/wav")
        .map_err(|e| e.to_string())?;
    let response = Client::builder()
        .timeout(Duration::from_secs(90))
        .redirect(Policy::none())
        .build()
        .map_err(|e| e.to_string())?
        .post("https://api.deepseek.com/v1/tools/asr")
        .bearer_auth(key)
        .multipart(Form::new().part("file", file))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?;
    #[derive(serde::Deserialize)]
    struct Transcript {
        text: String,
    }
    let result: Transcript =
        serde_json::from_slice(&response.bytes().await.map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    Ok(result.text)
}
