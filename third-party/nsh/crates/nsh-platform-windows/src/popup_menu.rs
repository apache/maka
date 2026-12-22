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

//! Custom-drawn Direct2D popup menu styled to match Maka's floating menus
//! (rounded corners, subtle hairline border, compact rows, optional icons,
//! scrollable overflow, and no wasted left gutter when items carry neither
//! checkmarks nor icons).
//!
//! When High Contrast or a screen reader is active, or if Direct2D creation or
//! rendering fails, callers automatically fall back to the native Win32
//! `TrackPopupMenuEx` (`HMENU`) path in [`crate::chrome`].

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Once,
};

use nsh_core::{
    Color, ImageSource,
    desktop::{MenuItem, MenuLabels, MenuRole, menu_icon},
};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Direct2D::{
                Common::{
                    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED,
                    D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
                },
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES,
                D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_FEATURE_LEVEL_DEFAULT,
                D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
                D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, ID2D1DCRenderTarget,
            },
            DirectWrite::{
                DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_TRIMMING,
                DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
                IDWriteTextFormat, IDWriteTextLayout,
            },
            Dwm::{
                DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
                DWMWCP_ROUND, DwmSetWindowAttribute,
            },
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::{
                BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC,
                DeleteObject, EndPaint, GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST,
                MONITORINFO, MonitorFromPoint, PAINTSTRUCT, SRCCOPY, ScreenToClient, SelectObject,
            },
        },
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            Input::KeyboardAndMouse::{
                ReleaseCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VIRTUAL_KEY, VK_DOWN,
                VK_END, VK_ESCAPE, VK_F10, VK_HOME, VK_LEFT, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN,
                VK_RIGHT, VK_SPACE, VK_UP,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, HSTRING, PCWSTR, w},
};
use windows_numerics::Vector2;

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_UNICHAR: u32 = 0x0109;
const CLASS_NAME: PCWSTR = w!("NshCustomPopupMenu");

const OUTER_PAD: f32 = 4.0;
const BASE_ROW_HEIGHT: f32 = 30.0;
const SEP_HEIGHT: f32 = 9.0;
const ROW_PAD_X: f32 = 10.0;
const ROW_RADIUS: f32 = 6.0;
const BASE_CHECK_LANE: f32 = 18.0;
const BASE_ICON_SIZE: f32 = 16.0;
const ICON_GAP: f32 = 8.0;
const SUBMENU_LANE: f32 = 14.0;
const SHORTCUT_GAP: f32 = 24.0;
const MIN_WIDTH: f32 = 136.0;
const BASE_MAX_WIDTH: f32 = 360.0;
const BASE_LABEL_FONT_SIZE: f32 = 13.0;
const BASE_SHORTCUT_FONT_SIZE: f32 = 12.0;
const SCROLLBAR_WIDTH: f32 = 3.0;
const WORK_MARGIN_PX: i32 = 16;

/// A resolved action entry returned by [`prepare`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MenuEntry {
    pub(crate) id: u32,
    pub(crate) role: Option<MenuRole>,
}

/// Premultiplied BGRA bitmap prepared for Direct2D menu icon drawing.
#[derive(Clone)]
pub(crate) struct PreparedIcon {
    pub(crate) pixels: Rc<[u8]>,
    pub(crate) side: u32,
}

/// Pre-resolved menu rows built before entering the modal loop so no
/// `RefCell` borrows (such as `surface.chrome.labels`) stay held across
/// `DispatchMessageW`.
pub(crate) struct PreparedMenu {
    rows: Vec<RowKind>,
}

impl PreparedMenu {
    pub(crate) fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

/// How a message captured on modal-loop exit should be delivered once the
/// caller finishes tearing down and settling the popup.
#[derive(Clone, Copy)]
pub(crate) enum DeferredMsg {
    /// An ordinary queued message already dequeued by `GetMessageW` when
    /// cancellation tripped; dispatch directly to preserve UI-thread FIFO order.
    Dispatch(MSG),
    /// An outside right-click that dismissed the menu; re-post after cleanup
    /// so the new click opens cleanly.
    Repost(MSG),
}

/// Result of [`track`].
pub(crate) enum TrackResult {
    /// The 1-based index into the `entries` passed to [`prepare`].
    Chosen(usize),
    /// The menu closed with nothing selected; `deferred_msg` is an outside
    /// right-button-down or a non-popup queued message dequeued when
    /// cancellation tripped, to be delivered after the caller finishes
    /// settling this popup's state.
    Dismissed { deferred_msg: Option<DeferredMsg> },
    /// Custom Direct2D menu creation or painting failed; caller should fall
    /// back to the native Win32 `TrackPopupMenuEx` path.
    FallbackToNative { deferred_msg: Option<DeferredMsg> },
}

#[derive(Clone)]
enum RowKind {
    Separator,
    Action {
        entry_index: usize,
        label: String,
        shortcut: Option<String>,
        enabled: bool,
        checked: bool,
        destructive: bool,
        icon: Option<PreparedIcon>,
    },
    Submenu {
        label: String,
        enabled: bool,
        icon: Option<PreparedIcon>,
        children: Vec<RowKind>,
    },
}

#[derive(Clone, Copy)]
struct Metrics {
    font_scale: f32,
    row_height: f32,
    label_font_size: f32,
    shortcut_font_size: f32,
    check_lane: f32,
    icon_size: f32,
    max_width: f32,
}

impl Metrics {
    fn for_font_scale(font_scale: f32) -> Self {
        let fs = font_scale.clamp(0.75, 2.5);
        let box_scale = fs.max(1.0);
        Self {
            font_scale: fs,
            row_height: (BASE_ROW_HEIGHT * box_scale).round(),
            label_font_size: BASE_LABEL_FONT_SIZE * fs,
            shortcut_font_size: BASE_SHORTCUT_FONT_SIZE * fs,
            check_lane: (BASE_CHECK_LANE * box_scale).round(),
            icon_size: (BASE_ICON_SIZE * box_scale).round(),
            max_width: (BASE_MAX_WIDTH * box_scale).round(),
        }
    }
}

#[derive(Clone, Copy)]
struct Palette {
    bg: D2D1_COLOR_F,
    hover: D2D1_COLOR_F,
    text: D2D1_COLOR_F,
    muted: D2D1_COLOR_F,
    disabled: D2D1_COLOR_F,
    destructive: D2D1_COLOR_F,
    separator: D2D1_COLOR_F,
    scrollbar: D2D1_COLOR_F,
    border_ref: COLORREF,
}

fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a,
    }
}

fn palette(dark: bool) -> Palette {
    if dark {
        // Matches Maka DARK floating surface (`#1d2025`), hover (`#2b3037`),
        // text (`#eef1f5`), muted (`#8e97a2`), danger (`#f48a8a`).
        Palette {
            bg: rgba(0x1d, 0x20, 0x25, 1.0),
            hover: rgba(0x2b, 0x30, 0x37, 1.0),
            text: rgba(0xee, 0xf1, 0xf5, 1.0),
            muted: rgba(0x8e, 0x97, 0xa2, 1.0),
            disabled: rgba(0x5b, 0x62, 0x6c, 1.0),
            destructive: rgba(0xf4, 0x8a, 0x8a, 1.0),
            separator: rgba(0xee, 0xf1, 0xf5, 0.08),
            scrollbar: rgba(0xee, 0xf1, 0xf5, 0.22),
            border_ref: COLORREF(0x0042_3934), // #343942 in 0x00BBGGRR
        }
    } else {
        // Matches Maka LIGHT floating surface (`#ffffff`), hover (`#edf0f4`),
        // text (`#12161c`), muted (`#5f6772`), danger (`#c43c3c`).
        Palette {
            bg: rgba(0xff, 0xff, 0xff, 1.0),
            hover: rgba(0xed, 0xf0, 0xf4, 1.0),
            text: rgba(0x12, 0x16, 0x1c, 1.0),
            muted: rgba(0x5f, 0x67, 0x72, 1.0),
            disabled: rgba(0x9a, 0xa2, 0xac, 1.0),
            destructive: rgba(0xc4, 0x3c, 0x3c, 1.0),
            separator: rgba(0x12, 0x16, 0x1c, 0.08),
            scrollbar: rgba(0x12, 0x16, 0x1c, 0.22),
            border_ref: COLORREF(0x00E8_E3DF), // #dfe3e8 in 0x00BBGGRR
        }
    }
}

/// Text color matching [`palette`] for tinting SVG menu icons.
pub(crate) fn icon_tint(dark: bool, enabled: bool, destructive: bool) -> Color {
    match (dark, enabled, destructive) {
        (true, false, _) => Color::rgba(0x5b, 0x62, 0x6c, 255),
        (false, false, _) => Color::rgba(0x9a, 0xa2, 0xac, 255),
        (true, true, true) => Color::rgba(0xf4, 0x8a, 0x8a, 255),
        (false, true, true) => Color::rgba(0xc4, 0x3c, 0x3c, 255),
        (true, true, false) => Color::rgba(0xee, 0xf1, 0xf5, 255),
        (false, true, false) => Color::rgba(0x12, 0x16, 0x1c, 255),
    }
}

/// Converts a decoded [`crate::image::MenuIcon`] into a premultiplied BGRA
/// [`PreparedIcon`] sized to `side` × `side` pixels.
pub(crate) fn rasterize_icon(
    icon: &crate::image::MenuIcon,
    side: u32,
    dark: bool,
    enabled: bool,
    destructive: bool,
) -> PreparedIcon {
    let (width, height) = icon.frame.size();
    let mut pixels = menu_icon::canvas(icon.frame.data(), width, height, side);
    if icon.template {
        menu_icon::tint(&mut pixels, icon_tint(dark, enabled, destructive));
    } else if !enabled {
        menu_icon::fade(&mut pixels, 0.4);
    }
    PreparedIcon {
        pixels: Rc::from(pixels),
        side,
    }
}

/// True when the system is in High Contrast mode or a screen reader is active,
/// in which case callers fall back to the native Win32 `HMENU` path to
/// preserve native UI Automation and High Contrast system colors.
pub(crate) fn should_use_native(surface: &crate::surface::Surface) -> bool {
    surface.environment.get().screen_reader || high_contrast_active() || screen_reader_active()
}

fn high_contrast_active() -> bool {
    let mut hc = HIGHCONTRASTW {
        cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: `hc` is a valid stack `HIGHCONTRASTW` with `cbSize` initialized.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            Some((&raw mut hc).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
    };
    ok && (hc.dwFlags & HCF_HIGHCONTRASTON).0 != 0
}

fn screen_reader_active() -> bool {
    let mut active = BOOL::from(false);
    // SAFETY: `active` is a valid stack `BOOL` out-parameter for `SPI_GETSCREENREADER`.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETSCREENREADER,
            0,
            Some((&raw mut active).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
    };
    ok && active.as_bool()
}

/// Returns the effective DPI and work area of the monitor containing `anchor`,
/// falling back to `owner`'s DPI if `GetDpiForMonitor` fails.
pub(crate) fn monitor_dpi_and_work(anchor: POINT, owner: HWND) -> (u32, RECT) {
    // SAFETY: `MonitorFromPoint`, `GetMonitorInfoW`, and `GetDpiForMonitor` are
    // plain queries taking initialized stack structs.
    unsafe {
        let mon = MonitorFromPoint(anchor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work = if GetMonitorInfoW(mon, &mut info).as_bool() {
            info.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        };
        let mut dpi_x = 0u32;
        let mut dpi_y = 0u32;
        let dpi = if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
            && dpi_x > 0
        {
            dpi_x
        } else {
            crate::window::dpi(owner)
        };
        (dpi, work)
    }
}

/// Builds a [`PreparedMenu`] and appends resolved [`MenuEntry`] values to
/// `entries`. Callers should invoke this in a tight scope and drop any
/// `RefCell` borrows on `labels` before calling [`track`].
pub(crate) fn prepare(
    items: &[MenuItem],
    labels: &MenuLabels,
    entries: &mut Vec<MenuEntry>,
    resolve_icon: &mut impl FnMut(&ImageSource, bool, bool) -> Option<PreparedIcon>,
) -> PreparedMenu {
    PreparedMenu {
        rows: build_rows(items, labels, entries, resolve_icon),
    }
}

fn build_rows(
    items: &[MenuItem],
    labels: &MenuLabels,
    entries: &mut Vec<MenuEntry>,
    resolve_icon: &mut impl FnMut(&ImageSource, bool, bool) -> Option<PreparedIcon>,
) -> Vec<RowKind> {
    let mut rows = Vec::new();
    let mut last_sep = true;
    for item in items {
        match item {
            MenuItem::Separator => {
                if !last_sep {
                    rows.push(RowKind::Separator);
                    last_sep = true;
                }
            }
            MenuItem::Action(action) => {
                if crate::chrome::unsupported(action.role) {
                    continue;
                }
                entries.push(MenuEntry {
                    id: action.id,
                    role: action.role,
                });
                let entry_index = entries.len();
                let label = match action.role {
                    Some(role) if action.label.is_empty() => labels.label(role).to_owned(),
                    _ => action.label.clone(),
                };
                let shortcut = action.shortcut.as_ref().map(|s| s.label());
                let icon = action
                    .icon
                    .as_ref()
                    .and_then(|src| resolve_icon(src, action.enabled, action.destructive));
                rows.push(RowKind::Action {
                    entry_index,
                    label,
                    shortcut,
                    enabled: action.enabled,
                    checked: action.checked == Some(true),
                    destructive: action.destructive,
                    icon,
                });
                last_sep = false;
            }
            MenuItem::Submenu {
                label,
                enabled,
                items: sub_items,
                icon,
                ..
            } => {
                let children = build_rows(sub_items, labels, entries, resolve_icon);
                let sub_enabled = *enabled && !children.is_empty();
                let resolved_icon = icon
                    .as_ref()
                    .and_then(|src| resolve_icon(src, sub_enabled, false));
                rows.push(RowKind::Submenu {
                    label: label.clone(),
                    enabled: sub_enabled,
                    icon: resolved_icon,
                    children,
                });
                last_sep = false;
            }
        }
    }
    while matches!(rows.last(), Some(RowKind::Separator)) {
        rows.pop();
    }
    rows
}

struct RowLayout {
    y: f32,
    h: f32,
    shortcut_width: f32,
}

struct MenuLayout {
    width: f32,
    content_height: f32,
    viewport_height: f32,
    scrollable: bool,
    has_check: bool,
    has_icon: bool,
    has_submenu: bool,
    metrics: Metrics,
    rows: Vec<RowLayout>,
}

impl MenuLayout {
    fn leading_offset(&self) -> f32 {
        let mut x = 0.0;
        if self.has_check {
            x += self.metrics.check_lane;
        }
        if self.has_icon {
            x += self.metrics.icon_size + ICON_GAP;
        }
        x
    }

    fn max_scroll(&self) -> f32 {
        (self.content_height - self.viewport_height).max(0.0)
    }

    fn label_and_shortcut_x(&self, shortcut_width: f32, is_submenu: bool) -> (f32, f32, f32, f32) {
        let trailing_sub = if is_submenu || self.has_submenu {
            SUBMENU_LANE
        } else {
            0.0
        };
        let scrollbar_pad = if self.scrollable {
            SCROLLBAR_WIDTH + 3.0
        } else {
            0.0
        };
        let text_left = OUTER_PAD + ROW_PAD_X + self.leading_offset();
        let text_right =
            (self.width - OUTER_PAD - ROW_PAD_X - trailing_sub - scrollbar_pad).max(text_left);
        if shortcut_width > 0.0 {
            let sc_w = shortcut_width.min((text_right - text_left) * 0.5);
            let sc_left = (text_right - sc_w).max(text_left);
            let label_right = (sc_left - SHORTCUT_GAP * 0.5).max(text_left);
            (text_left, label_right, sc_left, text_right)
        } else {
            (text_left, text_right, text_right, text_right)
        }
    }
}

fn text_format(
    size: f32,
    align: DWRITE_TEXT_ALIGNMENT,
    ellipsis: bool,
) -> Option<IDWriteTextFormat> {
    let factory = crate::gfx::dwrite();
    // SAFETY: DirectWrite COM calls on this thread's live factory with valid UTF-16 parameters.
    unsafe {
        let fmt = factory
            .CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                &HSTRING::new(),
            )
            .ok()?;
        let _ = fmt.SetTextAlignment(align);
        let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        if ellipsis {
            let trimming = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                ..Default::default()
            };
            let sign = factory.CreateEllipsisTrimmingSign(&fmt).ok();
            let _ = fmt.SetTrimming(&trimming, sign.as_ref());
        }
        Some(fmt)
    }
}

fn measure_text(text: &str, fmt: &IDWriteTextFormat) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let factory = crate::gfx::dwrite();
    let wide: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: `wide` is a valid UTF-16 slice and `fmt` is a live `IDWriteTextFormat`.
    unsafe {
        let Ok(layout): windows::core::Result<IDWriteTextLayout> =
            factory.CreateTextLayout(&wide, fmt, 2000.0, 100.0)
        else {
            return (text.chars().count() as f32) * 7.5;
        };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        if layout.GetMetrics(&mut metrics).is_ok() {
            metrics.widthIncludingTrailingWhitespace.ceil()
        } else {
            (text.chars().count() as f32) * 7.5
        }
    }
}

fn compute_layout(
    rows: &[RowKind],
    metrics: Metrics,
    max_viewport_height: f32,
    label_fmt: Option<&IDWriteTextFormat>,
    shortcut_fmt: Option<&IDWriteTextFormat>,
) -> MenuLayout {
    let has_check = rows
        .iter()
        .any(|r| matches!(r, RowKind::Action { checked: true, .. }));
    let has_icon = rows.iter().any(|r| match r {
        RowKind::Action { icon, .. } | RowKind::Submenu { icon, .. } => icon.is_some(),
        RowKind::Separator => false,
    });
    let has_submenu = rows.iter().any(|r| matches!(r, RowKind::Submenu { .. }));
    let leading = if has_check { metrics.check_lane } else { 0.0 }
        + if has_icon {
            metrics.icon_size + ICON_GAP
        } else {
            0.0
        };
    let mut max_row_width = MIN_WIDTH - 2.0 * OUTER_PAD;
    let mut y = OUTER_PAD;
    let mut row_layouts = Vec::with_capacity(rows.len());

    for row in rows {
        match row {
            RowKind::Separator => {
                row_layouts.push(RowLayout {
                    y,
                    h: SEP_HEIGHT,
                    shortcut_width: 0.0,
                });
                y += SEP_HEIGHT;
            }
            RowKind::Action {
                label, shortcut, ..
            } => {
                let lw = label_fmt.map_or_else(
                    || (label.chars().count() as f32) * 8.0 * metrics.font_scale,
                    |f| measure_text(label, f),
                );
                let sc_w = shortcut.as_deref().map_or(0.0, |s| {
                    shortcut_fmt.map_or_else(
                        || (s.chars().count() as f32) * 7.0 * metrics.font_scale,
                        |f| measure_text(s, f),
                    )
                });
                let sw = if sc_w > 0.0 { SHORTCUT_GAP + sc_w } else { 0.0 };
                let trailing = if has_submenu { SUBMENU_LANE } else { 0.0 };
                let row_w = 2.0 * ROW_PAD_X + leading + lw + sw + trailing;
                max_row_width = max_row_width.max(row_w);
                row_layouts.push(RowLayout {
                    y,
                    h: metrics.row_height,
                    shortcut_width: sc_w,
                });
                y += metrics.row_height;
            }
            RowKind::Submenu { label, .. } => {
                let lw = label_fmt.map_or_else(
                    || (label.chars().count() as f32) * 8.0 * metrics.font_scale,
                    |f| measure_text(label, f),
                );
                let row_w = 2.0 * ROW_PAD_X + leading + lw + SHORTCUT_GAP + SUBMENU_LANE;
                max_row_width = max_row_width.max(row_w);
                row_layouts.push(RowLayout {
                    y,
                    h: metrics.row_height,
                    shortcut_width: 0.0,
                });
                y += metrics.row_height;
            }
        }
    }

    let content_height = y + OUTER_PAD;
    let max_h = max_viewport_height.max(metrics.row_height + 2.0 * OUTER_PAD);
    let scrollable = content_height > max_h + 0.5;
    let viewport_height = if scrollable { max_h } else { content_height };
    let extra_w = if scrollable {
        SCROLLBAR_WIDTH + 3.0
    } else {
        0.0
    };
    let width = (max_row_width + 2.0 * OUTER_PAD + extra_w).clamp(MIN_WIDTH, metrics.max_width);
    MenuLayout {
        width,
        content_height,
        viewport_height,
        scrollable,
        has_check,
        has_icon,
        has_submenu,
        metrics,
        rows: row_layouts,
    }
}

fn clamp_menu_origin(anchor: POINT, width: i32, height: i32, end: bool, work: RECT) -> POINT {
    let mut x = if end { anchor.x - width } else { anchor.x };
    let mut y = anchor.y;
    if x + width > work.right {
        x = (work.right - width).max(work.left);
    }
    if x < work.left {
        x = work.left;
    }
    if y + height > work.bottom {
        let above = anchor.y - height;
        y = if above >= work.top {
            above
        } else {
            (work.bottom - height).max(work.top)
        };
    }
    if y < work.top {
        y = work.top;
    }
    POINT { x, y }
}

/// Positions a cascading submenu beside `parent_rect`: prefers the right edge
/// of the parent, flips to the parent's left edge when the right side would
/// overflow the monitor's work area, and clamps within `work`.
fn clamp_submenu_origin(
    parent_rect: RECT,
    row_top: i32,
    overlap_px: i32,
    width: i32,
    height: i32,
    work: RECT,
) -> POINT {
    let right_x = parent_rect.right - overlap_px;
    let left_x = parent_rect.left - width + overlap_px;
    let x = if right_x + width <= work.right {
        right_x
    } else if left_x >= work.left {
        left_x
    } else {
        (work.right - width).max(work.left)
    };
    let mut y = row_top;
    if y + height > work.bottom {
        y = (work.bottom - height).max(work.top);
    }
    if y < work.top {
        y = work.top;
    }
    POINT { x, y }
}

fn row_enabled(row: &RowKind) -> bool {
    match row {
        RowKind::Separator => false,
        RowKind::Action { enabled, .. } | RowKind::Submenu { enabled, .. } => *enabled,
    }
}

struct MenuLevel {
    hwnd: HWND,
    rows: Vec<RowKind>,
    layout: MenuLayout,
    hovered: Cell<Option<usize>>,
    open_submenu_row: Cell<Option<usize>>,
    scroll_y: Cell<f32>,
    dpi: u32,
    dark: bool,
    tracking_leave: Cell<bool>,
}

impl MenuLevel {
    fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    fn hit_test(&self, px: i32, py: i32) -> Option<usize> {
        let s = self.scale();
        let x = px as f32 / s;
        let view_y = py as f32 / s;
        if x < OUTER_PAD
            || x > self.layout.width - OUTER_PAD
            || view_y < 0.0
            || view_y > self.layout.viewport_height
        {
            return None;
        }
        let y = view_y + self.scroll_y.get();
        for (i, rl) in self.layout.rows.iter().enumerate() {
            if y >= rl.y && y < rl.y + rl.h {
                return row_enabled(&self.rows[i]).then_some(i);
            }
        }
        None
    }

    fn invalidate(&self) {
        if !self.hwnd.is_invalid() {
            // SAFETY: invalidating our own live popup HWND on this UI thread.
            let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
        }
    }

    fn set_hover(&self, next: Option<usize>) {
        if self.hovered.replace(next) != next {
            self.invalidate();
        }
    }

    fn scroll_by(&self, delta_dip: f32) -> bool {
        if !self.layout.scrollable {
            return false;
        }
        let max_scroll = self.layout.max_scroll();
        let prev = self.scroll_y.get();
        let next = (prev + delta_dip).clamp(0.0, max_scroll);
        if (next - prev).abs() > 0.1 {
            self.scroll_y.set(next);
            self.invalidate();
            true
        } else {
            false
        }
    }

    fn ensure_visible(&self, row_idx: usize) {
        if !self.layout.scrollable {
            return;
        }
        let Some(rl) = self.layout.rows.get(row_idx) else {
            return;
        };
        let mut sy = self.scroll_y.get();
        let top_limit = rl.y - OUTER_PAD;
        let bottom_limit = rl.y + rl.h + OUTER_PAD - self.layout.viewport_height;
        if top_limit < sy {
            sy = top_limit;
        } else if bottom_limit > sy {
            sy = bottom_limit;
        }
        let clamped = sy.clamp(0.0, self.layout.max_scroll());
        if (clamped - self.scroll_y.get()).abs() > 0.1 {
            self.scroll_y.set(clamped);
            self.invalidate();
        }
    }

    fn step_hover(&self, delta: isize) -> Option<usize> {
        let count = self.rows.len();
        if count == 0 {
            return None;
        }
        let start = match self.hovered.get() {
            Some(i) => i as isize,
            None => {
                if delta > 0 {
                    -1
                } else {
                    count as isize
                }
            }
        };
        for step in 1..=count {
            let idx = ((start + delta * step as isize).rem_euclid(count as isize)) as usize;
            if row_enabled(&self.rows[idx]) {
                self.set_hover(Some(idx));
                self.ensure_visible(idx);
                return Some(idx);
            }
        }
        None
    }

    fn hover_edge(&self, first: bool) -> Option<usize> {
        let found = if first {
            self.rows.iter().position(row_enabled)
        } else {
            self.rows.iter().rposition(row_enabled)
        };
        if let Some(idx) = found {
            self.set_hover(Some(idx));
            self.ensure_visible(idx);
        }
        found
    }

    fn row_visible(&self, idx: usize) -> bool {
        let Some(rl) = self.layout.rows.get(idx) else {
            return false;
        };
        let sy = self.scroll_y.get();
        rl.y + rl.h > sy + 0.5 && rl.y < sy + self.layout.viewport_height - 0.5
    }

    fn sync_hover_to_viewport(&self) {
        if self.hovered.get().is_some_and(|idx| self.row_visible(idx)) {
            return;
        }
        let first_visible = self
            .rows
            .iter()
            .enumerate()
            .find(|(idx, row)| row_enabled(row) && self.row_visible(*idx))
            .map(|(idx, _)| idx);
        self.set_hover(first_visible);
    }

    fn paint(&self, ps: &PAINTSTRUCT) -> Result<(), ()> {
        let rect = RECT {
            left: 0,
            top: 0,
            right: (self.layout.width * self.scale()).ceil() as i32,
            bottom: (self.layout.viewport_height * self.scale()).ceil() as i32,
        };
        if rect.right <= 0 || rect.bottom <= 0 {
            return Ok(());
        }
        let gfx = crate::gfx::get().map_err(|_| ())?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: self.dpi as f32,
            dpiY: self.dpi as f32,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        // SAFETY: `ps.hdc` is a live paint DC from `BeginPaint`. The memory DC
        // and compatible bitmap outlive `rt` because `rt` is explicitly dropped
        // before `SelectObject`/`DeleteObject`/`DeleteDC`.
        unsafe {
            let mem_dc = CreateCompatibleDC(Some(ps.hdc));
            if mem_dc.is_invalid() {
                return Err(());
            }
            let bmp = CreateCompatibleBitmap(ps.hdc, rect.right, rect.bottom);
            if bmp.is_invalid() {
                let _ = DeleteDC(mem_dc);
                return Err(());
            }
            let old = SelectObject(mem_dc, bmp.into());
            let draw_result = (|| -> Result<(), ()> {
                let rt: ID2D1DCRenderTarget =
                    gfx.factory.CreateDCRenderTarget(&props).map_err(|_| ())?;
                rt.BindDC(mem_dc, &rect).map_err(|_| ())?;
                let res = self.draw_contents(&rt);
                drop(rt);
                res
            })();
            let blit_ok = if draw_result.is_ok() {
                BitBlt(
                    ps.hdc,
                    0,
                    0,
                    rect.right,
                    rect.bottom,
                    Some(mem_dc),
                    0,
                    0,
                    SRCCOPY,
                )
                .is_ok()
            } else {
                false
            };
            let _ = SelectObject(mem_dc, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem_dc);
            if draw_result.is_ok() && blit_ok {
                Ok(())
            } else {
                Err(())
            }
        }
    }

    fn draw_icon(
        &self,
        rt: &ID2D1DCRenderTarget,
        icon: &PreparedIcon,
        x: f32,
        row_y: f32,
        row_h: f32,
    ) {
        if icon.side == 0 || icon.pixels.len() < (icon.side as usize) * (icon.side as usize) * 4 {
            return;
        }
        let bmp_props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: self.dpi as f32,
            dpiY: self.dpi as f32,
        };
        let size = D2D_SIZE_U {
            width: icon.side,
            height: icon.side,
        };
        // SAFETY: `icon.pixels` has at least `side * side * 4` bytes matching
        // `pitch = side * 4` and `size`, and `rt` is inside `BeginDraw`/`EndDraw`.
        unsafe {
            let Ok(bmp) = rt.CreateBitmap(
                size,
                Some(icon.pixels.as_ptr().cast()),
                icon.side * 4,
                &bmp_props,
            ) else {
                return;
            };
            let side_dip = self.layout.metrics.icon_size;
            let top = row_y + (row_h - side_dip) * 0.5;
            let dest = D2D_RECT_F {
                left: x,
                top,
                right: x + side_dip,
                bottom: top + side_dip,
            };
            rt.DrawBitmap(
                &bmp,
                Some(&dest),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
    }

    fn draw_contents(&self, rt: &ID2D1DCRenderTarget) -> Result<(), ()> {
        let pal = palette(self.dark);
        let label_fmt = text_format(
            self.layout.metrics.label_font_size,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            true,
        )
        .ok_or(())?;
        let shortcut_fmt = text_format(
            self.layout.metrics.shortcut_font_size,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            false,
        )
        .ok_or(())?;
        let hovered = self.hovered.get();
        let scroll_y = self.scroll_y.get();
        let check_w = if self.layout.has_check {
            self.layout.metrics.check_lane
        } else {
            0.0
        };
        let scrollbar_pad = if self.layout.scrollable {
            SCROLLBAR_WIDTH + 3.0
        } else {
            0.0
        };

        // SAFETY: brushes are created before `BeginDraw` so `BeginDraw` and
        // `EndDraw` are always strictly paired with no early `?` exit between them.
        unsafe {
            let hover_brush = rt.CreateSolidColorBrush(&pal.hover, None).map_err(|_| ())?;
            let text_brush = rt.CreateSolidColorBrush(&pal.text, None).map_err(|_| ())?;
            let muted_brush = rt.CreateSolidColorBrush(&pal.muted, None).map_err(|_| ())?;
            let disabled_brush = rt
                .CreateSolidColorBrush(&pal.disabled, None)
                .map_err(|_| ())?;
            let destructive_brush = rt
                .CreateSolidColorBrush(&pal.destructive, None)
                .map_err(|_| ())?;
            let sep_brush = rt
                .CreateSolidColorBrush(&pal.separator, None)
                .map_err(|_| ())?;
            let scrollbar_brush = rt
                .CreateSolidColorBrush(&pal.scrollbar, None)
                .map_err(|_| ())?;

            rt.BeginDraw();
            rt.Clear(Some(&pal.bg));

            for (i, (row, rl)) in self.rows.iter().zip(&self.layout.rows).enumerate() {
                let ry = rl.y - scroll_y;
                if ry + rl.h < 0.0 || ry > self.layout.viewport_height {
                    continue;
                }
                match row {
                    RowKind::Separator => {
                        let sy = (ry + rl.h * 0.5).floor() + 0.5;
                        rt.DrawLine(
                            Vector2 {
                                X: OUTER_PAD + ROW_PAD_X,
                                Y: sy,
                            },
                            Vector2 {
                                X: self.layout.width - OUTER_PAD - ROW_PAD_X - scrollbar_pad,
                                Y: sy,
                            },
                            &sep_brush,
                            1.0,
                            None,
                        );
                    }
                    RowKind::Action {
                        label,
                        shortcut,
                        enabled,
                        checked,
                        destructive,
                        icon,
                        ..
                    } => {
                        if hovered == Some(i) && *enabled {
                            let rr = D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F {
                                    left: OUTER_PAD,
                                    top: ry,
                                    right: self.layout.width - OUTER_PAD - scrollbar_pad,
                                    bottom: ry + rl.h,
                                },
                                radiusX: ROW_RADIUS,
                                radiusY: ROW_RADIUS,
                            };
                            rt.FillRoundedRectangle(&rr, &hover_brush);
                        }

                        let fg = if !enabled {
                            &disabled_brush
                        } else if *destructive {
                            &destructive_brush
                        } else {
                            &text_brush
                        };

                        if *checked {
                            let cx = OUTER_PAD + ROW_PAD_X + 2.0;
                            let cy = ry + rl.h * 0.5;
                            rt.DrawLine(
                                Vector2 { X: cx, Y: cy + 0.5 },
                                Vector2 {
                                    X: cx + 3.2,
                                    Y: cy + 3.7,
                                },
                                fg,
                                1.5,
                                None,
                            );
                            rt.DrawLine(
                                Vector2 {
                                    X: cx + 3.2,
                                    Y: cy + 3.7,
                                },
                                Vector2 {
                                    X: cx + 9.2,
                                    Y: cy - 3.3,
                                },
                                fg,
                                1.5,
                                None,
                            );
                        }

                        if let Some(icon) = icon {
                            self.draw_icon(rt, icon, OUTER_PAD + ROW_PAD_X + check_w, ry, rl.h);
                        }

                        let (label_left, label_right, sc_left, sc_right) =
                            self.layout.label_and_shortcut_x(rl.shortcut_width, false);

                        let wide: Vec<u16> = label.encode_utf16().collect();
                        let label_rect = D2D_RECT_F {
                            left: label_left,
                            top: ry,
                            right: label_right,
                            bottom: ry + rl.h,
                        };
                        rt.DrawText(
                            &wide,
                            &label_fmt,
                            &label_rect,
                            fg,
                            D2D1_DRAW_TEXT_OPTIONS_CLIP,
                            DWRITE_MEASURING_MODE_NATURAL,
                        );

                        if let Some(sc) = shortcut.as_deref() {
                            let sc_brush = if *enabled {
                                &muted_brush
                            } else {
                                &disabled_brush
                            };
                            let wide: Vec<u16> = sc.encode_utf16().collect();
                            let sc_rect = D2D_RECT_F {
                                left: sc_left,
                                top: ry,
                                right: sc_right,
                                bottom: ry + rl.h,
                            };
                            rt.DrawText(
                                &wide,
                                &shortcut_fmt,
                                &sc_rect,
                                sc_brush,
                                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                                DWRITE_MEASURING_MODE_NATURAL,
                            );
                        }
                    }
                    RowKind::Submenu {
                        label,
                        enabled,
                        icon,
                        ..
                    } => {
                        if hovered == Some(i) && *enabled {
                            let rr = D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F {
                                    left: OUTER_PAD,
                                    top: ry,
                                    right: self.layout.width - OUTER_PAD - scrollbar_pad,
                                    bottom: ry + rl.h,
                                },
                                radiusX: ROW_RADIUS,
                                radiusY: ROW_RADIUS,
                            };
                            rt.FillRoundedRectangle(&rr, &hover_brush);
                        }
                        let fg = if *enabled {
                            &text_brush
                        } else {
                            &disabled_brush
                        };
                        if let Some(icon) = icon {
                            self.draw_icon(rt, icon, OUTER_PAD + ROW_PAD_X + check_w, ry, rl.h);
                        }
                        let (label_left, label_right, _, _) =
                            self.layout.label_and_shortcut_x(0.0, true);
                        let wide: Vec<u16> = label.encode_utf16().collect();
                        let rect = D2D_RECT_F {
                            left: label_left,
                            top: ry,
                            right: label_right,
                            bottom: ry + rl.h,
                        };
                        rt.DrawText(
                            &wide,
                            &label_fmt,
                            &rect,
                            fg,
                            D2D1_DRAW_TEXT_OPTIONS_CLIP,
                            DWRITE_MEASURING_MODE_NATURAL,
                        );
                        let arrow_brush = if *enabled {
                            &muted_brush
                        } else {
                            &disabled_brush
                        };
                        let ax = self.layout.width - OUTER_PAD - ROW_PAD_X - scrollbar_pad - 4.0;
                        let ay = ry + rl.h * 0.5;
                        rt.DrawLine(
                            Vector2 {
                                X: ax - 3.5,
                                Y: ay - 3.5,
                            },
                            Vector2 { X: ax, Y: ay },
                            arrow_brush,
                            1.3,
                            None,
                        );
                        rt.DrawLine(
                            Vector2 { X: ax, Y: ay },
                            Vector2 {
                                X: ax - 3.5,
                                Y: ay + 3.5,
                            },
                            arrow_brush,
                            1.3,
                            None,
                        );
                    }
                }
            }

            if self.layout.scrollable {
                let track_top = OUTER_PAD;
                let track_h = (self.layout.viewport_height - 2.0 * OUTER_PAD).max(16.0);
                let thumb_h = ((self.layout.viewport_height / self.layout.content_height)
                    * track_h)
                    .clamp(20.0, track_h);
                let max_scroll = self.layout.max_scroll().max(1.0);
                let thumb_y = track_top + (scroll_y / max_scroll) * (track_h - thumb_h);
                let x_right = self.layout.width - OUTER_PAD;
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: x_right - SCROLLBAR_WIDTH,
                        top: thumb_y,
                        right: x_right,
                        bottom: thumb_y + thumb_h,
                    },
                    radiusX: SCROLLBAR_WIDTH * 0.5,
                    radiusY: SCROLLBAR_WIDTH * 0.5,
                };
                rt.FillRoundedRectangle(&rr, &scrollbar_brush);
            }

            rt.EndDraw(None, None).map_err(|_| ())
        }
    }
}

struct Session {
    id: u64,
    owner: HWND,
    owner_root: HWND,
    dark: bool,
    font_scale: f32,
    in_background: bool,
    levels: RefCell<Vec<Rc<MenuLevel>>>,
    cancelled: Cell<bool>,
    paint_failed: Cell<bool>,
}

impl Session {
    fn root_hwnd(&self) -> Option<HWND> {
        self.levels.borrow().first().map(|l| l.hwnd)
    }

    fn level_index_of(&self, hwnd: HWND) -> Option<usize> {
        self.levels.borrow().iter().position(|l| l.hwnd == hwnd)
    }

    fn find_level(&self, hwnd: HWND) -> Option<Rc<MenuLevel>> {
        self.levels
            .borrow()
            .iter()
            .find(|l| l.hwnd == hwnd)
            .cloned()
    }

    fn cancel(&self) {
        self.cancelled.set(true);
        if let Some(root) = self.root_hwnd() {
            // SAFETY: posting `WM_NULL` to our own live popup HWND on this UI
            // thread wakes `GetMessageW` promptly so the modal loop exits.
            let _ = unsafe { PostMessageW(Some(root), WM_NULL, WPARAM(0), LPARAM(0)) };
        }
    }

    fn destroy_levels_from(&self, index: usize) {
        let removed: Vec<Rc<MenuLevel>> = {
            let mut levels = self.levels.borrow_mut();
            if index > 0
                && let Some(parent) = levels.get(index - 1)
            {
                parent.open_submenu_row.set(None);
            }
            if index <= levels.len() {
                levels.drain(index..).collect()
            } else {
                Vec::new()
            }
        };
        for level in removed {
            if !level.hwnd.is_invalid() {
                // SAFETY: destroying our own popup HWND on its creating UI thread.
                let _ = unsafe { DestroyWindow(level.hwnd) };
            }
        }
    }

    fn open_submenu(&self, parent_idx: usize, row_idx: usize, select_first: bool) {
        let already_open = self.levels.borrow().get(parent_idx).is_some_and(|parent| {
            parent.open_submenu_row.get() == Some(row_idx)
                && self.levels.borrow().len() > parent_idx + 1
        });
        if already_open {
            if select_first
                && let Some(child) = self.levels.borrow().get(parent_idx + 1).cloned()
                && child.hovered.get().is_none()
            {
                let _ = child.step_hover(1);
            }
            return;
        }
        let spec = {
            let levels = self.levels.borrow();
            let Some(parent) = levels.get(parent_idx) else {
                return;
            };
            let Some(RowKind::Submenu {
                enabled: true,
                children,
                ..
            }) = parent.rows.get(row_idx)
            else {
                return;
            };
            let mut rect = RECT::default();
            // SAFETY: querying our own live popup HWND's screen rectangle.
            if unsafe { GetWindowRect(parent.hwnd, &mut rect) }.is_err() {
                return;
            }
            let scale = parent.scale();
            let Some(rl) = parent.layout.rows.get(row_idx) else {
                return;
            };
            let row_top =
                rect.top + ((rl.y - parent.scroll_y.get() - OUTER_PAD) * scale).round() as i32;
            let overlap_px = (OUTER_PAD * scale).round() as i32;
            Some((children.clone(), rect, row_top, overlap_px))
        };
        self.destroy_levels_from(parent_idx + 1);
        if let Some((children, parent_rect, row_top, overlap_px)) = spec {
            match spawn_level(
                self,
                children,
                SpawnPlacement::Submenu {
                    parent_rect,
                    row_top,
                    overlap_px,
                },
            ) {
                Some(child) => {
                    if let Some(parent) = self.levels.borrow().get(parent_idx) {
                        parent.open_submenu_row.set(Some(row_idx));
                        parent.set_hover(Some(row_idx));
                    }
                    if select_first {
                        let _ = child.step_hover(1);
                    }
                }
                None => {
                    self.paint_failed.set(true);
                    self.cancel();
                }
            }
        }
    }
}

thread_local! {
    static NEXT_SESSION_ID: Cell<u64> = const { Cell::new(1) };
    static ACTIVE_SESSION: RefCell<Option<Rc<Session>>> = const { RefCell::new(None) };
}

fn active_session() -> Option<Rc<Session>> {
    ACTIVE_SESSION.with_borrow(|slot| slot.clone())
}

/// True while a custom Direct2D popup menu is actively tracking on this thread.
pub(crate) fn is_active() -> bool {
    ACTIVE_SESSION.with_borrow(|slot| slot.is_some())
}

/// True when `hwnd` is one of the active custom popup menu windows on this thread.
pub(crate) fn is_menu_window(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    ACTIVE_SESSION.with_borrow(|slot| {
        slot.as_ref()
            .is_some_and(|session| session.level_index_of(hwnd).is_some())
    })
}

/// Cancels any active custom popup menu on this thread (called by
/// `chrome::close_edit_menu`, `chrome::close_app_popup`, `WM_ACTIVATEAPP(0)`,
/// and the dev test-agent menu hooks).
pub(crate) fn cancel() {
    if let Some(session) = active_session() {
        session.cancel();
    }
}

/// Cancels the active custom popup menu if it belongs to `hwnd` (either as its
/// direct owner or its top-level root ancestor).
pub(crate) fn cancel_for_owner(hwnd: HWND) {
    if hwnd.is_invalid() {
        return;
    }
    if let Some(session) = active_session()
        && (session.owner == hwnd || session.owner_root == hwnd)
    {
        session.cancel();
    }
}

struct SessionGuard {
    session: Rc<Session>,
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        self.session.destroy_levels_from(0);
        ACTIVE_SESSION.with_borrow_mut(|slot| {
            if slot
                .as_ref()
                .is_some_and(|active| active.id == self.session.id)
            {
                *slot = None;
            }
        });
    }
}

enum SpawnPlacement {
    Root {
        anchor: POINT,
        end: bool,
    },
    Submenu {
        parent_rect: RECT,
        row_top: i32,
        overlap_px: i32,
    },
}

fn register_class() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: crate::window::instance().into(),
            // SAFETY: loading the standard system arrow cursor.
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        // SAFETY: registering our process-scoped popup menu class once with a
        // static class name and `wnd_proc` function pointer.
        unsafe {
            RegisterClassExW(&wc);
        }
    });
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: matched `BeginPaint` / `EndPaint` on our own live popup HWND.
            let _hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            if let Some(session) = active_session()
                && let Some(level) = session.find_level(hwnd)
                && level.paint(&ps).is_err()
            {
                session.paint_failed.set(true);
                session.cancel();
            }
            // SAFETY: matches `BeginPaint` above.
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if let Some(session) = active_session()
                && let Some(level) = session.find_level(hwnd)
            {
                if !level.tracking_leave.replace(true) {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    // SAFETY: tracking mouse leave on our own live popup HWND.
                    let _ = unsafe { TrackMouseEvent(&mut tme) };
                }
                let x = (lparam.0 & 0xffff) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
                let hit = level.hit_test(x, y);
                if hit.is_some() || level.open_submenu_row.get().is_none() {
                    level.set_hover(hit);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if let Some(session) = active_session()
                && let Some(level) = session.find_level(hwnd)
            {
                level.tracking_leave.set(false);
                if let Some(open_row) = level.open_submenu_row.get() {
                    level.set_hover(Some(open_row));
                } else {
                    level.set_hover(None);
                }
            }
            LRESULT(0)
        }
        WM_CANCELMODE => {
            cancel();
            LRESULT(0)
        }
        WM_ACTIVATEAPP if wparam.0 == 0 => {
            cancel();
            // SAFETY: forwarding deactivation to default window procedure.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_NCDESTROY => {
            if let Some(session) = active_session()
                && session.root_hwnd() == Some(hwnd)
            {
                session.cancel();
            }
            // SAFETY: standard default cleanup on `WM_NCDESTROY`.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        // SAFETY: forwarding unhandled messages to `DefWindowProcW`.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn spawn_level(
    session: &Session,
    rows: Vec<RowKind>,
    placement: SpawnPlacement,
) -> Option<Rc<MenuLevel>> {
    if rows.is_empty() {
        return None;
    }
    register_class();
    let probe_point = match placement {
        SpawnPlacement::Root { anchor, .. } => anchor,
        SpawnPlacement::Submenu {
            parent_rect,
            row_top,
            ..
        } => POINT {
            x: parent_rect.right,
            y: row_top,
        },
    };
    let (dpi, work) = monitor_dpi_and_work(probe_point, session.owner);
    let scale = dpi as f32 / 96.0;
    let metrics = Metrics::for_font_scale(session.font_scale);
    let max_view_px = (work.bottom - work.top - WORK_MARGIN_PX).max(64);
    let max_view_dip = max_view_px as f32 / scale;
    let label_fmt = text_format(metrics.label_font_size, DWRITE_TEXT_ALIGNMENT_LEADING, true);
    let shortcut_fmt = text_format(
        metrics.shortcut_font_size,
        DWRITE_TEXT_ALIGNMENT_TRAILING,
        false,
    );
    let layout = compute_layout(
        &rows,
        metrics,
        max_view_dip,
        label_fmt.as_ref(),
        shortcut_fmt.as_ref(),
    );
    let pw = (layout.width * scale).ceil() as i32;
    let ph = (layout.viewport_height * scale).ceil() as i32;
    let origin = match placement {
        SpawnPlacement::Root { anchor, end } => clamp_menu_origin(anchor, pw, ph, end, work),
        SpawnPlacement::Submenu {
            parent_rect,
            row_top,
            overlap_px,
        } => clamp_submenu_origin(parent_rect, row_top, overlap_px, pw, ph, work),
    };

    // SAFETY: creating an unactivated topmost popup window owned by `session.owner`
    // on the owner's UI thread after `register_class()` succeeded.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            CLASS_NAME,
            PCWSTR::null(),
            WS_POPUP | WS_CLIPSIBLINGS,
            origin.x,
            origin.y,
            pw,
            ph,
            Some(session.owner),
            None,
            Some(crate::window::instance().into()),
            None,
        )
        .ok()?
    };

    let pal = palette(session.dark);
    // SAFETY: applying standard DWM attributes to our live popup HWND;
    // unsupported attributes on Windows 10 return an error we ignore.
    unsafe {
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast(),
            std::mem::size_of_val(&corner) as u32,
        );
        let dark_val = BOOL::from(session.dark);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark_val).cast(),
            std::mem::size_of_val(&dark_val) as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&raw const pal.border_ref).cast(),
            std::mem::size_of_val(&pal.border_ref) as u32,
        );
    }

    let level = Rc::new(MenuLevel {
        hwnd,
        rows,
        layout,
        hovered: Cell::new(None),
        open_submenu_row: Cell::new(None),
        scroll_y: Cell::new(0.0),
        dpi,
        dark: session.dark,
        tracking_leave: Cell::new(false),
    });
    session.levels.borrow_mut().push(level.clone());
    // SAFETY: showing our live popup HWND without activating it so keyboard
    // focus and IME state stay intact on the owner window.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    Some(level)
}

fn should_dismiss_for_foreground(session: &Session) -> bool {
    let fg = if session.in_background {
        crate::window::foreground()
    } else {
        // SAFETY: plain query for the system foreground window.
        unsafe { GetForegroundWindow() }
    };
    !fg.is_invalid() && fg != session.owner_root && session.level_index_of(fg).is_none()
}

fn level_under_cursor(session: &Session) -> Option<(usize, Rc<MenuLevel>)> {
    let mut pt = POINT::default();
    // SAFETY: querying the cursor position and the window at that screen point.
    let under = unsafe {
        if GetCursorPos(&mut pt).is_err() {
            return None;
        }
        WindowFromPoint(pt)
    };
    let idx = session.level_index_of(under)?;
    let lvl = session.levels.borrow().get(idx)?.clone();
    Some((idx, lvl))
}

/// Shows a Maka-styled Direct2D popup menu at `anchor` (screen pixels) and
/// runs a modal loop until an item is chosen, the menu is dismissed, or D2D
/// fails and triggers [`TrackResult::FallbackToNative`].
pub(crate) fn track(
    owner: HWND,
    prepared: PreparedMenu,
    anchor: POINT,
    end: bool,
    dark: bool,
    font_scale: f32,
) -> TrackResult {
    if prepared.rows.is_empty() {
        return TrackResult::Dismissed { deferred_msg: None };
    }

    // Refuse recursive re-entrancy into a live session on this thread:
    // cancel the active session and bail cleanly.
    if let Some(prev) = active_session() {
        prev.cancel();
        return TrackResult::Dismissed { deferred_msg: None };
    }

    // Release any mouse capture held by the owner window (for example from the
    // `WM_RBUTTONDOWN` that opened this menu in `window.rs`) so pointer moves
    // and clicks route to the popup HWNDs rather than staying captured by the
    // owner; `WM_CAPTURECHANGED` clears `data.buttons` on the owner cleanly.
    // SAFETY: plain Win32 call on this UI thread.
    let _ = unsafe { ReleaseCapture() };

    // Resolve the top-level ancestor so embedded `WS_CHILD` hosts compare
    // foreground ownership against their host root window.
    // SAFETY: plain window hierarchy query on `owner`.
    let root_ancestor = unsafe { GetAncestor(owner, GA_ROOT) };
    let owner_root = if !root_ancestor.is_invalid() {
        root_ancestor
    } else {
        owner
    };

    let id = NEXT_SESSION_ID.with(|n| {
        let cur = n.get();
        n.set(cur.wrapping_add(1).max(1));
        cur
    });
    let session = Rc::new(Session {
        id,
        owner,
        owner_root,
        dark,
        font_scale,
        in_background: crate::window::in_background(),
        levels: RefCell::new(Vec::new()),
        cancelled: Cell::new(false),
        paint_failed: Cell::new(false),
    });

    ACTIVE_SESSION.with_borrow_mut(|slot| {
        *slot = Some(session.clone());
    });
    let _guard = SessionGuard {
        session: session.clone(),
    };

    if spawn_level(
        &session,
        prepared.rows,
        SpawnPlacement::Root { anchor, end },
    )
    .is_none()
    {
        return TrackResult::FallbackToNative { deferred_msg: None };
    }

    let mut chosen = 0usize;
    let mut deferred_msg: Option<DeferredMsg> = None;
    let mut pressed_button: Option<bool> = None; // Some(false) = left, Some(true) = right
    let mut msg = MSG::default();

    // SAFETY: single-threaded modal message loop on the owner's UI thread;
    // `_guard` guarantees all popup HWNDs and `ACTIVE_SESSION` are torn down
    // on every exit path.
    unsafe {
        while !session.cancelled.get() {
            if !IsWindow(Some(owner)).as_bool() {
                break;
            }
            if GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                if msg.message == WM_QUIT {
                    PostQuitMessage(msg.wParam.0 as i32);
                }
                break;
            }
            if session.cancelled.get() {
                // `GetMessageW` may have dispatched a synchronous sent message
                // (e.g. `WM_ACTIVATE`/`WM_CANCELMODE`) that cancelled the menu
                // and then returned a real queued message (`WM_NSH_WAKE`,
                // `WM_NSH_CALL`, `WM_NSH_MENU`, etc.). Dispatch it directly
                // after teardown so UI-thread FIFO order is preserved.
                if msg.message != WM_NULL && session.level_index_of(msg.hwnd).is_none() {
                    deferred_msg = Some(DeferredMsg::Dispatch(msg));
                }
                break;
            }

            match msg.message {
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_NCLBUTTONDOWN
                | WM_NCRBUTTONDOWN | WM_NCMBUTTONDOWN => {
                    if let Some(lvl_idx) = session.level_index_of(msg.hwnd) {
                        if matches!(msg.message, WM_LBUTTONDOWN | WM_RBUTTONDOWN) {
                            pressed_button = Some(msg.message == WM_RBUTTONDOWN);
                        }
                        let x = (msg.lParam.0 & 0xffff) as i16 as i32;
                        let y = ((msg.lParam.0 >> 16) & 0xffff) as i16 as i32;
                        let hit = {
                            let levels = session.levels.borrow();
                            let lvl = &levels[lvl_idx];
                            lvl.hit_test(x, y).map(|idx| {
                                lvl.set_hover(Some(idx));
                                (
                                    matches!(lvl.rows[idx], RowKind::Submenu { enabled: true, .. }),
                                    idx,
                                )
                            })
                        };
                        if let Some((true, row_idx)) = hit {
                            session.open_submenu(lvl_idx, row_idx, false);
                        }
                        continue;
                    }
                    // Click outside any popup level dismisses the menu cleanly.
                    // Defer outside right-clicks until after `show_popup` clears
                    // tracking state and settles any `awaited` promise.
                    if matches!(msg.message, WM_RBUTTONDOWN | WM_NCRBUTTONDOWN) {
                        deferred_msg = Some(DeferredMsg::Repost(msg));
                    }
                    break;
                }
                WM_LBUTTONUP | WM_RBUTTONUP => {
                    let is_right = msg.message == WM_RBUTTONUP;
                    let matched_press = pressed_button == Some(is_right);
                    if matched_press {
                        pressed_button = None;
                    }
                    if let Some(lvl_idx) = session.level_index_of(msg.hwnd) {
                        if !matched_press {
                            // Ignore stray button-up events that did not start
                            // with a matching press inside the menu (such as
                            // releasing the initial right-click over a clamped menu).
                            continue;
                        }
                        let x = (msg.lParam.0 & 0xffff) as i16 as i32;
                        let y = ((msg.lParam.0 >> 16) & 0xffff) as i16 as i32;
                        let hit = {
                            let levels = session.levels.borrow();
                            let lvl = &levels[lvl_idx];
                            lvl.hit_test(x, y).and_then(|idx| match &lvl.rows[idx] {
                                RowKind::Action {
                                    entry_index,
                                    enabled: true,
                                    ..
                                } => Some((Some(*entry_index), idx)),
                                RowKind::Submenu { enabled: true, .. } => Some((None, idx)),
                                _ => None,
                            })
                        };
                        match hit {
                            Some((Some(entry_index), _)) => {
                                chosen = entry_index;
                                break;
                            }
                            Some((None, row_idx)) => {
                                session.open_submenu(lvl_idx, row_idx, false);
                            }
                            None => {}
                        }
                        continue;
                    }
                    if matched_press {
                        // Released outside after pressing inside: consume the
                        // paired up-event and dismiss without leaking it below.
                        break;
                    }
                    continue;
                }
                WM_MOUSEMOVE if session.level_index_of(msg.hwnd).is_some() => {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                    if let Some(lvl_idx) = session.level_index_of(msg.hwnd) {
                        let action = {
                            let levels = session.levels.borrow();
                            let lvl = &levels[lvl_idx];
                            lvl.hovered.get().map(|hovered| {
                                (
                                    matches!(
                                        lvl.rows[hovered],
                                        RowKind::Submenu { enabled: true, .. }
                                    ),
                                    hovered,
                                )
                            })
                        };
                        match action {
                            Some((true, row_idx)) => {
                                session.open_submenu(lvl_idx, row_idx, false);
                            }
                            Some((false, _)) => {
                                session.destroy_levels_from(lvl_idx + 1);
                            }
                            None => {}
                        }
                    }
                    continue;
                }
                WM_KEYDOWN
                | WM_SYSKEYDOWN
                | crate::window::WM_NSH_KEYDOWN
                | crate::window::WM_NSH_SYSKEYDOWN => {
                    let vk = VIRTUAL_KEY(msg.wParam.0 as u16);
                    let top_idx = session.levels.borrow().len().saturating_sub(1);
                    match vk {
                        VK_ESCAPE => {
                            if top_idx > 0 {
                                session.destroy_levels_from(top_idx);
                            } else {
                                break;
                            }
                        }
                        VK_MENU | VK_F10 => {
                            break;
                        }
                        VK_LEFT => {
                            if top_idx > 0 {
                                session.destroy_levels_from(top_idx);
                            }
                        }
                        VK_DOWN => {
                            if let Some(lvl) = session.levels.borrow().get(top_idx).cloned() {
                                let _ = lvl.step_hover(1);
                            }
                        }
                        VK_UP => {
                            if let Some(lvl) = session.levels.borrow().get(top_idx).cloned() {
                                let _ = lvl.step_hover(-1);
                            }
                        }
                        VK_HOME => {
                            if let Some(lvl) = session.levels.borrow().get(top_idx).cloned() {
                                let _ = lvl.hover_edge(true);
                            }
                        }
                        VK_END => {
                            if let Some(lvl) = session.levels.borrow().get(top_idx).cloned() {
                                let _ = lvl.hover_edge(false);
                            }
                        }
                        VK_PRIOR => {
                            let lvl = session.levels.borrow().get(top_idx).cloned();
                            if let Some(lvl) = lvl
                                && lvl.scroll_by(-lvl.layout.viewport_height * 0.8)
                            {
                                lvl.sync_hover_to_viewport();
                            }
                        }
                        VK_NEXT => {
                            let lvl = session.levels.borrow().get(top_idx).cloned();
                            if let Some(lvl) = lvl
                                && lvl.scroll_by(lvl.layout.viewport_height * 0.8)
                            {
                                lvl.sync_hover_to_viewport();
                            }
                        }
                        VK_RIGHT => {
                            let sub = {
                                let levels = session.levels.borrow();
                                levels.get(top_idx).and_then(|lvl| {
                                    let idx = lvl.hovered.get()?;
                                    matches!(lvl.rows[idx], RowKind::Submenu { enabled: true, .. })
                                        .then_some(idx)
                                })
                            };
                            if let Some(row_idx) = sub {
                                session.open_submenu(top_idx, row_idx, true);
                            }
                        }
                        VK_RETURN | VK_SPACE => {
                            let pick = {
                                let levels = session.levels.borrow();
                                levels.get(top_idx).and_then(|lvl| {
                                    let idx = lvl.hovered.get()?;
                                    match &lvl.rows[idx] {
                                        RowKind::Action {
                                            entry_index,
                                            enabled: true,
                                            ..
                                        } => Some((Some(*entry_index), idx)),
                                        RowKind::Submenu { enabled: true, .. } => Some((None, idx)),
                                        _ => None,
                                    }
                                })
                            };
                            match pick {
                                Some((Some(entry_index), _)) => {
                                    chosen = entry_index;
                                    break;
                                }
                                Some((None, row_idx)) => {
                                    session.open_submenu(top_idx, row_idx, true);
                                }
                                None => {}
                            }
                        }
                        _ => {}
                    }
                    // Consume all keydowns while the menu is open so nothing
                    // leaks to an underlying focused `<Input>`.
                    continue;
                }
                WM_KEYUP | WM_SYSKEYUP | WM_CHAR | WM_SYSCHAR | WM_DEADCHAR | WM_SYSDEADCHAR
                | WM_UNICHAR => {
                    continue;
                }
                WM_MOUSEWHEEL => {
                    if let Some((lvl_idx, lvl)) = level_under_cursor(&session) {
                        let delta = ((msg.wParam.0 >> 16) as i16) as f32 / WHEEL_DELTA as f32;
                        let step = -delta * lvl.layout.metrics.row_height * 3.0;
                        if lvl.scroll_by(step) {
                            session.destroy_levels_from(lvl_idx + 1);
                            let mut pt = POINT::default();
                            if GetCursorPos(&mut pt).is_ok()
                                && ScreenToClient(lvl.hwnd, &mut pt).as_bool()
                            {
                                lvl.set_hover(lvl.hit_test(pt.x, pt.y));
                            } else {
                                lvl.sync_hover_to_viewport();
                            }
                        }
                        continue;
                    }
                    break;
                }
                WM_MOUSEHWHEEL => {
                    if level_under_cursor(&session).is_some() {
                        continue;
                    }
                    break;
                }
                WM_CANCELMODE | WM_ACTIVATEAPP
                    if msg.message == WM_CANCELMODE || msg.wParam.0 == 0 =>
                {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                    break;
                }
                _ => {}
            }

            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);

            if session.cancelled.get() || should_dismiss_for_foreground(&session) {
                break;
            }
        }
    }

    if session.paint_failed.get() {
        return TrackResult::FallbackToNative { deferred_msg };
    }
    if chosen != 0 {
        TrackResult::Chosen(chosen)
    } else {
        TrackResult::Dismissed { deferred_msg }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::desktop::MenuAction;
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_BACK;

    fn sample_action(id: u32, label: &str, enabled: bool) -> MenuItem {
        MenuItem::Action(MenuAction {
            id,
            label: label.into(),
            subtitle: None,
            role: None,
            shortcut: None,
            enabled,
            checked: None,
            destructive: false,
            icon: None,
            symbol: None,
            when: Default::default(),
        })
    }

    fn make_level(rows: Vec<RowKind>, max_view_h: f32) -> MenuLevel {
        let metrics = Metrics::for_font_scale(1.0);
        let layout = compute_layout(&rows, metrics, max_view_h, None, None);
        MenuLevel {
            hwnd: HWND::default(),
            rows,
            layout,
            hovered: Cell::new(None),
            open_submenu_row: Cell::new(None),
            scroll_y: Cell::new(0.0),
            dpi: 96,
            dark: true,
            tracking_leave: Cell::new(false),
        }
    }

    #[test]
    fn omits_leading_check_gutter_when_no_item_is_checked() {
        let rows = vec![RowKind::Action {
            entry_index: 1,
            label: "Paste".into(),
            shortcut: Some("Ctrl+V".into()),
            enabled: true,
            checked: false,
            destructive: false,
            icon: None,
        }];
        let layout = compute_layout(&rows, Metrics::for_font_scale(1.0), 600.0, None, None);
        assert!(!layout.has_check);
        assert!(!layout.has_icon);
        assert!(!layout.has_submenu);
        assert_eq!(layout.leading_offset(), 0.0);
        assert!(layout.width >= MIN_WIDTH);
        assert_eq!(layout.rows.len(), 1);
        assert_eq!(layout.rows[0].h, BASE_ROW_HEIGHT);
    }

    #[test]
    fn reserves_leading_gutter_for_checked_or_icon_items() {
        let icon = PreparedIcon {
            pixels: Rc::from(vec![0u8; 16 * 16 * 4]),
            side: 16,
        };
        let rows = vec![
            RowKind::Action {
                entry_index: 1,
                label: "Bold".into(),
                shortcut: None,
                enabled: true,
                checked: true,
                destructive: false,
                icon: Some(icon),
            },
            RowKind::Separator,
            RowKind::Submenu {
                label: "More".into(),
                enabled: true,
                icon: None,
                children: vec![],
            },
        ];
        let layout = compute_layout(&rows, Metrics::for_font_scale(1.0), 600.0, None, None);
        assert!(layout.has_check);
        assert!(layout.has_icon);
        assert!(layout.has_submenu);
        assert_eq!(
            layout.leading_offset(),
            BASE_CHECK_LANE + BASE_ICON_SIZE + ICON_GAP
        );
        assert_eq!(layout.rows.len(), 3);
        assert_eq!(layout.rows[1].h, SEP_HEIGHT);
    }

    #[test]
    fn build_rows_filters_unsupported_roles_collapses_separators_and_resolves_role_labels() {
        let items = vec![
            MenuItem::Separator,
            MenuItem::Action(MenuAction {
                id: 1,
                label: String::new(),
                subtitle: None,
                role: Some(MenuRole::HideOthers),
                shortcut: None,
                enabled: true,
                checked: None,
                destructive: false,
                icon: None,
                symbol: None,
                when: Default::default(),
            }),
            MenuItem::Action(MenuAction {
                id: 2,
                label: String::new(),
                subtitle: None,
                role: Some(MenuRole::Copy),
                shortcut: None,
                enabled: true,
                checked: None,
                destructive: false,
                icon: None,
                symbol: None,
                when: Default::default(),
            }),
            MenuItem::Separator,
            MenuItem::Separator,
            MenuItem::Submenu {
                label: "Empty".into(),
                enabled: true,
                inline: false,
                icon: None,
                symbol: None,
                items: vec![MenuItem::Action(MenuAction {
                    id: 3,
                    label: String::new(),
                    subtitle: None,
                    role: Some(MenuRole::ShowAll),
                    shortcut: None,
                    enabled: true,
                    checked: None,
                    destructive: false,
                    icon: None,
                    symbol: None,
                    when: Default::default(),
                })],
            },
            MenuItem::Separator,
        ];
        let labels = MenuLabels::default();
        let mut entries = Vec::new();
        let prepared = prepare(&items, &labels, &mut entries, &mut |_, _, _| None);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, 2);
        assert_eq!(entries[0].role, Some(MenuRole::Copy));
        assert_eq!(prepared.rows.len(), 3);
        match &prepared.rows[0] {
            RowKind::Action { label, .. } => assert_eq!(label, labels.label(MenuRole::Copy)),
            _ => panic!("expected action row"),
        }
        assert!(matches!(prepared.rows[1], RowKind::Separator));
        match &prepared.rows[2] {
            RowKind::Submenu { enabled, .. } => assert!(!enabled),
            _ => panic!("expected disabled empty submenu"),
        }
    }

    #[test]
    fn clamps_popup_origin_inside_work_area() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 800,
            bottom: 600,
        };
        let p = clamp_menu_origin(POINT { x: 750, y: 580 }, 160, 100, false, work);
        assert_eq!(p.x, 640);
        assert_eq!(p.y, 480);

        let right_aligned = clamp_menu_origin(POINT { x: 100, y: 100 }, 160, 80, true, work);
        assert_eq!(right_aligned.x, 0);
        assert_eq!(right_aligned.y, 100);
    }

    #[test]
    fn submenu_flips_left_near_right_edge_instead_of_covering_parent() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 800,
            bottom: 600,
        };
        let parent = RECT {
            left: 620,
            top: 100,
            right: 780,
            bottom: 240,
        };
        let p = clamp_submenu_origin(parent, 120, 4, 180, 120, work);
        assert_eq!(p.x, parent.left - 180 + 4);
        assert_eq!(p.y, 120);
    }

    #[test]
    fn label_and_shortcut_rects_never_overlap_when_clamped_to_max_width() {
        let rows = vec![RowKind::Action {
            entry_index: 1,
            label: "A very long action label that exceeds the maximum menu width by quite a lot"
                .into(),
            shortcut: Some("Ctrl+Shift+Alt+P".into()),
            enabled: true,
            checked: false,
            destructive: false,
            icon: None,
        }];
        let layout = compute_layout(&rows, Metrics::for_font_scale(1.0), 600.0, None, None);
        assert_eq!(layout.width, BASE_MAX_WIDTH);
        let (label_left, label_right, sc_left, sc_right) =
            layout.label_and_shortcut_x(layout.rows[0].shortcut_width, false);
        assert!(label_left < label_right);
        assert!(label_right <= sc_left);
        assert!(sc_left < sc_right);
    }

    #[test]
    fn step_hover_skips_disabled_and_separators_and_scrolls_long_menus() {
        let mut entries = Vec::new();
        let items: Vec<MenuItem> = (1..=20)
            .flat_map(|i| {
                let mut v = vec![sample_action(i, &format!("Item {i}"), i % 2 == 1)];
                if i == 1 {
                    v.push(MenuItem::Separator);
                }
                v
            })
            .collect();
        let prepared = prepare(
            &items,
            &MenuLabels::default(),
            &mut entries,
            &mut |_, _, _| None,
        );
        let lvl = make_level(prepared.rows, 150.0);
        assert!(lvl.layout.scrollable);
        assert!(lvl.layout.max_scroll() > 0.0);

        assert_eq!(lvl.step_hover(1), Some(0));
        // Row 1 is separator, row 2 is disabled Item 2 -> skips to row 3 (Item 3).
        assert_eq!(lvl.step_hover(1), Some(3));
        // Wrap backwards from 0 -> lands on last enabled row (Item 19, index 19).
        lvl.set_hover(Some(0));
        assert_eq!(lvl.step_hover(-1), Some(19));
        assert!(lvl.scroll_y.get() > 0.0);

        // Hit-testing accounts for scroll_y and rejects margins/disabled rows.
        assert_eq!(lvl.hit_test(0, 10), None);
        let row19_view_y = (lvl.layout.rows[19].y - lvl.scroll_y.get() + 5.0).round() as i32;
        assert_eq!(lvl.hit_test(24, row19_view_y), Some(19));

        // Scrolling back to top makes row 19 off-screen; sync_hover_to_viewport moves hover into view.
        assert!(lvl.scroll_by(-1000.0));
        lvl.sync_hover_to_viewport();
        let synced = lvl.hovered.get().expect("visible hover after scroll");
        assert!(lvl.row_visible(synced));
        assert_ne!(synced, 19);
    }

    struct BackgroundGuard(bool);
    impl BackgroundGuard {
        fn enable() -> Self {
            Self(crate::window::set_in_background(true))
        }
    }
    impl Drop for BackgroundGuard {
        fn drop(&mut self) {
            let _ = crate::window::set_in_background(self.0);
        }
    }

    #[test]
    fn modal_loop_releases_capture_isolates_keys_matches_clicks_and_preserves_cancelled_messages() {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, SetCapture};

        let _bg = BackgroundGuard::enable();
        register_class();
        let owner = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                CLASS_NAME,
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                100,
                100,
                None,
                None,
                Some(crate::window::instance().into()),
                None,
            )
            .expect("owner window")
        };

        // 1. Pre-existing owner capture is released on entry, unhandled keys &
        //    WM_NSH_KEYDOWN are consumed, and VK_DOWN + VK_RETURN selects item 1.
        let mut entries = Vec::new();
        let prepared = prepare(
            &[sample_action(42, "Copy", true)],
            &MenuLabels::default(),
            &mut entries,
            &mut |_, _, _| None,
        );
        unsafe {
            SetCapture(owner);
            let _ = PostMessageW(Some(owner), WM_KEYDOWN, WPARAM('A' as usize), LPARAM(0));
            let _ = PostMessageW(Some(owner), WM_CHAR, WPARAM('a' as usize), LPARAM(0));
            let _ = PostMessageW(
                Some(owner),
                crate::window::WM_NSH_KEYDOWN,
                WPARAM(VK_BACK.0 as usize),
                LPARAM(0),
            );
            let _ = PostMessageW(
                Some(owner),
                WM_KEYDOWN,
                WPARAM(VK_DOWN.0 as usize),
                LPARAM(0),
            );
            let _ = PostMessageW(
                Some(owner),
                WM_KEYDOWN,
                WPARAM(VK_RETURN.0 as usize),
                LPARAM(0),
            );
        }
        let outcome = track(owner, prepared, POINT { x: 40, y: 40 }, false, true, 1.0);
        assert!(matches!(outcome, TrackResult::Chosen(1)));
        assert!(unsafe { GetCapture() }.is_invalid());

        // 2. Outside WM_RBUTTONDOWN dismisses and returns deferred message instead of dispatching early.
        let mut entries2 = Vec::new();
        let prepared2 = prepare(
            &[sample_action(7, "Paste", true)],
            &MenuLabels::default(),
            &mut entries2,
            &mut |_, _, _| None,
        );
        unsafe {
            let _ = PostMessageW(Some(owner), WM_RBUTTONDOWN, WPARAM(0), LPARAM(0x0010_0020));
        }
        let outcome2 = track(owner, prepared2, POINT { x: 40, y: 40 }, false, true, 1.0);
        match outcome2 {
            TrackResult::Dismissed {
                deferred_msg: Some(DeferredMsg::Repost(msg)),
            } => {
                assert_eq!(msg.hwnd, owner);
                assert_eq!(msg.message, WM_RBUTTONDOWN);
                assert_eq!(msg.lParam, LPARAM(0x0010_0020));
            }
            _ => panic!("expected Dismissed with deferred WM_RBUTTONDOWN"),
        }

        // 3. Re-entrancy guard: calling `track()` while a session is active cancels
        //    the active session and leaves no dangling state.
        let mut entries3 = Vec::new();
        let prepared3 = prepare(
            &[sample_action(9, "Cut", true)],
            &MenuLabels::default(),
            &mut entries3,
            &mut |_, _, _| None,
        );
        let dummy = Rc::new(Session {
            id: 999,
            owner,
            owner_root: owner,
            dark: true,
            font_scale: 1.0,
            in_background: true,
            levels: RefCell::new(Vec::new()),
            cancelled: Cell::new(false),
            paint_failed: Cell::new(false),
        });
        ACTIVE_SESSION.with_borrow_mut(|slot| *slot = Some(dummy.clone()));
        let outcome3 = track(owner, prepared3, POINT { x: 40, y: 40 }, false, true, 1.0);
        assert!(matches!(
            outcome3,
            TrackResult::Dismissed { deferred_msg: None }
        ));
        assert!(dummy.cancelled.get());
        ACTIVE_SESSION.with_borrow_mut(|slot| *slot = None);

        // 4. `WM_CANCELMODE` posted to the owner dismisses cleanly, and a queued
        //    non-popup message dequeued after cancellation is returned rather than dropped.
        let mut entries4 = Vec::new();
        let prepared4 = prepare(
            &[sample_action(11, "Select All", true)],
            &MenuLabels::default(),
            &mut entries4,
            &mut |_, _, _| None,
        );
        unsafe {
            let _ = PostMessageW(Some(owner), WM_CANCELMODE, WPARAM(0), LPARAM(0));
        }
        let outcome4 = track(owner, prepared4, POINT { x: 40, y: 40 }, false, true, 1.0);
        assert!(matches!(
            outcome4,
            TrackResult::Dismissed { deferred_msg: None }
        ));
        assert!(!is_active());

        // 5. Stray WM_LBUTTONUP / WM_RBUTTONUP without a prior press inside the popup
        //    does not activate an item, whereas a matched WM_LBUTTONDOWN + WM_LBUTTONUP does.
        let mut entries5 = Vec::new();
        let prepared5 = prepare(
            &[sample_action(15, "Delete", true)],
            &MenuLabels::default(),
            &mut entries5,
            &mut |_, _, _| None,
        );
        let click_lparam = LPARAM(((16isize) << 16) | 24isize);
        let timer_id = unsafe { SetTimer(Some(owner), 1, 15, Some(test_click_timer_proc)) };
        TEST_CLICK_LPARAM.set(click_lparam.0);
        let outcome5 = track(owner, prepared5, POINT { x: 40, y: 40 }, false, true, 1.0);
        if timer_id != 0 {
            let _ = unsafe { KillTimer(Some(owner), 1) };
        }
        assert!(matches!(outcome5, TrackResult::Chosen(1)));
        assert!(!is_active());

        // 6. Cancelling while a real queued message (WM_APP + 77) is pending never
        //    drops it: it is either returned in `DeferredMsg::Dispatch` or remains queued.
        let mut entries6 = Vec::new();
        let prepared6 = prepare(
            &[sample_action(19, "Redo", true)],
            &MenuLabels::default(),
            &mut entries6,
            &mut |_, _, _| None,
        );
        let wake_timer = unsafe { SetTimer(Some(owner), 2, 15, Some(test_cancel_with_wake_timer)) };
        let outcome6 = track(owner, prepared6, POINT { x: 40, y: 40 }, false, true, 1.0);
        if wake_timer != 0 {
            let _ = unsafe { KillTimer(Some(owner), 2) };
        }
        match outcome6 {
            TrackResult::Dismissed { deferred_msg } => {
                let mut queued = MSG::default();
                let still_queued = unsafe {
                    PeekMessageW(
                        &mut queued,
                        Some(owner),
                        WM_APP + 77,
                        WM_APP + 77,
                        PM_REMOVE,
                    )
                    .as_bool()
                };
                let preserved = matches!(
                    deferred_msg,
                    Some(DeferredMsg::Dispatch(m)) if m.hwnd == owner && m.message == WM_APP + 77
                ) || (still_queued && queued.message == WM_APP + 77);
                assert!(
                    preserved,
                    "queued message must never be swallowed on cancel"
                );
            }
            _ => panic!("expected Dismissed preserving queued message"),
        }

        // 7. PageDown in a scrollable menu moves hover into the visible viewport
        //    without panicking on `levels` borrow, and Enter activates a visible item.
        let tall_items: Vec<MenuItem> = (1..=80u32)
            .map(|id| sample_action(id, &format!("Item {id}"), true))
            .collect();
        let mut entries7 = Vec::new();
        let prepared7 = prepare(
            &tall_items,
            &MenuLabels::default(),
            &mut entries7,
            &mut |_, _, _| None,
        );
        unsafe {
            let _ = PostMessageW(
                Some(owner),
                WM_KEYDOWN,
                WPARAM(VK_DOWN.0 as usize),
                LPARAM(0),
            );
            let _ = PostMessageW(
                Some(owner),
                WM_KEYDOWN,
                WPARAM(VK_NEXT.0 as usize),
                LPARAM(0),
            );
            let _ = PostMessageW(
                Some(owner),
                WM_KEYDOWN,
                WPARAM(VK_RETURN.0 as usize),
                LPARAM(0),
            );
        }
        match track(owner, prepared7, POINT { x: 40, y: 40 }, false, true, 1.0) {
            TrackResult::Chosen(chosen) => {
                assert!(
                    chosen > 1,
                    "Down -> PageDown -> Enter should select a visible scrolled item, got {chosen}"
                );
            }
            _ => panic!("expected Chosen after Down -> PageDown -> Enter"),
        }
        assert!(!is_active());

        unsafe {
            let _ = DestroyWindow(owner);
        }
    }

    thread_local! {
        static TEST_CLICK_LPARAM: Cell<isize> = const { Cell::new(0) };
    }

    unsafe extern "system" fn test_click_timer_proc(hwnd: HWND, _: u32, id: usize, _: u32) {
        let _ = unsafe { KillTimer(Some(hwnd), id) };
        if let Some(root) = active_session().and_then(|s| s.root_hwnd()) {
            let lp = LPARAM(TEST_CLICK_LPARAM.get());
            // First send a stray WM_RBUTTONUP and WM_LBUTTONUP (no matching press -> ignored),
            // then a matched WM_LBUTTONDOWN + WM_LBUTTONUP (selects item 1).
            unsafe {
                let _ = PostMessageW(Some(root), WM_RBUTTONUP, WPARAM(0), lp);
                let _ = PostMessageW(Some(root), WM_LBUTTONUP, WPARAM(0), lp);
                let _ = PostMessageW(Some(root), WM_LBUTTONDOWN, WPARAM(0), lp);
                let _ = PostMessageW(Some(root), WM_LBUTTONUP, WPARAM(0), lp);
            }
        }
    }

    unsafe extern "system" fn test_cancel_with_wake_timer(hwnd: HWND, _: u32, id: usize, _: u32) {
        let _ = unsafe { KillTimer(Some(hwnd), id) };
        // Post a real queued message to owner and synchronously mark session cancelled
        // without posting WM_NULL first, simulating a sent message cancelling while
        // a posted message is ready in the queue.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_APP + 77, WPARAM(0), LPARAM(0));
        }
        if let Some(session) = active_session() {
            session.cancelled.set(true);
        }
    }
}
