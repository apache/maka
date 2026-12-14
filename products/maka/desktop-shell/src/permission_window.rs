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

//! Native presentation policy shared by the two macOS permission-window hosts.

use nsh_platform_macos::{
    objc2::MainThreadOnly,
    objc2_app_kit::{NSFloatingWindowLevel, NSRunningApplication, NSScreen, NSWindow},
    objc2_foundation::{NSPoint, NSRect, NSSize, NSString},
};

/// Only for a newly opened permission utility, never its parent workbench or a
/// same-key focus: the user may have moved an existing utility deliberately.
pub(crate) fn configure(window: &NSWindow, workbench: Option<&NSWindow>) {
    window.setLevel(NSFloatingWindowLevel);
    let screen = workbench
        .and_then(NSWindow::screen)
        .or_else(|| NSScreen::mainScreen(window.mtm()))
        .or_else(|| window.screen());
    if let Some(screen) = screen {
        let visible = screen.visibleFrame();
        let size = fit(window.frame().size, visible);
        let center = workbench.map_or(visible, NSWindow::frame).mid();
        let origin = NSPoint::new(
            (center.x - size.width / 2.).clamp(visible.min().x, visible.max().x - size.width),
            (center.y - size.height / 2.).clamp(visible.min().y, visible.max().y - size.height),
        );
        window.setFrame_display(NSRect::new(origin, size), false);
    }
}

/// Called only for the nonactivating Settings guide, while its lease is live.
pub(crate) fn place_guide(window: &NSWindow, moved: bool) -> Option<bool> {
    let mtm = window.mtm();
    let screens = NSScreen::screens(mtm);
    let primary = screens.firstObject()?;
    let fallback = NSScreen::mainScreen(mtm)
        .unwrap_or_else(|| primary.clone())
        .visibleFrame();
    let settings = NSRunningApplication::runningApplicationsWithBundleIdentifier(
        &NSString::from_str("com.apple.systempreferences"),
    )
    .firstObject()
    .and_then(|app| {
        // A sheet may be in front of the main window. Prefer the largest normal window.
        crate::window_list::on_screen(Some(app.processIdentifier()))
            .into_iter()
            .map(|w| w.bounds)
            .max_by(|a, b| area(*a).total_cmp(&area(*b)))
    })
    .map(|bounds| appkit_bounds(bounds, primary.frame().max().y));
    let settings = settings?;
    if moved {
        return Some(true);
    }
    let frame = guide_frame(
        window.frame().size,
        settings,
        screens.iter().map(|s| (s.frame(), s.visibleFrame())),
        fallback,
    );
    let Some(frame) = frame else {
        return Some(false);
    };
    if window.frame() != frame {
        window.setFrame_display(frame, false);
    }
    Some(true)
}

fn appkit_bounds(cg: NSRect, primary_top: f64) -> NSRect {
    NSRect::new(NSPoint::new(cg.min().x, primary_top - cg.max().y), cg.size)
}

fn fit(size: NSSize, visible: NSRect) -> NSSize {
    NSSize::new(
        size.width.min(visible.size.width),
        size.height.min(visible.size.height),
    )
}

fn corner(size: NSSize, visible: NSRect) -> NSRect {
    let size = fit(size, visible);
    NSRect::new(
        NSPoint::new(
            (visible.max().x - size.width - 16.).max(visible.min().x),
            (visible.max().y - size.height - 16.).max(visible.min().y),
        ),
        size,
    )
}

fn area(rect: NSRect) -> f64 {
    rect.size.width * rect.size.height
}

fn guide_frame(
    size: NSSize,
    settings: NSRect,
    screens: impl IntoIterator<Item = (NSRect, NSRect)>,
    fallback: NSRect,
) -> Option<NSRect> {
    let screens: Vec<_> = screens.into_iter().collect();
    let overlap = |frame: NSRect| {
        let width = frame.max().x.min(settings.max().x) - frame.min().x.max(settings.min().x);
        let height = frame.max().y.min(settings.max().y) - frame.min().y.max(settings.min().y);
        width.max(0.) * height.max(0.)
    };
    let Some((_, visible)) = screens
        .iter()
        .filter(|(f, _)| overlap(*f) > 0.)
        .max_by(|(a, _), (b, _)| overlap(*a).total_cmp(&overlap(*b)))
    else {
        return Some(corner(size, fallback));
    };
    const GAP: f64 = 8.;
    for visible in
        std::iter::once(visible).chain(screens.iter().map(|(_, v)| v).filter(|v| *v != visible))
    {
        if visible.size.width < size.width || visible.size.height < size.height {
            continue;
        }
        let max_x = visible.max().x - size.width;
        let max_y = visible.max().y - size.height;
        let x = (settings.mid().x - size.width / 2.)
            .round()
            .clamp(visible.min().x, max_x);
        let y = (settings.mid().y - size.height / 2.)
            .round()
            .clamp(visible.min().y, max_y);
        for origin in [
            NSPoint::new(x, (settings.min().y - GAP - size.height).min(max_y)),
            NSPoint::new(x, (settings.max().y + GAP).max(visible.min().y)),
            NSPoint::new((settings.max().x + GAP).max(visible.min().x), y),
            NSPoint::new((settings.min().x - GAP - size.width).min(max_x), y),
        ] {
            if (visible.min().x..=max_x).contains(&origin.x)
                && (visible.min().y..=max_y).contains(&origin.y)
            {
                return Some(NSRect::new(origin, size));
            }
        }
    }
    None
}
