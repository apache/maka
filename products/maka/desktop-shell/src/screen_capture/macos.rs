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

use super::{Changes, INTERVAL, Latest, ScreenConfig, dimensions, mapped_pixels};
use block2::RcBlock;
use dispatch2::DispatchQueue;
use nsh_platform_macos::{
    objc2::{
        AllocAnyThread, DefinedClass, define_class, msg_send, rc::Retained, runtime::ProtocolObject,
    },
    objc2_foundation::{
        NSArray, NSDictionary, NSError, NSNumber, NSObject, NSObjectProtocol, NSString,
    },
};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{CGDirectDisplayID, CGMainDisplayID, CGPreflightScreenCaptureAccess};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_32BGRA,
};
use objc2_screen_capture_kit::{
    SCCaptureResolutionType, SCContentFilter, SCFrameStatus, SCShareableContent, SCStream,
    SCStreamConfiguration, SCStreamDelegate, SCStreamFrameInfoStatus, SCStreamOutput,
    SCStreamOutputType,
};
use std::sync::{Mutex, mpsc};
use std::time::Instant;

type Request = (Retained<SCContentFilter>, Retained<SCStreamConfiguration>);

pub fn screenshot_request(
    content: &SCShareableContent,
    display: CGDirectDisplayID,
    scale: f64,
) -> Result<Request, String> {
    request(content, display, Mode::Screenshot(scale))
}

enum Mode<'a> {
    Screenshot(f64),
    Stream(&'a ScreenConfig),
}

fn capture_configuration(mode: &Mode<'_>) -> Retained<SCStreamConfiguration> {
    // SAFETY: the new configuration is exclusively owned until handed to ScreenCaptureKit.
    unsafe {
        let config = SCStreamConfiguration::new();
        config.setShowsCursor(matches!(mode, Mode::Stream(_)));
        config
    }
}

#[test]
fn only_live_sharing_captures_the_cursor() {
    let stream = capture_configuration(&Mode::Stream(&ScreenConfig::default()));
    let screenshot = capture_configuration(&Mode::Screenshot(1.));
    // SAFETY: both configurations remain live while reading their properties.
    unsafe {
        assert!(stream.showsCursor());
        assert!(!screenshot.showsCursor());
    }
}

fn request(
    content: &SCShareableContent,
    display: CGDirectDisplayID,
    mode: Mode<'_>,
) -> Result<Request, String> {
    // SAFETY: ScreenCaptureKit owns the snapshot and the returned filter retains its selections.
    unsafe {
        let screen = content
            .displays()
            .iter()
            .find(|candidate| candidate.displayID() == display)
            .ok_or("ScreenCaptureKit does not list the display")?;
        let pid = std::process::id() as i32;
        let config = capture_configuration(&mode);
        let filter = match mode {
            Mode::Screenshot(scale) => {
                let floating: Vec<_> = content
                    .windows()
                    .iter()
                    .filter(|window| {
                        window.windowLayer() != 0
                            && window
                                .owningApplication()
                                .is_some_and(|app| app.processID() == pid)
                    })
                    .collect();
                config.setWidth((screen.width() as f64 * scale).round() as usize);
                config.setHeight((screen.height() as f64 * scale).round() as usize);
                config.setCaptureResolution(SCCaptureResolutionType::Best);
                SCContentFilter::initWithDisplay_excludingWindows(
                    SCContentFilter::alloc(),
                    &screen,
                    &NSArray::from_retained_slice(&floating),
                )
            }
            Mode::Stream(options) => {
                let (width, height) = (screen.width(), screen.height());
                if width <= 0 || height <= 0 {
                    return Err(format!(
                        "Invalid ScreenCaptureKit display size: {width}x{height}"
                    ));
                }
                let (width, height) = dimensions(width as usize, height as usize, options.max_edge);
                config.setWidth(width);
                config.setHeight(height);
                config.setMinimumFrameInterval(CMTime::new(INTERVAL.as_millis() as i64, 1000));
                config.setPixelFormat(kCVPixelFormatType_32BGRA);
                config.setQueueDepth(3);
                let own: Vec<_> = content
                    .applications()
                    .iter()
                    .filter(|app| app.processID() == pid)
                    .collect();
                let visible = crate::window_list::shareable(pid)?;
                // SCK exceptions invert application membership. New windows of the excluded
                // application must stay hidden even when created after capture starts.
                let exceptions: Vec<_> = content
                    .windows()
                    .iter()
                    .filter(|window| {
                        let id = window.windowID();
                        let excluded = options.exclude_windows.contains(&(id as usize));
                        if !own.is_empty()
                            && window
                                .owningApplication()
                                .is_some_and(|owner| owner.processID() == pid)
                        {
                            !excluded && visible.contains(&id)
                        } else {
                            excluded
                        }
                    })
                    .collect();
                SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
                    SCContentFilter::alloc(),
                    &screen,
                    &NSArray::from_retained_slice(&own),
                    &NSArray::from_retained_slice(&exceptions),
                )
            }
        };
        Ok((filter, config))
    }
}

struct State {
    latest: Latest,
    changes: Mutex<Changes>,
}

struct PixelLock<'a> {
    buffer: &'a CVPixelBuffer,
    latest: &'a Latest,
}

impl Drop for PixelLock<'_> {
    fn drop(&mut self) {
        // SAFETY: paired with a successful read-only lock on this retained buffer.
        let code = unsafe {
            CVPixelBufferUnlockBaseAddress(self.buffer, CVPixelBufferLockFlags::ReadOnly)
        };
        if code != 0 {
            self.latest
                .publish(Err(format!("CVPixelBufferUnlockBaseAddress: {code}")));
        }
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "MakaScreenOutput"]
    #[ivars = State]
    struct Output;
    unsafe impl NSObjectProtocol for Output {}
    unsafe impl SCStreamDelegate for Output {
        #[unsafe(method(stream:didStopWithError:))]
        fn stopped(&self, _stream: &SCStream, error: &NSError) {
            self.ivars().latest.publish(Err(error.to_string()));
        }
    }
    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn frame(&self, _stream: &SCStream, sample: &CMSampleBuffer, _kind: SCStreamOutputType) {
            // SAFETY: SCK supplies a sample attachment dictionary with a numeric status.
            // A complete BGRA sample has one plane, readable until the matching unlock.
            unsafe {
                let Some(array) = sample.sample_attachments_array(false) else {
                    return;
                };
                let metadata: &NSArray<NSDictionary<NSString, NSNumber>> =
                    &*CFRetained::as_ptr(&array).as_ptr().cast();
                let status = metadata
                    .firstObject()
                    .and_then(|d| d.objectForKey(SCStreamFrameInfoStatus));
                if !status.is_some_and(|s| s.integerValue() == SCFrameStatus::Complete.0) {
                    return;
                }
                let Some(buffer) = sample.image_buffer() else {
                    return;
                };
                let flags = CVPixelBufferLockFlags::ReadOnly;
                let code = CVPixelBufferLockBaseAddress(&buffer, flags);
                if code != 0 {
                    self.ivars()
                        .latest
                        .publish(Err(format!("CVPixelBufferLockBaseAddress: {code}")));
                    return;
                }
                let lock = PixelLock {
                    buffer: &buffer,
                    latest: &self.ivars().latest,
                };
                let size = (
                    CVPixelBufferGetWidth(&buffer),
                    CVPixelBufferGetHeight(&buffer),
                );
                let stride = CVPixelBufferGetBytesPerRow(&buffer);
                let pixels = match mapped_pixels(
                    &lock,
                    CVPixelBufferGetBaseAddress(&buffer).cast(),
                    stride,
                    size,
                ) {
                    Ok(pixels) => pixels,
                    Err(error) => return self.ivars().latest.publish(Err(error)),
                };
                let cursor = objc2_app_kit::NSEvent::mouseLocation();
                let frame = self.ivars().changes.lock().unwrap().frame(
                    pixels,
                    stride,
                    size,
                    size,
                    (cursor.x, cursor.y),
                    Instant::now(),
                );
                if let Some(frame) = frame {
                    self.ivars().latest.publish(Ok(frame));
                }
            }
        }
    }
);

pub(super) struct Stream {
    stream: Retained<SCStream>,
    output: Retained<Output>,
}

// SAFETY: SCStream supports background control. Its output shares only synchronized state.
unsafe impl Send for Stream {}

impl Stream {
    pub(super) fn start(config: ScreenConfig, latest: Latest) -> Result<Self, String> {
        if !CGPreflightScreenCaptureAccess() {
            return Err("macOS Screen Recording permission required in System Settings > Privacy & Security".into());
        }
        let (tx, rx) = mpsc::channel();
        let found = RcBlock::new(
            move |content: *mut SCShareableContent, error: *mut NSError| {
                // SAFETY: the callback arguments live for this invocation. The output and stream
                // are retained before returning to SCK, which only weakly retains its delegate.
                let result = unsafe {
                    match content.as_ref() {
                        Some(content) => request(content, CGMainDisplayID(), Mode::Stream(&config))
                            .map(|(filter, configuration)| {
                                let allocated = Output::alloc().set_ivars(State {
                                    latest: latest.clone(),
                                    changes: Mutex::default(),
                                });
                                let output: Retained<Output> = msg_send![super(allocated), init];
                                let stream = SCStream::initWithFilter_configuration_delegate(
                                    SCStream::alloc(),
                                    &filter,
                                    &configuration,
                                    Some(ProtocolObject::from_ref(&*output)),
                                );
                                Self { stream, output }
                            }),
                        None => Err(error
                            .as_ref()
                            .map(ToString::to_string)
                            .unwrap_or_else(|| "ScreenCaptureKit returned no content".into())),
                    }
                };
                let _ = tx.send(result);
            },
        );
        // SAFETY: SCK copies the completion block; the stream retains the serial sample queue.
        unsafe {
            SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
                false, false, &found,
            );
            let capture = rx.recv().map_err(|e| e.to_string())??;
            let queue = DispatchQueue::new("org.apache.maka.screen", None);
            capture
                .stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    ProtocolObject::from_ref(&*capture.output),
                    SCStreamOutputType::Screen,
                    Some(&queue),
                )
                .map_err(|e| e.to_string())?;
            capture.control(true)?;
            Ok(capture)
        }
    }

    fn control(&self, start: bool) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        let done = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: SCK passes a nullable NSError valid for the call.
            let _ = tx.send(unsafe { error.as_ref() }.map(ToString::to_string));
        });
        // SAFETY: SCK copies the block and reports completion on its own queue.
        unsafe {
            if start {
                self.stream.startCaptureWithCompletionHandler(Some(&done))
            } else {
                self.stream.stopCaptureWithCompletionHandler(Some(&done))
            }
        }
        match rx.recv().map_err(|e| e.to_string())? {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    pub(super) fn stop(self) -> Result<(), String> {
        let stopped = self.control(false);
        // SAFETY: remove the same retained output registered at startup.
        let removed = unsafe {
            self.stream.removeStreamOutput_type_error(
                ProtocolObject::from_ref(&*self.output),
                SCStreamOutputType::Screen,
            )
        }
        .map_err(|e| e.to_string());
        stopped.and(removed)
    }
}
