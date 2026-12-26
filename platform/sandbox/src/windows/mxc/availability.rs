// Portions adapted from OpenAI Codex (codex-rs/mxc-sandbox, revision
// 4610b573e59b211bf9430cf6ffb97cfb84623090) under the Apache License 2.0.
// Copyright 2025 OpenAI. See platform/sandbox/README.md and the repository LICENSE.

use mxc_sdk::v1;
use std::sync::OnceLock;

fn capabilities() -> Option<&'static v1::ProbeFacts> {
    static PROBE: OnceLock<Option<v1::ProbeFacts>> = OnceLock::new();
    PROBE
        .get_or_init(|| {
            v1::probe(None)
                .ok()
                .and_then(|result| result.tier.map(|_| result.probes))
        })
        .as_ref()
}

pub fn is_available() -> bool {
    capabilities().is_some()
}

pub fn supports_deny_paths() -> bool {
    capabilities().is_some_and(|facts| facts.base_container_supports_deny_paths)
}

/// True when native MXC isolation is available and can enforce deny-path policies.
pub fn is_ready() -> bool {
    supports_deny_paths()
}
