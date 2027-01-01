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

use super::Microphone;
use std::{
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};
use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Foundation::{
            CloseHandle, E_ACCESSDENIED, E_NOINTERFACE, ERROR_NOT_FOUND, HANDLE, WAIT_OBJECT_0,
        },
        Media::{Audio::*, KernelStreaming::AUDIO_EFFECT_TYPE_ACOUSTIC_ECHO_CANCELLATION},
        System::{
            Com::{
                StructuredStorage::{PropVariantClear, PropVariantToStringAlloc},
                *,
            },
            Threading::*,
        },
    },
    core::{Error, HSTRING, PWSTR},
};

fn problem(e: Error) -> String {
    format!("WASAPI: {e}")
}

fn mic_problem(e: Error, selected: bool) -> String {
    match e.code() {
        E_ACCESSDENIED => "dictation.error.microphone_permission_denied".into(),
        code if code == ERROR_NOT_FOUND.to_hresult() || code == AUDCLNT_E_DEVICE_INVALIDATED => {
            if selected {
                "dictation.error.selected_microphone_unavailable".into()
            } else {
                "dictation.error.no_microphone".into()
            }
        }
        AUDCLNT_E_DEVICE_IN_USE => "dictation.error.microphone_in_use".into(),
        _ => problem(e),
    }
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
fn endpoint_info(device: IMMDevice) -> windows::core::Result<Microphone> {
    // SAFETY: the COM property store owns the variant until PropVariantClear.
    unsafe {
        let id = take_string(device.GetId()?);
        let props = device.OpenPropertyStore(STGM_READ)?;
        let mut name = props.GetValue(&PKEY_Device_FriendlyName)?;
        let value = PropVariantToStringAlloc(&name);
        PropVariantClear(&mut name)?;
        Ok(Microphone {
            id,
            name: take_string(value?),
        })
    }
}

pub fn default_input(duplex: bool) -> Result<String, String> {
    thread::spawn(move || {
        let _com = Apartment::enter()?;
        let e = enumerator().map_err(problem)?;
        let role = if duplex { eCommunications } else { eConsole };
        // SAFETY: GetId returns an owned COM task allocation in this apartment.
        unsafe {
            let endpoint = e
                .GetDefaultAudioEndpoint(eCapture, role)
                .map_err(|e| mic_problem(e, false))?;
            Ok(take_string(endpoint.GetId().map_err(problem)?))
        }
    })
    .join()
    .map_err(|_| "WASAPI input lookup panicked")?
}

pub fn microphones() -> Result<Vec<Microphone>, String> {
    thread::spawn(|| {
        let _com = Apartment::enter()?;
        let e = enumerator().map_err(problem)?;
        // SAFETY: apartment and collection remain live through the synchronous enumeration.
        unsafe {
            let devices = e
                .EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)
                .map_err(problem)?;
            (0..devices.GetCount().map_err(problem)?)
                .map(|i| devices.Item(i).and_then(endpoint_info).map_err(problem))
                .collect()
        }
    })
    .join()
    .map_err(|_| "WASAPI enumeration panicked")?
}

pub struct Wake(HANDLE);
// SAFETY: Win32 events support concurrent signal/wait until the last owner closes them.
unsafe impl Send for Wake {}
unsafe impl Sync for Wake {}
impl Wake {
    pub fn new() -> Result<Self, String> {
        // SAFETY: unnamed auto-reset event with process-local lifetime.
        unsafe {
            CreateEventW(None, false, false, None)
                .map(Self)
                .map_err(problem)
        }
    }
    pub fn signal(&self) {
        // SAFETY: a borrow keeps the event handle live.
        unsafe {
            SetEvent(self.0).expect("valid audio event");
        }
    }
    pub fn wait(&self) -> Result<(), String> {
        // SAFETY: owned event cannot be closed during this wait.
        if unsafe { WaitForSingleObject(self.0, INFINITE) } == WAIT_OBJECT_0 {
            Ok(())
        } else {
            Err(problem(Error::from_thread()))
        }
    }
}
impl Drop for Wake {
    fn drop(&mut self) {
        // SAFETY: sole owner of the handle returned by CreateEventW.
        unsafe {
            CloseHandle(self.0).expect("valid audio event");
        }
    }
}

pub struct Device {
    pub(super) failed: Arc<AtomicBool>,
    stop: Arc<Wake>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Device {
    pub fn open(routes: &super::Routes) -> Result<Self, String> {
        let id = routes.microphone.clone();
        let play = !routes.outputs.is_empty();
        let stop = Arc::new(Wake::new()?);
        let quit = stop.clone();
        let failed = Arc::new(AtomicBool::new(false));
        let worker_failed = failed.clone();
        let (ready, started) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut ready = Some(ready);
            let result = run(id.as_deref(), play, &quit, &mut ready);
            if let Err(error) = result {
                if let Some(ready) = ready {
                    let _ = ready.send(Err(error));
                } else {
                    worker_failed.store(true, Ordering::Release);
                    super::device_failed();
                    log::error!("{error}");
                }
            }
        });
        started.recv().map_err(|e| e.to_string())??;
        Ok(Self {
            failed,
            stop,
            worker: Some(worker),
        })
    }
}
impl Drop for Device {
    fn drop(&mut self) {
        self.stop.signal();
        self.worker.take().unwrap().join().expect("WASAPI worker");
    }
}

fn client(device: &IMMDevice, wake: &Wake) -> windows::core::Result<IAudioClient2> {
    let props = AudioClientProperties {
        cbSize: size_of::<AudioClientProperties>() as u32,
        eCategory: AudioCategory_Communications,
        ..Default::default()
    };
    let format = WAVEFORMATEX {
        wFormatTag: windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT as u16,
        nChannels: 1,
        nSamplesPerSec: 48000,
        nAvgBytesPerSec: 192000,
        nBlockAlign: 4,
        wBitsPerSample: 32,
        cbSize: 0,
    };
    // SAFETY: shared-mode format conversion is done by the engine. Duration zero requests
    // the minimum shared-mode buffer, with the event alive for the entire stream.
    unsafe {
        let client: IAudioClient2 = device.Activate(CLSCTX_ALL, None)?;
        client.SetClientProperties(&props)?;
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            0,
            0,
            &format,
            None,
        )?;
        client.SetEventHandle(wake.0)?;
        Ok(client)
    }
}

fn enable_aec(input: &IAudioClient2, output: &IMMDevice) -> windows::core::Result<()> {
    // SAFETY: GetAudioEffects and GetId allocate with the COM task allocator.
    unsafe {
        let manager: IAudioEffectsManager = input.GetService()?;
        let (mut list, mut count) = (ptr::null_mut(), 0);
        manager.GetAudioEffects(&mut list, &mut count)?;
        let aec = (0..count)
            .map(|i| *list.add(i as usize))
            .find(|e| e.id == AUDIO_EFFECT_TYPE_ACOUSTIC_ECHO_CANCELLATION);
        CoTaskMemFree(Some(list.cast()));
        let Some(aec) = aec else {
            log::warn!("No AEC effect on this endpoint, using WASAPI communications processing");
            return Ok(());
        };
        if aec.state != AUDIO_EFFECT_STATE_ON {
            manager.SetAudioEffectState(aec.id, AUDIO_EFFECT_STATE_ON)?;
        }
        let control: IAcousticEchoCancellationControl = input.GetService()?;
        let id = output.GetId()?;
        let result = control.SetEchoCancellationRenderEndpoint(id);
        CoTaskMemFree(Some(id.0.cast()));
        result
    }
}

struct Output {
    endpoint: IMMDevice,
    client: IAudioClient2,
    writer: IAudioRenderClient,
    clock: IAudioClock,
    frequency: u64,
    capacity: u32,
    submitted: u64,
}

impl Output {
    fn open(e: &IMMDeviceEnumerator, event: &Wake) -> windows::core::Result<Self> {
        // SAFETY: the worker owns all COM interfaces through shutdown.
        unsafe {
            let endpoint = e.GetDefaultAudioEndpoint(eRender, eCommunications)?;
            let client = client(&endpoint, event)?;
            let writer = client.GetService()?;
            let clock: IAudioClock = client.GetService()?;
            let frequency = clock.GetFrequency()?;
            let capacity = client.GetBufferSize()?;
            Ok(Self {
                endpoint,
                client,
                writer,
                clock,
                frequency,
                capacity,
                submitted: 0,
            })
        }
    }

    fn start(&mut self) -> windows::core::Result<()> {
        // SAFETY: WASAPI requires priming before the first render event.
        unsafe {
            self.writer.GetBuffer(self.capacity)?;
            self.writer
                .ReleaseBuffer(self.capacity, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
            self.submitted = u64::from(self.capacity);
            self.client.Start()
        }
    }

    fn write(&mut self) -> windows::core::Result<()> {
        // SAFETY: successful GetBuffer lends exactly these mono frames until ReleaseBuffer.
        unsafe {
            let padding = self.client.GetCurrentPadding()?;
            let frames = self.capacity - padding;
            if frames == 0 {
                return Ok(());
            }
            // GetStreamLatency is a maximum. The device clock already accounts for
            // queued audio, including the silent buffer submitted before Start.
            let mut position = 0;
            self.clock.GetPosition(&mut position, None)?;
            let played = (u128::from(position) * super::DEVICE_RATE as u128
                / u128::from(self.frequency)) as u64;
            let first = self.submitted.max(played + u64::from(padding));
            let data = self.writer.GetBuffer(frames)?;
            super::render(
                std::slice::from_raw_parts_mut(data.cast(), frames as usize),
                (first - played) as usize,
                || self.writer.ReleaseBuffer(frames, 0),
            )?;
            self.submitted = first + u64::from(frames);
            Ok(())
        }
    }
}

fn run(
    id: Option<&str>,
    play: bool,
    quit: &Wake,
    ready: &mut Option<mpsc::Sender<Result<(), String>>>,
) -> Result<(), String> {
    let _com = Apartment::enter()?;
    let e = enumerator().map_err(problem)?;
    let playback = Wake::new()?;
    let capture = Wake::new()?;
    // SAFETY: clients, service interfaces and event handles stay on this MTA thread.
    // Successful GetBuffer borrows exactly the reported mono frames until ReleaseBuffer.
    unsafe {
        let mut output = play
            .then(|| Output::open(&e, &playback))
            .transpose()
            .map_err(problem)?;
        let mic = if let Some(id) = id {
            if id.contains('\0') {
                return Err("Invalid WASAPI endpoint identifier".into());
            }
            let endpoint = e
                .GetDevice(&HSTRING::from(id))
                .map_err(|e| mic_problem(e, true))?;
            let input = client(&endpoint, &capture).map_err(|e| mic_problem(e, true))?;
            if let Some(output) = &output
                && let Err(error) = enable_aec(&input, &output.endpoint)
            {
                if error.code() != E_NOINTERFACE {
                    return Err(problem(error));
                }
                log::warn!(
                    "AEC control unavailable, using WASAPI communications processing: {error}"
                );
            }
            let reader: IAudioCaptureClient = input.GetService().map_err(problem)?;
            input.Start().map_err(|e| mic_problem(e, true))?;
            Some((input, reader))
        } else {
            None
        };
        if let Some(output) = &mut output {
            output.start().map_err(problem)?;
        }
        ready
            .take()
            .unwrap()
            .send(Ok(()))
            .map_err(|e| e.to_string())?;
        let events = [quit.0, playback.0, capture.0];
        loop {
            match WaitForMultipleObjects(&events, false, INFINITE).0 {
                0 => break,
                1 => output.as_mut().unwrap().write().map_err(problem)?,
                2 => {
                    let (_, reader) = mic.as_ref().unwrap();
                    while reader.GetNextPacketSize().map_err(problem)? != 0 {
                        let (mut data, mut frames, mut flags) = (ptr::null_mut(), 0, 0);
                        reader
                            .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                            .map_err(problem)?;
                        if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                            let silence = [0.; 960];
                            let mut left = frames as usize;
                            while left > 0 {
                                let n = left.min(silence.len());
                                super::capture(&silence[..n]);
                                left -= n;
                            }
                        } else if frames != 0 {
                            super::capture(std::slice::from_raw_parts(
                                data.cast(),
                                frames as usize,
                            ));
                        }
                        reader.ReleaseBuffer(frames).map_err(problem)?;
                    }
                }
                _ => return Err(problem(Error::from_thread())),
            }
        }
        if let Some((input, _)) = mic {
            input.Stop().map_err(problem)?;
        }
        if let Some(output) = output {
            output.client.Stop().map_err(problem)?;
        }
    }
    Ok(())
}
