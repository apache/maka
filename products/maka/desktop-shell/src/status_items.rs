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

//! Multi-instance menu bar status items protocol, validation, and generic
//! owner-scoped registry.
//!
//! macOS materializes each registered item as an independent `NSStatusItem`
//! isolated from Maka's primary tray (`nsh-platform-macos/src/tray.rs`).
//! Non-macOS targets validate requests and degrade gracefully with
//! `{ supported: false }`.

#[cfg(any(target_os = "macos", test))]
use base64::Engine as _;
use nsh_engine::{HostCall, HostChannel, JsonValue};
use serde::{Deserialize, Serialize};
#[cfg(any(target_os = "macos", test))]
use std::collections::HashMap;
#[cfg(target_os = "macos")]
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

#[cfg(any(target_os = "macos", test))]
pub(crate) const MAX_ITEMS_PER_OWNER: usize = 16;
pub(crate) const MAX_SVG_BYTES: usize = 64 * 1024;
pub(crate) const MAX_PNG_BYTES: usize = 512 * 1024;
const MAX_PNG_BASE64_BYTES: usize = MAX_PNG_BYTES.div_ceil(3) * 4;
pub(crate) const MAX_MENU_ITEMS: usize = 64;
pub(crate) const MAX_MENU_DEPTH: usize = 4;
pub(crate) const MAX_KEY_BYTES: usize = 256;
pub(crate) const MIN_FIXED_POINTS: f64 = 1.0;
pub(crate) const MAX_FIXED_POINTS: f64 = 512.0;
pub(crate) const MIN_ICON_SIZE: f64 = 8.0;
pub(crate) const MAX_ICON_SIZE: f64 = 24.0;
pub(crate) const DEFAULT_ICON_SIZE: f64 = 18.0;
#[cfg(any(target_os = "macos", test))]
const SVG_RASTER_SCALE: f64 = 2.0;
#[cfg(any(target_os = "macos", test))]
const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

#[cfg(target_os = "macos")]
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
#[cfg(target_os = "macos")]
static NEXT_OP_SEQ: AtomicU64 = AtomicU64::new(1);

#[cfg(target_os = "macos")]
pub(crate) fn next_op_seq() -> u64 {
    NEXT_OP_SEQ.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Capabilities {
    pub(crate) supported: bool,
    pub(crate) platform: &'static str,
    pub(crate) max_items_per_owner: usize,
    pub(crate) max_svg_bytes: usize,
    pub(crate) max_menu_items: usize,
    pub(crate) max_menu_depth: usize,
}

impl Capabilities {
    pub(crate) const fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self {
                supported: true,
                platform: "macos",
                max_items_per_owner: MAX_ITEMS_PER_OWNER,
                max_svg_bytes: MAX_SVG_BYTES,
                max_menu_items: MAX_MENU_ITEMS,
                max_menu_depth: MAX_MENU_DEPTH,
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self {
                supported: false,
                platform: std::env::consts::OS,
                max_items_per_owner: 0,
                max_svg_bytes: 0,
                max_menu_items: 0,
                max_menu_depth: 0,
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum StatusItemLength {
    #[default]
    Variable,
    Square,
    Fixed {
        points: f64,
    },
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum StatusIconSpec {
    Svg {
        svg: String,
        #[serde(default)]
        size: Option<f64>,
        #[serde(default)]
        template: Option<bool>,
    },
    PngBase64 {
        data: String,
        #[serde(default)]
        size: Option<f64>,
        #[serde(default)]
        template: Option<bool>,
    },
    Symbol {
        name: String,
        #[serde(default, rename = "accessibilityDescription")]
        accessibility_description: Option<String>,
        #[serde(default)]
        template: Option<bool>,
    },
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum StatusMenuItemSpec {
    Item {
        id: String,
        label: String,
        #[serde(default)]
        enabled: Option<bool>,
        #[serde(default)]
        checked: Option<bool>,
        #[serde(default)]
        submenu: Option<Vec<StatusMenuItemSpec>>,
    },
    Separator,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpsertRequest {
    pub(crate) owner: String,
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) tooltip: Option<String>,
    #[serde(default)]
    pub(crate) accessibility_label: Option<String>,
    #[serde(default)]
    pub(crate) icon: Option<StatusIconSpec>,
    #[serde(default)]
    pub(crate) length: Option<StatusItemLength>,
    #[serde(default)]
    pub(crate) visible: Option<bool>,
    #[serde(default)]
    pub(crate) menu: Option<Vec<StatusMenuItemSpec>>,
    #[serde(default)]
    pub(crate) observe_click: Option<bool>,
    #[serde(default)]
    pub(crate) observe_scroll: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoveRequest {
    pub(crate) owner: String,
    pub(crate) id: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ClearRequest {
    pub(crate) owner: String,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PreparedIcon {
    Rgba {
        width: u32,
        height: u32,
        /// Premultiplied RGBA bytes (`width * height * 4`).
        pixels: Vec<u8>,
        point_width: f64,
        point_height: f64,
        template: bool,
    },
    Png {
        bytes: Vec<u8>,
        point_size: f64,
        template: bool,
    },
    Symbol {
        name: String,
        accessibility_description: Option<String>,
        template: bool,
    },
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PreparedMenuItem {
    Item {
        id: String,
        label: String,
        enabled: bool,
        checked: bool,
        submenu: Vec<PreparedMenuItem>,
    },
    Separator,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PreparedUpsert {
    pub(crate) owner: String,
    pub(crate) id: String,
    pub(crate) title: Option<String>,
    pub(crate) tooltip: Option<String>,
    pub(crate) accessibility_label: Option<String>,
    pub(crate) icon: Option<PreparedIcon>,
    pub(crate) length: StatusItemLength,
    pub(crate) visible: bool,
    pub(crate) menu: Vec<PreparedMenuItem>,
    pub(crate) observe_click: bool,
    pub(crate) observe_scroll: bool,
}

/// Validates upsert request parameters without rasterizing SVG or decoding PNG
/// payloads. Used on non-macOS targets so unsupported calls validate arguments
/// cheaply without doing throwaway icon work.
#[cfg(any(not(target_os = "macos"), test))]
pub(crate) fn validate_upsert(request: &UpsertRequest) -> Result<(), String> {
    validate_key("owner", &request.owner)?;
    validate_key("id", &request.id)?;
    let _ = validate_length(request.length.unwrap_or_default())?;
    if let Some(items) = request.menu.as_deref() {
        validate_menu_spec(items)?;
    }
    if let Some(spec) = request.icon.as_ref() {
        validate_icon_metadata(spec)?;
    }
    Ok(())
}

/// Validates and rasterizes an upsert request off the UI main thread.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn prepare_upsert(request: UpsertRequest) -> Result<PreparedUpsert, String> {
    validate_key("owner", &request.owner)?;
    validate_key("id", &request.id)?;
    let length = validate_length(request.length.unwrap_or_default())?;
    let menu = match request.menu {
        Some(items) => validate_menu(&items)?,
        None => Vec::new(),
    };
    let icon = match request.icon {
        Some(spec) => Some(prepare_icon(spec)?),
        None => None,
    };
    let observe_click = request.observe_click.unwrap_or(menu.is_empty());
    Ok(PreparedUpsert {
        owner: request.owner,
        id: request.id,
        title: request.title,
        tooltip: request.tooltip,
        accessibility_label: request.accessibility_label,
        icon,
        length,
        visible: request.visible.unwrap_or(true),
        menu,
        observe_click,
        observe_scroll: request.observe_scroll.unwrap_or(false),
    })
}

pub(crate) fn validate_remove(request: &RemoveRequest) -> Result<(), String> {
    validate_key("owner", &request.owner)?;
    validate_key("id", &request.id)?;
    Ok(())
}

pub(crate) fn validate_clear(request: &ClearRequest) -> Result<(), String> {
    validate_key("owner", &request.owner)?;
    Ok(())
}

fn validate_key(field: &str, value: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!("statusItems.{field} must not be empty"));
    }
    if value.len() > MAX_KEY_BYTES {
        return Err(format!(
            "statusItems.{field} exceeds maximum length of {MAX_KEY_BYTES} bytes"
        ));
    }
    if value.contains('\0') {
        return Err(format!(
            "statusItems.{field} must not contain NUL characters"
        ));
    }
    Ok(())
}

fn validate_length(length: StatusItemLength) -> Result<StatusItemLength, String> {
    if let StatusItemLength::Fixed { points } = length
        && (!points.is_finite() || !(MIN_FIXED_POINTS..=MAX_FIXED_POINTS).contains(&points))
    {
        return Err(format!(
            "statusItems.length.points must be finite and within {MIN_FIXED_POINTS}..={MAX_FIXED_POINTS}"
        ));
    }
    Ok(length)
}

fn validate_icon_size(size: Option<f64>) -> Result<f64, String> {
    let size = size.unwrap_or(DEFAULT_ICON_SIZE);
    if !size.is_finite() || !(MIN_ICON_SIZE..=MAX_ICON_SIZE).contains(&size) {
        return Err(format!(
            "statusItems.icon.size must be finite and within {MIN_ICON_SIZE}..={MAX_ICON_SIZE}"
        ));
    }
    Ok(size)
}

#[cfg(any(not(target_os = "macos"), test))]
fn validate_menu_spec(items: &[StatusMenuItemSpec]) -> Result<(), String> {
    let mut total = 0usize;
    validate_menu_spec_level(items, 1, &mut total)
}

#[cfg(any(not(target_os = "macos"), test))]
fn validate_menu_spec_level(
    items: &[StatusMenuItemSpec],
    depth: usize,
    total: &mut usize,
) -> Result<(), String> {
    if depth > MAX_MENU_DEPTH {
        return Err(format!(
            "statusItems.menu exceeds maximum nesting depth of {MAX_MENU_DEPTH}"
        ));
    }
    for item in items {
        *total += 1;
        if *total > MAX_MENU_ITEMS {
            return Err(format!(
                "statusItems.menu exceeds maximum of {MAX_MENU_ITEMS} items"
            ));
        }
        if let StatusMenuItemSpec::Item {
            id, label, submenu, ..
        } = item
        {
            validate_key("menu.id", id)?;
            if label.is_empty() {
                return Err("statusItems.menu.label must not be empty".into());
            }
            if let Some(children) = submenu
                && !children.is_empty()
            {
                validate_menu_spec_level(children, depth + 1, total)?;
            }
        }
    }
    Ok(())
}

fn strip_png_data_url_prefix(data: &str) -> &str {
    let trimmed = data.trim();
    trimmed
        .strip_prefix("data:image/png;base64,")
        .unwrap_or(trimmed)
}

#[cfg(any(not(target_os = "macos"), test))]
fn validate_icon_metadata(spec: &StatusIconSpec) -> Result<(), String> {
    match spec {
        StatusIconSpec::Svg { svg, size, .. } => {
            if svg.trim().is_empty() {
                return Err("statusItems.icon.svg must not be empty".into());
            }
            if svg.len() > MAX_SVG_BYTES {
                return Err(format!(
                    "statusItems.icon.svg exceeds maximum of {MAX_SVG_BYTES} bytes"
                ));
            }
            let _ = validate_icon_size(*size)?;
            Ok(())
        }
        StatusIconSpec::PngBase64 { data, size, .. } => {
            let _ = validate_icon_size(*size)?;
            let encoded = strip_png_data_url_prefix(data);
            let encoded_len = encoded.bytes().filter(|b| !b.is_ascii_whitespace()).count();
            if encoded_len == 0 {
                return Err("statusItems.icon.pngBase64 must not be empty".into());
            }
            if encoded_len > MAX_PNG_BASE64_BYTES {
                return Err(format!(
                    "statusItems.icon.pngBase64 exceeds maximum of {MAX_PNG_BYTES} decoded bytes"
                ));
            }
            Ok(())
        }
        StatusIconSpec::Symbol { name, .. } => validate_key("icon.name", name),
    }
}

#[cfg(any(target_os = "macos", test))]
fn validate_menu(items: &[StatusMenuItemSpec]) -> Result<Vec<PreparedMenuItem>, String> {
    let mut total = 0usize;
    validate_menu_level(items, 1, &mut total)
}

#[cfg(any(target_os = "macos", test))]
fn validate_menu_level(
    items: &[StatusMenuItemSpec],
    depth: usize,
    total: &mut usize,
) -> Result<Vec<PreparedMenuItem>, String> {
    if depth > MAX_MENU_DEPTH {
        return Err(format!(
            "statusItems.menu exceeds maximum nesting depth of {MAX_MENU_DEPTH}"
        ));
    }
    let mut prepared = Vec::with_capacity(items.len());
    for item in items {
        *total += 1;
        if *total > MAX_MENU_ITEMS {
            return Err(format!(
                "statusItems.menu exceeds maximum of {MAX_MENU_ITEMS} items"
            ));
        }
        match item {
            StatusMenuItemSpec::Separator => prepared.push(PreparedMenuItem::Separator),
            StatusMenuItemSpec::Item {
                id,
                label,
                enabled,
                checked,
                submenu,
            } => {
                validate_key("menu.id", id)?;
                if label.is_empty() {
                    return Err("statusItems.menu.label must not be empty".into());
                }
                let submenu = match submenu {
                    Some(children) if !children.is_empty() => {
                        validate_menu_level(children, depth + 1, total)?
                    }
                    _ => Vec::new(),
                };
                prepared.push(PreparedMenuItem::Item {
                    id: id.clone(),
                    label: label.clone(),
                    enabled: enabled.unwrap_or(true),
                    checked: checked.unwrap_or(false),
                    submenu,
                });
            }
        }
    }
    Ok(prepared)
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn prepare_icon(spec: StatusIconSpec) -> Result<PreparedIcon, String> {
    match spec {
        StatusIconSpec::Svg {
            svg,
            size,
            template,
        } => {
            if svg.trim().is_empty() {
                return Err("statusItems.icon.svg must not be empty".into());
            }
            if svg.len() > MAX_SVG_BYTES {
                return Err(format!(
                    "statusItems.icon.svg exceeds maximum of {MAX_SVG_BYTES} bytes"
                ));
            }
            let point_size = validate_icon_size(size)?;
            let max_px = (point_size * SVG_RASTER_SCALE).round().max(1.0) as u32;
            let raster = nsh_core::svg::rasterize(svg.as_bytes(), max_px).map_err(|error| {
                format!("statusItems.icon.svg could not be rasterized: {error}")
            })?;
            if raster.width == 0 || raster.height == 0 {
                return Err("statusItems.icon.svg produced an empty raster".into());
            }
            let w = f64::from(raster.width);
            let h = f64::from(raster.height);
            let max_dim = w.max(h).max(1.0);
            let point_width = point_size * (w / max_dim);
            let point_height = point_size * (h / max_dim);
            Ok(PreparedIcon::Rgba {
                width: raster.width,
                height: raster.height,
                pixels: raster.pixels,
                point_width,
                point_height,
                template: template.unwrap_or(true),
            })
        }
        StatusIconSpec::PngBase64 {
            data,
            size,
            template,
        } => {
            let point_size = validate_icon_size(size)?;
            let bytes = decode_png_base64(&data)?;
            if bytes.len() < PNG_SIGNATURE.len() || !bytes.starts_with(PNG_SIGNATURE) {
                return Err(
                    "statusItems.icon.pngBase64 does not contain a valid PNG header".into(),
                );
            }
            Ok(PreparedIcon::Png {
                bytes,
                point_size,
                template: template.unwrap_or(false),
            })
        }
        StatusIconSpec::Symbol {
            name,
            accessibility_description,
            template,
        } => {
            validate_key("icon.name", &name)?;
            Ok(PreparedIcon::Symbol {
                name,
                accessibility_description,
                template: template.unwrap_or(true),
            })
        }
    }
}

/// Decodes standard RFC 4648 base64 (ignoring ASCII whitespace) with a strict
/// pre-allocation encoded length bound derived from `MAX_PNG_BYTES`.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn decode_png_base64(input: &str) -> Result<Vec<u8>, String> {
    let trimmed = strip_png_data_url_prefix(input);
    let encoded_len = trimmed.bytes().filter(|b| !b.is_ascii_whitespace()).count();
    if encoded_len > MAX_PNG_BASE64_BYTES {
        return Err(format!(
            "statusItems.icon.pngBase64 exceeds maximum of {MAX_PNG_BYTES} decoded bytes"
        ));
    }
    let mut cleaned = Vec::with_capacity(encoded_len);
    cleaned.extend(trimmed.bytes().filter(|b| !b.is_ascii_whitespace()));
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&cleaned)
        .map_err(|error| format!("invalid base64: {error}"))?;
    if bytes.len() > MAX_PNG_BYTES {
        return Err(format!(
            "statusItems.icon.pngBase64 exceeds maximum of {MAX_PNG_BYTES} decoded bytes"
        ));
    }
    Ok(bytes)
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ItemKey {
    pub(crate) owner: String,
    pub(crate) id: String,
}

#[cfg(any(target_os = "macos", test))]
impl ItemKey {
    pub(crate) fn new(owner: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            owner: owner.into(),
            id: id.into(),
        }
    }
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UpsertOutcome {
    Created,
    Updated,
    Stale,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum UpsertError<E> {
    LimitExceeded { owner: String, max: usize },
    Create(E),
}

#[cfg(any(target_os = "macos", test))]
struct RegistryEntry<T> {
    generation: u64,
    value: T,
}

/// Owner-scoped, generation- and sequence-tracked registry of live status items.
///
/// Updates to an existing `(owner, id)` happen in place without rebuilding the
/// underlying item. Monotonic `op_seq` watermarks discard stale `upsert` writes
/// that finish background icon preparation after a newer `upsert`, `remove`,
/// `clear_owner`, or `clear_all`. Removal methods return removed values so
/// callers can drop native handles outside any mutable borrow.
#[cfg(any(target_os = "macos", test))]
pub(crate) struct Registry<T> {
    items: HashMap<ItemKey, RegistryEntry<T>>,
    owner_clear_seq: HashMap<String, u64>,
    item_op_seq: HashMap<ItemKey, u64>,
    global_clear_seq: u64,
    max_per_owner: usize,
}

#[cfg(any(target_os = "macos", test))]
#[allow(dead_code)]
impl<T> Registry<T> {
    pub(crate) fn new(max_per_owner: usize) -> Self {
        Self {
            items: HashMap::new(),
            owner_clear_seq: HashMap::new(),
            item_op_seq: HashMap::new(),
            global_clear_seq: 0,
            max_per_owner,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(crate) fn count_for_owner(&self, owner: &str) -> usize {
        self.items.keys().filter(|key| key.owner == owner).count()
    }

    pub(crate) fn get(&self, owner: &str, id: &str) -> Option<&T> {
        let key = ItemKey::new(owner, id);
        self.items.get(&key).map(|entry| &entry.value)
    }

    pub(crate) fn get_mut(&mut self, owner: &str, id: &str) -> Option<&mut T> {
        let key = ItemKey::new(owner, id);
        self.items.get_mut(&key).map(|entry| &mut entry.value)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&ItemKey, &T)> {
        self.items.iter().map(|(key, entry)| (key, &entry.value))
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &T> {
        self.items.values().map(|entry| &entry.value)
    }

    pub(crate) fn is_stale_upsert(&self, owner: &str, id: &str, op_seq: u64) -> bool {
        if op_seq <= self.global_clear_seq {
            return true;
        }
        if self
            .owner_clear_seq
            .get(owner)
            .is_some_and(|&clear_seq| op_seq <= clear_seq)
        {
            return true;
        }
        let key = ItemKey::new(owner, id);
        self.item_op_seq
            .get(&key)
            .is_some_and(|&item_seq| op_seq <= item_seq)
    }

    /// Inserts a new item or updates an existing `(owner, id)` in place.
    ///
    /// Discards stale writes whose `op_seq` is superseded by a newer item
    /// operation or owner/global clear, returning `Ok(UpsertOutcome::Stale)`.
    pub(crate) fn upsert_with<FCreate, FUpdate, E>(
        &mut self,
        owner: String,
        id: String,
        generation: u64,
        op_seq: u64,
        create: FCreate,
        update: FUpdate,
    ) -> Result<UpsertOutcome, UpsertError<E>>
    where
        FCreate: FnOnce() -> Result<T, E>,
        FUpdate: FnOnce(&mut T) -> Result<(), E>,
    {
        if self.is_stale_upsert(&owner, &id, op_seq) {
            return Ok(UpsertOutcome::Stale);
        }
        let key = ItemKey {
            owner: owner.clone(),
            id,
        };
        if let Some(entry) = self.items.get_mut(&key) {
            entry.generation = generation;
            update(&mut entry.value).map_err(UpsertError::Create)?;
            self.item_op_seq.insert(key, op_seq);
            return Ok(UpsertOutcome::Updated);
        }
        if self.count_for_owner(&owner) >= self.max_per_owner {
            return Err(UpsertError::LimitExceeded {
                owner,
                max: self.max_per_owner,
            });
        }
        let value = create().map_err(UpsertError::Create)?;
        self.items
            .insert(key.clone(), RegistryEntry { generation, value });
        self.item_op_seq.insert(key, op_seq);
        Ok(UpsertOutcome::Created)
    }

    pub(crate) fn remove(&mut self, owner: &str, id: &str, op_seq: u64) -> Option<T> {
        let key = ItemKey::new(owner, id);
        let entry_seq = self.item_op_seq.entry(key.clone()).or_insert(0);
        if op_seq > *entry_seq {
            *entry_seq = op_seq;
        }
        self.items.remove(&key).map(|entry| entry.value)
    }

    pub(crate) fn clear_owner(&mut self, owner: &str, op_seq: u64) -> Vec<(ItemKey, T)> {
        let entry_seq = self.owner_clear_seq.entry(owner.to_owned()).or_insert(0);
        if op_seq > *entry_seq {
            *entry_seq = op_seq;
        }
        self.item_op_seq
            .retain(|key, seq| key.owner != owner || *seq > op_seq);
        let keys: Vec<ItemKey> = self
            .items
            .keys()
            .filter(|key| key.owner == owner)
            .cloned()
            .collect();
        let mut removed = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(entry) = self.items.remove(&key) {
                removed.push((key, entry.value));
            }
        }
        removed
    }

    pub(crate) fn clear_generation(&mut self, generation: u64) -> Vec<(ItemKey, T)> {
        let keys: Vec<ItemKey> = self
            .items
            .iter()
            .filter(|(_, entry)| entry.generation == generation)
            .map(|(key, _)| key.clone())
            .collect();
        let mut removed = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(entry) = self.items.remove(&key) {
                removed.push((key, entry.value));
            }
        }
        removed
    }

    pub(crate) fn clear_all(&mut self, op_seq: u64) -> Vec<(ItemKey, T)> {
        if op_seq > self.global_clear_seq {
            self.global_clear_seq = op_seq;
        }
        self.owner_clear_seq.retain(|_, seq| *seq > op_seq);
        self.item_op_seq.retain(|_, seq| *seq > op_seq);
        self.items
            .drain()
            .map(|(key, entry)| (key, entry.value))
            .collect()
    }
}

/// Registers `statusItems.*` host handlers on `host`.
pub(crate) fn register(host: &HostChannel, runtime: Option<tokio::runtime::Handle>) {
    host.handle("statusItems.capabilities", handle_capabilities);
    #[cfg(target_os = "macos")]
    {
        let active_generation: Arc<Mutex<Option<u64>>> = Arc::new(Mutex::new(None));
        let upsert_runtime = runtime;
        host.handle("statusItems.upsert", move |call| {
            handle_upsert_macos(call, &active_generation, upsert_runtime.as_ref());
        });
        host.handle("statusItems.remove", handle_remove_macos);
        host.handle("statusItems.clear", handle_clear_macos);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = runtime;
        host.handle("statusItems.upsert", handle_upsert_unsupported);
        host.handle("statusItems.remove", handle_remove_unsupported);
        host.handle("statusItems.clear", handle_clear_unsupported);
    }
}

fn handle_capabilities(call: HostCall) {
    call.resolve(serde_json::to_value(Capabilities::current()).unwrap_or(JsonValue::Null));
}

#[cfg(target_os = "macos")]
fn handle_upsert_macos(
    call: HostCall,
    active_generation: &Arc<Mutex<Option<u64>>>,
    runtime: Option<&tokio::runtime::Handle>,
) {
    let request: UpsertRequest = match serde_json::from_value(call.data().clone()) {
        Ok(request) => request,
        Err(error) => {
            call.reject(format!("invalid statusItems.upsert payload: {error}"));
            return;
        }
    };
    let sender = call.sender();
    if sender.is_closed() {
        call.reject("the engine is closing");
        return;
    }

    let generation = {
        let mut guard = active_generation.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(generation) = *guard {
            generation
        } else {
            let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
            *guard = Some(generation);
            let active = Arc::clone(active_generation);
            let watch_sender = sender.clone();
            if let Some(handle) = runtime
                .cloned()
                .or_else(|| tokio::runtime::Handle::try_current().ok())
            {
                handle.spawn(async move {
                    watch_sender.closed().await;
                    {
                        let mut guard = active.lock().unwrap_or_else(|e| e.into_inner());
                        if *guard == Some(generation) {
                            *guard = None;
                        }
                    }
                    crate::appkit::status_items::clear_generation_async(generation);
                });
            }
            generation
        }
    };

    let op_seq = next_op_seq();
    let worker = runtime
        .cloned()
        .or_else(|| tokio::runtime::Handle::try_current().ok());
    if let Some(handle) = worker {
        handle.spawn_blocking(move || match prepare_upsert(request) {
            Ok(prepared) => {
                crate::appkit::status_items::upsert_async(
                    generation, op_seq, prepared, sender, call,
                );
            }
            Err(error) => call.reject(error),
        });
    } else {
        match prepare_upsert(request) {
            Ok(prepared) => {
                crate::appkit::status_items::upsert_async(
                    generation, op_seq, prepared, sender, call,
                );
            }
            Err(error) => call.reject(error),
        }
    }
}

#[cfg(target_os = "macos")]
fn handle_remove_macos(call: HostCall) {
    let request: RemoveRequest = match serde_json::from_value(call.data().clone()) {
        Ok(request) => request,
        Err(error) => {
            call.reject(format!("invalid statusItems.remove payload: {error}"));
            return;
        }
    };
    if let Err(error) = validate_remove(&request) {
        call.reject(error);
        return;
    }
    let op_seq = next_op_seq();
    crate::appkit::status_items::remove_async(op_seq, request.owner, request.id, call);
}

#[cfg(target_os = "macos")]
fn handle_clear_macos(call: HostCall) {
    let request: ClearRequest = match serde_json::from_value(call.data().clone()) {
        Ok(request) => request,
        Err(error) => {
            call.reject(format!("invalid statusItems.clear payload: {error}"));
            return;
        }
    };
    if let Err(error) = validate_clear(&request) {
        call.reject(error);
        return;
    }
    let op_seq = next_op_seq();
    crate::appkit::status_items::clear_owner_async(op_seq, request.owner, call);
}

#[cfg(not(target_os = "macos"))]
fn handle_upsert_unsupported(call: HostCall) {
    let request: UpsertRequest = match serde_json::from_value(call.data().clone()) {
        Ok(request) => request,
        Err(error) => {
            call.reject(format!("invalid statusItems.upsert payload: {error}"));
            return;
        }
    };
    match validate_upsert(&request) {
        Ok(()) => call.resolve(serde_json::json!({
            "supported": false,
            "id": request.id,
        })),
        Err(error) => call.reject(error),
    }
}

#[cfg(not(target_os = "macos"))]
fn handle_remove_unsupported(call: HostCall) {
    let request: RemoveRequest = match serde_json::from_value(call.data().clone()) {
        Ok(request) => request,
        Err(error) => {
            call.reject(format!("invalid statusItems.remove payload: {error}"));
            return;
        }
    };
    if let Err(error) = validate_remove(&request) {
        call.reject(error);
        return;
    }
    call.resolve(serde_json::json!({
        "supported": false,
        "removed": false,
    }));
}

#[cfg(not(target_os = "macos"))]
fn handle_clear_unsupported(call: HostCall) {
    let request: ClearRequest = match serde_json::from_value(call.data().clone()) {
        Ok(request) => request,
        Err(error) => {
            call.reject(format!("invalid statusItems.clear payload: {error}"));
            return;
        }
    };
    if let Err(error) = validate_clear(&request) {
        call.reject(error);
        return;
    }
    call.resolve(serde_json::json!({
        "supported": false,
        "removed": 0,
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 18 18"><circle cx="9" cy="9" r="7" fill="black"/></svg>"#;
    // Valid 1x1 transparent PNG.
    const SAMPLE_PNG_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    fn base_upsert() -> UpsertRequest {
        UpsertRequest {
            owner: "ui-1".into(),
            id: "cpu".into(),
            title: Some("42%".into()),
            tooltip: Some("CPU usage".into()),
            accessibility_label: Some("CPU usage 42 percent".into()),
            icon: None,
            length: Some(StatusItemLength::Variable),
            visible: Some(true),
            menu: None,
            observe_click: None,
            observe_scroll: Some(false),
        }
    }

    #[test]
    fn capabilities_reflects_target_platform() {
        let caps = Capabilities::current();
        #[cfg(target_os = "macos")]
        {
            assert!(caps.supported);
            assert_eq!(caps.platform, "macos");
            assert_eq!(caps.max_items_per_owner, MAX_ITEMS_PER_OWNER);
            assert_eq!(caps.max_svg_bytes, MAX_SVG_BYTES);
            assert_eq!(caps.max_menu_items, MAX_MENU_ITEMS);
            assert_eq!(caps.max_menu_depth, MAX_MENU_DEPTH);
        }
        #[cfg(not(target_os = "macos"))]
        {
            assert!(!caps.supported);
            assert_eq!(caps.max_items_per_owner, 0);
        }
    }

    #[test]
    fn validates_owner_and_id_non_empty() {
        let mut req = base_upsert();
        req.owner = "   ".into();
        assert!(prepare_upsert(req).is_err());

        let mut req = base_upsert();
        req.id = "".into();
        assert!(prepare_upsert(req).is_err());

        let mut req = base_upsert();
        req.id = "bad\0id".into();
        assert!(prepare_upsert(req).is_err());
    }

    #[test]
    fn validates_fixed_length_bounds() {
        for bad in [0.0, 0.5, -10.0, 512.1, f64::NAN, f64::INFINITY] {
            let mut req = base_upsert();
            req.length = Some(StatusItemLength::Fixed { points: bad });
            assert!(prepare_upsert(req).is_err(), "expected {bad} to fail");
        }
        for good in [1.0, 24.0, 512.0] {
            let mut req = base_upsert();
            req.length = Some(StatusItemLength::Fixed { points: good });
            assert!(prepare_upsert(req).is_ok(), "expected {good} to pass");
        }
    }

    #[test]
    fn validates_and_rasterizes_svg_icon() {
        let mut req = base_upsert();
        req.icon = Some(StatusIconSpec::Svg {
            svg: SAMPLE_SVG.into(),
            size: Some(18.0),
            template: None,
        });
        let prepared = prepare_upsert(req).expect("valid SVG should rasterize");
        match prepared.icon {
            Some(PreparedIcon::Rgba {
                width,
                height,
                pixels,
                point_width,
                point_height,
                template,
            }) => {
                assert_eq!(width, 36);
                assert_eq!(height, 36);
                assert_eq!(pixels.len(), (width * height * 4) as usize);
                assert!((point_width - 18.0).abs() < 1e-6);
                assert!((point_height - 18.0).abs() < 1e-6);
                assert!(template, "SVG defaults to template=true");
            }
            other => panic!("expected Rgba icon, got {other:?}"),
        }

        // Size out of bounds
        for bad_size in [7.9, 24.1, f64::NAN, f64::INFINITY] {
            let mut req = base_upsert();
            req.icon = Some(StatusIconSpec::Svg {
                svg: SAMPLE_SVG.into(),
                size: Some(bad_size),
                template: Some(false),
            });
            assert!(prepare_upsert(req).is_err());
        }

        // SVG too large (> 64 KiB)
        let mut req = base_upsert();
        req.icon = Some(StatusIconSpec::Svg {
            svg: format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 18 18\"><!-- {} --></svg>",
                "x".repeat(MAX_SVG_BYTES)
            ),
            size: Some(18.0),
            template: None,
        });
        assert!(prepare_upsert(req).is_err());

        // Malformed SVG
        let mut req = base_upsert();
        req.icon = Some(StatusIconSpec::Svg {
            svg: "<not-svg/>".into(),
            size: Some(18.0),
            template: None,
        });
        assert!(prepare_upsert(req).is_err());
    }

    #[test]
    fn validates_png_base64_and_base64_decoder() {
        assert_eq!(decode_png_base64("").unwrap(), b"");
        assert_eq!(decode_png_base64("Zg==").unwrap(), b"f");
        assert_eq!(decode_png_base64("Zm8=").unwrap(), b"fo");
        assert_eq!(decode_png_base64("Zm9v").unwrap(), b"foo");
        assert_eq!(decode_png_base64("Zm9v\nYmFy").unwrap(), b"foobar");
        assert!(decode_png_base64("A").is_err());
        assert!(decode_png_base64("@@@=").is_err());
        assert!(
            decode_png_base64("Zg==!!!NOT_BASE64").is_err(),
            "trailing garbage after base64 padding must be rejected"
        );
        let oversized = "A".repeat(MAX_PNG_BASE64_BYTES + 4);
        assert!(
            decode_png_base64(&oversized).is_err(),
            "encoded payloads exceeding MAX_PNG_BYTES must be rejected before decode"
        );

        let mut req = base_upsert();
        req.icon = Some(StatusIconSpec::PngBase64 {
            data: SAMPLE_PNG_BASE64.into(),
            size: Some(16.0),
            template: None,
        });
        let prepared = prepare_upsert(req).expect("valid PNG base64 should pass");
        match prepared.icon {
            Some(PreparedIcon::Png {
                bytes,
                point_size,
                template,
            }) => {
                assert!(bytes.starts_with(PNG_SIGNATURE));
                assert!((point_size - 16.0).abs() < 1e-6);
                assert!(!template, "PNG defaults to template=false");
            }
            other => panic!("expected Png icon, got {other:?}"),
        }

        // Non-PNG bytes rejected
        let mut req = base_upsert();
        req.icon = Some(StatusIconSpec::PngBase64 {
            data: "aGVsbG8gd29ybGQ=".into(),
            size: None,
            template: None,
        });
        assert!(prepare_upsert(req).is_err());
    }

    #[test]
    fn validates_menu_count_and_depth_limits() {
        // Exceed MAX_MENU_ITEMS
        let mut req = base_upsert();
        req.menu = Some(
            (0..=MAX_MENU_ITEMS)
                .map(|index| StatusMenuItemSpec::Item {
                    id: format!("item-{index}"),
                    label: format!("Item {index}"),
                    enabled: None,
                    checked: None,
                    submenu: None,
                })
                .collect(),
        );
        assert!(prepare_upsert(req).is_err());

        // Exactly MAX_MENU_ITEMS passes
        let mut req = base_upsert();
        req.menu = Some(
            (0..MAX_MENU_ITEMS)
                .map(|index| StatusMenuItemSpec::Item {
                    id: format!("item-{index}"),
                    label: format!("Item {index}"),
                    enabled: None,
                    checked: None,
                    submenu: None,
                })
                .collect(),
        );
        assert!(prepare_upsert(req).is_ok());

        // Nesting depth > MAX_MENU_DEPTH fails
        fn nested(depth: usize) -> Vec<StatusMenuItemSpec> {
            if depth == 1 {
                return vec![StatusMenuItemSpec::Item {
                    id: "leaf".into(),
                    label: "Leaf".into(),
                    enabled: Some(true),
                    checked: Some(false),
                    submenu: None,
                }];
            }
            vec![StatusMenuItemSpec::Item {
                id: format!("level-{depth}"),
                label: format!("Level {depth}"),
                enabled: None,
                checked: None,
                submenu: Some(nested(depth - 1)),
            }]
        }

        let mut ok_req = base_upsert();
        ok_req.menu = Some(nested(MAX_MENU_DEPTH));
        assert!(prepare_upsert(ok_req).is_ok());

        let mut deep_req = base_upsert();
        deep_req.menu = Some(nested(MAX_MENU_DEPTH + 1));
        assert!(prepare_upsert(deep_req).is_err());
    }

    #[test]
    fn validate_upsert_validates_parameters_without_rasterizing_or_decoding() {
        let mut req = base_upsert();
        req.icon = Some(StatusIconSpec::Svg {
            svg: "<not-svg/>".into(),
            size: Some(18.0),
            template: None,
        });
        assert!(
            validate_upsert(&req).is_ok(),
            "non-macOS validation must not invoke SVG rasterization"
        );

        let mut oversized_svg = base_upsert();
        oversized_svg.icon = Some(StatusIconSpec::Svg {
            svg: "x".repeat(MAX_SVG_BYTES + 1),
            size: Some(18.0),
            template: None,
        });
        assert!(validate_upsert(&oversized_svg).is_err());

        let mut oversized_png = base_upsert();
        oversized_png.icon = Some(StatusIconSpec::PngBase64 {
            data: "A".repeat(MAX_PNG_BASE64_BYTES + 4),
            size: Some(18.0),
            template: None,
        });
        assert!(validate_upsert(&oversized_png).is_err());

        let mut bad_owner = base_upsert();
        bad_owner.owner = " ".into();
        assert!(validate_upsert(&bad_owner).is_err());
    }

    #[test]
    fn registry_updates_in_place_enforces_limit_and_clears_by_owner_or_generation() {
        #[derive(Debug)]
        struct FakeItem {
            created_seq: usize,
            updates: usize,
            label: String,
        }

        let mut registry: Registry<FakeItem> = Registry::new(MAX_ITEMS_PER_OWNER);
        let mut seq = 0usize;
        let mut op_seq = 0u64;
        let mut next_seq = || {
            op_seq += 1;
            op_seq
        };

        // First insert creates item
        let outcome = registry
            .upsert_with(
                "owner-a".into(),
                "item-1".into(),
                1,
                next_seq(),
                || {
                    seq += 1;
                    Ok::<_, ()>(FakeItem {
                        created_seq: seq,
                        updates: 0,
                        label: "v1".into(),
                    })
                },
                |_| unreachable!("should create"),
            )
            .unwrap();
        assert_eq!(outcome, UpsertOutcome::Created);
        assert_eq!(registry.get("owner-a", "item-1").unwrap().created_seq, 1);

        // Same (owner, id) updates in place without calling create
        let outcome = registry
            .upsert_with(
                "owner-a".into(),
                "item-1".into(),
                2,
                next_seq(),
                || unreachable!("must update in place"),
                |item| {
                    item.updates += 1;
                    item.label = "v2".into();
                    Ok::<_, ()>(())
                },
            )
            .unwrap();
        assert_eq!(outcome, UpsertOutcome::Updated);
        let item = registry.get("owner-a", "item-1").unwrap();
        assert_eq!(item.created_seq, 1);
        assert_eq!(item.updates, 1);
        assert_eq!(item.label, "v2");

        // Owner limit MAX_ITEMS_PER_OWNER enforced independently per owner
        for i in 2..=MAX_ITEMS_PER_OWNER {
            registry
                .upsert_with(
                    "owner-a".into(),
                    format!("item-{i}"),
                    1,
                    next_seq(),
                    || {
                        seq += 1;
                        Ok::<_, ()>(FakeItem {
                            created_seq: seq,
                            updates: 0,
                            label: format!("a-{i}"),
                        })
                    },
                    |_| Ok(()),
                )
                .unwrap();
        }
        assert_eq!(registry.count_for_owner("owner-a"), MAX_ITEMS_PER_OWNER);

        let overflow = registry.upsert_with(
            "owner-a".into(),
            "overflow".into(),
            1,
            next_seq(),
            || {
                Ok::<_, ()>(FakeItem {
                    created_seq: 999,
                    updates: 0,
                    label: "nope".into(),
                })
            },
            |_| Ok(()),
        );
        assert_eq!(
            overflow,
            Err(UpsertError::LimitExceeded {
                owner: "owner-a".into(),
                max: MAX_ITEMS_PER_OWNER,
            })
        );

        // Another owner still succeeds
        registry
            .upsert_with(
                "owner-b".into(),
                "item-1".into(),
                1,
                next_seq(),
                || {
                    Ok::<_, ()>(FakeItem {
                        created_seq: 100,
                        updates: 0,
                        label: "b-1".into(),
                    })
                },
                |_| Ok(()),
            )
            .unwrap();

        // clear_generation(1) removes gen 1 items from both owners, leaves gen 2 ("owner-a", "item-1")
        let cleared_gen1 = registry.clear_generation(1);
        assert_eq!(cleared_gen1.len(), MAX_ITEMS_PER_OWNER);
        assert_eq!(registry.len(), 1);
        assert!(registry.get("owner-a", "item-1").is_some());
        assert!(registry.get("owner-b", "item-1").is_none());

        // clear_owner removes remaining owner-a item
        let cleared_owner = registry.clear_owner("owner-a", next_seq());
        assert_eq!(cleared_owner.len(), 1);
        assert!(registry.is_empty());

        // clear_all drains everything
        registry
            .upsert_with(
                "owner-c".into(),
                "x".into(),
                3,
                next_seq(),
                || {
                    Ok::<_, ()>(FakeItem {
                        created_seq: 200,
                        updates: 0,
                        label: "c".into(),
                    })
                },
                |_| Ok(()),
            )
            .unwrap();
        assert_eq!(registry.clear_all(next_seq()).len(), 1);
        assert!(registry.is_empty());
    }

    #[test]
    fn registry_discards_stale_upserts_after_remove_clear_or_newer_upsert() {
        let mut registry: Registry<String> = Registry::new(MAX_ITEMS_PER_OWNER);

        // 1. Out-of-order remove(seq=2) arrives before upsert(seq=1): upsert must be dropped.
        assert!(registry.remove("owner-a", "cpu", 2).is_none());
        let outcome = registry
            .upsert_with::<_, _, ()>(
                "owner-a".into(),
                "cpu".into(),
                1,
                1,
                || unreachable!("stale upsert after remove must not create"),
                |_| unreachable!("stale upsert after remove must not update"),
            )
            .unwrap();
        assert_eq!(outcome, UpsertOutcome::Stale);
        assert!(registry.get("owner-a", "cpu").is_none());

        // Newer upsert(seq=3) after remove(seq=2) succeeds.
        let outcome = registry
            .upsert_with(
                "owner-a".into(),
                "cpu".into(),
                1,
                3,
                || Ok::<_, ()>("v3".into()),
                |_| unreachable!(),
            )
            .unwrap();
        assert_eq!(outcome, UpsertOutcome::Created);
        assert_eq!(
            registry.get("owner-a", "cpu").map(String::as_str),
            Some("v3")
        );

        // 2. Newer upsert(seq=5) arrives before older upsert(seq=4): older upsert must not roll back.
        let outcome = registry
            .upsert_with(
                "owner-a".into(),
                "cpu".into(),
                1,
                5,
                || unreachable!(),
                |v| {
                    *v = "v5".into();
                    Ok::<_, ()>(())
                },
            )
            .unwrap();
        assert_eq!(outcome, UpsertOutcome::Updated);
        let outcome = registry
            .upsert_with::<_, _, ()>(
                "owner-a".into(),
                "cpu".into(),
                1,
                4,
                || unreachable!("stale upsert must not create"),
                |_| unreachable!("stale upsert must not roll back state"),
            )
            .unwrap();
        assert_eq!(outcome, UpsertOutcome::Stale);
        assert_eq!(
            registry.get("owner-a", "cpu").map(String::as_str),
            Some("v5")
        );

        // 3. clear_owner(seq=10) arrives before in-flight upsert(seq=9): upsert must be dropped.
        let cleared = registry.clear_owner("owner-a", 10);
        assert_eq!(cleared.len(), 1);
        let outcome = registry
            .upsert_with::<_, _, ()>(
                "owner-a".into(),
                "mem".into(),
                1,
                9,
                || unreachable!("stale upsert after clear_owner must not create"),
                |_| unreachable!(),
            )
            .unwrap();
        assert_eq!(outcome, UpsertOutcome::Stale);
        assert!(registry.is_empty());

        // Subsequent upsert(seq=11) for same owner succeeds.
        let outcome = registry
            .upsert_with(
                "owner-a".into(),
                "mem".into(),
                1,
                11,
                || Ok::<_, ()>("v11".into()),
                |_| unreachable!(),
            )
            .unwrap();
        assert_eq!(outcome, UpsertOutcome::Created);

        // 4. clear_all(seq=20) discards older in-flight upsert(seq=15) for any owner.
        assert_eq!(registry.clear_all(20).len(), 1);
        let outcome = registry
            .upsert_with::<_, _, ()>(
                "owner-b".into(),
                "disk".into(),
                1,
                15,
                || unreachable!("stale upsert after clear_all must not create"),
                |_| unreachable!(),
            )
            .unwrap();
        assert_eq!(outcome, UpsertOutcome::Stale);
        assert!(registry.is_empty());
    }
}
