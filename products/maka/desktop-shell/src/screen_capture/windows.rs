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

use super::{Changes, INTERVAL, Latest, ScreenConfig, dimensions, mapped_pixels, pending::Pending};
use std::{sync::Arc, thread, time::Instant};
use windows::{
    Foundation::{TimeSpan, TypedEventHandler},
    Graphics::{
        Capture::{
            Direct3D11CaptureFrame, Direct3D11CaptureFramePool as Pool, GraphicsCaptureItem,
            GraphicsCaptureSession, IGraphicsCaptureSession5,
        },
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Foundation::{E_INVALIDARG, E_NOINTERFACE, HMODULE, HWND, POINT},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::*,
            Dxgi::{
                Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
                IDXGIDevice,
            },
            Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint},
        },
        System::{
            Com::{CO_MTA_USAGE_COOKIE, CoDecrementMTAUsage, CoIncrementMTAUsage},
            WinRT::{
                Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
                Graphics::Capture::IGraphicsCaptureItemInterop,
            },
        },
        UI::WindowsAndMessaging::{GetCursorPos, GetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE},
    },
    core::{IInspectable, Interface, factory},
};

struct Apartment(CO_MTA_USAGE_COOKIE);

// SAFETY: COM permits releasing an MTA usage cookie on a different thread.
unsafe impl Send for Apartment {}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: balances the one successful increment owned by this guard.
        if let Err(error) = unsafe { CoDecrementMTAUsage(self.0) } {
            eprintln!("Release capture MTA: {error}");
        }
    }
}

pub(super) struct Stream {
    session: GraphicsCaptureSession,
    pool: Pool,
    item: GraphicsCaptureItem,
    arrived: i64,
    closed: i64,
    pending: Arc<Pending<(Frame, POINT)>>,
    worker: thread::JoinHandle<()>,
    _apartment: Apartment,
}

impl Stream {
    pub(super) fn start(config: ScreenConfig, latest: Latest) -> Result<Self, String> {
        for id in config.exclude_windows {
            let mut affinity = 0;
            // SAFETY: Windows validates the HWND; affinity is writable for the call.
            unsafe { GetWindowDisplayAffinity(HWND(id as *mut _), &mut affinity) }
                .map_err(|e| e.to_string())?;
            if affinity != WDA_EXCLUDEFROMCAPTURE.0 {
                return Err(format!(
                    "Window {id} requires WDA_EXCLUDEFROMCAPTURE (capture=false)"
                ));
            }
        }
        Self::open(config.max_edge, latest).map_err(|e| format!("Windows Graphics Capture: {e}"))
    }

    fn open(edge: std::num::NonZeroU32, latest: Latest) -> windows::core::Result<Self> {
        // SAFETY: the MTA is retained until the WinRT objects have been released.
        let apartment = Apartment(unsafe { CoIncrementMTAUsage()? });
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        // SAFETY: the primary monitor is a borrowed desktop handle.
        let item: GraphicsCaptureItem = unsafe {
            interop
                .CreateForMonitor(MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY))?
        };
        let size = item.Size()?;
        if size.Width <= 0 || size.Height <= 0 {
            return Err(windows::core::Error::new(
                E_INVALIDARG,
                "Invalid WGC monitor size",
            ));
        }
        let mut device = None;
        // SAFETY: the out pointer is live. D3D returns a device on success.
        let (device, winrt) = unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )?;
            let device = device.unwrap();
            let winrt: IDirect3DDevice =
                CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)?.cast()?;
            (device, winrt)
        };
        // WGC needs a free surface while one is mapped and one awaits its deadline.
        let pool =
            Pool::CreateFreeThreaded(&winrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 3, size)?;
        let session = pool.CreateCaptureSession(&item)?;
        session.SetIsCursorCaptureEnabled(true)?;
        // MinUpdateInterval was added in Windows 11 24H2.
        match session.cast::<IGraphicsCaptureSession5>() {
            Ok(_) => session.SetMinUpdateInterval(TimeSpan {
                Duration: (INTERVAL.as_nanos() / 100) as i64,
            })?,
            Err(e) if e.code() == E_NOINTERFACE => (),
            Err(e) => return Err(e),
        }
        let mut readback = Readback::new(&device, size, edge)?;
        let pending = Arc::new(Pending::new());
        let closed_slot = latest.clone();
        let closed = item.Closed(&TypedEventHandler::new(move |_, _| {
            closed_slot.publish(Err("Windows capture display closed".into()));
            Ok(())
        }))?;
        let frames = pending.clone();
        let errors = latest.clone();
        let arrived = pool.FrameArrived(&TypedEventHandler::<Pool, IInspectable>::new(
            move |sender, _| {
                let result = sender.ok().and_then(|pool| {
                    loop {
                        match pool.TryGetNextFrame() {
                            Ok(frame) => {
                                let frame = Frame(frame);
                                let mut cursor = POINT::default();
                                // SAFETY: the output point is writable during the call.
                                unsafe { GetCursorPos(&mut cursor)? };
                                frames.replace((frame, cursor));
                            }
                            // windows-rs represents S_OK with a null frame as Error::empty().
                            Err(e) if e.code().is_ok() => break Ok(()),
                            Err(e) => break Err(e),
                        }
                    }
                });
                if let Err(error) = result {
                    errors.publish(Err(format!("Windows Graphics Capture: {error}")));
                }
                Ok(())
            },
        ))?;
        let queue = pending.clone();
        let worker = thread::Builder::new()
            .name("maka-wgc".into())
            .spawn(move || {
                let mut due = Instant::now();
                while let Some((frame, cursor)) = queue.next(due) {
                    let now = Instant::now();
                    due = now + INTERVAL;
                    match readback.copy(&frame.0, cursor, now) {
                        Ok(Some(image)) => latest.publish(Ok(image)),
                        Ok(None) => (),
                        Err(error) => {
                            latest.publish(Err(format!("WGC readback: {error}")));
                            break;
                        }
                    }
                }
            })
            .map_err(|e| {
                windows::core::Error::new(windows::Win32::Foundation::E_FAIL, e.to_string())
            })?;
        let capture = Self {
            session,
            pool,
            item,
            arrived,
            closed,
            pending,
            worker,
            _apartment: apartment,
        };
        if let Err(error) = capture.session.StartCapture() {
            if let Err(cleanup) = capture.stop() {
                eprintln!("WGC startup cleanup: {cleanup}");
            }
            return Err(error);
        }
        Ok(capture)
    }

    pub(super) fn stop(self) -> Result<(), String> {
        let removed = self
            .pool
            .RemoveFrameArrived(self.arrived)
            .and(self.item.RemoveClosed(self.closed));
        self.pending.close();
        let joined = self.worker.join();
        removed
            .and(self.session.Close())
            .and(self.pool.Close())
            .map_err(|e| e.to_string())?;
        joined.map_err(|_| "WGC readback worker panicked".into())
    }
}

#[test]
#[ignore = "requires an interactive Windows desktop with D3D11"]
fn captures_the_cursor() {
    let stream = Stream::start(ScreenConfig::default(), Latest::default()).unwrap();
    let enabled = stream.session.IsCursorCaptureEnabled().unwrap();
    stream.stop().unwrap();
    assert!(enabled);
}

struct Frame(Direct3D11CaptureFrame);

impl Drop for Frame {
    fn drop(&mut self) {
        if let Err(error) = self.0.Close() {
            eprintln!("Release WGC frame: {error}");
        }
    }
}

struct Mapping<'a>(&'a ID3D11DeviceContext, &'a ID3D11Texture2D);

impl Drop for Mapping<'_> {
    fn drop(&mut self) {
        // SAFETY: subresource zero is mapped on this context for the guard's lifetime.
        unsafe { self.0.Unmap(self.1, 0) };
    }
}

struct Readback {
    context: ID3D11DeviceContext,
    staging: ID3D11Texture2D,
    size: SizeInt32,
    output: (usize, usize),
    changes: Changes,
}

impl Readback {
    fn new(
        device: &ID3D11Device,
        size: SizeInt32,
        edge: std::num::NonZeroU32,
    ) -> windows::core::Result<Self> {
        let mut staging = None;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.Width as u32,
            Height: size.Height as u32,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        // SAFETY: the staging texture matches the pool's dimensions and format.
        let context = unsafe {
            device.CreateTexture2D(&desc, None, Some(&mut staging))?;
            device.GetImmediateContext()?
        };
        Ok(Self {
            context,
            staging: staging.unwrap(),
            size,
            output: dimensions(desc.Width as usize, desc.Height as usize, edge),
            changes: Changes::default(),
        })
    }

    fn copy(
        &mut self,
        frame: &Direct3D11CaptureFrame,
        cursor: POINT,
        now: Instant,
    ) -> windows::core::Result<Option<maka_room_media::MediaFrame>> {
        if frame.ContentSize()? != self.size {
            return Err(windows::core::Error::new(
                E_INVALIDARG,
                "Windows capture display size changed",
            ));
        }
        let surface: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
        // SAFETY: the readback thread exclusively owns the context. The source and
        // staging texture match the pool and the guard outlives all mapped reads.
        unsafe {
            let source: ID3D11Texture2D = surface.GetInterface()?;
            self.context.CopyResource(&self.staging, &source);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            let mapping = Mapping(&self.context, &self.staging);
            let stride = map.RowPitch as usize;
            let size = (self.size.Width as usize, self.size.Height as usize);
            let bytes = mapped_pixels(&mapping, map.pData.cast(), stride, size)
                .map_err(|e| windows::core::Error::new(E_INVALIDARG, e))?;
            Ok(self.changes.frame(
                bytes,
                stride,
                size,
                self.output,
                (cursor.x.into(), cursor.y.into()),
                now,
            ))
        }
    }
}
