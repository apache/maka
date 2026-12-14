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

use std::{
    io::{self, Write},
    sync::mpsc,
    thread,
    time::Instant,
};

enum Request {
    Frame(Vec<Vec<u8>>, mpsc::SyncSender<io::Result<Instant>>),
    Close(Vec<u8>, mpsc::SyncSender<io::Result<()>>),
}

/// The only stdout owner. A receipt covers the original bytes and flush;
/// abandoning observation never replaces a partially written ANSI frame.
/// Frame receipts wake the creating driver thread; moving Output does not
/// change that wake target.
pub(super) struct Output {
    send: mpsc::SyncSender<Request>,
    pending: Option<mpsc::Receiver<io::Result<Instant>>>,
    flushed: Option<Instant>,
}

impl Output {
    pub fn new(mut writer: impl Write + Send + 'static) -> io::Result<Self> {
        // One frame plus one final cleanup, including before the worker has
        // picked up that frame. submit itself enforces a single frame.
        let (send, receive) = mpsc::sync_channel(2);
        let driver = thread::current();
        thread::Builder::new()
            .name("maka-nsh-output".into())
            .spawn(move || {
                while let Ok(request) = receive.recv() {
                    match request {
                        Request::Frame(parts, receipt) => {
                            let result = parts
                                .iter()
                                .try_for_each(|bytes| writer.write_all(bytes))
                                .and_then(|()| writer.flush());
                            let failed = result.is_err();
                            let result = result.map(|()| Instant::now());
                            let _ = receipt.send(result);
                            driver.unpark();
                            if failed {
                                break;
                            }
                        }
                        Request::Close(bytes, receipt) => {
                            let _ =
                                receipt.send(writer.write_all(&bytes).and_then(|_| writer.flush()));
                            break;
                        }
                    }
                }
            })?;
        Ok(Self {
            send,
            pending: None,
            flushed: None,
        })
    }

    /// All owned parts share one write-and-flush receipt. A final cursor
    /// sequence can follow an encoded image without reallocating its payload.
    pub fn submit(&mut self, parts: impl IntoIterator<Item = Vec<u8>>) -> Result<(), String> {
        if self.pending.is_some() {
            return Err("terminal frame still in flight".into());
        }
        let (send, receive) = mpsc::sync_channel(1);
        self.send
            .try_send(Request::Frame(parts.into_iter().collect(), send))
            .map_err(|error| error.to_string())?;
        self.pending = Some(receive);
        Ok(())
    }

    pub fn poll(&mut self) -> Result<bool, String> {
        let Some(receive) = &self.pending else {
            return Ok(true);
        };
        match receive.try_recv() {
            Ok(result) => {
                self.pending = None;
                result
                    .map(|flushed| {
                        self.flushed = Some(flushed);
                        true
                    })
                    .map_err(|error| error.to_string())
            }
            Err(mpsc::TryRecvError::Empty) => Ok(false),
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("terminal output worker stopped before flush".into())
            }
        }
    }

    /// Actual writer flush time, rather than the time the driver polled its receipt.
    pub fn take_flushed(&mut self) -> Option<Instant> {
        self.flushed.take()
    }

    /// Queue restoration behind the current frame, without joining a writer
    /// that the terminal may have blocked indefinitely.
    pub fn close(self, cleanup: Vec<u8>) -> Result<mpsc::Receiver<io::Result<()>>, String> {
        let (send, receive) = mpsc::sync_channel(1);
        self.send
            .try_send(Request::Close(cleanup, send))
            .map_err(|error| error.to_string())?;
        Ok(receive)
    }
}

#[derive(Default)]
pub(super) struct FrameWriter(pub Vec<u8>);

pub(super) fn osc52(text: &str, tmux: bool) -> String {
    use base64::Engine as _;
    let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    if tmux {
        format!("\x1bPtmux;\x1b\x1b]52;c;{encoded}\x1b\x1b\\\x1b\\")
    } else {
        format!("\x1b]52;c;{encoded}\x1b\\")
    }
}

impl Write for FrameWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .len()
            .checked_add(bytes.len())
            .ok_or_else(|| io::Error::other("terminal output length overflow"))?;
        self.0.try_reserve(bytes.len()).map_err(io::Error::other)?;
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
