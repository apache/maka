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
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use tokio::net::{UnixListener, UnixStream};

/// Refuses to overwrite an existing socket. Its owner cleans up only its own
/// inode after all connections have drained.
pub struct LocalListener {
    listener: UnixListener,
    path: PathBuf,
    identity: (u64, u64),
}

impl LocalListener {
    pub fn bind(path: &Path) -> Result<Self, Error> {
        // Socket mode is not an atomic bind option: the enclosing directory
        // must already exclude other accounts before the socket exists.
        let parent = path
            .parent()
            .ok_or("socket parent directory required")?
            .canonicalize()?;
        let directory = parent.metadata()?;
        if directory.uid() != unsafe { libc::geteuid() } || directory.mode() & 0o077 != 0 {
            return Err("socket parent must be a private current-account directory".into());
        }
        let path = parent.join(path.file_name().ok_or("socket filename required")?);
        let listener = UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        let meta = path.symlink_metadata()?;
        Ok(Self {
            listener,
            path,
            identity: (meta.dev(), meta.ino()),
        })
    }

    pub async fn accept(&mut self) -> std::io::Result<UnixStream> {
        self.listener.accept().await.map(|(socket, _)| socket)
    }
}

impl Drop for LocalListener {
    fn drop(&mut self) {
        if self
            .path
            .symlink_metadata()
            .is_ok_and(|m| (m.dev(), m.ino()) == self.identity)
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Connect only to the private endpoint selected by the trusted embedding.
pub async fn connect(path: &Path) -> Result<UnixStream, Error> {
    let stream = UnixStream::connect(path).await?;
    if stream.peer_cred()?.uid() != unsafe { libc::geteuid() } {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "IPC peer must belong to the current account",
        )
        .into());
    }
    Ok(stream)
}

#[cfg(target_os = "macos")]
fn max_open_files_per_process() -> std::io::Result<libc::rlim_t> {
    let mut maximum: libc::c_int = 0;
    let mut size = std::mem::size_of_val(&maximum);
    // SAFETY: the named sysctl writes one c_int into `maximum`; no new value is supplied.
    if unsafe {
        libc::sysctlbyname(
            c"kern.maxfilesperproc".as_ptr(),
            (&raw mut maximum).cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error());
    }
    libc::rlim_t::try_from(maximum)
        .ok()
        .filter(|&value| value > 0)
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("invalid kern.maxfilesperproc value {maximum}"),
            )
        })
}

/// launchd starts macOS GUI apps with a soft limit of 256 descriptors, which an
/// active Host or desktop client can exhaust; raise the soft limit to the OS ceiling.
pub fn raise_open_file_limit() {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `limit` is a valid rlimit for the duration of the call.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        eprintln!(
            "open file limit unchanged: {}",
            std::io::Error::last_os_error()
        );
        return;
    }
    let wanted = limit.rlim_max;
    #[cfg(target_os = "macos")]
    let wanted = match max_open_files_per_process() {
        Ok(maximum) => wanted.min(maximum),
        Err(error) => {
            eprintln!("open file limit unchanged: cannot read kern.maxfilesperproc: {error}");
            return;
        }
    };
    if wanted <= limit.rlim_cur {
        return;
    }
    limit.rlim_cur = wanted;
    // SAFETY: `limit` is a valid rlimit; its hard limit is unchanged.
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) } != 0 {
        eprintln!(
            "open file limit unchanged: cannot raise to {wanted}: {}",
            std::io::Error::last_os_error()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_low_open_file_limit_is_raised_within_the_hard_limit() {
        const CHILD: &str = "MAKA_OPEN_FILE_LIMIT_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "ipc::unix::tests::a_low_open_file_limit_is_raised_within_the_hard_limit",
                    "--test-threads=1",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "isolated open file limit test failed: {}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let read = || {
            let mut limit = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            // SAFETY: `limit` is a valid rlimit for the duration of the call.
            assert_eq!(
                unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) },
                0
            );
            limit
        };
        let original = read();
        #[cfg(target_os = "macos")]
        let expected_ceiling = original
            .rlim_max
            .min(max_open_files_per_process().expect("kern.maxfilesperproc must be readable"));
        #[cfg(not(target_os = "macos"))]
        let expected_ceiling = original.rlim_max;

        let low = libc::rlimit {
            rlim_cur: expected_ceiling.min(64),
            rlim_max: original.rlim_max,
        };
        // SAFETY: only this subprocess's soft limit is lowered.
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &low) }, 0);
        raise_open_file_limit();
        let raised = read();
        assert_eq!(raised.rlim_cur, expected_ceiling);
        assert_eq!(raised.rlim_max, original.rlim_max);

        let hard = original.rlim_max.min(200);
        let low = libc::rlimit {
            rlim_cur: hard.min(64),
            rlim_max: hard,
        };
        // SAFETY: `low` is a valid rlimit for the duration of the call.
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &low) }, 0);
        raise_open_file_limit();
        assert_eq!(read().rlim_cur, hard);
    }
}
