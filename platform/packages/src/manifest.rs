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

use super::validate_path;
use crate::Error;
use serde::{Deserialize, Serialize};

fn default_schema_version() -> u8 {
    1
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    #[serde(default = "default_schema_version")]
    pub schema_version: u8,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub localizations:
        std::collections::BTreeMap<String, maka_plugin_core::package::PackageDescription>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub application: Option<maka_plugin_core::package::CheckedDeclaration>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub room_spaces: Vec<maka_plugin_core::package::RoomSpaceDeclaration>,
}
impl Manifest {
    pub fn presentation(&self) -> maka_plugin_core::package::PackagePresentation {
        maka_plugin_core::package::PackagePresentation {
            display_name: self.display_name.clone(),
            description: self.description.clone(),
            icon: self.icon.clone(),
            localizations: self.localizations.clone(),
        }
    }
    pub fn validate(&self) -> Result<(), Error> {
        maka_plugin_core::identifier(&self.id).map_err(|e| Error::Invalid(e.to_string()))?;
        if self.schema_version != 1 {
            return Err(Error::Invalid("unsupported manifest version".into()));
        }
        if let Some(version) = &self.version
            && (version.trim().is_empty()
                || version.len() > 64
                || version.chars().any(|c| c.is_control()))
        {
            return Err(Error::Invalid("invalid package version".into()));
        }
        if self.application.is_none() && self.room_spaces.is_empty() {
            return Err(Error::Invalid(
                "application or roomSpaces declaration is required".into(),
            ));
        }
        if let Some(application) = &self.application {
            for (_, entry) in application.all_host_entries() {
                if let maka_plugin_core::package::Implementation::JavaScript { module, .. } =
                    &entry.implementation
                {
                    validate_path(module)?;
                }
            }
            if let Some(ui) = &application.ui {
                validate_path(&ui.module)?;
            }
        }
        let mut space_ids = std::collections::BTreeSet::new();
        for space in &self.room_spaces {
            if space.id.trim().is_empty()
                || space.id.len() > 64
                || !space
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
            {
                return Err(Error::Invalid(format!(
                    "invalid room space id: {}",
                    space.id
                )));
            }
            if !space_ids.insert(space.id.as_str()) {
                return Err(Error::Invalid(format!(
                    "duplicate room space id: {}",
                    space.id
                )));
            }
            if space.display_name.trim().is_empty() {
                return Err(Error::Invalid(format!(
                    "room space displayName is required: {}",
                    space.id
                )));
            }
            validate_path(&space.host_entry)?;
            validate_path(&space.ui_entry)?;
            if space.host_entry.eq_ignore_ascii_case(&space.ui_entry) {
                return Err(Error::Invalid(format!(
                    "room space hostEntry and uiEntry must be distinct: {}",
                    space.id
                )));
            }
        }
        if let Some(icon) = &self.icon
            && (icon.is_empty()
                || !icon
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'))
        {
            return Err(Error::Invalid("invalid package icon".into()));
        }
        if self.localizations.keys().any(|locale| {
            locale.is_empty()
                || !locale
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        }) {
            return Err(Error::Invalid("invalid package locale".into()));
        }
        let mut skill_ids = std::collections::BTreeSet::new();
        let mut normalized_dirs = std::collections::BTreeSet::new();
        for dir in &self.skills {
            validate_path(dir)?;
            let id = dir
                .rsplit('/')
                .next()
                .ok_or_else(|| Error::Invalid("invalid package skill directory".into()))?;
            if id.is_empty()
                || !id.as_bytes()[0].is_ascii_alphanumeric()
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            {
                return Err(Error::Invalid(format!("invalid package skill id: {id}")));
            }
            if !skill_ids.insert(id.to_ascii_lowercase()) {
                return Err(Error::Invalid(format!("duplicate package skill id: {id}")));
            }
            if !normalized_dirs.insert(dir.to_lowercase()) {
                return Err(Error::Invalid(
                    "package skill directories must not overlap".into(),
                ));
            }
        }
        for dir in &normalized_dirs {
            for (index, _) in dir.match_indices('/') {
                if normalized_dirs.contains(&dir[..index]) {
                    return Err(Error::Invalid(
                        "package skill directories must not overlap".into(),
                    ));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn base_manifest() -> serde_json::Value {
        json!({
            "schemaVersion": 1,
            "id": "community.demo",
            "application": {
                "ui": {
                    "module": "ui.js",
                    "configuration": { "type": "object" },
                    "contributions": {}
                }
            }
        })
    }

    #[test]
    fn manifest_version_is_optional_and_validated() {
        let omitted: Manifest = serde_json::from_value(base_manifest()).unwrap();
        assert_eq!(omitted.version, None);
        omitted.validate().unwrap();
        assert!(
            serde_json::to_value(&omitted)
                .unwrap()
                .get("version")
                .is_none()
        );

        let mut with_version = base_manifest();
        with_version["version"] = json!("0.3.0-beta.1");
        let parsed: Manifest = serde_json::from_value(with_version).unwrap();
        assert_eq!(parsed.version.as_deref(), Some("0.3.0-beta.1"));
        parsed.validate().unwrap();
        assert_eq!(
            serde_json::to_value(&parsed).unwrap()["version"],
            json!("0.3.0-beta.1")
        );

        for invalid in ["", "   ", "1.0.0\n", &"1".repeat(65)] {
            let mut bad = base_manifest();
            bad["version"] = json!(invalid);
            let parsed: Manifest = serde_json::from_value(bad).unwrap();
            assert!(
                parsed.validate().is_err(),
                "expected invalid version {invalid:?} to fail validation"
            );
        }
    }

    #[test]
    fn manifest_accepts_room_spaces_without_application_and_rejects_host_ui_collision() {
        let poker: Manifest = serde_json::from_value(json!({
            "id": "m4n5ter.room-poker",
            "displayName": "Texas Hold'em Poker",
            "description": "Multiplayer poker",
            "version": "0.1.0",
            "roomSpaces": [
                {
                    "id": "poker",
                    "displayName": "Texas Hold'em",
                    "description": "No-limit Texas Hold'em table",
                    "hostEntry": "dist/room.host.js",
                    "uiEntry": "dist/room.ui.js",
                    "defaultCompanionSpaces": ["maka.room.chat"],
                    "capabilities": ["reliable", "datagram"]
                }
            ]
        }))
        .unwrap();
        assert_eq!(poker.schema_version, 1);
        poker.validate().unwrap();

        let same_entry: Manifest = serde_json::from_value(json!({
            "id": "m4n5ter.room-bad",
            "roomSpaces": [
                {
                    "id": "bad",
                    "displayName": "Bad",
                    "hostEntry": "dist/room.js",
                    "uiEntry": "dist/room.js"
                }
            ]
        }))
        .unwrap();
        assert!(same_entry.validate().is_err());

        let empty: Manifest = serde_json::from_value(json!({
            "id": "m4n5ter.empty"
        }))
        .unwrap();
        assert!(empty.validate().is_err());
    }
}
