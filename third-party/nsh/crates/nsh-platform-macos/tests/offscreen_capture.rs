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

//! Verifies that [`OffscreenSurface`] renders native views and text to Retina
//! PNGs without ever ordering a window onto the screen.

#[cfg(target_os = "macos")]
fn main() {
    macos::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod macos {
    use std::time::Duration;

    use nsh_core::{Color, element::Root, prelude::*};
    use nsh_platform_macos::{
        AppOptions, OffscreenSurface,
        objc2::{MainThreadMarker, Message, rc::Retained},
        objc2_app_kit::{NSAccessibility, NSView},
    };

    #[component]
    fn Card() -> impl IntoElement {
        view()
            .test_id("shot-ready")
            .w(px(320.0))
            .h(px(140.0))
            .bg(Color::rgba(0xFF, 0xFF, 0xFF, 0xFF))
            .p(px(16.0))
            .child(
                view()
                    .bg(Color::rgba(0x1F, 0x29, 0x37, 0xFF))
                    .rounded(px(8.0))
                    .p(px(12.0))
                    .child(
                        text("Offscreen Retina Capture")
                            .text_color(Color::rgba(0xF9, 0xFA, 0xFB, 0xFF)),
                    ),
            )
    }

    fn find(view: &NSView, id: &str) -> Option<Retained<NSView>> {
        if view
            .accessibilityIdentifier()
            .is_some_and(|ident| ident.to_string() == id)
        {
            return Some(view.retain());
        }
        view.subviews().iter().find_map(|child| find(&child, id))
    }

    fn png_dimensions(bytes: &[u8]) -> (u32, u32) {
        assert!(bytes.len() > 24, "PNG output is too short");
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "missing PNG signature");
        assert_eq!(&bytes[12..16], b"IHDR", "missing PNG IHDR chunk");
        let w = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
        let h = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
        (w, h)
    }

    pub(super) fn run() {
        let mtm = MainThreadMarker::new().expect("main thread");
        let surface = OffscreenSurface::new(
            mtm,
            AppOptions {
                size: (320, 140),
                ..AppOptions::default()
            },
        );
        assert!(
            !surface.window().isVisible(),
            "offscreen surface must never order its window on screen"
        );
        assert!(
            surface.window().ignoresMouseEvents(),
            "offscreen surface window must ignore mouse events"
        );
        assert!(
            !surface.window().hasShadow(),
            "offscreen surface window must not draw a shadow"
        );

        surface.load(Root::of::<Card>());
        assert!(
            surface.wait_until(Duration::from_secs(5), |root| {
                find(root, "shot-ready").is_some()
            }),
            "offscreen Card never mounted"
        );
        surface.pump(Duration::from_millis(80));

        assert!(
            !surface.window().isVisible(),
            "loading and pumping must not order the offscreen window on screen"
        );

        assert!(surface.capture_png(Some(0.0)).is_err());
        assert!(surface.capture_png(Some(f32::NAN)).is_err());

        let rep = surface.capture_bitmap(Some(2.0)).expect("2x bitmap");
        assert_eq!(rep.pixelsWide(), 640);
        assert_eq!(rep.pixelsHigh(), 280);
        let len = (rep.bytesPerRow() * rep.pixelsHigh()) as usize;
        // SAFETY: `rep` owns `len` RGBA bytes on the main thread.
        let pixels = unsafe { std::slice::from_raw_parts(rep.bitmapData(), len) };
        let stride = rep.bytesPerRow() as usize;
        let pixel = |x: usize, y: usize| -> [u8; 4] {
            let offset = y * stride + x * 4;
            [
                pixels[offset],
                pixels[offset + 1],
                pixels[offset + 2],
                pixels[offset + 3],
            ]
        };
        let bg = pixel(4, 4);
        let card = pixel(40, 40);
        assert_eq!(bg[3], 255, "outer background should be opaque");
        assert!(
            bg[0] > 240 && bg[1] > 240 && bg[2] > 240,
            "expected white background, got {bg:?}"
        );
        assert!(
            card[0] < 60 && card[1] < 70 && card[2] < 90,
            "expected dark card, got {card:?}"
        );
        let has_text_pixels = (48..140).any(|y| {
            (48..420).any(|x| {
                let p = pixel(x, y);
                p[0] > 180 && p[1] > 180 && p[2] > 180
            })
        });
        assert!(
            has_text_pixels,
            "expected rendered text pixels inside the dark card"
        );

        let png = surface.capture_png(Some(2.0)).expect("2x PNG");
        assert_eq!(png_dimensions(&png), (640, 280));
        assert!(
            !surface.window().isVisible(),
            "capturing must leave the offscreen window unordered"
        );

        let native_png = surface.capture_png(None).expect("native-scale PNG");
        let (nw, nh) = png_dimensions(&native_png);
        assert!(
            nw >= 320 && nh >= 140,
            "unexpected native PNG size: {nw}x{nh}"
        );

        println!("offscreen_capture: ok ({nw}x{nh} native, 640x280 @2x)");
    }
}
