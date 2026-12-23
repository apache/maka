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

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    Error,
    composition::Template,
    contract::{Availability, Contract, Export, Import},
};

/// Author-provided copy for plugin discovery; never an authority declaration.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackageDescription {
    pub display_name: String,
    pub description: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackagePresentation {
    pub display_name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default)]
    pub localizations: BTreeMap<String, PackageDescription>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PackageRef {
    pub id: String,
    pub revision: String,
}

impl PackageRef {
    pub fn validate(&self) -> Result<(), Error> {
        crate::name(&self.id)?;
        if !crate::content_hash(&self.revision) {
            return Err(Error::Declaration(
                "package revision must pin immutable bytes".into(),
            ));
        }
        Ok(())
    }
}

/// Templates can select an entry in their own immutable package without a
/// self-referential content hash. Deployment roots must select a pinned revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
pub enum PackageSelection {
    Pinned { package: PackageRef },
    Current,
}

impl From<PackageRef> for PackageSelection {
    fn from(package: PackageRef) -> Self {
        Self::Pinned { package }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "PackageDeclaration")]
pub struct Declaration {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<EntryDeclaration>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub hosts: BTreeMap<String, EntryDeclaration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui: Option<UiEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composition: Option<Template>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntryDeclaration {
    pub implementation: Implementation,
    pub configuration: crate::Schema,
    #[serde(default)]
    pub imports: BTreeMap<String, Import>,
    #[serde(default)]
    pub exports: BTreeMap<String, Export>,
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum DesktopCapability {
    KeyMapping,
    MenuBarItems,
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum RoomSpaceCapability {
    Reliable,
    Datagram,
    Bulk,
    Media,
}

/// UI runtime hosting a Room Space's client surface.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum RoomSpaceUiRuntime {
    /// Sandboxed NSH QuickJS/TSX `<PluginSurface>` (default; backwards-compatible).
    #[default]
    Nsh,
    /// Multi-file HTML/JS/WASM/WebGL `<WebView>` served over `maka-space://<spaceId>/...`.
    Webview,
}

impl RoomSpaceUiRuntime {
    pub fn is_nsh(&self) -> bool {
        matches!(self, Self::Nsh)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Nsh => "nsh",
            Self::Webview => "webview",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomSpaceDeclaration {
    pub id: String,
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    pub host_entry: String,
    pub ui_entry: String,
    #[serde(default, skip_serializing_if = "RoomSpaceUiRuntime::is_nsh")]
    pub ui_runtime: RoomSpaceUiRuntime,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub default_companion_spaces: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<RoomSpaceCapability>,
}

/// Public room-space metadata safe to expose to UI pickers (never includes hostEntry).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomSpaceSummary {
    pub id: String,
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "RoomSpaceUiRuntime::is_nsh")]
    pub ui_runtime: RoomSpaceUiRuntime,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub default_companion_spaces: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<RoomSpaceCapability>,
}

impl From<&RoomSpaceDeclaration> for RoomSpaceSummary {
    fn from(space: &RoomSpaceDeclaration) -> Self {
        Self {
            id: space.id.clone(),
            display_name: space.display_name.clone(),
            description: space.description.clone(),
            ui_runtime: space.ui_runtime,
            default_companion_spaces: space.default_companion_spaces.clone(),
            capabilities: space.capabilities.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UiEntry {
    pub module: String,
    pub configuration: crate::Schema,
    #[serde(default)]
    pub imports: BTreeMap<String, Import>,
    pub contributions: BTreeMap<String, UiContribution>,
    #[serde(
        default,
        rename = "desktopCapabilities",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub desktop_capabilities: Vec<DesktopCapability>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UiText {
    pub fallback: String,
    #[serde(default)]
    pub translations: BTreeMap<String, String>,
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SettingsSection {
    Channels,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum UiContribution {
    Root,
    View {
        contract: String,
    },
    Stage {
        title: UiText,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shortcut: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        order: Option<i32>,
        #[serde(default)]
        singleton: bool,
        #[serde(default)]
        launchpad: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        schemes: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        extensions: Vec<String>,
    },
    Command {
        title: UiText,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<UiText>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shortcut: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        order: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trigger: Option<String>,
        #[serde(default, rename = "takesArgument")]
        takes_argument: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hint: Option<UiText>,
    },
    ToolRenderer {
        presentation: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<UiText>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<String>,
    },
    Settings {
        title: UiText,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        section: Option<SettingsSection>,
    },
}

impl UiEntry {
    pub fn validate(&self) -> Result<(), Error> {
        if self.module.is_empty() {
            return Err(Error::Declaration("UI module is missing".into()));
        }
        crate::schema(&self.configuration)?;
        validate_imports(&self.imports, false)?;
        let mut seen_capabilities = std::collections::BTreeSet::new();
        for capability in &self.desktop_capabilities {
            if !seen_capabilities.insert(*capability) {
                return Err(Error::Declaration("duplicate desktop capability".into()));
            }
        }
        for (id, contribution) in &self.contributions {
            crate::name(id)?;
            let label = match contribution {
                UiContribution::Root => continue,
                UiContribution::View { contract } => {
                    crate::name(contract)?;
                    continue;
                }
                UiContribution::Command {
                    title,
                    trigger,
                    takes_argument,
                    ..
                } => {
                    if let Some(trigger) = trigger {
                        crate::name(trigger)?;
                    } else if *takes_argument {
                        return Err(Error::Declaration(format!(
                            "UI command {id} accepts arguments without a trigger"
                        )));
                    }
                    &title.fallback
                }
                UiContribution::Stage {
                    title,
                    schemes,
                    extensions,
                    ..
                } => {
                    for scheme in schemes {
                        crate::name(scheme)?;
                    }
                    for ext in extensions {
                        if !ext.starts_with('.')
                            || ext.len() < 2
                            || !ext[1..].bytes().all(|b| {
                                b.is_ascii_lowercase()
                                    || b.is_ascii_digit()
                                    || b == b'-'
                                    || b == b'_'
                            })
                        {
                            return Err(Error::Declaration(format!(
                                "UI stage {id} has invalid file extension {ext}"
                            )));
                        }
                    }
                    &title.fallback
                }
                UiContribution::Settings { title, .. } => &title.fallback,
                UiContribution::ToolRenderer {
                    presentation,
                    title,
                    icon,
                } => {
                    crate::presentation_key(presentation)?;
                    if let Some(title) = title
                        && title.fallback.is_empty()
                    {
                        return Err(Error::Declaration(format!(
                            "UI tool renderer {id} has an empty title"
                        )));
                    }
                    if let Some(icon) = icon
                        && (icon.is_empty()
                            || !icon
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
                    {
                        return Err(Error::Declaration(format!(
                            "UI tool renderer {id} has invalid icon {icon}"
                        )));
                    }
                    presentation
                }
            };
            if label.is_empty() {
                return Err(Error::Declaration(format!(
                    "UI contribution {id} has no label or presentation"
                )));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Implementation {
    #[serde(rename = "javascript")]
    JavaScript {
        module: String,
        realm: Realm,
    },
    Native {
        implementation: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Realm {
    Shared,
    Dedicated,
}

impl EntryDeclaration {
    pub fn validate(&self) -> Result<(), Error> {
        match &self.implementation {
            Implementation::JavaScript { module, .. } if module.is_empty() => {
                return Err(Error::Declaration("JavaScript module is missing".into()));
            }
            Implementation::Native { implementation } => crate::name(implementation)?,
            _ => {}
        }
        crate::schema(&self.configuration)?;
        validate_imports(
            &self.imports,
            matches!(self.implementation, Implementation::Native { .. }),
        )?;
        for (name, export) in &self.exports {
            crate::name(name)?;
            export.contract.validate()?;
        }
        Ok(())
    }

    /// Check the entire activation batch before publishing any actual exports.
    pub fn check_exports<T>(
        &self,
        actual: &BTreeMap<String, T>,
        contract: impl Fn(&T) -> &Contract,
    ) -> Result<(), Error> {
        for (name, value) in actual {
            if !self
                .exports
                .get(name)
                .is_some_and(|declared| declared.contract == *contract(value))
            {
                return Err(Error::Contract(format!(
                    "undeclared or changed export: {name}"
                )));
            }
        }
        for (name, export) in &self.exports {
            if export.availability == Availability::Required && !actual.contains_key(name) {
                return Err(Error::Contract(format!("missing required export: {name}")));
            }
        }
        Ok(())
    }
}

pub(crate) fn validate_imports(
    imports: &BTreeMap<String, Import>,
    allow_dynamic: bool,
) -> Result<(), Error> {
    for (name, import) in imports {
        crate::name(name)?;
        import.contract.validate()?;
        import.cardinality.validate()?;
        if !allow_dynamic && import.cardinality.is_dynamic() {
            return Err(Error::Declaration(format!(
                "dynamic import cardinality is only supported on native host entries: {name}"
            )));
        }
    }
    Ok(())
}

impl Declaration {
    pub fn host_entry(&self, name: Option<&str>) -> Option<&EntryDeclaration> {
        match name {
            None => self.host.as_ref(),
            Some(name) => self.hosts.get(name),
        }
    }

    pub fn all_host_entries(&self) -> impl Iterator<Item = (Option<&str>, &EntryDeclaration)> {
        self.host
            .as_ref()
            .map(|entry| (None, entry))
            .into_iter()
            .chain(
                self.hosts
                    .iter()
                    .map(|(name, entry)| (Some(name.as_str()), entry)),
            )
    }

    pub fn validate(&self) -> Result<(), Error> {
        if self.host.is_none()
            && self.hosts.is_empty()
            && self.ui.is_none()
            && self.composition.is_none()
        {
            return Err(Error::Declaration(
                "package has no Host, UI or composition".into(),
            ));
        }
        if let Some(host) = &self.host {
            host.validate()?;
        }
        for (name, host) in &self.hosts {
            crate::name(name)?;
            if matches!(name.as_str(), "host" | "ui" | "composition") {
                return Err(Error::Declaration(format!(
                    "reserved host entry name: {name}"
                )));
            }
            host.validate()?;
        }
        if let Some(ui) = &self.ui {
            ui.validate()?;
        }
        if let Some(template) = &self.composition {
            template.validate()?;
        }
        Ok(())
    }
}

/// Immutable declaration checked once at its input boundary.
/// Cloning shares the checked value; editing requires a separate raw declaration.
#[derive(Clone, Debug, PartialEq)]
pub struct CheckedDeclaration(std::sync::Arc<Declaration>);

impl CheckedDeclaration {
    pub fn new(declaration: Declaration) -> Result<Self, Error> {
        declaration.validate()?;
        Ok(Self(std::sync::Arc::new(declaration)))
    }

    pub fn declaration(&self) -> &Declaration {
        &self.0
    }
}
impl std::ops::Deref for CheckedDeclaration {
    type Target = Declaration;
    fn deref(&self) -> &Declaration {
        self.declaration()
    }
}
impl Serialize for CheckedDeclaration {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.declaration().serialize(serializer)
    }
}
impl<'de> Deserialize<'de> for CheckedDeclaration {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(Declaration::deserialize(deserializer)?).map_err(|error| {
            serde::de::Error::custom(format!("invalid application declaration: {error}"))
        })
    }
}
impl JsonSchema for CheckedDeclaration {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        Declaration::schema_name()
    }
    fn schema_id() -> std::borrow::Cow<'static, str> {
        Declaration::schema_id()
    }
    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        Declaration::json_schema(generator)
    }
}

/// Immutable declarations indexed by their exact package revision.
#[derive(Clone, Default)]
pub struct Packages(BTreeMap<PackageRef, CheckedDeclaration>);

impl Packages {
    pub fn insert(&mut self, package: PackageRef, declaration: Declaration) -> Result<(), Error> {
        self.insert_checked(package, CheckedDeclaration::new(declaration)?)
    }

    pub fn insert_checked(
        &mut self,
        package: PackageRef,
        declaration: CheckedDeclaration,
    ) -> Result<(), Error> {
        package.validate()?;
        if self
            .0
            .get(&package)
            .is_some_and(|current| current != &declaration)
        {
            return Err(Error::Declaration(
                "package revision was reused with different declarations".into(),
            ));
        }
        self.0.insert(package, declaration);
        Ok(())
    }

    pub fn get(&self, package: &PackageRef) -> Option<&Declaration> {
        self.0.get(package).map(CheckedDeclaration::declaration)
    }
}

/// Compiled provider facts shared by native registration and package authoring.
/// These facts describe availability; only a committed composition grants access.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeDefinition {
    pub implementation: String,
    pub configuration: crate::Schema,
    pub exports: BTreeMap<String, Contract>,
}
impl NativeDefinition {
    pub fn new<const N: usize>(
        implementation: &str,
        configuration: Value,
        exports: [(&str, Contract); N],
    ) -> Self {
        Self {
            implementation: implementation.into(),
            configuration: configuration.into(),
            exports: exports
                .into_iter()
                .map(|(name, contract)| (name.into(), contract))
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deployment::management::{ManagedInstance, UiInstance};
    use serde_json::json;

    #[test]
    fn ui_entry_desktop_capabilities_validate_and_skip_empty_serialization() {
        let omitted: UiEntry = serde_json::from_value(json!({
            "module": "ui.js",
            "configuration": { "type": "object" },
            "contributions": {}
        }))
        .unwrap();
        assert!(omitted.desktop_capabilities.is_empty());
        omitted.validate().unwrap();
        assert!(
            serde_json::to_value(&omitted)
                .unwrap()
                .get("desktopCapabilities")
                .is_none()
        );

        let valid: UiEntry = serde_json::from_value(json!({
            "module": "ui.js",
            "configuration": { "type": "object" },
            "contributions": {},
            "desktopCapabilities": ["keyMapping", "menuBarItems"]
        }))
        .unwrap();
        valid.validate().unwrap();
        assert_eq!(
            valid.desktop_capabilities,
            vec![
                DesktopCapability::KeyMapping,
                DesktopCapability::MenuBarItems
            ]
        );
        assert_eq!(
            serde_json::to_value(&valid).unwrap()["desktopCapabilities"],
            json!(["keyMapping", "menuBarItems"])
        );

        let duplicate: UiEntry = serde_json::from_value(json!({
            "module": "ui.js",
            "configuration": { "type": "object" },
            "contributions": {},
            "desktopCapabilities": ["menuBarItems", "menuBarItems"]
        }))
        .unwrap();
        let err = duplicate.validate().unwrap_err();
        assert!(err.to_string().contains("duplicate desktop capability"));

        let unknown = serde_json::from_value::<UiEntry>(json!({
            "module": "ui.js",
            "configuration": { "type": "object" },
            "contributions": {},
            "desktopCapabilities": ["systemMetrics"]
        }));
        assert!(unknown.is_err());
    }

    #[test]
    fn management_instances_preserve_desktop_capabilities() {
        let managed: ManagedInstance = serde_json::from_value(json!({
            "instance": ["00000000-0000-4000-8000-000000000001"],
            "path": ["demo"],
            "package": {
                "id": "demo.plugin",
                "revision": "sha256-0000000000000000000000000000000000000000000000000000000000000000"
            },
            "structural": false,
            "disabled": true,
            "parentDisabled": false,
            "desktopCapabilities": ["keyMapping"]
        }))
        .unwrap();
        assert_eq!(
            managed.desktop_capabilities,
            vec![DesktopCapability::KeyMapping]
        );

        let ui: UiInstance = serde_json::from_value(json!({
            "instance": ["00000000-0000-4000-8000-000000000001"],
            "path": ["demo"],
            "package": {
                "id": "demo.plugin",
                "revision": "sha256-0000000000000000000000000000000000000000000000000000000000000000"
            },
            "configuration": {},
            "module": "ui.js",
            "definitionBasis": "def",
            "bindingBasis": "bind",
            "imports": {},
            "contributions": {},
            "desktopCapabilities": ["menuBarItems"]
        }))
        .unwrap();
        assert_eq!(
            ui.desktop_capabilities,
            vec![DesktopCapability::MenuBarItems]
        );
    }

    #[test]
    fn settings_contribution_section_is_optional_typed_and_omitted_when_none() {
        let omitted: UiContribution = serde_json::from_value(json!({
            "kind": "settings",
            "title": { "fallback": "General" }
        }))
        .unwrap();
        assert_eq!(
            omitted,
            UiContribution::Settings {
                title: UiText {
                    fallback: "General".into(),
                    translations: BTreeMap::new(),
                },
                section: None,
            }
        );
        assert!(
            serde_json::to_value(&omitted)
                .unwrap()
                .get("section")
                .is_none()
        );

        let channels: UiContribution = serde_json::from_value(json!({
            "kind": "settings",
            "title": { "fallback": "WeChat iLink" },
            "section": "channels"
        }))
        .unwrap();
        assert_eq!(
            channels,
            UiContribution::Settings {
                title: UiText {
                    fallback: "WeChat iLink".into(),
                    translations: BTreeMap::new(),
                },
                section: Some(SettingsSection::Channels),
            }
        );
        assert_eq!(
            serde_json::to_value(&channels).unwrap()["section"],
            json!("channels")
        );

        let entry: UiEntry = serde_json::from_value(json!({
            "module": "ui/index.js",
            "configuration": { "type": "object" },
            "contributions": {
                "settings": {
                    "kind": "settings",
                    "title": { "fallback": "WeChat iLink" },
                    "section": "channels"
                }
            }
        }))
        .unwrap();
        entry.validate().unwrap();

        let unknown = serde_json::from_value::<UiContribution>(json!({
            "kind": "settings",
            "title": { "fallback": "Unknown" },
            "section": "invalid_section"
        }));
        assert!(unknown.is_err());
    }
}
