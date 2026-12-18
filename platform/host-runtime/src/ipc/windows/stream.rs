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
    io,
    pin::Pin,
    task::{Context, Poll, ready},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::windows::named_pipe::{NamedPipeClient, NamedPipeServer},
};

/// Both directions share one actual handle. Windows pipes have no write-half
/// EOF: shutdown closes that handle and readers observe EOF, never a fake Ack.
pub struct LocalStream {
    pipe: Option<Pipe>,
    dirty: bool,
}
enum Pipe {
    Server(NamedPipeServer),
    Client(NamedPipeClient),
}
impl LocalStream {
    pub fn client_pid(&self) -> io::Result<u32> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId;
        let Some(Pipe::Server(pipe)) = &self.pipe else {
            return Err(io::Error::other("Expected a connected pipe server"));
        };
        let mut pid = 0;
        // SAFETY: the connected server owns the handle throughout the query.
        if unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut pid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(pid)
    }
    pub(super) fn server(pipe: NamedPipeServer) -> Self {
        Self {
            pipe: Some(Pipe::Server(pipe)),
            dirty: false,
        }
    }
    pub(super) fn client(pipe: NamedPipeClient) -> Self {
        Self {
            pipe: Some(Pipe::Client(pipe)),
            dirty: false,
        }
    }
}
impl AsyncRead for LocalStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.pipe.as_mut() {
            Some(Pipe::Server(pipe)) => Pin::new(pipe).poll_read(cx, buf),
            Some(Pipe::Client(pipe)) => Pin::new(pipe).poll_read(cx, buf),
            None => Poll::Ready(Ok(())),
        }
    }
}
impl AsyncWrite for LocalStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let written = ready!(match self.pipe.as_mut() {
            Some(Pipe::Server(pipe)) => Pin::new(pipe).poll_write(cx, buf),
            Some(Pipe::Client(pipe)) => Pin::new(pipe).poll_write(cx, buf),
            None => Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
        })?;
        if written > 0 {
            self.dirty = true;
        }
        Poll::Ready(Ok(written))
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.pipe.is_none() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if !self.dirty {
            return Poll::Ready(Ok(()));
        }
        // Tokio flush is a no-op. A zero-byte write observes Mio's actual
        // previous-write completion/error and clears stale readiness on WouldBlock.
        // Aborted pending writes report ERROR_BROKEN_PIPE (109) from write_done;
        // ERROR_NO_DATA (232) means prior writes already completed and only this
        // new zero-byte probe hit a peer handle that closed afterwards.
        const ERROR_NO_DATA: i32 = 232;
        loop {
            let result = match self.pipe.as_ref() {
                Some(Pipe::Server(pipe)) => {
                    ready!(pipe.poll_write_ready(cx))?;
                    pipe.try_write(&[])
                }
                Some(Pipe::Client(pipe)) => {
                    ready!(pipe.poll_write_ready(cx))?;
                    pipe.try_write(&[])
                }
                None => return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
            };
            match result {
                Ok(_) => {
                    self.dirty = false;
                    return Poll::Ready(Ok(()));
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                Err(error) if error.raw_os_error() == Some(ERROR_NO_DATA) => {
                    self.dirty = false;
                    return Poll::Ready(Ok(()));
                }
                Err(error) => {
                    self.dirty = false;
                    return Poll::Ready(Err(error));
                }
            }
        }
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.pipe.is_none() {
            return Poll::Ready(Ok(()));
        }
        // Complete prior writes before releasing the real handle. Even a flush
        // error closes it; EOF is cancellation, never a remote cleanup Ack.
        let result = ready!(self.as_mut().poll_flush(cx));
        drop(self.pipe.take());
        Poll::Ready(result)
    }
}
