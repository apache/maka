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
    objc2_app_kit::{NSRunningApplication, NSScreen, NSWindow},
    objc2_foundation::{NSPoint, NSRect, NSSize, NSString},
};

/// Only for a newly opened permission utility, never its parent workbench or a
/// same-key focus: the user may have moved an existing utility deliberately.
pub(crate) fn configure(window: &NSWindow, workbench: Option<&NSWindow>) {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GuidePlacement {
    Missing,
    Background,
    Visible,
}

pub(crate) fn place_guide(window: &NSWindow, moved: bool) -> GuidePlacement {
    use GuidePlacement::*;
    let Some(app) = NSRunningApplication::runningApplicationsWithBundleIdentifier(
        &NSString::from_str("com.apple.systempreferences"),
    )
    .firstObject() else {
        return Missing;
    };
    if !app.isActive() {
        return Background;
    }
    // A sheet may be in front of the main window. Prefer the largest normal window.
    let Some(bounds) = crate::window_list::on_screen(Some(app.processIdentifier()))
        .into_iter()
        .map(|w| w.bounds)
        .max_by(|a, b| area(*a).total_cmp(&area(*b)))
    else {
        return Missing;
    };
    if moved {
        return Visible;
    }
    let screens = NSScreen::screens(window.mtm());
    let Some(primary) = screens.firstObject() else {
        return Missing;
    };
    let settings = appkit_bounds(bounds, primary.frame().max().y);
    let frame = guide_frame(
        window.frame().size,
        settings,
        screens.iter().map(|s| (s.frame(), s.visibleFrame())),
        primary.visibleFrame(),
        if window.level() == objc2_app_kit::NSNormalWindowLevel {
            GuideSurface::Setup
        } else {
            GuideSurface::Panel
        },
    );
    let Some(frame) = frame else {
        return Missing;
    };
    if window.frame() != frame {
        window.setFrame_display(frame, false);
    }
    Visible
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

enum GuideSurface {
    Setup,
    Panel,
}

fn guide_frame(
    size: NSSize,
    settings: NSRect,
    screens: impl IntoIterator<Item = (NSRect, NSRect)>,
    fallback: NSRect,
    surface: GuideSurface,
) -> Option<NSRect> {
    let overlap = |frame: NSRect| {
        let width = frame.max().x.min(settings.max().x) - frame.min().x.max(settings.min().x);
        let height = frame.max().y.min(settings.max().y) - frame.min().y.max(settings.min().y);
        width.max(0.) * height.max(0.)
    };
    let Some((_, visible)) = screens
        .into_iter()
        .filter(|(f, _)| overlap(*f) > 0.)
        .max_by(|(a, _), (b, _)| overlap(*a).total_cmp(&overlap(*b)))
    else {
        return Some(corner(size, fallback));
    };
    const GAP: f64 = 8.;
    if visible.size.width < size.width || visible.size.height < size.height {
        return None;
    }
    let max_x = visible.max().x - size.width;
    let max_y = visible.max().y - size.height;
    let sidebar = (settings.size.width - size.width).clamp(0., 220.);
    let x = (settings.mid().x + (sidebar - size.width) / 2.)
        .round()
        .clamp(visible.min().x, max_x);
    let y = (settings.mid().y - size.height / 2.)
        .round()
        .clamp(visible.min().y, max_y);
    let origins = [
        NSPoint::new(x, settings.min().y - GAP - size.height),
        NSPoint::new((settings.max().x + GAP).max(visible.min().x), y),
        NSPoint::new((settings.min().x - GAP - size.width).min(max_x), y),
        NSPoint::new(x, settings.max().y + GAP),
    ];
    let origin = origins
        .into_iter()
        .find(|p| {
            (visible.min().x..=max_x).contains(&p.x) && (visible.min().y..=max_y).contains(&p.y)
        })
        .unwrap_or_else(|| match surface {
            GuideSurface::Setup => {
                let left = settings.min().x - visible.min().x;
                let right = visible.max().x - settings.max().x;
                NSPoint::new(
                    if left >= right {
                        visible.min().x
                    } else {
                        max_x
                    },
                    y,
                )
            }
            GuideSurface::Panel => {
                NSPoint::new(x, (settings.min().y + 64.).clamp(visible.min().y, max_y))
            }
        });
    Some(NSRect::new(origin, size))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
    }

    #[test]
    fn guide_stays_on_the_settings_display_even_when_only_the_other_display_has_space() {
        let right = rect(0., 0., 1440., 900.);
        let left = rect(-1280., 0., 1280., 800.);
        let visible = rect(-1280., 52., 1280., 720.);
        let displays = [(right, right), (left, visible)];
        let size = NSSize::new(420., 164.);
        for settings in [
            left,
            rect(-1040., 100., 800., 600.),
            rect(-480., 85., 800., 650.),
        ] {
            let guide = guide_frame(size, settings, displays, right, GuideSurface::Panel).unwrap();
            assert!(guide.min().x >= visible.min().x && guide.max().x <= visible.max().x);
            assert!(guide.min().y >= visible.min().y && guide.max().y <= visible.max().y);
        }
    }

    #[test]
    fn setup_exposes_the_drag_row_when_it_cannot_fit_beside_settings() {
        let display = rect(0., 0., 1280., 800.);
        for settings in [rect(300., 80., 680., 640.), rect(160., 80., 680., 640.)] {
            let setup = guide_frame(
                NSSize::new(500., 420.),
                settings,
                [(display, display)],
                display,
                GuideSurface::Setup,
            )
            .unwrap();
            assert!(setup.min().x >= display.min().x && setup.max().x <= display.max().x);
            let exposed = (settings.min().x - setup.min().x).max(setup.max().x - settings.max().x);
            assert!(exposed >= 300.);
        }
    }

    #[test]
    fn guide_prefers_open_space_below_the_content_pane() {
        let display = rect(0., 0., 1440., 900.);
        let settings = rect(300., 230., 800., 600.);
        let guide = guide_frame(
            NSSize::new(420., 164.),
            settings,
            [(display, display)],
            display,
            GuideSurface::Panel,
        )
        .unwrap();
        assert!(guide.max().y < settings.min().y);
        assert!(guide.mid().x > settings.mid().x && guide.max().x <= settings.max().x);
    }
}
