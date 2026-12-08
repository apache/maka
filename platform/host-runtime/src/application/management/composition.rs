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

//! Contract-directed choices and one atomic edit of the original composition.
use super::*;
use maka_event_log::applications::LoadedDeployment;
use maka_plugin_core::{
    composition::{
        Configuration as Values, ConfigurationField, Node, Override, PackageUse, Target,
    },
    contract::Availability,
    deployment::management::{
        BindingCandidate, BindingCandidatesPage, BindingCandidatesRead, BindingConsumer,
        CompositionChange, CompositionEdit, ManagedExport, ManagedImport, PackageSettingsPage,
        PackageSettingsRead,
    },
    package::{Declaration, PackageRef},
};

fn declaration<'a>(packages: &'a [Package], reference: &PackageRef) -> Result<&'a Declaration> {
    packages
        .iter()
        .find(|package| &package.application_ref() == reference)
        .and_then(|package| package.manifest().application.as_ref())
        .map(|declaration| declaration.declaration())
        .ok_or_else(|| "application package unavailable".into())
}
fn package_imports<'a>(
    packages: &'a [Package],
    reference: &PackageRef,
    use_package: &PackageUse,
) -> Result<&'a BTreeMap<String, maka_plugin_core::contract::Import>> {
    let decl = declaration(packages, reference)?;
    match use_package {
        PackageUse::Host | PackageUse::HostEntry(_) => decl
            .host_entry(use_package.host_entry().flatten())
            .map(|entry| &entry.imports)
            .ok_or_else(|| "Host entry unavailable".into()),
        PackageUse::Ui => decl
            .ui
            .as_ref()
            .map(|entry| &entry.imports)
            .ok_or_else(|| "UI entry unavailable".into()),
        PackageUse::Composition => decl
            .composition
            .as_ref()
            .map(|entry| &entry.imports)
            .ok_or_else(|| "composition unavailable".into()),
    }
}
fn package_schema<'a>(
    declaration: &'a Declaration,
    use_package: &PackageUse,
) -> Result<std::borrow::Cow<'a, Value>> {
    use std::borrow::Cow;
    match use_package {
        PackageUse::Host | PackageUse::HostEntry(_) => Ok(Cow::Borrowed(
            &declaration
                .host_entry(use_package.host_entry().flatten())
                .ok_or("Host entry unavailable")?
                .configuration,
        )),
        PackageUse::Ui => Ok(Cow::Borrowed(
            &declaration
                .ui
                .as_ref()
                .ok_or("UI entry unavailable")?
                .configuration,
        )),
        PackageUse::Composition => {
            let template = declaration
                .composition
                .as_ref()
                .ok_or("composition unavailable")?;
            let mut definitions = serde_json::Map::new();
            let mut properties = serde_json::Map::new();
            let mut defaults = serde_json::Map::new();
            let mut required = Vec::new();
            for (index, (name, parameter)) in template.parameters.iter().enumerate() {
                let key = index.to_string();
                let prefix = format!("#/$defs/{key}");
                let mut schema = parameter.schema.as_ref().clone();
                relocate_refs(&mut schema, &prefix);
                definitions.insert(key, schema);
                properties.insert(name.clone(), serde_json::json!({"$ref": prefix}));
                match &parameter.default {
                    Some(value) => {
                        defaults.insert(name.clone(), value.clone());
                    }
                    None => required.push(name),
                }
            }
            Ok(Cow::Owned(serde_json::json!({
                "type": "object", "properties": properties, "$defs": definitions,
                "default": defaults, "required": required, "additionalProperties": false,
            })))
        }
    }
}
fn relocate_refs(value: &mut Value, prefix: &str) {
    match value {
        Value::Object(object) => {
            if let Some(Value::String(reference)) = object.get_mut("$ref")
                && let Some(local) = reference
                    .strip_prefix('#')
                    .filter(|local| local.is_empty() || local.starts_with('/'))
            {
                *reference = format!("{prefix}{local}");
            }
            for value in object.values_mut() {
                relocate_refs(value, prefix);
            }
        }
        Value::Array(values) => {
            for value in values {
                relocate_refs(value, prefix);
            }
        }
        _ => {}
    }
}
fn defaults(schema: &Value) -> Value {
    let root = settings::resolved(schema, schema, None);
    if let Some(value) = root
        .get("default")
        .or_else(|| root.get("const"))
        .filter(|v| v.is_object())
    {
        return value.clone();
    }
    let mut values = serde_json::Map::new();
    if let Some(properties) = root.get("properties").and_then(Value::as_object) {
        for (key, property) in properties {
            let property = settings::resolved(property, schema, None);
            if let Some(value) = property.get("default").or_else(|| property.get("const")) {
                values.insert(key.clone(), value.clone());
            }
        }
    }
    Value::Object(values)
}
fn rejects_unknown_properties(schema: &Value) -> bool {
    let root = settings::resolved(schema, schema, None);
    root.get("additionalProperties") == Some(&Value::Bool(false))
        && root
            .get("patternProperties")
            .and_then(Value::as_object)
            .is_none_or(|patterns| patterns.is_empty())
}

fn schema_declared_properties(schema: &Value) -> Option<&serde_json::Map<String, Value>> {
    settings::resolved(schema, schema, None)
        .get("properties")
        .and_then(Value::as_object)
}

fn reconcile_values_for_schema(values: &mut BTreeMap<String, Value>, next_schema: &Value) {
    if rejects_unknown_properties(next_schema) {
        if let Some(properties) = schema_declared_properties(next_schema) {
            values.retain(|key, _| properties.contains_key(key));
        } else {
            values.clear();
        }
    }
    if let Some(default_values) = defaults(next_schema).as_object() {
        for (key, value) in default_values {
            values.entry(key.clone()).or_insert_with(|| value.clone());
        }
    }
}

fn candidate_key(candidate: &BindingCandidate) -> &str {
    match candidate {
        BindingCandidate::Bound { key, .. } | BindingCandidate::Package { key, .. } => key,
    }
}
impl Manager {
    pub(super) async fn source_at(
        &self,
        source: Option<DeploymentRef>,
    ) -> Result<LoadedDeployment> {
        let source = match source {
            Some(source) => source,
            None => self.metadata().await?.source.reference,
        };
        if source.state_domain != self.source.state_domain
            || source.deployment != self.source.deployment
        {
            return Err("foreign managed deployment source".into());
        }
        self.store
            .load_application_at(&source)
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "managed source not found".into())
    }
    pub(super) async fn package_at(
        &self,
        source: &DeploymentRef,
        package: &PackageRef,
        unavailable: &'static str,
    ) -> Result<Package> {
        if source.state_domain != self.source.state_domain
            || source.deployment != self.source.deployment
        {
            return Err("foreign managed deployment source".into());
        }
        self.store
            .load_application_package_at(source, package)
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| unavailable.into())
    }
    pub(super) async fn binding_candidates(
        &self,
        floor: &maka_sandbox::Sandbox,
        input: Value,
    ) -> Result<Value> {
        let request: BindingCandidatesRead =
            serde_json::from_value(input).map_err(|e| e.to_string())?;
        if matches!(&request.consumer, BindingConsumer::Root { .. })
            && !matches!(floor, maka_sandbox::Sandbox::Disabled)
        {
            return Err("IsolationUnavailable: root binding configuration requires an unconstrained host control scope".into());
        }
        let loaded = self.source_at(request.source).await?;
        let plan = loaded.plan();
        let (imports, configuration, current) = match &request.consumer {
            BindingConsumer::Root { name } => {
                let mut declarations = maka_plugin_core::package::Packages::default();
                for package in loaded.packages() {
                    declarations
                        .insert_checked(
                            package.application_ref(),
                            package
                                .manifest()
                                .application
                                .as_ref()
                                .ok_or("application declaration missing")?
                                .clone(),
                        )
                        .map_err(|error| error.to_string())?;
                }
                let effective = loaded
                    .source()
                    .input
                    .materialize(&declarations)
                    .map_err(|error| error.to_string())?;
                let node = effective
                    .instances
                    .get(name)
                    .ok_or("consumer root unavailable")?;
                let instance = plan
                    .instances()
                    .values()
                    .find(|i| i.path == [name.clone()])
                    .ok_or("consumer unavailable")?;
                let imports = instance
                    .host_entry()
                    .map(|e| &e.imports)
                    .or_else(|| instance.ui_entry().map(|e| &e.imports))
                    .ok_or("consumer entry unavailable")?;
                (
                    imports,
                    instance
                        .configuration
                        .as_object()
                        .ok_or("consumer configuration is not an object")?
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                    node.bindings
                        .get(&request.import)
                        .cloned()
                        .unwrap_or_default(),
                )
            }
            BindingConsumer::Package {
                package,
                use_package,
            } => (
                package_imports(
                    loaded.packages(),
                    package,
                    use_package.as_ref().unwrap_or(&PackageUse::Host),
                )?,
                BTreeMap::new(),
                vec![],
            ),
        };
        let import = imports
            .get(&request.import)
            .ok_or("consumer import unavailable")?;
        let compatible =
            |availability: Availability, contract: &maka_plugin_core::contract::Contract| {
                availability == Availability::Required && import.contract.accepts(contract)
            };
        let mut candidates = vec![];
        for instance in plan.instances().values().filter(|i| !i.disabled) {
            if matches!(&request.consumer, BindingConsumer::Root { name } if instance.path == [name.clone()])
            {
                continue;
            }
            for (name, export) in &instance.exports {
                let effective = instance
                    .effective_export_contract(name)
                    .unwrap_or(&export.declaration.contract);
                if compatible(export.declaration.availability, effective) {
                    let label = format!("{} / {name}", instance.path.join(" / "));
                    candidates.push(BindingCandidate::Bound {
                        key: format!("instance:{label}"),
                        label,
                        presentation: loaded
                            .packages()
                            .iter()
                            .find(|package| package.application_ref() == instance.package)
                            .map(|package| package.manifest().presentation())
                            .unwrap_or_default(),
                        target: Target::Instance {
                            path: instance.path.clone(),
                            export: name.clone(),
                        },
                    });
                }
            }
        }
        for observed in &loaded.source().remote_exports {
            if compatible(
                observed.declaration.availability,
                &observed.declaration.contract,
            ) {
                let remote = &observed.capability;
                let key = format!(
                    "remote:{}:{}:{}",
                    remote.deployment,
                    remote
                        .instance
                        .0
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("/"),
                    remote.export
                );
                candidates.push(BindingCandidate::Bound {
                    key,
                    label: format!("{} / {}", remote.deployment, remote.export),
                    presentation: Default::default(),
                    target: Target::Remote {
                        deployment: remote.deployment.clone(),
                        instance: remote.instance.clone(),
                        export: remote.export.clone(),
                    },
                });
            }
        }
        if request.include_packages {
            for package in loaded.packages() {
                if let Some(application) = package.manifest().application.as_ref() {
                    for (host_name, entry) in application.all_host_entries() {
                        for (name, export) in &entry.exports {
                            if compatible(export.availability, &export.contract) {
                                let reference = package.application_ref();
                                let base_label =
                                    if package.manifest().display_name.trim().is_empty() {
                                        reference.id.clone()
                                    } else {
                                        package.manifest().display_name.clone()
                                    };
                                let key = match host_name {
                                    Some(host) => format!(
                                        "package:{}:{}:{host}:{name}",
                                        reference.id, reference.revision
                                    ),
                                    None => format!(
                                        "package:{}:{}:{name}",
                                        reference.id, reference.revision
                                    ),
                                };
                                let label = match (host_name, entry.exports.len() == 1) {
                                    (Some(host), true) => format!("{base_label} ({host})"),
                                    (Some(host), false) => {
                                        format!("{base_label} ({host}) / {name}")
                                    }
                                    (None, true) => base_label,
                                    (None, false) => format!("{base_label} / {name}"),
                                };
                                candidates.push(BindingCandidate::Package {
                                    presentation: package.manifest().presentation(),
                                    key,
                                    label,
                                    package: reference,
                                    host_entry: host_name.map(str::to_owned),
                                    export: name.clone(),
                                });
                            }
                        }
                    }
                }
            }
        }
        candidates.sort_by(|a, b| candidate_key(a).cmp(candidate_key(b)));
        if let Some(after) = request.after {
            let index = candidates
                .iter()
                .position(|c| candidate_key(c) == after)
                .ok_or("binding choice cursor unavailable")?;
            candidates.drain(..=index);
        }
        let next = (candidates.len() > 8).then(|| candidate_key(&candidates[7]).to_owned());
        candidates.truncate(8);
        serde_json::to_value(BindingCandidatesPage {
            source: loaded.source().reference.clone(),
            configuration,
            current,
            candidates,
            next,
        })
        .map_err(|e| e.to_string())
    }
    pub(super) async fn package_settings(&self, input: Value) -> Result<Value> {
        let request: PackageSettingsRead =
            serde_json::from_value(input).map_err(|e| e.to_string())?;
        settings::check_path(&request.path, true)?;
        let package = self
            .package_at(
                &request.source,
                &request.package,
                "application package unavailable",
            )
            .await?;
        let declaration = package
            .manifest()
            .application
            .as_ref()
            .map(|declaration| declaration.declaration())
            .ok_or("application package unavailable")?;
        let root_schema = package_schema(declaration, &request.use_package)?;
        let mut configuration = defaults(&root_schema);
        if !request.changes.is_empty() {
            settings::apply(&mut configuration, &request.changes)?;
        }
        let (schema, value) = settings::at(&root_schema, &configuration, &request.path)?;
        let mut fields = settings::fields(schema, &root_schema, value)?;
        if let Some(after) = request.after {
            let index = fields
                .iter()
                .position(|f| f.key == after)
                .ok_or("settings cursor unavailable")?;
            fields.drain(..=index);
        }
        let (fields, next) = settings::settings_page(fields)?;
        let imports = match &request.use_package {
            PackageUse::Host | PackageUse::HostEntry(_) => declaration
                .host_entry(request.use_package.host_entry().flatten())
                .map(|entry| &entry.imports),
            PackageUse::Ui => Some(&declaration.ui.as_ref().unwrap().imports),
            PackageUse::Composition => Some(&declaration.composition.as_ref().unwrap().imports),
        }
        .into_iter()
        .flatten()
        .map(|(name, import)| ManagedImport {
            name: name.clone(),
            contract: import.contract.name.clone(),
            version: import.contract.version,
            cardinality: import.cardinality.into(),
        })
        .collect();
        let exports = match &request.use_package {
            PackageUse::Host | PackageUse::HostEntry(_) => declaration
                .host_entry(request.use_package.host_entry().flatten())
                .map(|entry| &entry.exports),
            PackageUse::Ui | PackageUse::Composition => None,
        }
        .into_iter()
        .flatten()
        .filter(|(_, export)| export.availability == Availability::Required)
        .map(|(name, export)| ManagedExport {
            name: name.clone(),
            contract: export.contract.name.clone(),
            version: export.contract.version,
        })
        .collect();
        serde_json::to_value(PackageSettingsPage {
            source: request.source,
            package: request.package,
            path: request.path,
            fields,
            next,
            imports,
            exports,
        })
        .map_err(|e| e.to_string())
    }
    pub(super) async fn edit_composition(&self, input: Value) -> Result<Value> {
        let request: CompositionEdit = serde_json::from_value(input).map_err(|e| e.to_string())?;
        let _write = self.writes.lock().await;
        let metadata = self.metadata().await?;
        if request.expected_revision != metadata.source.reference.revision {
            return conflict(metadata.source.reference.revision);
        }
        let loaded = self.source_at(Some(metadata.source.reference)).await?;
        let (mut source, packages, _, _) = loaded.into_parts();
        let mut declarations = maka_plugin_core::package::Packages::default();
        for package in &packages {
            declarations
                .insert_checked(
                    package.application_ref(),
                    package
                        .manifest()
                        .application
                        .as_ref()
                        .ok_or("application declaration missing")?
                        .clone(),
                )
                .map_err(|error| error.to_string())?;
        }

        let applied = (|| -> Result<()> {
            if request.edits.is_empty() {
                return Err("no composition changes".into());
            }
            for change in request.edits {
                let effective = source
                    .input
                    .materialize(&declarations)
                    .map_err(|error| error.to_string())?;
                match change {
                    CompositionChange::Insert {
                        name,
                        package,
                        use_package,
                        settings: changes,
                        bindings,
                    } => {
                        if effective.instances.contains_key(&name) {
                            return Err("instance name already exists".into());
                        }
                        let declaration = declaration(&packages, &package)?;
                        let schema = package_schema(declaration, &use_package)?;
                        let mut configuration = defaults(&schema);
                        if !changes.is_empty() {
                            settings::apply(&mut configuration, &changes)?;
                        }
                        let values = configuration
                            .as_object()
                            .ok_or("instance configuration must be an object")?
                            .iter()
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect();
                        let values = Values {
                            values,
                            ..Default::default()
                        };
                        let (configuration, parameters) = match use_package {
                            PackageUse::Composition => (Values::default(), values),
                            PackageUse::Host | PackageUse::HostEntry(_) | PackageUse::Ui => {
                                (values, Values::default())
                            }
                        };
                        source.input.instances.insert(
                            name,
                            Node {
                                key: uuid::Uuid::new_v4(),
                                package: package.into(),
                                use_package,
                                configuration,
                                parameters,
                                bindings,
                                disabled: false,
                                overrides: vec![],
                            },
                        );
                    }
                    CompositionChange::Update {
                        name,
                        package,
                        configuration,
                        bindings,
                    } => {
                        let node = effective
                            .instances
                            .get(&name)
                            .ok_or("instance root unavailable")?;
                        if let Some(next_package) = package {
                            let Some(local) = source.input.instances.get_mut(&name) else {
                                return Err(format!(
                                    "cannot replace package for baseline instance {name}"
                                ));
                            };
                            next_package.validate().map_err(|error| error.to_string())?;
                            let current_package = match &node.package {
                                maka_plugin_core::package::PackageSelection::Pinned { package } => {
                                    package
                                }
                                maka_plugin_core::package::PackageSelection::Current => {
                                    return Err("instance package is not pinned".into());
                                }
                            };
                            if next_package.id != current_package.id {
                                return Err(format!(
                                    "cannot change package id for instance {name}: expected {}, got {}",
                                    current_package.id, next_package.id
                                ));
                            }
                            let next_declaration = declaration(&packages, &next_package)?;
                            let next_schema = package_schema(next_declaration, &node.use_package)?;
                            let next_imports =
                                package_imports(&packages, &next_package, &node.use_package)?;
                            local.package = next_package.into();
                            local
                                .bindings
                                .retain(|import_name, _| next_imports.contains_key(import_name));
                            match node.use_package {
                                PackageUse::Composition => {
                                    reconcile_values_for_schema(
                                        &mut local.parameters.values,
                                        &next_schema,
                                    );
                                }
                                PackageUse::Host | PackageUse::HostEntry(_) | PackageUse::Ui => {
                                    reconcile_values_for_schema(
                                        &mut local.configuration.values,
                                        &next_schema,
                                    );
                                }
                            }
                        }
                        match node.use_package {
                            PackageUse::Composition => {
                                if let Some(local) = source.input.instances.get_mut(&name) {
                                    for (field, value) in configuration {
                                        local.parameters.parameters.remove(&field);
                                        local.parameters.values.insert(field, value);
                                    }
                                } else if !configuration.is_empty() {
                                    source
                                        .input
                                        .override_mut(std::slice::from_ref(&name))
                                        .map_err(|error| error.to_string())?
                                        .parameters
                                        .extend(configuration);
                                }
                            }
                            PackageUse::Host | PackageUse::HostEntry(_) | PackageUse::Ui => {
                                if !configuration.is_empty() {
                                    source
                                        .input
                                        .configure(
                                            std::slice::from_ref(&name),
                                            configuration
                                                .into_iter()
                                                .map(|(key, value)| ConfigurationField {
                                                    path: vec![key],
                                                    value: Some(value),
                                                })
                                                .collect(),
                                        )
                                        .map_err(|error| error.to_string())?;
                                }
                            }
                        }
                        if let Some(local) = source.input.instances.get_mut(&name) {
                            local.bindings.extend(bindings);
                        } else if !bindings.is_empty() {
                            source
                                .input
                                .override_mut(&[name])
                                .map_err(|error| error.to_string())?
                                .bindings
                                .extend(bindings);
                        }
                    }
                    CompositionChange::Remove { name } => {
                        if !effective.instances.contains_key(&name) {
                            return Err("instance root unavailable".into());
                        }
                        if source.input.instances.remove(&name).is_none() {
                            let base = source
                                .input
                                .base
                                .as_mut()
                                .ok_or("root baseline unavailable")?;
                            base.overrides
                                .retain(|patch| patch.path.first() != Some(&name));
                            base.overrides.push(Override {
                                path: vec![name],
                                remove: true,
                                ..Override::default()
                            });
                        }
                    }
                }
            }
            Ok(())
        })();
        if let Err(error) = applied {
            return rejected_diagnostic(ManagementRejection::InvalidSource, error);
        }
        self.commit(
            request.expected_revision,
            source.input,
            source.remote_exports,
            packages,
            |source| source,
        )
        .await
    }
}

#[cfg(test)]
mod tests;
