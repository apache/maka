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
};
use tokio::net::windows::named_pipe::{NamedPipeServer, PipeMode, ServerOptions};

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

/// Retry only the OS busy condition; cancellation drops this same opening.
pub async fn connect(path: &Path) -> Result<LocalStream, Error> {
    validate_path(path)?;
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
            Err(error) if error.raw_os_error() == Some(231) => {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            Err(error) => return Err(error.into()),
        }
    }
}
