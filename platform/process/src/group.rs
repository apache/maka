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

//! Original Unix process-group lifetime shared by pipe and PTY transports.
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, waitid};
#[cfg(target_os = "macos")]
use std::os::unix::process::ExitStatusExt;
use std::{io, process::ExitStatus, time::Duration};

enum OwnedChild {
    Tokio(tokio::process::Child),
    #[cfg(target_os = "macos")]
    Direct {
        pid: Pid,
        reaped: bool,
        runtime: tokio::runtime::Handle,
    },
}

impl OwnedChild {
    async fn wait_reap(&mut self) -> io::Result<ExitStatus> {
        match self {
            Self::Tokio(child) => child.wait().await,
            #[cfg(target_os = "macos")]
            Self::Direct { pid, reaped, .. } => {
                let status = reap_exited(*pid)?;
                *reaped = true;
                Ok(status)
            }
        }
    }
}

pub struct ChildStreams {
    pub stdin: Option<tokio::process::ChildStdin>,
    pub stdout: Option<tokio::process::ChildStdout>,
    pub stderr: Option<tokio::process::ChildStderr>,
}

pub struct Group {
    child: OwnedChild,
    pid: Pid,
    status: Option<ExitStatus>,
    changed: tokio::signal::unix::Signal,
    cleaned: bool,
    signalled: bool,
    terminate_on_drop: bool,
}
impl Group {
    pub fn spawn(mut command: tokio::process::Command) -> io::Result<(Self, ChildStreams)> {
        // Subscribe before spawn so an immediate exit cannot lose its wake.
        let changed = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::child())?;
        command.process_group(0).kill_on_drop(false);
        let mut child = command.spawn()?;
        let streams = ChildStreams {
            stdin: child.stdin.take(),
            stdout: child.stdout.take(),
            stderr: child.stderr.take(),
        };
        Ok((Self::new(child, changed), streams))
    }

    pub(crate) fn new(child: tokio::process::Child, changed: tokio::signal::unix::Signal) -> Self {
        let pid = Pid::from_raw(child.id().expect("spawned process has a PID") as i32)
            .expect("positive child PID");
        Self {
            child: OwnedChild::Tokio(child),
            pid,
            status: None,
            changed,
            cleaned: false,
            signalled: false,
            terminate_on_drop: true,
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn from_pid(pid: Pid, changed: tokio::signal::unix::Signal) -> Self {
        Self {
            child: OwnedChild::Direct {
                pid,
                reaped: false,
                runtime: tokio::runtime::Handle::current(),
            },
            pid,
            status: None,
            changed,
            cleaned: false,
            signalled: false,
            terminate_on_drop: true,
        }
    }
    /// An external owner outlives its observer; explicit wait/control remain live.
    pub fn detach_on_drop(&mut self) {
        self.terminate_on_drop = false;
    }

    pub(crate) fn pid(&self) -> Pid {
        self.pid
    }
    pub(crate) fn cleaned(&self) -> bool {
        self.cleaned
    }
    pub(crate) fn reaped(&self) -> bool {
        self.status.is_some()
    }
    pub fn status(&self) -> Option<ExitStatus> {
        self.status
    }
    pub fn try_root_exited(&self) -> io::Result<bool> {
        if self.status.is_some() {
            return Ok(true);
        }
        loop {
            match waitid(
                WaitId::Pid(self.pid),
                WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
            ) {
                Ok(Some(_)) => return Ok(true),
                Ok(None) => return Ok(false),
                Err(rustix::io::Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    fn root_is_exited(&self) -> bool {
        self.try_root_exited().unwrap_or(false)
    }

    pub(crate) fn interrupt(&mut self) -> io::Result<bool> {
        if self.status.is_some() {
            return Ok(false);
        }
        match rustix::process::kill_process_group(self.pid, Signal::TERM) {
            Ok(()) => Ok(true),
            Err(rustix::io::Errno::SRCH) => Ok(false),
            // macOS can reject signalling a group whose root is already a zombie.
            Err(rustix::io::Errno::PERM) if self.root_is_exited() => Ok(false),
            Err(error) => Err(error.into()),
        }
    }
    pub async fn root_exited(&mut self) -> io::Result<()> {
        loop {
            if self.try_root_exited().map_err(|error| {
                io::Error::new(error.kind(), format!("observe process exit: {error}"))
            })? {
                return Ok(());
            }
            if self.changed.recv().await.is_none() {
                return Err(io::Error::other("process exit signal closed"));
            }
        }
    }
    /// Signal only while our unreaped child pins the group identity.
    pub fn terminate(&mut self) -> io::Result<bool> {
        if self.status.is_none() && !self.signalled {
            let applied = match rustix::process::kill_process_group(self.pid, Signal::KILL) {
                Ok(()) => true,
                Err(rustix::io::Errno::SRCH) => false,
                // macOS can reject signalling a group whose root is already a
                // zombie. This is only a signal result; wait still reaps the
                // root and independently confirms that every group member left.
                Err(rustix::io::Errno::PERM) if self.root_is_exited() => false,
                Err(error) => return Err(error.into()),
            };
            self.signalled = true;
            return Ok(applied);
        }
        Ok(false)
    }

    /// Root exit is observed without reaping, then remaining group members are
    /// signalled before releasing its PID. Escaped sessions are not a sandbox.
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        if self.status.is_none() {
            self.root_exited().await?;
            if let Err(error) = self.terminate()
                && error.raw_os_error() != Some(libc::EPERM)
            {
                return Err(io::Error::new(
                    error.kind(),
                    format!("terminate remaining process group: {error}"),
                ));
            }
            // macOS can report EPERM for a group containing only our zombie.
            // Reap the known-exited root, then still require the group to vanish.
            // A live unsignallable descendant is NOT treated as successful cleanup.
            self.status = Some(self.child.wait_reap().await?);
        }
        if !self.cleaned {
            // Observation after reaping is harmless even if a group ID is reused:
            // it can conservatively fail cleanup, never signal an unrelated group.
            wait_group_closed(self.pid).await?;
            self.cleaned = true;
        }
        Ok(self.status.expect("root was reaped"))
    }

    pub(crate) async fn wait_foreground(&mut self) -> io::Result<ExitStatus> {
        self.root_exited().await?;
        let status = self.child.wait_reap().await?;
        Ok(*self.status.insert(status))
    }
}
#[cfg(target_os = "macos")]
fn reap_exited(pid: Pid) -> io::Result<ExitStatus> {
    let raw = pid.as_raw_nonzero().get();
    loop {
        let mut status: libc::c_int = 0;
        // SAFETY: caller already confirmed the owned child exited via waitid(NOWAIT).
        let waited = unsafe { libc::waitpid(raw, &mut status, 0) };
        if waited == raw {
            return Ok(ExitStatus::from_raw(status));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn reap_orphan(pid: Pid, runtime: Option<tokio::runtime::Handle>) {
    let raw = pid.as_raw_nonzero().get();
    let mut status: libc::c_int = 0;
    // SAFETY: pid is our unreaped child; WNOHANG never blocks Drop.
    let waited = unsafe { libc::waitpid(raw, &mut status, libc::WNOHANG) };
    if waited == raw
        || (waited == -1 && io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD))
    {
        return;
    }
    if let Some(handle) = runtime.or_else(|| tokio::runtime::Handle::try_current().ok()) {
        handle.spawn(async move {
            let mut sigchld =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::child()).ok();
            loop {
                let mut status: libc::c_int = 0;
                // SAFETY: pid remains our unreaped child until waitpid returns raw or ECHILD.
                let waited = unsafe { libc::waitpid(raw, &mut status, libc::WNOHANG) };
                if waited == raw {
                    return;
                }
                if waited == -1 {
                    let err = io::Error::last_os_error();
                    if err.kind() != io::ErrorKind::Interrupted {
                        return;
                    }
                    continue;
                }
                match &mut sigchld {
                    Some(sig) => {
                        if sig.recv().await.is_none() {
                            return;
                        }
                    }
                    None => tokio::time::sleep(Duration::from_millis(10)).await,
                }
            }
        });
    }
}

pub(crate) async fn wait_group_closed(pid: Pid) -> io::Result<()> {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            // SAFETY: pid is positive and signal zero only observes; a reused group can only delay closure.
            let result = unsafe { libc::kill(-pid.as_raw_nonzero().get(), 0) };
            if result != 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(libc::ESRCH) {
                    return Ok(());
                }
                if error.raw_os_error() != Some(libc::EPERM) {
                    return Err(io::Error::new(
                        error.kind(),
                        format!("observe process group cleanup: {error}"),
                    ));
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(|_| io::Error::other("process group exit is unconfirmed"))?
}
impl Drop for Group {
    fn drop(&mut self) {
        // Emergency signal only; callers must await the real group-exit fence.
        if self.terminate_on_drop {
            let _ = self.terminate();
        }
        #[cfg(target_os = "macos")]
        if let OwnedChild::Direct {
            pid,
            reaped: false,
            runtime,
        } = &self.child
        {
            reap_orphan(*pid, Some(runtime.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Group;
    use rustix::io::Errno;
    use rustix::process::{Pid, test_kill_process};
    use std::{process::Stdio, time::Duration};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::process::Command;
    use tokio::time::timeout;

    #[tokio::test]
    async fn wait_reaps_root_and_closes_group_with_orphaned_descendant() {
        let mut command = Command::new("sh");
        command
            .args([
                "-c",
                "sleep 30 </dev/null >/dev/null 2>&1 & echo $!; exit 42",
            ])
            .stdout(Stdio::piped());
        let (mut group, streams) = Group::spawn(command).unwrap();
        let mut stdout = BufReader::new(streams.stdout.unwrap());
        let mut line = String::new();
        timeout(Duration::from_secs(5), stdout.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        let descendant = Pid::from_raw(line.trim().parse().unwrap()).unwrap();
        timeout(Duration::from_secs(5), group.root_exited())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(test_kill_process(descendant), Ok(()));

        assert_eq!(group.wait().await.unwrap().code(), Some(42));
        assert_eq!(test_kill_process(descendant), Err(Errno::SRCH));
    }

    #[tokio::test]
    async fn detach_on_drop_leaves_child_running() {
        let mut command = Command::new("sh");
        command
            .args(["-c", "read -r line && printf '%s\\n' \"$line\""])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let (mut group, streams) = Group::spawn(command).unwrap();
        group.detach_on_drop();
        drop(group);

        let mut stdin = streams.stdin.unwrap();
        stdin.write_all(b"detached\n").await.unwrap();
        drop(stdin);
        let mut stdout = streams.stdout.unwrap();
        let mut output = String::new();
        timeout(Duration::from_secs(5), stdout.read_to_string(&mut output))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(output, "detached\n");
    }
}
