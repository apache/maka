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

use crate::bridge::wav::{Pcm, RATE, SECONDS};
use block2::RcBlock;
use dispatch2::DispatchQueue;
use nsh_extra::speech::{AudioSession, Observers};
use objc2::{
    msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Bool},
};
use objc2_av_foundation::{AVCaptureDevice, AVMediaTypeAudio};
use std::{
    cell::RefCell,
    ptr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const CAPTURE: &str = "audio-capture";

struct Input {
    _observers: Observers,
    engine: Retained<AnyObject>,
    input: Retained<AnyObject>,
    _session: AudioSession,
}

impl Drop for Input {
    fn drop(&mut self) {
        // SAFETY: only the main queue owns the engine and its single installed tap.
        unsafe {
            let _: () = msg_send![&self.engine, stop];
            let _: () = msg_send![&self.input, removeTapOnBus: 0usize];
        }
    }
}

type Buffer = Arc<Mutex<Pcm>>;
thread_local! {
    static INPUT: RefCell<Option<(Buffer, Input)>> = const { RefCell::new(None) };
}

// Only the owner of INPUT can release it. Cancelling the task drops the
// recording without requesting samples, even while opening the microphone.
struct Recording {
    finished: Option<oneshot::Sender<Buffer>>,
}

impl Recording {
    async fn finish(mut self) -> Result<Vec<u8>, &'static str> {
        let (send, closed) = oneshot::channel();
        self.finished = Some(send);
        drop(self);
        let pcm = closed.await.map_err(|_| CAPTURE)?;
        pcm.lock().expect("microphone samples").take()
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        let finished = self.finished.take();
        DispatchQueue::main().exec_async(move || {
            let (pcm, input) = INPUT.take().expect("active recording");
            drop(input);
            if let Some(send) = finished {
                let _ = send.send(pcm);
            }
        });
    }
}

fn open(
    interrupted: CancellationToken,
    full: CancellationToken,
) -> Result<Recording, &'static str> {
    if INPUT.with_borrow(Option::is_some) {
        return Err(CAPTURE);
    }
    let session = AudioSession::record().map_err(|_| CAPTURE)?;
    let class = AnyClass::get(c"AVAudioEngine").ok_or(CAPTURE)?;
    // SAFETY: AVAudioEngine on the main queue. The tap only reads the first
    // non-interleaved float channel within frameLength during delivery.
    unsafe {
        let engine: Retained<AnyObject> = msg_send![class, new];
        let change = interrupted.clone();
        let observers = session.observe(&engine, move || change.cancel());
        let input: Retained<AnyObject> = msg_send![&engine, inputNode];
        let format: Option<Retained<AnyObject>> = msg_send![&input, outputFormatForBus: 0usize];
        let format = format.ok_or(CAPTURE)?;
        let rate: f64 = msg_send![&format, sampleRate];
        let channels: u32 = msg_send![&format, channelCount];
        let interleaved: bool = msg_send![&format, isInterleaved];
        let common: usize = msg_send![&format, commonFormat];
        if !(RATE as f64..=192_000.).contains(&rate) || channels == 0 || common != 1 || interleaved
        {
            return Err(CAPTURE);
        }
        let pcm = Arc::new(Mutex::new(Pcm::new(rate as usize)));
        let buffer = pcm.clone();
        let tap = RcBlock::new(move |audio: *mut AnyObject, _: *mut AnyObject| {
            let Some(audio) = audio.as_ref() else {
                return interrupted.cancel();
            };
            let format: Retained<AnyObject> = msg_send![audio, format];
            let actual_rate: f64 = msg_send![&format, sampleRate];
            let interleaved: bool = msg_send![&format, isInterleaved];
            if actual_rate != rate || interleaved {
                return interrupted.cancel();
            }
            let data: *const *const f32 = msg_send![audio, floatChannelData];
            let frames: u32 = msg_send![audio, frameLength];
            let Some(channel) = data.as_ref() else {
                return interrupted.cancel();
            };
            if channel.is_null() {
                return interrupted.cancel();
            }
            let samples = std::slice::from_raw_parts(*channel, frames as usize);
            let Ok(mut pcm) = buffer.try_lock() else {
                return interrupted.cancel();
            };
            if !pcm.push(samples) {
                full.cancel();
            }
        });
        let _: () = msg_send![&input, installTapOnBus: 0usize, bufferSize: 1024u32, format: &*format, block: &*tap];
        let capture = Input {
            _observers: observers,
            engine,
            input,
            _session: session,
        };
        let mut error: *mut AnyObject = ptr::null_mut();
        let started: bool = msg_send![&capture.engine, startAndReturnError: &mut error];
        if !started {
            return Err(CAPTURE);
        }
        INPUT.set(Some((pcm, capture)));
        Ok(Recording { finished: None })
    }
}

pub(super) async fn record(
    started: oneshot::Sender<()>,
    stop: CancellationToken,
    abort: CancellationToken,
    retired: CancellationToken,
) -> Result<Vec<u8>, &'static str> {
    let (send, ready) = oneshot::channel();
    let interrupted = CancellationToken::new();
    let full = CancellationToken::new();
    let failure = interrupted.clone();
    let limit = full.clone();
    DispatchQueue::main().exec_async(move || {
        if send.is_closed() || abort.is_cancelled() || retired.is_cancelled() {
            return;
        }
        // SAFETY: immutable AVFoundation media type.
        let Some(media) = (unsafe { AVMediaTypeAudio }) else {
            let _ = send.send(Err(CAPTURE));
            return;
        };
        let pending = Mutex::new(Some((send, abort, retired, failure, limit)));
        let handler = RcBlock::new(move |allowed: Bool| {
            let Some((send, abort, retired, failure, limit)) =
                pending.lock().expect("microphone permission").take()
            else {
                return;
            };
            let allowed = allowed.as_bool();
            DispatchQueue::main().exec_async(move || {
                if send.is_closed() || abort.is_cancelled() || retired.is_cancelled() {
                    return;
                }
                let result = if allowed {
                    open(failure, limit)
                } else {
                    Err("not-allowed")
                };
                let _ = send.send(result);
            });
        });
        // SAFETY: the shell declares microphone usage and the copied block
        // transfers only Send values to the main queue.
        unsafe {
            AVCaptureDevice::requestAccessForMediaType_completionHandler(media, &handler);
        }
    });
    let recording = ready.await.map_err(|_| CAPTURE)??;
    started.send(()).map_err(|_| CAPTURE)?;
    tokio::select! {
        biased;
        _ = interrupted.cancelled() => Err(CAPTURE),
        result = async {
            // Once stop wins, capacity changes while the main queue removes the tap
            // must not discard the already bounded recording.
            tokio::select! {
                biased;
                _ = full.cancelled() => Err("limit"),
                _ = stop.cancelled() => recording.finish().await,
                _ = tokio::time::sleep(Duration::from_secs(SECONDS as u64)) => Err("limit"),
            }
        } => result,
    }
}
