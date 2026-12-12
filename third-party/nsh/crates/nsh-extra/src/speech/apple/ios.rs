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

//! The audio session and notifications owned by one iOS speech request.

use std::ptr::{self, NonNull};

use block2::RcBlock;
use objc2::{
    msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, ProtocolObject},
};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSNumber, NSObjectProtocol, NSString,
};

use super::SpeechError;

#[link(name = "AVFAudio", kind = "framework")]
unsafe extern "C" {
    static AVAudioSessionInterruptionNotification: &'static NSString;
    static AVAudioSessionInterruptionTypeKey: &'static NSString;
    static AVAudioSessionRouteChangeNotification: &'static NSString;
    static AVAudioSessionRouteChangeReasonKey: &'static NSString;
    static AVAudioEngineConfigurationChangeNotification: &'static NSString;
}

pub struct Observers([Retained<ProtocolObject<dyn NSObjectProtocol>>; 3]);

impl Observers {
    pub(super) fn new(
        session: &AnyObject,
        engine: &AnyObject,
        interrupted: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let center = NSNotificationCenter::defaultCenter();
        let block = RcBlock::new(move |note: NonNull<NSNotification>| {
            // SAFETY: the notification is valid throughout delivery.
            let note = unsafe { note.as_ref() };
            if stops_capture(note) {
                interrupted();
            }
        });
        // SAFETY: the center copies the block, which can run on any posting
        // thread. We remove each token before releasing the observed objects.
        unsafe {
            let observe = |name: &NSString, object: &AnyObject| {
                center.addObserverForName_object_queue_usingBlock(
                    Some(name),
                    Some(object),
                    None,
                    &block,
                )
            };
            Self([
                observe(AVAudioSessionInterruptionNotification, session),
                observe(AVAudioSessionRouteChangeNotification, session),
                observe(AVAudioEngineConfigurationChangeNotification, engine),
            ])
        }
    }
}

fn stops_capture(note: &NSNotification) -> bool {
    let name = note.name();
    let value = |key: &NSString| {
        let number = note.userInfo()?.objectForKey(key)?;
        Some(number.downcast_ref::<NSNumber>()?.unsignedIntegerValue())
    };
    // SAFETY: immutable constants from AVFAudio.
    unsafe {
        if *name == *AVAudioSessionInterruptionNotification {
            return value(AVAudioSessionInterruptionTypeKey) == Some(1); // began
        }
        if *name == *AVAudioSessionRouteChangeNotification {
            // Device added/removed, no suitable input or port reconfiguration.
            // In particular, ignore our own category change.
            return matches!(
                value(AVAudioSessionRouteChangeReasonKey),
                Some(1 | 2 | 7 | 8)
            );
        }
        *name == *AVAudioEngineConfigurationChangeNotification
    }
}

impl Drop for Observers {
    fn drop(&mut self) {
        let center = NSNotificationCenter::defaultCenter();
        for token in &self.0 {
            // SAFETY: these tokens were returned by this center.
            unsafe { center.removeObserver(token.as_ref()) };
        }
    }
}

// Record silences playback even after deactivation. Restore the previous
// category on every exit after setCategory succeeds.
pub struct AudioSession {
    pub(super) session: Retained<AnyObject>,
    category: Retained<NSString>,
    mode: Retained<NSString>,
    options: usize,
    active: bool,
}

impl AudioSession {
    pub fn observe(
        &self,
        engine: &AnyObject,
        interrupted: impl Fn() + Send + Sync + 'static,
    ) -> Observers {
        Observers::new(&self.session, engine, interrupted)
    }

    pub fn record() -> Result<Self, SpeechError> {
        let class = AnyClass::get(c"AVAudioSession").ok_or(SpeechError::AudioCapture)?;
        // SAFETY: documented AVAudioSession getters on the main thread.
        let (session, category, mode, options) = unsafe {
            let session: Retained<AnyObject> = msg_send![class, sharedInstance];
            let category = msg_send![&session, category];
            let mode = msg_send![&session, mode];
            let options = msg_send![&session, categoryOptions];
            (session, category, mode, options)
        };
        if !Self::configure(
            &session,
            &NSString::from_str("AVAudioSessionCategoryRecord"),
            &NSString::from_str("AVAudioSessionModeMeasurement"),
            0,
        ) {
            return Err(SpeechError::AudioCapture);
        }
        let mut recording = Self {
            session,
            category,
            mode,
            options,
            active: false,
        };
        if !recording.activate(true) {
            return Err(SpeechError::AudioCapture);
        }
        recording.active = true;
        Ok(recording)
    }

    fn configure(
        session: &AnyObject,
        category: &NSString,
        mode: &NSString,
        options: usize,
    ) -> bool {
        let mut error: *mut AnyObject = ptr::null_mut();
        // SAFETY: AVAudioSession accepts NSString constants and NSUInteger options.
        unsafe {
            msg_send![session, setCategory: category, mode: mode, options: options, error: &mut error]
        }
    }

    fn activate(&self, active: bool) -> bool {
        let mut error: *mut AnyObject = ptr::null_mut();
        // SAFETY: AVAudioSessionSetActiveOptionNotifyOthersOnDeactivation is valid only on release.
        unsafe {
            msg_send![&self.session, setActive: active, withOptions: usize::from(!active), error: &mut error]
        }
    }
}

impl Drop for AudioSession {
    fn drop(&mut self) {
        if self.active && !self.activate(false) {
            log::warn!("speech: could not deactivate the audio session");
        }
        if !Self::configure(&self.session, &self.category, &self.mode, self.options) {
            log::warn!("speech: could not restore the audio session");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_foundation::{NSDictionary, NSObject};
    use std::sync::mpsc;

    #[test]
    fn capture_observes_only_its_own_interruptions_and_hardware_changes() {
        let session = NSObject::new();
        let engine = NSObject::new();
        let center = NSNotificationCenter::defaultCenter();
        let (send, received) = mpsc::channel();
        let observers = Observers::new(&session, &engine, move || send.send(()).unwrap());
        // SAFETY: private sender objects isolate these synthetic notifications.
        // The payloads use AVFAudio's documented NSNumber keys and values.
        unsafe {
            let post = |name: &NSString, key: &NSString, value: usize| {
                let info = NSDictionary::from_slices(&[key], &[&*NSNumber::new_usize(value)]);
                center.postNotificationName_object_userInfo(
                    name,
                    Some(&session),
                    Some(info.cast_unchecked()),
                );
            };
            let interruption = |kind| {
                post(
                    AVAudioSessionInterruptionNotification,
                    AVAudioSessionInterruptionTypeKey,
                    kind,
                )
            };
            let route = |reason| {
                post(
                    AVAudioSessionRouteChangeNotification,
                    AVAudioSessionRouteChangeReasonKey,
                    reason,
                )
            };
            let reconfigure = |sender: &AnyObject| {
                center.postNotificationName_object(
                    AVAudioEngineConfigurationChangeNotification,
                    Some(sender),
                )
            };

            interruption(0);
            route(3);
            reconfigure(&NSObject::new());
            assert!(received.try_recv().is_err());

            interruption(1);
            received.try_recv().unwrap();
            route(2);
            received.try_recv().unwrap();
            reconfigure(&engine);
            received.try_recv().unwrap();

            drop(observers);
            interruption(1);
            route(1);
            reconfigure(&engine);
            assert!(received.try_recv().is_err());
        }
    }
}
