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

use super::HostError;
use aws_lc_rs::digest::{Context, SHA256};
use std::{fs::File, io, io::Read, path::PathBuf};
use tokio_util::sync::CancellationToken;

pub(super) async fn hash(launcher: PathBuf) -> Result<String, HostError> {
    hash_with(move || {
        let file = File::open(launcher)?;
        if !file.metadata()?.is_file() {
            return Err("Host launcher must be a regular file".into());
        }
        Ok(file)
    })
    .await
}

async fn hash_with<R: Read>(
    open: impl FnOnce() -> Result<R, HostError> + Send + 'static,
) -> Result<String, HostError> {
    let cancelled = CancellationToken::new();
    let _cancel_on_drop = cancelled.clone().drop_guard();
    tokio::task::spawn_blocking(move || {
        check_cancelled(&cancelled)?;
        hash_reader(&mut open()?, &cancelled)
    })
    .await?
}

fn hash_reader(reader: &mut impl Read, cancelled: &CancellationToken) -> Result<String, HostError> {
    let mut digest = Context::new(&SHA256);
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        // Cancellation cannot interrupt an active filesystem read. Check again
        // when it returns, including EOF, before publishing a generation.
        check_cancelled(cancelled)?;
        let length = reader.read(&mut buffer)?;
        check_cancelled(cancelled)?;
        if length == 0 {
            break;
        }
        digest.update(&buffer[..length]);
    }
    let generation = format!("cli-sha256:{}", hex::encode(digest.finish()));
    check_cancelled(cancelled)?;
    Ok(generation)
}

fn check_cancelled(cancelled: &CancellationToken) -> io::Result<()> {
    if cancelled.is_cancelled() {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "launcher generation hashing cancelled",
        ))
    } else {
        Ok(())
    }
}
