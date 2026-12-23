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

//! Controlled bidirectional bridge between a parent NSH surface and an
//! isolated `<PluginSurface>` child QuickJS VM.
//!
//! A plugin surface receives only JS source (never untrusted QuickJS bytecode)
//! and communicates with its host exclusively through typed JSON messages and
//! raw binary frames (`Uint8Array`).

use std::{collections::VecDeque, time::Duration};

use crate::{
    JsonValue,
    element::TsTypes,
    js::{
        Limits,
        host::{HostCx, HostInput, HostValue},
    },
};

/// Maximum byte length of a single binary frame across `SpaceBridge` (16 MiB).
pub const MAX_SPACE_BINARY_BYTES: usize = 16 * 1024 * 1024;

/// Maximum queued messages or binary frames buffered before a plugin subscribes.
pub const MAX_SPACE_INBOX: usize = 256;

/// Default per-plugin QuickJS heap limit, in MiB.
pub const DEFAULT_PLUGIN_HEAP_MB: u32 = 64;
/// Minimum per-plugin QuickJS heap limit, in MiB.
pub const MIN_PLUGIN_HEAP_MB: u32 = 4;
/// Maximum per-plugin QuickJS heap limit, in MiB.
pub const MAX_PLUGIN_HEAP_MB: u32 = 256;

/// Default per-plugin QuickJS stack limit, in KiB.
pub const DEFAULT_PLUGIN_STACK_KB: u32 = 512;
/// Minimum per-plugin QuickJS stack limit, in KiB.
pub const MIN_PLUGIN_STACK_KB: u32 = 64;
/// Maximum per-plugin QuickJS stack limit, in KiB.
pub const MAX_PLUGIN_STACK_KB: u32 = 2048;

/// Default per-call CPU budget for a plugin surface, in milliseconds.
pub const DEFAULT_PLUGIN_CALL_BUDGET_MS: u32 = 250;
/// Default initial load CPU budget for a plugin surface, in milliseconds.
pub const DEFAULT_PLUGIN_LOAD_BUDGET_MS: u32 = 1_000;
/// Minimum per-call CPU budget for a plugin surface, in milliseconds.
pub const MIN_PLUGIN_CPU_BUDGET_MS: u32 = 10;
/// Maximum per-call CPU budget for a plugin surface, in milliseconds.
pub const MAX_PLUGIN_CPU_BUDGET_MS: u32 = 5_000;

/// Resource limits configured on a `<PluginSurface>` element.
///
/// Unspecified fields fall back to safe sandbox defaults, and all values are
/// clamped to bounded non-zero ceilings so a plugin surface can never run
/// without memory, stack, or CPU protection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PluginSurfaceLimits {
    /// QuickJS heap ceiling, in MiB (`heapMb`).
    pub heap_mb: Option<u32>,
    /// QuickJS interpreter stack ceiling, in KiB (`stackKb`).
    pub stack_kb: Option<u32>,
    /// Per-call and load CPU time budget, in milliseconds (`cpuBudgetMs`).
    pub cpu_budget_ms: Option<u32>,
}

impl PluginSurfaceLimits {
    /// Resolves these limits into clamped, non-zero VM [`Limits`].
    pub fn to_limits(self) -> Limits {
        let heap_mb = self
            .heap_mb
            .unwrap_or(DEFAULT_PLUGIN_HEAP_MB)
            .clamp(MIN_PLUGIN_HEAP_MB, MAX_PLUGIN_HEAP_MB);
        let stack_kb = self
            .stack_kb
            .unwrap_or(DEFAULT_PLUGIN_STACK_KB)
            .clamp(MIN_PLUGIN_STACK_KB, MAX_PLUGIN_STACK_KB);
        let (load_budget, call_budget) = match self.cpu_budget_ms {
            Some(ms) => {
                let clamped = Duration::from_millis(u64::from(
                    ms.clamp(MIN_PLUGIN_CPU_BUDGET_MS, MAX_PLUGIN_CPU_BUDGET_MS),
                ));
                (clamped, clamped)
            }
            None => (
                Duration::from_millis(u64::from(DEFAULT_PLUGIN_LOAD_BUDGET_MS)),
                Duration::from_millis(u64::from(DEFAULT_PLUGIN_CALL_BUDGET_MS)),
            ),
        };
        Limits {
            memory_bytes: (heap_mb as usize) * 1024 * 1024,
            stack_bytes: (stack_kb as usize) * 1024,
            load_budget,
            call_budget,
            ..Limits::default()
        }
    }
}

impl HostValue for PluginSurfaceLimits {
    fn decode<I: HostInput>(input: &I, _: &mut HostCx) -> Option<Self> {
        if !input.is_object() {
            return None;
        }
        let u32_field = |key: &str| {
            input
                .field(key)
                .and_then(|v| v.as_number())
                .filter(|n| n.is_finite() && *n >= 0.0)
                .map(|n| n.min(f64::from(u32::MAX)) as u32)
        };
        Some(Self {
            heap_mb: u32_field("heapMb"),
            stack_kb: u32_field("stackKb"),
            cpu_budget_ms: u32_field("cpuBudgetMs"),
        })
    }

    fn ts_type(_: &mut TsTypes) -> String {
        "PluginSurfaceLimits".into()
    }
}

/// Parent-side receiver for messages and binary frames emitted by a plugin
/// surface via `SpaceBridge.postMessage` / `SpaceBridge.postBinary`.
pub trait SpaceBridgeSink: Send + Sync {
    /// Delivers a JSON-compatible control message from the plugin to the host.
    fn post_message(&self, data: JsonValue);
    /// Delivers a raw binary frame from the plugin to the host.
    fn post_binary(&self, bytes: Vec<u8>);
}

/// Bounded queue holding early messages or binary frames sent from the parent
/// before the plugin registers its first `SpaceBridge` listener.
#[derive(Debug, Default)]
pub struct SpaceBridgeInbox<T> {
    queued: VecDeque<T>,
}

impl<T> SpaceBridgeInbox<T> {
    /// Appends `item`, evicting the oldest entry if the inbox is full.
    pub fn push(&mut self, item: T) {
        if self.queued.len() >= MAX_SPACE_INBOX {
            self.queued.pop_front();
        }
        self.queued.push_back(item);
    }

    /// Drains all buffered items in FIFO order.
    pub fn drain(&mut self) -> impl Iterator<Item = T> + '_ {
        self.queued.drain(..)
    }

    /// Whether no items are waiting.
    pub fn is_empty(&self) -> bool {
        self.queued.is_empty()
    }
}
