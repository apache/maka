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

#![cfg(windows)]

// Keep exactly one #[test]: the replacement launches this test binary with no
// arguments. Another test would run recursively in the replacement process.

use maka_updater::{Error, RESTART_ROOT_ENV, RESTART_WAIT_PID_ENV, spawn_restarted_desktop};
use std::{
    env, fs,
    io::{self, Read, Write},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    process::{Command, Stdio},
    ptr, thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};
use windows_sys::Win32::{
    Foundation::{ERROR_ACCESS_DENIED, WAIT_OBJECT_0},
    System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    },
};

const PROBE: &str = "MAKA_TEST_RELAUNCH_PROBE";

fn runner_in_job() -> bool {
    let mut member = 0;
    // SAFETY: the process pseudo-handle is always valid; null asks about any Job.
    assert_ne!(
        unsafe { IsProcessInJob(GetCurrentProcess(), ptr::null_mut(), &mut member) },
        0,
        "{}",
        io::Error::last_os_error()
    );
    member != 0
}

fn job(flags: u32) -> OwnedHandle {
    // SAFETY: unnamed non-inheritable handle, transferred once to its owner.
    let raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    assert!(!raw.is_null(), "{}", io::Error::last_os_error());
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = flags;
    // SAFETY: handle stays live and the buffer matches the requested information class.
    assert_ne!(
        unsafe {
            SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        },
        0,
        "{}",
        io::Error::last_os_error()
    );
    handle
}

fn wait_for(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {}",
            path.display()
        );
        thread::sleep(Duration::from_millis(20));
    }
}

struct Replacement(OwnedHandle);

impl Replacement {
    fn open(root: &Path) -> Self {
        let path = root.join("new.pid");
        wait_for(&path);
        let pid = fs::read_to_string(path).unwrap().parse().unwrap();
        // SAFETY: new waits for job-closed, so its PID is live at this handshake.
        let raw = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE,
                0,
                pid,
            )
        };
        assert!(!raw.is_null(), "{}", io::Error::last_os_error());
        Self(unsafe { OwnedHandle::from_raw_handle(raw) })
    }

    fn wait_success(&self) {
        let raw = self.0.as_raw_handle();
        // SAFETY: the owned process handle is live through both calls.
        assert_eq!(unsafe { WaitForSingleObject(raw, 15_000) }, WAIT_OBJECT_0);
        let mut code = 0;
        assert_ne!(unsafe { GetExitCodeProcess(raw, &mut code) }, 0);
        assert_eq!(code, 0, "replacement test process failed");
    }
}

impl Drop for Replacement {
    fn drop(&mut self) {
        // SAFETY: use the retained handle, not a potentially recycled PID.
        unsafe {
            let raw = self.0.as_raw_handle();
            if WaitForSingleObject(raw, 0) != WAIT_OBJECT_0 && TerminateProcess(raw, 1) != 0 {
                WaitForSingleObject(raw, 15_000);
            }
        }
    }
}

#[test]
fn desktop_survives_launcher_exit() {
    if let Some(probe) = env::var_os(PROBE) {
        let root = Path::new(&probe);
        if let Some(pid) = env::var_os(RESTART_WAIT_PID_ENV) {
            fs::write(root.join("pid.tmp"), std::process::id().to_string()).unwrap();
            fs::rename(root.join("pid.tmp"), root.join("new.pid")).unwrap();
            assert_eq!(
                env::var_os(RESTART_ROOT_ENV).as_deref(),
                Some(root.as_os_str())
            );
            assert!(env::var_os("MAKA_HOST_ENDPOINT").is_none());
            wait_for(&root.join("job-closed"));
            fs::write(root.join("result.tmp"), pid.to_str().unwrap()).unwrap();
            fs::rename(root.join("result.tmp"), root.join("result")).unwrap();
        } else {
            // Do not spawn until the driver has assigned this process to the Job.
            let mut allowed = [0];
            io::stdin().read_exact(&mut allowed).unwrap();
            let result = spawn_restarted_desktop(&env::current_exe().unwrap(), Some(root));
            if allowed == [0] {
                assert!(
                    matches!(result, Err(Error::Io(e)) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32))
                );
            } else {
                result.unwrap();
            }
        }
        return;
    }

    let launcher = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
    for (outer_flags, flags, allowed) in [
        (None, None, true),
        (None, Some(launcher), true),
        (Some(0), Some(launcher), true),
        (None, Some(0), true),
        (None, Some(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE), false),
    ] {
        if flags.is_none() && runner_in_job() {
            eprintln!("No-Job fixture requires a runner outside a Windows Job");
            continue;
        }
        let dir = tempfile::tempdir().unwrap();
        let outer = outer_flags.map(job);
        let inner = flags.map(job);
        let mut old = Command::new(env::current_exe().unwrap())
            .args(["--exact", "desktop_survives_launcher_exit"])
            .stdout(Stdio::null())
            .env(PROBE, dir.path())
            .env_remove(RESTART_WAIT_PID_ENV)
            .env_remove(RESTART_ROOT_ENV)
            .env("MAKA_HOST_ENDPOINT", "old-endpoint")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        for job in outer.iter().chain(&inner) {
            // SAFETY: both handles are live; the child is gated on its stdin.
            assert_ne!(
                unsafe { AssignProcessToJobObject(job.as_raw_handle(), old.as_raw_handle()) },
                0,
                "{}",
                io::Error::last_os_error()
            );
        }
        old.stdin
            .take()
            .unwrap()
            .write_all(&[u8::from(allowed)])
            .unwrap();
        let new = allowed.then(|| Replacement::open(dir.path()));
        assert!(
            old.wait().unwrap().success(),
            "Job flags: {outer_flags:?}/{flags:?}"
        );
        drop(inner);
        if let Some(new) = new {
            if let Some(outer) = &outer {
                let mut member = 0;
                // SAFETY: both handles are live and member is writable.
                assert_ne!(
                    unsafe {
                        IsProcessInJob(new.0.as_raw_handle(), outer.as_raw_handle(), &mut member)
                    },
                    0
                );
                assert_ne!(member, 0, "replacement escaped the outer grouping Job");
            }
            fs::write(dir.path().join("job-closed"), []).unwrap();
            new.wait_success();
            let result = dir.path().join("result");
            assert_eq!(fs::read_to_string(result).unwrap(), old.id().to_string());
        }
    }
}
