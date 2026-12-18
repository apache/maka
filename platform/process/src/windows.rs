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
    ffi::c_void,
    io,
    marker::PhantomData,
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::ExitStatusExt,
    },
    process::ExitStatus,
    ptr,
    sync::Mutex,
};
use tokio::sync::oneshot;
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{
        GetExitCodeProcess, INFINITE, RegisterWaitForSingleObject, UnregisterWaitEx,
        WT_EXECUTEINWAITTHREAD, WT_EXECUTEONLYONCE, WaitForSingleObject,
    },
};

pub(crate) mod attributes;
pub mod cmd_shim;
pub(crate) mod job;
pub(crate) mod pipe;
pub(crate) mod spawn;

struct WaitContext {
    tx: Mutex<Option<oneshot::Sender<()>>>,
}

struct WaitGuard<'a> {
    wait_handle: HANDLE,
    ctx: *mut WaitContext,
    _process: PhantomData<&'a OwnedHandle>,
}

// SAFETY: `wait_handle` is a thread-agnostic Win32 wait registration handle
// unregistered via `UnregisterWaitEx`, `ctx` owns a `Send + Sync`
// `WaitContext` freed only after `UnregisterWaitEx(..., INVALID_HANDLE_VALUE)`,
// and `_process` borrows `&'a OwnedHandle` which is `Sync`.
unsafe impl Send for WaitGuard<'_> {}

impl Drop for WaitGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: `wait_handle` was registered by `RegisterWaitForSingleObject`
        // and is unregistered once here. Passing `INVALID_HANDLE_VALUE` blocks
        // until any in-flight callback returns, so freeing `ctx` is race-free.
        let ok = unsafe { UnregisterWaitEx(self.wait_handle, INVALID_HANDLE_VALUE) };
        debug_assert!(
            ok != 0,
            "UnregisterWaitEx failed: {}",
            io::Error::last_os_error()
        );
        if ok != 0 {
            // SAFETY: `ctx` came from `Box::into_raw` and no callback can run again.
            unsafe {
                drop(Box::from_raw(self.ctx));
            }
        }
    }
}

unsafe extern "system" fn wait_callback(context: *mut c_void, _timed_out: bool) {
    // SAFETY: `context` points to a `WaitContext` kept alive until `WaitGuard::drop`
    // completes `UnregisterWaitEx(..., INVALID_HANDLE_VALUE)`.
    let state = unsafe { &*(context as *const WaitContext) };
    if let Some(tx) = state.tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = tx.send(());
    }
}

fn register_wait<'a>(
    process: &'a OwnedHandle,
) -> io::Result<(WaitGuard<'a>, oneshot::Receiver<()>)> {
    let (tx, rx) = oneshot::channel();
    let ctx = Box::into_raw(Box::new(WaitContext {
        tx: Mutex::new(Some(tx)),
    }));
    let mut wait_handle: HANDLE = ptr::null_mut();
    // SAFETY: `WaitGuard<'a>` ties the registration lifetime to `process`,
    // `wait_callback` matches `WAITORTIMERCALLBACK`, and `ctx` is freed either
    // immediately on registration failure or after `UnregisterWaitEx` in `Drop`.
    let registered = unsafe {
        RegisterWaitForSingleObject(
            &mut wait_handle,
            process.as_raw_handle(),
            Some(wait_callback),
            ctx.cast(),
            INFINITE,
            WT_EXECUTEINWAITTHREAD | WT_EXECUTEONLYONCE,
        )
    };
    if registered == 0 {
        let err = io::Error::last_os_error();
        // SAFETY: registration failed, so no callback will ever observe `ctx`.
        unsafe {
            drop(Box::from_raw(ctx));
        }
        return Err(err);
    }
    Ok((
        WaitGuard {
            wait_handle,
            ctx,
            _process: PhantomData,
        },
        rx,
    ))
}

pub(crate) async fn wait_process(process: &OwnedHandle) -> io::Result<ExitStatus> {
    if let Some(status) = try_wait_process(process)? {
        return Ok(status);
    }
    let (guard, rx) = register_wait(process)?;
    let waited = rx.await;
    drop(guard);
    waited.map_err(|_| io::Error::other("process wait notification dropped"))?;
    try_wait_process(process)?
        .ok_or_else(|| io::Error::other("process handle signaled without exit status"))
}

pub(crate) fn try_wait_process(process: &OwnedHandle) -> io::Result<Option<ExitStatus>> {
    // SAFETY: the owned handle pins the exact process throughout this wait.
    match unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } {
        WAIT_OBJECT_0 => {
            let mut code = 0;
            // SAFETY: signalled process and valid output pointer.
            unsafe {
                checked(GetExitCodeProcess(process.as_raw_handle(), &mut code))?;
            }
            Ok(Some(ExitStatus::from_raw(code)))
        }
        WAIT_TIMEOUT => Ok(None),
        _ => Err(io::Error::last_os_error()),
    }
}

pub(crate) fn checked(success: i32) -> io::Result<()> {
    if success == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub(crate) fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: callers transfer a successful Windows API result exactly once.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::windows::io::AsHandle,
        process::{Command, Stdio},
        time::Duration,
    };

    fn clone_process_handle(child: &std::process::Child) -> OwnedHandle {
        child
            .as_handle()
            .try_clone_to_owned()
            .expect("duplicate test process handle")
    }

    fn spawn_blocking_child() -> std::process::Child {
        Command::new("cmd.exe")
            .args(["/d", "/c", "more"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn blocking test child")
    }

    #[tokio::test]
    async fn wait_process_returns_exit_code_and_is_send() {
        let mut child = Command::new("cmd.exe")
            .args(["/d", "/c", "exit", "42"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn exiting child");
        let handle = clone_process_handle(&child);

        let status = tokio::spawn(async move { wait_process(&handle).await })
            .await
            .expect("join wait task")
            .expect("wait_process succeeded");
        assert_eq!(status.code(), Some(42));
        let _ = child.wait();
    }

    #[tokio::test]
    async fn wait_process_wakes_via_kernel_event_without_tokio_timers() {
        tokio::time::pause();
        let before = tokio::time::Instant::now();

        let mut child = spawn_blocking_child();
        let handle = clone_process_handle(&child);

        // Terminate from an OS thread after 40ms of wall time without touching
        // Tokio's paused timer wheel; event-driven wait must wake with zero
        // Tokio time elapsed.
        let killer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            let _ = child.kill();
            let _ = child.wait();
        });

        let status = wait_process(&handle).await.expect("wait_process succeeded");
        assert!(!status.success());
        assert_eq!(
            tokio::time::Instant::now(),
            before,
            "wait_process must not schedule polling timers"
        );
        killer.join().expect("killer thread joined");
    }

    #[tokio::test]
    async fn wait_process_cancellation_unregisters_cleanly_and_allows_rewait() {
        let mut child = spawn_blocking_child();
        let handle = clone_process_handle(&child);

        let timed_out =
            tokio::time::timeout(Duration::from_millis(30), wait_process(&handle)).await;
        assert!(timed_out.is_err(), "blocking child must time out first");

        child.kill().expect("kill blocking child");
        let status = wait_process(&handle)
            .await
            .expect("rewait after cancellation must succeed");
        assert!(!status.success());
        let _ = child.wait();
    }
}
