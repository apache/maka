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

use super::ScanError;
use crate::{
    SkillDocument,
    resources::{EmbeddedText, Resources},
};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub(super) struct BundledSource {
    pub id: &'static str,
    pub document: Arc<SkillDocument>,
    pub content_sha256: String,
    pub(crate) resources: Resources,
}
struct Bundled {
    id: &'static str,
    content: &'static str,
    files: &'static [(&'static str, Option<&'static EmbeddedText>)],
}
include!(concat!(env!("OUT_DIR"), "/bundled.rs"));

pub(super) fn bundled() -> Result<Vec<BundledSource>, ScanError> {
    static PREPARED: std::sync::OnceLock<Result<Vec<BundledSource>, ScanError>> =
        std::sync::OnceLock::new();
    PREPARED
        .get_or_init(|| {
            BUNDLED
                .iter()
                .map(|source| {
                    let Bundled { id, content, files } = source;
                    Ok(BundledSource {
                        id,
                        document: Arc::new(
                            crate::parse(content).map_err(|_| ScanError::Unavailable)?,
                        ),
                        content_sha256: maka_agent_facts::artifact::content_digest(
                            content.as_bytes(),
                        ),
                        resources: Resources::embedded(files)?,
                    })
                })
                .collect::<Result<Vec<_>, ScanError>>()
        })
        .clone()
}

pub fn safe_source_id(id: &str) -> bool {
    !id.is_empty()
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::BUNDLED;
    use std::collections::BTreeSet;

    #[test]
    fn bundled_plugin_authoring_sdk_and_sources_match_allowlist() {
        let authoring = BUNDLED
            .iter()
            .find(|skill| skill.id == "maka-plugin-authoring")
            .expect("bundled maka-plugin-authoring skill");
        let files: std::collections::BTreeMap<&str, _> = authoring
            .files
            .iter()
            .map(|(name, embedded)| (*name, *embedded))
            .collect();

        for required_sdk in [
            "references/sdk/stage.ts",
            "references/sdk/contract-subset.ts",
            "references/sdk/decisions.ts",
            "references/sdk/gpu.ts",
            "references/sdk/rtc.ts",
            "references/sdk/space.ts",
            "references/sdk/space-webview-bridge.ts",
        ] {
            let content = files
                .get(required_sdk)
                .unwrap_or_else(|| panic!("missing bundled SDK file: {required_sdk}"))
                .expect("bundled SDK file must be UTF-8 text")
                .content();
            assert!(
                !content.is_empty(),
                "empty bundled SDK file: {required_sdk}"
            );
        }

        let bundled_sources: BTreeSet<&str> = files
            .keys()
            .copied()
            .filter(|name| name.starts_with("references/source/"))
            .collect();
        let expected_sources = BTreeSet::from([
            "references/source/plugins/application/gateway/package.ts",
            "references/source/plugins/application/notes/package.ts",
            "references/source/plugins/application/stage-browser/contract.ts",
            "references/source/plugins/application/stage-browser/package.ts",
            "references/source/plugins/shared/package.ts",
            "references/source/products/maka/bundle/src/composition.ts",
        ]);
        assert_eq!(bundled_sources, expected_sources);
    }

    #[test]
    fn bundled_maka_design_includes_generated_decision_index_and_references() {
        let design = BUNDLED
            .iter()
            .find(|skill| skill.id == "maka-design")
            .expect("bundled maka-design skill");
        let files: std::collections::BTreeMap<&str, _> = design
            .files
            .iter()
            .map(|(name, embedded)| (*name, *embedded))
            .collect();

        for required in [
            "decisions.json",
            "references/index.md",
            "references/foundations-and-recipes.md",
            "references/components-and-runtime.md",
            "references/task-patterns.md",
            "references/anti-patterns-and-verification.md",
        ] {
            let content = files
                .get(required)
                .unwrap_or_else(|| panic!("missing bundled maka-design file: {required}"))
                .expect("bundled maka-design file must be UTF-8 text")
                .content();
            assert!(!content.is_empty(), "empty maka-design file: {required}");
        }

        let generated_index = files.get("references/index.md").unwrap().unwrap().content();
        assert!(generated_index.contains("ds.foundation.surface-contrast"));
        assert!(generated_index.contains("ds.pattern.single-primary-cta"));
        assert!(generated_index.contains("ds.pattern.settings-instant-vs-draft"));
        assert!(generated_index.contains("ds.pattern.destructive-undo-vs-confirm"));
        assert!(generated_index.contains("ds.runtime.plugin-ui-contract"));
        assert!(
            generated_index.contains("[foundations-and-recipes.md](foundations-and-recipes.md)")
        );
        assert!(generated_index.contains("[task-patterns.md](task-patterns.md)"));
        assert!(
            !generated_index.contains("(references/"),
            "references/index.md must use sibling relative links without a duplicate references/ prefix"
        );
    }
}
