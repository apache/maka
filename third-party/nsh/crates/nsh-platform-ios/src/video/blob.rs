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

//! AVPlayer needs a seekable source. Only NSH chooses the path and suffix.
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::SystemTime,
};

pub(crate) struct Clip(pub(super) PathBuf);

impl Clip {
    pub(super) fn write(mime: &str, bytes: &[u8]) -> io::Result<Self> {
        let kind = mime.split(';').next().unwrap().trim().to_ascii_lowercase();
        let ext = match kind.as_str() {
            "video/mp4" => "mp4",
            "video/x-m4v" => "m4v",
            "video/quicktime" => "mov",
            "video/3gpp" => "3gp",
            "video/3gpp2" => "3g2",
            "video/webm" => "webm",
            "video/x-matroska" => "mkv",
            "video/x-msvideo" => "avi",
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "unsupported video Blob type",
                ));
            }
        };
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let path = std::env::temp_dir().join(format!("nsh-video-{stamp}-{n}.{ext}"));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        let clip = Self(path);
        file.write_all(bytes)?;
        Ok(clip)
    }
}

impl Drop for Clip {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.0) {
            eprintln!("cannot remove temporary video: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clips_live_until_their_owner_releases_them() {
        let a = Clip::write("Video/MP4; codecs=avc1", b"first").unwrap();
        let path = a.0.clone();
        assert_eq!(path.extension().unwrap(), "mp4");
        let b = Clip::write("video/quicktime", b"second").unwrap();
        assert_eq!(b.0.extension().unwrap(), "mov");
        drop(b);
        assert_eq!(fs::read(&path).unwrap(), b"first");
        drop(a);
        assert!(!path.exists());
        assert!(Clip::write("video/../../foo", b"bad").is_err());
    }
}
