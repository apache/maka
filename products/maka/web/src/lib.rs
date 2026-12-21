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

//! Embedded static assets for the Maka Server Web application.

#[derive(Clone, Copy, Debug)]
pub struct StaticAsset {
    pub path: &'static str,
    pub content_type: &'static str,
    pub bytes: &'static [u8],
    pub gzipped: bool,
    pub immutable: bool,
}

include!(concat!(env!("OUT_DIR"), "/web_assets.rs"));

#[cfg(test)]
mod tests {
    use super::ASSETS;

    #[test]
    fn embedded_assets_store_single_canonical_representation() {
        assert!(
            ASSETS
                .iter()
                .any(|asset| asset.path == "/index.html" && !asset.immutable),
            "expected mutable /index.html entry"
        );
        for asset in ASSETS {
            assert!(
                !asset.path.ends_with(".br") && !asset.path.ends_with(".gz"),
                "precompressed sidecar leaked into ASSETS: {}",
                asset.path
            );
            if asset.gzipped {
                assert!(
                    asset.bytes.starts_with(&[0x1f, 0x8b]),
                    "gzipped asset missing gzip header: {}",
                    asset.path
                );
            }
        }
    }

    #[test]
    fn embedded_assets_include_shared_workbench_icons() {
        let logo = ASSETS
            .iter()
            .find(|asset| {
                asset
                    .path
                    .starts_with("/assets/products/maka/workbench/app/assets/maka.")
                    && asset.path.ends_with(".png")
            })
            .expect("expected embedded workbench maka.png asset");
        assert_eq!(logo.content_type, "image/png");
        assert!(!logo.gzipped, "PNG asset should not prefer gzip sidecar");
        assert_eq!(
            logo.bytes,
            include_bytes!("../../workbench/app/assets/maka.png")
        );

        for name in ["tray-bold", "tray-line", "tray-tile"] {
            let prefix = format!("/assets/products/maka/workbench/app/assets/{name}.");
            let icon = ASSETS
                .iter()
                .find(|asset| asset.path.starts_with(&prefix) && asset.path.ends_with(".svg"))
                .unwrap_or_else(|| panic!("expected embedded workbench {name}.svg asset"));
            assert_eq!(icon.content_type, "image/svg+xml");
            assert!(!icon.bytes.is_empty());
        }
    }
}
