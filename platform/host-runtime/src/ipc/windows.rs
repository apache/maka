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

use super::Error;
use maka_event_log::root::windows::PrivateSecurity;
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    net::windows::named_pipe::{NamedPipeServer, PipeMode, ServerOptions},
    time::Instant,
};

const ERROR_PIPE_BUSY: i32 = 231;
const PIPE_BUSY_TIMEOUT: Duration = Duration::from_secs(2);
const PIPE_BUSY_INITIAL_BACKOFF: Duration = Duration::from_millis(5);
const PIPE_BUSY_MAX_BACKOFF: Duration = Duration::from_millis(50);

mod stream;
pub use stream::LocalStream;

/// The listening instance stays alive until the replacement exists, so no
/// other account can claim the name between accepted connections.
pub struct LocalListener {
    listener: NamedPipeServer,
    path: PathBuf,
}

impl LocalListener {
    pub fn bind(path: &Path) -> Result<Self, Error> {
        validate_path(path)?;
        Ok(Self {
            listener: create(path, true)?,
            path: path.to_owned(),
        })
    }

    pub async fn accept(&mut self) -> io::Result<LocalStream> {
        // Tokio connect is cancellation-safe: select may retry this same instance.
        self.listener.connect().await?;
        let next = create(&self.path, false)?;
        Ok(LocalStream::server(std::mem::replace(
            &mut self.listener,
            next,
        )))
    }
}

fn validate_path(path: &Path) -> Result<(), Error> {
    let name = path.to_str().ok_or("pipe path must be UTF-8")?;
    let suffix = name
        .strip_prefix(r"\\.\pipe\")
        .ok_or("local pipe path must start with \\\\.\\pipe\\")?;
    if suffix.is_empty() || suffix.contains(['\\', '/', '\0']) {
        return Err("local pipe name must be a single nonempty component".into());
    }
    Ok(())
}

fn create(path: &Path, first: bool) -> io::Result<NamedPipeServer> {
    let security = PrivateSecurity::current_account()?;
    let mut attributes = security.attributes();
    // SAFETY: the descriptor and attributes live throughout synchronous creation.
    // The handle is non-inheritable and its ACL is private before it is visible.
    unsafe {
        ServerOptions::new()
            .pipe_mode(PipeMode::Byte)
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(path, std::ptr::from_mut(&mut attributes).cast())
    }
}

/// Retry transient `ERROR_PIPE_BUSY` while a live listener replaces its
/// accepted instance, failing with `ConnectionRefused` once the deadline
/// elapses (for example when a retiring Host dropped its listener while
/// draining existing pipe handles).
pub async fn connect(path: &Path) -> Result<LocalStream, Error> {
    connect_with_timeout(path, PIPE_BUSY_TIMEOUT).await
}

async fn connect_with_timeout(path: &Path, busy_timeout: Duration) -> Result<LocalStream, Error> {
    validate_path(path)?;
    let deadline = Instant::now() + busy_timeout;
    let mut backoff = PIPE_BUSY_INITIAL_BACKOFF;
    loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(path) {
            Ok(client) => {
                use std::os::windows::io::{AsRawHandle, BorrowedHandle};
                // Validate the held pipe, before sending any pairing nonce.
                let handle = unsafe { BorrowedHandle::borrow_raw(client.as_raw_handle()) };
                let held = std::fs::File::from(handle.try_clone_to_owned()?);
                maka_event_log::root::windows::validate_private(&held)?;
                return Ok(LocalStream::client(client));
            }
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionRefused,
                        "local pipe is busy and no listener became available",
                    )
                    .into());
                }
                tokio::time::sleep(backoff.min(remaining)).await;
                backoff = (backoff * 2).min(PIPE_BUSY_MAX_BACKOFF);
            }
            Err(error) => return Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_pipe_path(label: &str) -> PathBuf {
        PathBuf::from(format!(
            r"\\.\pipe\maka-ipc-test-{label}-{}",
            uuid::Uuid::new_v4()
        ))
    }

    #[tokio::test]
    async fn connect_returns_connection_refused_when_listener_drops_while_session_drains() {
        let pipe = test_pipe_path("retiring");
        let mut listener = LocalListener::bind(&pipe).unwrap();

        let pipe_for_client = pipe.clone();
        let (server_stream, client_stream) = tokio::try_join!(
            async { listener.accept().await.map_err(Error::from) },
            async { connect(&pipe_for_client).await }
        )
        .unwrap();

        // Simulate Host shutdown: drop the listening instance while an active
        // connected server handle continues draining.
        drop(listener);

        let started = Instant::now();
        let err = connect_with_timeout(&pipe, Duration::from_millis(80))
            .await
            .err()
            .expect("connecting to a retiring pipe must fail instead of hanging");
        let io_err = err
            .downcast_ref::<io::Error>()
            .expect("busy timeout should return an io::Error");
        assert_eq!(io_err.kind(), io::ErrorKind::ConnectionRefused);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "expected bounded wait, elapsed {:?}",
            started.elapsed()
        );

        drop(client_stream);
        drop(server_stream);
    }

    #[tokio::test]
    async fn connect_succeeds_across_concurrent_burst_while_listener_is_alive() {
        let pipe = test_pipe_path("burst");
        let mut listener = LocalListener::bind(&pipe).unwrap();
        let count = 8usize;

        let accept_task = tokio::spawn(async move {
            let mut accepted = Vec::with_capacity(count);
            for _ in 0..count {
                accepted.push(listener.accept().await.unwrap());
            }
            accepted
        });

        let mut clients = Vec::with_capacity(count);
        for _ in 0..count {
            let path = pipe.clone();
            clients.push(tokio::spawn(async move { connect(&path).await.unwrap() }));
        }

        let mut connected = Vec::with_capacity(count);
        for task in clients {
            connected.push(task.await.unwrap());
        }
        let accepted = accept_task.await.unwrap();
        assert_eq!(accepted.len(), count);
        assert_eq!(connected.len(), count);
    }

    #[tokio::test]
    async fn connect_fails_fast_with_not_found_for_missing_pipe() {
        let pipe = test_pipe_path("missing");
        let started = Instant::now();
        let err = connect(&pipe)
            .await
            .err()
            .expect("connecting to a nonexistent pipe must fail");
        let io_err = err
            .downcast_ref::<io::Error>()
            .expect("missing pipe should return an io::Error");
        assert_eq!(io_err.kind(), io::ErrorKind::NotFound);
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "expected immediate failure without busy retries, elapsed {:?}",
            started.elapsed()
        );
    }
}
