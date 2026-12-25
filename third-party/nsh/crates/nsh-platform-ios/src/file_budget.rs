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

//! Charge picker and media bytes until the last shared blob is released.

use std::sync::atomic::{AtomicUsize, Ordering};

/// Preserve the original four 16 MiB buffers' combined footprint.
pub const CAPACITY: usize = 64 * 1024 * 1024;
static AVAILABLE: AtomicUsize = AtomicUsize::new(CAPACITY);

pub(crate) fn available() -> usize {
    AVAILABLE.load(Ordering::Relaxed)
}

/// A charge that is released on drop.
pub struct Reservation(usize);

/// Reserve space before reading, without blocking provider callbacks.
pub fn reserve(len: usize) -> Option<Reservation> {
    AVAILABLE
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(len))
        .ok()?;
    Some(Reservation(len))
}

impl Drop for Reservation {
    fn drop(&mut self) {
        AVAILABLE.fetch_add(self.0, Ordering::Relaxed);
    }
}

struct Buffer<T> {
    data: T,
    _charge: Reservation,
}

impl<T: AsRef<[u8]>> AsRef<[u8]> for Buffer<T> {
    fn as_ref(&self) -> &[u8] {
        self.data.as_ref()
    }
}

impl Reservation {
    /// Keep the reservation with its bytes across ImageData clones.
    pub fn hold<T: AsRef<[u8]>>(self, data: T) -> impl AsRef<[u8]> {
        assert_eq!(data.as_ref().len(), self.0);
        Buffer {
            data,
            _charge: self,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reservations_follow_the_shared_bytes() {
        let data = std::sync::Arc::new(reserve(1).unwrap().hold([1]));
        let upload = data.clone();
        drop(data);
        assert!(reserve(CAPACITY).is_none());
        let rest = reserve(CAPACITY - 1).unwrap();
        assert!(reserve(1).is_none());
        drop(upload);
        let last = reserve(1).unwrap();
        drop(rest);
        assert!(reserve(CAPACITY).is_none());
        drop(last);
        assert!(reserve(CAPACITY).is_some());
    }
}
