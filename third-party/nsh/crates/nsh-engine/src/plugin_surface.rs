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

//! Sandboxed `<PluginSurface>` preparation and process-local bytecode cache.
//!
//! Untrusted plugins supply JS **source** only. This module validates any
//! declared `contentHash`, compiles the source locally under QuickJS heap and
//! stack limits using the restricted sandbox module table, caches the locally
//! compiled bytecode in bounded process memory, and constructs a locked-down
//! [`EngineConfig`] with deny-all capabilities and a controlled `SpaceBridge`.

#[cfg(feature = "js-core")]
mod imp {
    use std::{
        collections::VecDeque,
        fmt::Write as _,
        sync::{Arc, Mutex, OnceLock, atomic::AtomicBool},
    };

    use nsh_core::{
        PluginSurfaceProps, Size,
        access::Capabilities,
        element::{EngineContext, Registry, description::SetDescription},
        geometry::Points,
        platform::Environment,
        space_bridge::SpaceBridgeSink,
    };
    use sha2::{Digest, Sha256};

    use crate::{
        App, Bundle, CacheOptions, EmbeddedHost, EngineConfig, HostChannel, Limits, Policy,
    };

    /// Maximum accepted JS source size for a `<PluginSurface>` (16 MiB).
    pub const MAX_PLUGIN_SOURCE_BYTES: usize = 16 * 1024 * 1024;
    const MAX_CACHE_ENTRIES: usize = 32;
    const MAX_CACHE_BYTES: usize = 32 * 1024 * 1024;

    /// Counters for the process-local `<PluginSurface>` compilation cache.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct CompileCacheStats {
        /// Number of mounts that reused locally compiled bytecode.
        pub hits: u64,
        /// Number of mounts that compiled JS source fresh.
        pub misses: u64,
        /// Number of bytecode entries currently retained in memory.
        pub entries: usize,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct CacheKey {
        bytecode_version: &'static str,
        cache_id: String,
        source_sha256: String,
        ui_sets_digest: String,
    }

    struct CacheEntry {
        key: CacheKey,
        bytecode: Arc<[u8]>,
    }

    #[derive(Default)]
    struct CompileCache {
        entries: VecDeque<CacheEntry>,
        total_bytes: usize,
        hits: u64,
        misses: u64,
    }

    impl CompileCache {
        fn get(&mut self, key: &CacheKey) -> Option<Arc<[u8]>> {
            let pos = self.entries.iter().position(|e| &e.key == key)?;
            let entry = self.entries.remove(pos)?;
            let bytes = entry.bytecode.clone();
            self.entries.push_back(entry);
            self.hits += 1;
            Some(bytes)
        }

        fn insert(&mut self, key: CacheKey, bytecode: Arc<[u8]>) {
            let size = bytecode.len();
            if size > MAX_CACHE_BYTES {
                return;
            }
            if let Some(pos) = self.entries.iter().position(|e| e.key == key) {
                if let Some(old) = self.entries.remove(pos) {
                    self.total_bytes = self.total_bytes.saturating_sub(old.bytecode.len());
                }
            }
            while self.entries.len() >= MAX_CACHE_ENTRIES
                || self.total_bytes.saturating_add(size) > MAX_CACHE_BYTES
            {
                let Some(evicted) = self.entries.pop_front() else {
                    break;
                };
                self.total_bytes = self.total_bytes.saturating_sub(evicted.bytecode.len());
            }
            self.total_bytes += size;
            self.entries.push_back(CacheEntry { key, bytecode });
        }
    }

    fn cache() -> &'static Mutex<CompileCache> {
        static CACHE: OnceLock<Mutex<CompileCache>> = OnceLock::new();
        CACHE.get_or_init(|| Mutex::new(CompileCache::default()))
    }

    /// Returns current hit/miss/entry counters for the local compilation cache.
    pub fn compile_cache_stats() -> CompileCacheStats {
        let guard = cache().lock().unwrap_or_else(|e| e.into_inner());
        CompileCacheStats {
            hits: guard.hits,
            misses: guard.misses,
            entries: guard.entries.len(),
        }
    }

    /// Empties the local compilation cache and resets its counters.
    pub fn clear_compile_cache() {
        let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
        *guard = CompileCache::default();
    }

    /// Lowercase hex SHA-256 digest of `bytes`.
    pub fn sha256_hex(bytes: &[u8]) -> String {
        let digest = Sha256::digest(bytes);
        let mut hex = String::with_capacity(64);
        for byte in digest {
            let _ = write!(hex, "{byte:02x}");
        }
        hex
    }

    fn verify_content_hash(expected: &str, actual_sha256: &str) -> Result<(), String> {
        let trimmed = expected.trim();
        let normalized = trimmed
            .strip_prefix("sha256:")
            .or_else(|| trimmed.strip_prefix("SHA256:"))
            .unwrap_or(trimmed);
        let is_sha256_hex =
            normalized.len() == 64 && normalized.bytes().all(|b| b.is_ascii_hexdigit());
        if !is_sha256_hex {
            return Err(format!(
                "invalid plugin surface contentHash: expected 64-character hex SHA-256 digest (optional `sha256:` prefix), got `{trimmed}`"
            ));
        }
        if !normalized.eq_ignore_ascii_case(actual_sha256) {
            return Err(format!(
                "plugin surface contentHash mismatch: expected {normalized}, actual {actual_sha256}"
            ));
        }
        Ok(())
    }

    fn ui_sets_digest(ui_sets: &[SetDescription]) -> String {
        let mut hasher = Sha256::new();
        for set in ui_sets {
            hasher.update(set.specifier.as_bytes());
            hasher.update(b"\0");
            for export in &set.exports {
                hasher.update(export.name.as_bytes());
                hasher.update(b",");
            }
            hasher.update(b";");
        }
        let digest = hasher.finalize();
        let mut hex = String::with_capacity(64);
        for byte in digest {
            let _ = write!(hex, "{byte:02x}");
        }
        hex
    }

    /// Verifies `content_hash` (when non-empty, must be a 64-hex SHA-256
    /// digest matching `source`) and returns locally compiled sandbox QuickJS
    /// bytecode, reusing the process-local cache on hit.
    pub fn compile_or_cached(
        source: &str,
        content_hash: Option<&str>,
        limits: Limits,
        ui_sets: &[SetDescription],
    ) -> Result<Arc<[u8]>, String> {
        compile_or_cached_with_stop(source, content_hash, limits, ui_sets, None)
    }

    /// Like [`compile_or_cached`], forwarding `stop` into the QuickJS
    /// compiler's interrupt handler so unmounting mid-compile aborts promptly.
    pub(crate) fn compile_or_cached_with_stop(
        source: &str,
        content_hash: Option<&str>,
        limits: Limits,
        ui_sets: &[SetDescription],
        stop: Option<Arc<AtomicBool>>,
    ) -> Result<Arc<[u8]>, String> {
        if source.trim().is_empty() {
            return Err("plugin surface source is empty".into());
        }
        if source.len() > MAX_PLUGIN_SOURCE_BYTES {
            return Err(format!(
                "plugin surface source of {} bytes exceeds limit of {MAX_PLUGIN_SOURCE_BYTES} bytes",
                source.len()
            ));
        }
        let source_sha256 = sha256_hex(source.as_bytes());
        if let Some(expected) = content_hash.filter(|s| !s.trim().is_empty()) {
            verify_content_hash(expected, &source_sha256)?;
        }
        let cache_id = content_hash
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&source_sha256)
            .to_owned();
        let key = CacheKey {
            bytecode_version: nsh_js::BYTECODE_VERSION,
            cache_id,
            source_sha256,
            ui_sets_digest: ui_sets_digest(ui_sets),
        };
        {
            let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(hit) = guard.get(&key) {
                return Ok(hit);
            }
            guard.misses += 1;
        }
        let compiled = nsh_js::compile_sandbox_bytecode_with_stop(source, limits, ui_sets, stop)
            .map_err(|err| err.message)?;
        let bytecode: Arc<[u8]> = Arc::from(compiled);
        cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, bytecode.clone());
        Ok(bytecode)
    }

    /// Builds a locked-down [`EngineConfig`] for an isolated `<PluginSurface>`
    /// child engine.
    ///
    /// Does **not** hash or compile `props.source` on the caller's thread:
    /// verification, local compilation, and cache lookup happen on the child
    /// engine thread inside [`crate::script::Script::start`] so UI threads
    /// (such as AppKit's main thread) never block on untrusted source.
    pub fn prepare_plugin_surface(
        props: &PluginSurfaceProps,
        viewport: Size<Points>,
        environment: Environment,
        ui_sets: Vec<Registry>,
        bridge: Arc<dyn SpaceBridgeSink>,
        on_ready: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<EngineConfig, String> {
        let source = props
            .source
            .clone()
            .ok_or_else(|| "plugin surface has no source".to_owned())?;
        let limits = props.limits.to_limits();
        let mut bundle = Bundle::plugin_source(source, props.content_hash.clone());
        bundle.policy = Policy {
            harden: true,
            declared: Some(Capabilities::default()),
            granted: Some(Capabilities::default()),
        };
        bundle = bundle.with_space_bridge(bridge);
        if let Some(on_ready) = on_ready {
            bundle = bundle.with_on_ready(on_ready);
        }
        let mut child_env = environment;
        child_env.window = viewport;
        let context = nsh_js::with_inline_root(EngineContext::default()).with(EmbeddedHost);
        Ok(EngineConfig {
            app: App::Js(bundle),
            viewport,
            trace: false,
            content_culling: false,
            network: None,
            websocket: None,
            refuse_connections: None,
            filesystem: None,
            assets: None,
            chunk_loader: None,
            environment: child_env,
            header_heights: nsh_core::NO_NATIVE_HEADER,
            limits,
            ui_sets,
            runtime: None,
            support_dir: None,
            data_dir: None,
            cache: CacheOptions::off(),
            storage: None,
            clock: Default::default(),
            context,
            pinned: Default::default(),
            clipboard: None,
            host: HostChannel::default(),
            picker: None,
            audio: None,
            windows: None,
            login_item: None,
        })
    }
}

#[cfg(not(feature = "js-core"))]
mod stub {
    use std::sync::Arc;

    use nsh_core::{
        PluginSurfaceProps, Size, element::Registry, geometry::Points, platform::Environment,
        space_bridge::SpaceBridgeSink,
    };

    use crate::EngineConfig;

    /// Stub when `nsh-engine` is built without `js-core`.
    pub fn prepare_plugin_surface(
        _props: &PluginSurfaceProps,
        _viewport: Size<Points>,
        _environment: Environment,
        _ui_sets: Vec<Registry>,
        _bridge: Arc<dyn SpaceBridgeSink>,
        _on_ready: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<EngineConfig, String> {
        Err("plugin surface requires `nsh-engine` feature `js-core`".into())
    }
}

#[cfg(feature = "js-core")]
pub(crate) use imp::compile_or_cached_with_stop;
#[cfg(feature = "js-core")]
pub use imp::{
    CompileCacheStats, MAX_PLUGIN_SOURCE_BYTES, clear_compile_cache, compile_cache_stats,
    compile_or_cached, prepare_plugin_surface, sha256_hex,
};
#[cfg(not(feature = "js-core"))]
pub use stub::prepare_plugin_surface;
