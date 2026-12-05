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

use super::pcm::{Pcm, Sample};
use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};
use tokio::sync::oneshot;
use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Foundation::{E_ACCESSDENIED, E_INVALIDARG, ERROR_NOT_FOUND},
        Media::{
            Audio::*,
            KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE},
            Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT},
        },
        System::Com::{
            StructuredStorage::{PropVariantClear, PropVariantToStringAlloc},
            *,
        },
    },
    core::{Error, HSTRING, Interface, PWSTR},
};

const FAILED: &str = "dictation.error.microphone_start_failed";
const MISSING: &str = "dictation.error.selected_microphone_unavailable";
const BUSY: &str = "dictation.error.already_active";

fn problem(e: Error) -> String {
    endpoint_problem(e, false)
}

fn endpoint_problem(e: Error, selected: bool) -> String {
    match e.code() {
        E_ACCESSDENIED => "dictation.error.microphone_permission_denied",
        code if code == ERROR_NOT_FOUND.to_hresult()
            || matches!(
                code,
                AUDCLNT_E_DEVICE_INVALIDATED | AUDCLNT_E_RESOURCES_INVALIDATED
            ) =>
        {
            if selected {
                MISSING
            } else {
                "dictation.error.no_microphone"
            }
        }
        AUDCLNT_E_DEVICE_IN_USE => "dictation.error.microphone_in_use",
        _ => FAILED,
    }
    .into()
}

struct Apartment;
impl Apartment {
    fn enter() -> Result<Self, String> {
        // Called only on a newly spawned thread. S_FALSE also needs CoUninitialize.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED)
                .ok()
                .map_err(problem)?;
        }
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}
// Both GetId and PropVariantToStringAlloc transfer a terminated COM task allocation.
unsafe fn take_string(ptr: PWSTR) -> String {
    unsafe {
        let s = String::from_utf16_lossy(ptr.as_wide());
        CoTaskMemFree(Some(ptr.0.cast()));
        s
    }
}
fn endpoint_info(device: IMMDevice) -> windows::core::Result<Option<serde_json::Value>> {
    unsafe {
        let id = take_string(device.GetId()?);
        let props = device.OpenPropertyStore(STGM_READ)?;
        let mut name = props.GetValue(&PKEY_Device_FriendlyName)?;
        let value = PropVariantToStringAlloc(&name);
        let _ = PropVariantClear(&mut name);
        let name = take_string(value?);
        Ok((!id.is_empty() && !name.is_empty()).then(|| serde_json::json!({"id":id, "name":name})))
    }
}
pub(super) fn microphones() -> Vec<serde_json::Value> {
    // The caller can be in a single-threaded UI apartment.
    thread::spawn(|| -> Result<_, String> {
        let _com = Apartment::enter()?;
        let e = enumerator().map_err(problem)?;
        unsafe {
            let devices = e
                .EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)
                .map_err(problem)?;
            Ok((0..devices.GetCount().map_err(problem)?)
                .filter_map(|i| devices.Item(i).and_then(endpoint_info).ok().flatten())
                .collect())
        }
    })
    .join()
    .ok()
    .and_then(Result::ok)
    .unwrap_or_default()
}

struct Stream {
    selected: bool,
    capture: IAudioCaptureClient,
    client: IAudioClient,
    pcm: Pcm,
    stride: usize,
}
impl Stream {
    fn open(id: &str) -> Result<Self, String> {
        let selected = !id.is_empty();
        let problem = |e| endpoint_problem(e, selected);
        let e = enumerator().map_err(problem)?;
        unsafe {
            if id.contains('\0') {
                return Err(MISSING.into());
            }
            let device = if id.is_empty() {
                e.GetDefaultAudioEndpoint(eCapture, eConsole)
                    .map_err(problem)?
            } else {
                let device = e.GetDevice(&HSTRING::from(id)).map_err(|e| {
                    if e.code() == E_INVALIDARG {
                        MISSING.into()
                    } else {
                        endpoint_problem(e, true)
                    }
                })?;
                if device.GetState().map_err(|e| endpoint_problem(e, true))? != DEVICE_STATE_ACTIVE
                    || device
                        .cast::<IMMEndpoint>()
                        .and_then(|ep| ep.GetDataFlow())
                        .map_err(|e| endpoint_problem(e, true))?
                        != eCapture
                {
                    return Err(MISSING.into());
                }
                device
            };
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None).map_err(problem)?;
            // GetMixFormat owns the entire WAVEFORMATEX(TENSIBLE) allocation; keep
            // the extension alive through Initialize and free it on every exit.
            let format = client.GetMixFormat().map_err(problem)?;
            let info = (|| {
                let f = *format;
                let (tag, bits) = (f.wFormatTag as u32, f.wBitsPerSample);
                let tag = if tag == WAVE_FORMAT_EXTENSIBLE && f.cbSize >= 22 {
                    let guid = (*format.cast::<WAVEFORMATEXTENSIBLE>()).SubFormat;
                    if guid == KSDATAFORMAT_SUBTYPE_PCM {
                        WAVE_FORMAT_PCM
                    } else if guid == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
                        WAVE_FORMAT_IEEE_FLOAT
                    } else {
                        return Err(FAILED.to_owned());
                    }
                } else {
                    tag
                };
                let sample = match (tag, bits) {
                    (WAVE_FORMAT_PCM, 16) => Sample::Pcm16,
                    (WAVE_FORMAT_PCM, 24) => Sample::Pcm24,
                    (WAVE_FORMAT_PCM, 32) => Sample::Pcm32,
                    (WAVE_FORMAT_IEEE_FLOAT, 32) => Sample::Float32,
                    _ => return Err(FAILED.to_owned()),
                };
                let stride = usize::from(f.nChannels) * sample.width();
                if stride == 0 || stride != usize::from(f.nBlockAlign) || f.nSamplesPerSec == 0 {
                    return Err(FAILED.to_owned());
                }
                client
                    .Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 1_000_000, 0, format, None)
                    .map_err(problem)?;
                Ok((
                    Pcm::new(sample, usize::from(f.nChannels), f.nSamplesPerSec),
                    stride,
                ))
            })();
            CoTaskMemFree(Some(format.cast()));
            let (pcm, stride) = info?;
            let capture = client.GetService().map_err(problem)?;
            client.Start().map_err(problem)?;
            Ok(Self {
                selected,
                capture,
                client,
                pcm,
                stride,
            })
        }
    }
    fn packet(&mut self) -> Result<Option<f64>, String> {
        let selected = self.selected;
        let problem = |e| endpoint_problem(e, selected);
        unsafe {
            if self.capture.GetNextPacketSize().map_err(problem)? == 0 {
                return Ok(None);
            }
            let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
            self.capture
                .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                .map_err(problem)?;
            consume_packet(&mut self.pcm, data, frames, flags, self.stride, || {
                self.capture.ReleaseBuffer(frames).map_err(problem)
            })
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}

// Release exactly once, including early returns and unwinding in the PCM converter.
struct PacketGuard<F: FnOnce() -> Result<(), String>>(Option<F>);
impl<F: FnOnce() -> Result<(), String>> Drop for PacketGuard<F> {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            let _ = release();
        }
    }
}

// SAFETY: non-null, non-silent data points to frames * stride bytes until release.
unsafe fn consume_packet(
    pcm: &mut Pcm,
    data: *const u8,
    frames: u32,
    flags: u32,
    stride: usize,
    release: impl FnOnce() -> Result<(), String>,
) -> Result<Option<f64>, String> {
    if frames == 0 {
        return Ok(None);
    } // AUDCLNT_S_BUFFER_EMPTY: nothing acquired.
    let mut guard = PacketGuard(Some(release));
    let bytes = if data.is_null() || flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
        None
    } else {
        let len = (frames as usize)
            .checked_mul(stride)
            .filter(|n| *n <= isize::MAX as usize)
            .ok_or(FAILED)?;
        Some(unsafe { std::slice::from_raw_parts(data, len) })
    };
    let level = pcm.packet(frames as usize, bytes);
    guard.0.take().unwrap()()?;
    Ok(Some(level))
}

struct Worker {
    _lease: Arc<Lease>,
    stop: mpsc::Sender<()>,
    join: thread::JoinHandle<Result<Option<Vec<u8>>, String>>,
}
#[derive(Default)]
pub(super) struct Recorder {
    worker: Mutex<Option<Worker>>,
    level: Arc<Mutex<ResultLevel>>,
}
#[derive(Default)]
struct ResultLevel {
    value: f64,
    error: Option<String>,
}
static ACTIVE: AtomicBool = AtomicBool::new(false);
struct Lease(&'static AtomicBool);
impl Drop for Lease {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Recorder {
    pub(super) fn start(
        &self,
        id: String,
    ) -> Result<oneshot::Receiver<Result<(), String>>, String> {
        let mut slot = self.worker.lock().unwrap();
        if slot.is_some() || ACTIVE.swap(true, Ordering::AcqRel) {
            return Err(BUSY.into());
        }
        let lease = Arc::new(Lease(&ACTIVE));
        let capture_lease = lease.clone();
        *self.level.lock().unwrap() = ResultLevel::default();
        let level = self.level.clone();
        let (stop, rx) = mpsc::channel();
        let (ready, started) = oneshot::channel();
        let join = thread::Builder::new()
            .name("dictation-capture".into())
            .spawn(move || {
                let _lease = capture_lease;
                let result = (|| {
                    let opened = Apartment::enter()
                        .and_then(|com| Stream::open(&id).map(|stream| (com, stream)));
                    let (_com, mut stream) = match opened {
                        Ok(pair) => pair,
                        Err(e) => {
                            let _ = ready.send(Err(e.clone()));
                            return Err(e);
                        }
                    };
                    if ready.send(Ok(())).is_err() {
                        return Ok(None);
                    }
                    loop {
                        if rx.try_recv().is_ok() || stream.pcm.full() {
                            break;
                        }
                        if let Some(value) = stream.packet()? {
                            level.lock().unwrap().value = value;
                        } else if !matches!(
                            rx.recv_timeout(Duration::from_millis(5)),
                            Err(mpsc::RecvTimeoutError::Timeout)
                        ) {
                            break;
                        }
                    }
                    let stopped = unsafe { stream.client.Stop() };
                    let wav = stream.pcm.wav();
                    if let Err(e) = stopped {
                        if wav.is_none() || e.code() != AUDCLNT_E_DEVICE_INVALIDATED {
                            return Err(endpoint_problem(e, stream.selected));
                        }
                    }
                    Ok(wav)
                })();
                let mut meter = level.lock().unwrap();
                meter.value = -1.0; // UI's paused sentinel at the duration limit.
                meter.error = result.as_ref().err().cloned();
                result
            })
            .map_err(|e| e.to_string())?;
        *slot = Some(Worker {
            stop,
            join,
            _lease: lease,
        });
        Ok(started)
    }
    pub(super) fn level(&self) -> Result<f64, String> {
        let meter = self.level.lock().unwrap();
        meter.error.clone().map_or(Ok(meter.value), Err)
    }
    fn take_worker(&self) -> Option<Worker> {
        let worker = self.worker.lock().unwrap().take()?;
        let _ = worker.stop.send(());
        Some(worker)
    }
    pub(super) fn cancel(&self) {
        // Dropping the handle detaches; the capture thread owns a lease through COM teardown.
        drop(self.take_worker());
    }
    pub(super) fn finish(&self, path: &Path) -> Result<bool, String> {
        let Some(worker) = self.take_worker() else {
            return Ok(false);
        };
        let audio = worker.join.join().map_err(|_| FAILED)?;
        *self.level.lock().unwrap() = ResultLevel::default();
        if let Some(wav) = audio? {
            std::fs::write(path, wav).map_err(|e| e.to_string())?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}
impl Drop for Recorder {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_endpoint_fails_before_ready_and_never_saves_audio() {
        let recorder = Recorder::default();
        let ready = recorder.start("{not-an-endpoint}".into()).unwrap();
        assert!(recorder.start(String::new()).is_err());
        assert_eq!(ready.blocking_recv().unwrap(), Err(MISSING.into()));
        assert!(matches!(Recorder::default().start(String::new()), Err(e) if e == BUSY));
        assert!(recorder.finish(Path::new("unused")).is_err());
        assert!(!recorder.finish(Path::new("unused")).unwrap());
        assert_eq!(recorder.level().unwrap(), 0.0);
    }
    #[test]
    fn empty_null_and_oversized_packets_pair_only_acquired_buffers() {
        let mut pcm = Pcm::new(Sample::Pcm16, 1, 16000);
        let mut releases = 0;
        for (frames, data, stride, expected) in [
            (0, std::ptr::null(), 2, Ok(None)),
            (1, std::ptr::null(), 2, Ok(Some(0.0))),
            (2, std::ptr::dangling(), usize::MAX, Err(FAILED.to_string())),
        ] {
            assert_eq!(
                unsafe {
                    consume_packet(&mut pcm, data, frames, 0, stride, || {
                        releases += 1;
                        Ok(())
                    })
                },
                expected
            );
        }
        assert_eq!(releases, 2);
        assert_eq!(pcm.wav().unwrap()[44..], [0, 0]);
    }
    #[test]
    fn maps_missing_privacy_and_busy_separately() {
        let missing = || Error::from_hresult(ERROR_NOT_FOUND.to_hresult());
        assert_eq!(endpoint_problem(missing(), true), MISSING);
        assert_eq!(
            endpoint_problem(missing(), false),
            "dictation.error.no_microphone"
        );
        assert_eq!(
            problem(Error::from_hresult(E_ACCESSDENIED)),
            "dictation.error.microphone_permission_denied"
        );
        assert_eq!(
            problem(Error::from_hresult(AUDCLNT_E_DEVICE_IN_USE)),
            "dictation.error.microphone_in_use"
        );
    }
    #[test]
    fn invalidated_endpoints_respect_selection() {
        for code in [
            AUDCLNT_E_DEVICE_INVALIDATED,
            AUDCLNT_E_RESOURCES_INVALIDATED,
        ] {
            assert_eq!(endpoint_problem(Error::from_hresult(code), true), MISSING);
            assert_eq!(
                endpoint_problem(Error::from_hresult(code), false),
                "dictation.error.no_microphone"
            );
        }
    }
    static TEST_ACTIVE: AtomicBool = AtomicBool::new(false);
    fn simulated(release: mpsc::Receiver<()>) -> Recorder {
        assert!(!TEST_ACTIVE.swap(true, Ordering::AcqRel));
        let (stop, rx) = mpsc::channel();
        let lease = Arc::new(Lease(&TEST_ACTIVE));
        let capture_lease = lease.clone();
        let join = thread::spawn(move || {
            let _lease = capture_lease;
            rx.recv().unwrap();
            release.recv_timeout(Duration::from_secs(5)).unwrap();
            Ok(Some(vec![1, 2]))
        });
        Recorder {
            worker: Mutex::new(Some(Worker {
                stop,
                join,
                _lease: lease,
            })),
            level: Arc::default(),
        }
    }
    #[test]
    fn stop_publishes_once_and_drop_signals_without_waiting() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("speech.wav");
        let (release, rx) = mpsc::channel();
        release.send(()).unwrap();
        let recorder = simulated(rx);
        assert!(recorder.finish(&path).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), [1, 2]);
        assert!(!recorder.finish(&path).unwrap());
        let (release, rx) = mpsc::channel();
        drop(simulated(rx));
        assert!(TEST_ACTIVE.load(Ordering::Acquire));
        release.send(()).unwrap();
    }
}
