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

use std::{collections::VecDeque, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::watch;
use tokio::time::{Instant, sleep};

pub(crate) const TAIL_BYTES: usize = 65_536;
const DRAIN: Duration = Duration::from_secs(2);
const IDLE_DRAIN: Duration = Duration::from_millis(200);

pub(crate) struct Tail {
    bytes: VecDeque<u8>,
    limit: usize,
    pub prefix_dropped: bool,
    pub reached_eof: bool,
}

impl Tail {
    fn push(&mut self, bytes: &[u8]) {
        let overflow = (self.bytes.len() + bytes.len()).saturating_sub(self.limit);
        if overflow > 0 {
            self.prefix_dropped = true;
            self.bytes.drain(..overflow.min(self.bytes.len()));
        }
        self.bytes
            .extend(&bytes[bytes.len().saturating_sub(self.limit)..]);
    }

    pub fn truncated(&self) -> bool {
        self.prefix_dropped || !self.reached_eof
    }

    pub fn text(&mut self) -> String {
        let mut start = 0;
        // A byte tail can begin inside a valid UTF-8 code point.
        if self.prefix_dropped {
            while start < self.bytes.len() && self.bytes[start] & 0xc0 == 0x80 {
                start += 1;
            }
        }
        let text = String::from_utf8_lossy(&self.bytes.make_contiguous()[start..]);
        // Invalid source bytes can expand to replacement characters.
        let mut start = text.len().saturating_sub(self.limit);
        while !text.is_char_boundary(start) {
            start += 1;
        }
        self.prefix_dropped |= start > 0;
        text[start..].to_owned()
    }
}

pub(crate) async fn capture(
    mut pipe: impl AsyncRead + Unpin,
    mut settled: watch::Receiver<bool>,
    limit: usize,
    observer: Option<(
        tokio::sync::mpsc::Sender<crate::PipeEvent>,
        maka_plugin_core::shell_run::PipeStream,
    )>,
) -> Tail {
    let mut tail = Tail {
        bytes: VecDeque::new(),
        limit,
        prefix_dropped: false,
        reached_eof: false,
    };
    let mut exited = settled.clone();
    let hard = async {
        exited
            .changed()
            .await
            .expect("lifecycle holds drain sender");
        sleep(DRAIN).await;
    };
    let shorten = async {
        settled
            .wait_for(|&short| short)
            .await
            .expect("lifecycle holds drain sender");
    };
    let idle = sleep(IDLE_DRAIN);
    tokio::pin!(hard, shorten, idle);
    let mut short_drain = false;
    let mut buffer = [0; 8192];
    tail.reached_eof = loop {
        tokio::select! {
            biased;
            _ = &mut hard => break false,
            _ = &mut shorten, if !short_drain => short_drain = true,
            read = pipe.read(&mut buffer) => match read {
                Ok(0) => break true,
                Ok(n) => {
                    tail.push(&buffer[..n]);
                    if let Some((observer, stream)) = &observer {
                        // The bounded observer may apply backpressure, but root
                        // exit still bounds drain even if its consumer stops.
                        let event = crate::PipeEvent::Output { stream: *stream, bytes: buffer[..n].to_vec() };
                        tokio::select! {
                            biased;
                            _ = &mut hard => break false,
                            _ = observer.send(event) => {}
                        }
                    }
                }
                Err(_) => break false,
            },
            _ = &mut idle, if short_drain => break false,
        }
        if short_drain {
            idle.as_mut().reset(Instant::now() + IDLE_DRAIN);
        }
    };
    tail
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncWriteExt, duplex};

    #[tokio::test(start_paused = true)]
    async fn short_drain_waits_for_two_hundred_milliseconds_of_idle() {
        let (reader, mut writer) = duplex(8);
        let (settled, drain) = watch::channel(false);
        let start = Instant::now();
        let (mut tail, ()) = tokio::join!(capture(reader, drain, 8, None), async {
            settled.send_replace(true);
            for byte in b"abc" {
                sleep(Duration::from_millis(100)).await;
                writer.write_all(&[*byte]).await.unwrap();
            }
        });
        assert_eq!(tail.text(), "abc");
        assert!(!tail.reached_eof);
        assert_eq!(start.elapsed(), Duration::from_millis(500));
    }
}
