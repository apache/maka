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

use crate::{
    PipeEvent, failed,
    output::{Captured, Outcome, Termination},
    tail,
};
use maka_agent_facts::tools::ToolError;
use maka_plugin_core::shell_run::PipeStream;
use std::{io, time::Duration};
use tokio::{io::AsyncWriteExt, sync::watch};
use tokio_util::sync::CancellationToken;

pub(crate) enum Mode {
    Shell { owns_tree: bool },
    Protocol { input: Vec<u8>, stdout_limit: usize },
}

pub(crate) async fn run(
    plan: crate::Command,
    mode: Mode,
    timeout_ms: Option<u64>,
    cancellation: CancellationToken,
    observer: Option<tokio::sync::mpsc::Sender<PipeEvent>>,
) -> Result<Captured, ToolError> {
    if cancellation.is_cancelled() {
        return Err(failed("Shell cancelled before spawn"));
    }
    let wait_foreground = matches!(mode, Mode::Shell { owns_tree: false })
        && (!cfg!(unix)
            || (observer.is_none() && matches!(plan.sandbox, maka_sandbox::Sandbox::Disabled)));
    #[cfg(windows)]
    let plan = plan.with_startup_cancellation(cancellation.clone());
    let plan = plan.prepare().await?;
    if cancellation.is_cancelled() {
        plan.abort().await?;
        return Err(failed("Shell cancelled before spawn"));
    }
    let crate::pipe::Spawned {
        mut child,
        mut stdin,
        stdout,
        stderr,
    } = crate::pipe::spawn_prepared(plan).await?;
    let started = std::time::Instant::now();
    if let Some(observer) = &observer {
        let _ = observer.try_send(PipeEvent::Started);
    }
    let (settled, drain) = watch::channel(false);
    let (input, stdout_limit) = match mode {
        Mode::Shell { .. } => (None, tail::TAIL_BYTES),
        Mode::Protocol {
            input,
            stdout_limit,
        } => (Some(input), stdout_limit),
    };
    let lifecycle = async {
        let outcome = settle(&mut child, timeout_ms, cancellation, wait_foreground).await;
        settled.send_replace(
            cfg!(unix) && wait_foreground && matches!(outcome, Ok(Outcome::Exited(_))),
        );
        outcome
    };
    let mut input_exited = drain.clone();
    let send_input = async move {
        if let Some(input) = input {
            tokio::select! {
                result = stdin.write_all(&input) => result?,
                _ = input_exited.changed() => {},
            }
        }
        Ok::<_, io::Error>(())
    };
    let (outcome, input, stdout, stderr) = tokio::join!(
        lifecycle,
        send_input,
        tail::capture(
            stdout,
            drain.clone(),
            stdout_limit,
            observer.clone().map(|o| (o, PipeStream::Stdout))
        ),
        tail::capture(
            stderr,
            drain,
            tail::TAIL_BYTES,
            observer.map(|o| (o, PipeStream::Stderr))
        ),
    );
    let outcome = outcome?;
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    if matches!(&outcome, Outcome::Exited(status) if status.success()) {
        input.map_err(failed)?;
    }
    Ok(Captured::new(outcome, stdout, stderr, duration_ms))
}

async fn settle(
    child: &mut crate::pipe::Child,
    timeout_ms: Option<u64>,
    cancellation: CancellationToken,
    wait_foreground: bool,
) -> Result<Outcome, ToolError> {
    let wait = async {
        if wait_foreground {
            child.wait_foreground().await
        } else {
            child.wait().await
        }
    };
    let reason = tokio::select! {
        biased;
        result = wait => return result.map(Outcome::Exited).map_err(unknown),
        _ = cancellation.cancelled() => Termination::Cancelled,
        _ = crate::timeout(timeout_ms) => Termination::Timeout,
    };
    #[cfg(unix)]
    let signal_applied = match child.interrupt().await {
        Ok(true) => {
            // The original unreaped root pins its group until the final signal.
            tokio::time::sleep(Duration::from_secs(2)).await;
            true
        }
        Ok(false) | Err(_) => false,
    };
    child.terminate().await.map_err(unknown)?;
    #[cfg(windows)]
    let signal_applied = true;
    tokio::time::timeout(Duration::from_secs(4), child.wait())
        .await
        .map_err(|_| {
            ToolError::CleanupUnconfirmed("Shell process group/tree exit not confirmed".into())
        })?
        .map_err(unknown)?;
    Ok(Outcome::Interrupted {
        reason,
        signal_applied,
    })
}
fn unknown(error: io::Error) -> ToolError {
    ToolError::CleanupUnconfirmed(format!(
        "Shell process group/tree cleanup not confirmed: {error}"
    ))
}
