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

fn schema_declared_properties<'a>(schema: &'a Value) -> Option<&'a serde_json::Map<String, Value>> {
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
            cardinality: import.cardinality,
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
                            if let Some(local) = source.input.instances.get_mut(&name) {
                                local.package = next_package.into();
                                local.bindings.retain(|import_name, _| {
                                    next_imports.contains_key(import_name)
                                });
                                match node.use_package {
                                    PackageUse::Composition => {
                                        reconcile_values_for_schema(
                                            &mut local.parameters.values,
                                            &next_schema,
                                        );
                                    }
                                    PackageUse::Host
                                    | PackageUse::HostEntry(_)
                                    | PackageUse::Ui => {
                                        reconcile_values_for_schema(
                                            &mut local.configuration.values,
                                            &next_schema,
                                        );
                                    }
                                }
                            } else {
                                if let Some(template_child) = source
                                    .input
                                    .base
                                    .as_ref()
                                    .and_then(|base| declarations.get(&base.package))
                                    .and_then(|decl| decl.composition.as_ref())
                                    .and_then(|template| template.children.get(&name))
                                {
                                    if let Some(removed_import) =
                                        template_child.bindings.keys().find(|import_name| {
                                            !next_imports.contains_key(*import_name)
                                        })
                                    {
                                        return Err(format!(
                                            "cannot upgrade baseline instance {name} in place: baseline template binds import \"{removed_import}\" which is removed in {}",
                                            next_package.id
                                        ));
                                    }
                                    if matches!(node.use_package, PackageUse::Composition)
                                        && rejects_unknown_properties(&next_schema)
                                    {
                                        let properties = schema_declared_properties(&next_schema);
                                        if let Some(removed_param) = template_child
                                            .parameters
                                            .values
                                            .keys()
                                            .chain(template_child.parameters.parameters.keys())
                                            .find(|key| {
                                                !properties
                                                    .is_some_and(|props| props.contains_key(*key))
                                            })
                                        {
                                            return Err(format!(
                                                "cannot upgrade baseline instance {name} in place: baseline template sets parameter \"{removed_param}\" which is removed in {}",
                                                next_package.id
                                            ));
                                        }
                                    }
                                }
                                let patch = source
                                    .input
                                    .override_mut(std::slice::from_ref(&name))
                                    .map_err(|error| error.to_string())?;
                                patch.package = Some(next_package);
                                patch.bindings.retain(|import_name, _| {
                                    next_imports.contains_key(import_name)
                                });
                                match node.use_package {
                                    PackageUse::Composition => {
                                        if rejects_unknown_properties(&next_schema) {
                                            let properties =
                                                schema_declared_properties(&next_schema);
                                            patch.parameters.retain(|key, _| {
                                                properties
                                                    .is_some_and(|props| props.contains_key(key))
                                            });
                                        }
                                        if let Some(default_values) =
                                            defaults(&next_schema).as_object()
                                        {
                                            for (key, value) in default_values {
                                                if !node.parameters.values.contains_key(key) {
                                                    patch
                                                        .parameters
                                                        .entry(key.clone())
                                                        .or_insert_with(|| value.clone());
                                                }
                                            }
                                        }
                                    }
                                    PackageUse::Host
                                    | PackageUse::HostEntry(_)
                                    | PackageUse::Ui => {
                                        let mut fields = Vec::new();
                                        if rejects_unknown_properties(&next_schema) {
                                            let properties =
                                                schema_declared_properties(&next_schema);
                                            for key in node.configuration.values.keys() {
                                                if !properties
                                                    .is_some_and(|props| props.contains_key(key))
                                                {
                                                    fields.push(ConfigurationField {
                                                        path: vec![key.clone()],
                                                        value: None,
                                                    });
                                                }
                                            }
                                        }
                                        if let Some(default_values) =
                                            defaults(&next_schema).as_object()
                                        {
                                            for (key, value) in default_values {
                                                if !node.configuration.values.contains_key(key) {
                                                    fields.push(ConfigurationField {
                                                        path: vec![key.clone()],
                                                        value: Some(value.clone()),
                                                    });
                                                }
                                            }
                                        }
                                        if !fields.is_empty() {
                                            source
                                                .input
                                                .configure(std::slice::from_ref(&name), fields)
                                                .map_err(|error| error.to_string())?;
                                        }
                                    }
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
mod tests {
    use super::*;
    use maka_event_log::{
        ROOT_MIGRATIONS,
        root::{RootNamespaces, RootOwner, private_directory},
        root_store::RootStore,
    };
    use maka_plugin_core::{
        composition::{Input, RootComposition, Template},
        deployment::management::{DeploymentInstances, ManagedInstancesPage},
    };
    use serde_json::json;
    use uuid::Uuid;

    fn backend_contract() -> Value {
        json!({
            "name": "test.upgrade.Backend",
            "version": 1,
            "transport": "remote",
            "interface": {
                "kind": "service",
                "methods": {
                    "ping": {
                        "mode": "query",
                        "input": { "type": "object" },
                        "output": { "type": "object" },
                        "resources": {}
                    }
                }
            }
        })
    }

    fn backend_package() -> Package {
        Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": "maka.builtin.backend",
                "version": "1.0.0",
                "displayName": "Backend",
                "application": {
                    "host": {
                        "implementation": { "kind": "native", "implementation": "test.backend" },
                        "configuration": { "type": "object", "properties": {}, "additionalProperties": false },
                        "exports": {
                            "backend": { "contract": backend_contract(), "availability": "required" }
                        }
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap()
    }

    fn demo_package(
        id: &str,
        version: &str,
        include_host: bool,
        include_legacy_import: bool,
        ui_body: &str,
    ) -> Package {
        let mut host_imports = serde_json::Map::new();
        host_imports.insert(
            "backend".into(),
            json!({ "contract": backend_contract(), "cardinality": { "kind": "one" } }),
        );
        if include_legacy_import {
            host_imports.insert(
                "legacy".into(),
                json!({ "contract": backend_contract(), "cardinality": { "kind": "optional" } }),
            );
        }

        let mut app = serde_json::Map::new();
        if include_host {
            app.insert(
                "host".into(),
                json!({
                    "implementation": { "kind": "javascript", "module": "host.js", "realm": "dedicated" },
                    "configuration": {
                        "type": "object",
                        "properties": {
                            "label": { "type": "string", "default": "default-label" },
                            "count": { "type": "integer", "default": 1 }
                        },
                        "additionalProperties": false
                    },
                    "imports": Value::Object(host_imports),
                    "exports": {}
                }),
            );
        }
        app.insert(
            "ui".into(),
            json!({
                "module": "ui.js",
                "configuration": {
                    "type": "object",
                    "properties": {
                        "theme": { "type": "string", "default": "auto" }
                    },
                    "additionalProperties": false
                },
                "imports": {},
                "contributions": {}
            }),
        );

        let mut files = BTreeMap::new();
        files.insert(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": id,
                "version": version,
                "displayName": "Demo Plugin",
                "application": Value::Object(app)
            }))
            .unwrap(),
        );
        files.insert("ui.js".into(), ui_body.as_bytes().to_vec());
        if include_host {
            files.insert(
                "host.js".into(),
                format!("export const version = {version:?};").into_bytes(),
            );
        }
        Package::new(files).unwrap()
    }

    async fn setup_manager_with_baseline()
    -> (tempfile::TempDir, Manager, Package, Package, Uuid, Uuid) {
        let dir = tempfile::tempdir().unwrap();
        private_directory(dir.path()).unwrap();
        let root = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());
        let backend = backend_package();
        let demo_v1 = demo_package("community.demo", "0.2.0", true, true, "export default 1;");

        let baseline_template = Template {
            ui: None,
            parameters: BTreeMap::new(),
            imports: BTreeMap::new(),
            exports: BTreeMap::new(),
            children: BTreeMap::from([(
                "backend".into(),
                Node {
                    key: Uuid::new_v4(),
                    package: backend.application_ref().into(),
                    use_package: PackageUse::Host,
                    configuration: Values::default(),
                    parameters: Values::default(),
                    bindings: BTreeMap::new(),
                    disabled: false,
                    overrides: vec![],
                },
            )]),
        };
        let baseline = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": "maka.product.installation",
                "displayName": "Baseline",
                "application": { "composition": baseline_template }
            }))
            .unwrap(),
        )]))
        .unwrap();

        let host_key = Uuid::new_v4();
        let ui_key = Uuid::new_v4();
        let input = Input {
            base: Some(RootComposition {
                package: baseline.application_ref(),
                parameters: BTreeMap::new(),
                overrides: vec![],
                ui: None,
            }),
            instances: BTreeMap::from([
                (
                    "community-acme--demo".into(),
                    Node {
                        key: host_key,
                        package: demo_v1.application_ref().into(),
                        use_package: PackageUse::Host,
                        configuration: Values {
                            values: BTreeMap::from([
                                ("label".into(), json!("my-custom-label")),
                                ("count".into(), json!(42)),
                            ]),
                            parameters: BTreeMap::new(),
                        },
                        parameters: Values::default(),
                        bindings: BTreeMap::from([
                            (
                                "backend".into(),
                                vec![Target::Instance {
                                    path: vec!["backend".into()],
                                    export: "backend".into(),
                                }],
                            ),
                            (
                                "legacy".into(),
                                vec![Target::Instance {
                                    path: vec!["backend".into()],
                                    export: "backend".into(),
                                }],
                            ),
                        ]),
                        disabled: false,
                        overrides: vec![],
                    },
                ),
                (
                    "community-acme--demo-ui".into(),
                    Node {
                        key: ui_key,
                        package: demo_v1.application_ref().into(),
                        use_package: PackageUse::Ui,
                        configuration: Values {
                            values: BTreeMap::from([("theme".into(), json!("dark"))]),
                            parameters: BTreeMap::new(),
                        },
                        parameters: Values::default(),
                        bindings: BTreeMap::new(),
                        disabled: true,
                        overrides: vec![],
                    },
                ),
            ]),
            ui: None,
        };

        let deployment = Uuid::new_v4();
        let source = store
            .commit_application(
                deployment,
                0,
                input,
                vec![],
                vec![baseline, backend.clone(), demo_v1.clone()],
            )
            .await
            .unwrap();
        let manager = Manager {
            source,
            store,
            writes: Arc::new(tokio::sync::Mutex::new(())),
        };
        (dir, manager, backend, demo_v1, host_key, ui_key)
    }

    async fn list_instances(manager: &Manager) -> ManagedInstancesPage {
        serde_json::from_value(
            manager
                .instances(serde_json::to_value(DeploymentInstances::Start {}).unwrap())
                .await
                .unwrap(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn in_place_package_upgrade_preserves_key_enabled_configuration_and_bindings() {
        let (_dir, manager, _backend, _demo_v1, host_key, ui_key) =
            setup_manager_with_baseline().await;

        let before = list_instances(&manager).await;
        let by_path = |page: &ManagedInstancesPage, name: &str| {
            page.instances
                .iter()
                .find(|item| item.path == [name])
                .unwrap()
                .clone()
        };

        let backend_before = by_path(&before, "backend");
        let host_before = by_path(&before, "community-acme--demo");
        let ui_before = by_path(&before, "community-acme--demo-ui");

        assert!(
            !backend_before.removable,
            "baseline plugin must not be removable"
        );
        assert_eq!(backend_before.version.as_deref(), Some("1.0.0"));
        assert!(
            host_before.removable,
            "user-installed host must be removable"
        );
        assert!(ui_before.removable, "user-installed ui must be removable");
        assert_eq!(host_before.version.as_deref(), Some("0.2.0"));
        assert_eq!(ui_before.version.as_deref(), Some("0.2.0"));
        assert_eq!(host_before.instance.0, vec![host_key]);
        assert_eq!(ui_before.instance.0, vec![ui_key]);
        assert!(!host_before.disabled);
        assert!(ui_before.disabled);

        // Install v0.3.0 (same package id, drops optional "legacy" import, keeps host + ui).
        let demo_v2 = demo_package("community.demo", "0.3.0", true, false, "export default 2;");
        let v2_ref = demo_v2.application_ref();
        let meta = manager.metadata().await.unwrap();
        let installed = manager
            .install_package(meta.source.reference.revision, demo_v2, meta)
            .await
            .unwrap();
        assert_eq!(installed["status"], json!("committed"));
        let rev_after_install = installed["value"]["source"]["revision"].as_u64().unwrap();

        // Atomically upgrade both host + ui in-place without passing configuration/bindings.
        let edited = manager
            .edit_composition(json!({
                "expectedRevision": rev_after_install,
                "edits": [
                    {
                        "kind": "update",
                        "name": "community-acme--demo",
                        "package": v2_ref
                    },
                    {
                        "kind": "update",
                        "name": "community-acme--demo-ui",
                        "package": v2_ref
                    }
                ]
            }))
            .await
            .unwrap();
        assert_eq!(
            edited["status"],
            json!("committed"),
            "edit response: {edited}"
        );

        let after = list_instances(&manager).await;
        let host_after = by_path(&after, "community-acme--demo");
        let ui_after = by_path(&after, "community-acme--demo-ui");

        assert_eq!(
            host_after.instance, host_before.instance,
            "host key must be preserved"
        );
        assert_eq!(
            ui_after.instance, ui_before.instance,
            "ui key must be preserved"
        );
        assert_eq!(host_after.package, v2_ref);
        assert_eq!(ui_after.package, v2_ref);
        assert_eq!(host_after.version.as_deref(), Some("0.3.0"));
        assert_eq!(ui_after.version.as_deref(), Some("0.3.0"));
        assert!(!host_after.disabled, "host enabled state must be preserved");
        assert!(ui_after.disabled, "ui disabled state must be preserved");

        // Verify configuration and retained backend binding survived while dropped legacy binding was pruned.
        let loaded = manager.source_at(Some(after.source)).await.unwrap();
        let host_node = loaded
            .source()
            .input
            .instances
            .get("community-acme--demo")
            .unwrap();
        let ui_node = loaded
            .source()
            .input
            .instances
            .get("community-acme--demo-ui")
            .unwrap();
        assert_eq!(host_node.key, host_key);
        assert_eq!(
            host_node.configuration.values.get("label"),
            Some(&json!("my-custom-label"))
        );
        assert_eq!(
            host_node.configuration.values.get("count"),
            Some(&json!(42))
        );
        assert!(host_node.bindings.contains_key("backend"));
        assert!(!host_node.bindings.contains_key("legacy"));
        assert_eq!(ui_node.key, ui_key);
        assert_eq!(
            ui_node.configuration.values.get("theme"),
            Some(&json!("dark"))
        );
    }

    #[tokio::test]
    async fn in_place_package_upgrade_rejects_cross_id_unknown_revision_and_missing_component() {
        let (_dir, manager, _backend, _demo_v1, _host_key, _ui_key) =
            setup_manager_with_baseline().await;

        let other_pkg = demo_package("community.other", "0.3.0", true, false, "export default 9;");
        let other_ref = other_pkg.application_ref();
        let meta = manager.metadata().await.unwrap();
        let installed = manager
            .install_package(meta.source.reference.revision, other_pkg, meta)
            .await
            .unwrap();
        assert_eq!(installed["status"], json!("committed"));

        let ui_only_v2 = demo_package("community.demo", "0.4.0", false, false, "export default 4;");
        let ui_only_ref = ui_only_v2.application_ref();
        let meta = manager.metadata().await.unwrap();
        let installed = manager
            .install_package(meta.source.reference.revision, ui_only_v2, meta)
            .await
            .unwrap();
        assert_eq!(installed["status"], json!("committed"));

        let rev = manager.metadata().await.unwrap().source.reference.revision;

        // 1. Reject cross-package-id upgrade.
        let cross_id = manager
            .edit_composition(json!({
                "expectedRevision": rev,
                "edits": [{
                    "kind": "update",
                    "name": "community-acme--demo",
                    "package": other_ref
                }]
            }))
            .await
            .unwrap();
        assert_eq!(cross_id["status"], json!("rejected"));
        assert!(
            cross_id["diagnostic"]
                .as_str()
                .unwrap_or_default()
                .contains("cannot change package id")
        );

        // 2. Reject unknown/uninstalled revision of the same package id.
        let unknown_rev = manager
            .edit_composition(json!({
                "expectedRevision": rev,
                "edits": [{
                    "kind": "update",
                    "name": "community-acme--demo",
                    "package": {
                        "id": "community.demo",
                        "revision": "sha256-ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
                    }
                }]
            }))
            .await
            .unwrap();
        assert_eq!(unknown_rev["status"], json!("rejected"));

        // 3. Reject upgrading a Host instance to a package revision missing the Host component.
        let missing_component = manager
            .edit_composition(json!({
                "expectedRevision": rev,
                "edits": [{
                    "kind": "update",
                    "name": "community-acme--demo",
                    "package": ui_only_ref
                }]
            }))
            .await
            .unwrap();
        assert_eq!(missing_component["status"], json!("rejected"));
        assert!(
            missing_component["diagnostic"]
                .as_str()
                .unwrap_or_default()
                .contains("Host entry unavailable")
        );

        // Revision must not have advanced on any rejected upgrade.
        assert_eq!(
            manager.metadata().await.unwrap().source.reference.revision,
            rev
        );
    }

    fn custom_host_package(
        id: &str,
        version: &str,
        configuration_schema: Value,
        host_imports: Value,
        host_exports: Value,
    ) -> Package {
        Package::new(BTreeMap::from([
            (
                "maka.extension.json".into(),
                serde_json::to_vec(&json!({
                    "schemaVersion": 1,
                    "id": id,
                    "version": version,
                    "displayName": "Custom Plugin",
                    "application": {
                        "host": {
                            "implementation": { "kind": "javascript", "module": "host.js", "realm": "dedicated" },
                            "configuration": configuration_schema,
                            "imports": host_imports,
                            "exports": host_exports
                        }
                    }
                }))
                .unwrap(),
            ),
            (
                "host.js".into(),
                format!("export const version = {version:?};").into_bytes(),
            ),
        ]))
        .unwrap()
    }

    #[tokio::test]
    async fn edit_composition_allows_atomic_remove_and_same_name_insert() {
        let (_dir, manager, _backend, _demo_v1, _host_key, _ui_key) =
            setup_manager_with_baseline().await;

        let ui_only_v2 = demo_package("community.demo", "0.3.0", false, false, "export default 3;");
        let ui_only_ref = ui_only_v2.application_ref();
        let meta = manager.metadata().await.unwrap();
        let installed = manager
            .install_package(meta.source.reference.revision, ui_only_v2, meta)
            .await
            .unwrap();
        assert_eq!(installed["status"], json!("committed"));

        let rev = manager.metadata().await.unwrap().source.reference.revision;
        // Remove the old Host + UI pair and insert a UI-only instance reusing the primary name
        // in a single atomic editComposition call.
        let edited = manager
            .edit_composition(json!({
                "expectedRevision": rev,
                "edits": [
                    { "kind": "remove", "name": "community-acme--demo" },
                    { "kind": "remove", "name": "community-acme--demo-ui" },
                    {
                        "kind": "insert",
                        "name": "community-acme--demo",
                        "package": ui_only_ref,
                        "usePackage": "ui",
                        "settings": [],
                        "bindings": {}
                    }
                ]
            }))
            .await
            .unwrap();
        assert_eq!(edited["status"], json!("committed"), "{edited}");

        let after = list_instances(&manager).await;
        let matching: Vec<_> = after
            .instances
            .iter()
            .filter(|item| item.package.id == "community.demo")
            .collect();
        assert_eq!(matching.len(), 1);
        assert_eq!(matching[0].path, vec!["community-acme--demo"]);
        assert_eq!(matching[0].use_package, PackageUse::Ui);
        assert_eq!(matching[0].package, ui_only_ref);
        assert_eq!(matching[0].version.as_deref(), Some("0.3.0"));
    }

    #[tokio::test]
    async fn in_place_upgrade_reconciles_schema_evolution_and_rejects_type_breakage() {
        let (_dir, manager, _backend, _demo_v1, host_key, _ui_key) =
            setup_manager_with_baseline().await;

        let base_imports = json!({
            "backend": { "contract": backend_contract(), "cardinality": { "kind": "one" } }
        });

        // 1. v2 adds a new required field with a default AND drops the old "count" field
        //    under additionalProperties: false. User's "label" must survive, "count" must be
        //    pruned, and "mode" must be populated with its default.
        let v2_evolved = custom_host_package(
            "community.demo",
            "0.3.0",
            json!({
                "type": "object",
                "properties": {
                    "label": { "type": "string", "default": "fallback-label" },
                    "mode": { "type": "string", "default": "balanced" }
                },
                "required": ["label", "mode"],
                "additionalProperties": false
            }),
            base_imports.clone(),
            json!({}),
        );
        let v2_ref = v2_evolved.application_ref();
        let meta = manager.metadata().await.unwrap();
        let installed = manager
            .install_package(meta.source.reference.revision, v2_evolved, meta)
            .await
            .unwrap();
        assert_eq!(installed["status"], json!("committed"));

        let rev = manager.metadata().await.unwrap().source.reference.revision;
        let upgraded = manager
            .edit_composition(json!({
                "expectedRevision": rev,
                "edits": [{
                    "kind": "update",
                    "name": "community-acme--demo",
                    "package": v2_ref
                }]
            }))
            .await
            .unwrap();
        assert_eq!(upgraded["status"], json!("committed"), "{upgraded}");

        let loaded = manager.source_at(None).await.unwrap();
        let host_node = loaded
            .source()
            .input
            .instances
            .get("community-acme--demo")
            .unwrap();
        assert_eq!(host_node.key, host_key);
        assert_eq!(
            host_node.configuration.values.get("label"),
            Some(&json!("my-custom-label"))
        );
        assert_eq!(
            host_node.configuration.values.get("mode"),
            Some(&json!("balanced"))
        );
        assert!(
            !host_node.configuration.values.contains_key("count"),
            "deprecated field must be pruned under additionalProperties: false"
        );

        // 2. v3 changes "label" from string to integer -> incompatible with user's "my-custom-label".
        //    Must be rejected fail-closed without advancing deployment revision.
        let v3_incompatible = custom_host_package(
            "community.demo",
            "0.4.0",
            json!({
                "type": "object",
                "properties": {
                    "label": { "type": "integer", "default": 7 },
                    "mode": { "type": "string", "default": "balanced" }
                },
                "required": ["label", "mode"],
                "additionalProperties": false
            }),
            base_imports,
            json!({}),
        );
        let v3_ref = v3_incompatible.application_ref();
        let meta = manager.metadata().await.unwrap();
        let installed = manager
            .install_package(meta.source.reference.revision, v3_incompatible, meta)
            .await
            .unwrap();
        assert_eq!(installed["status"], json!("committed"));

        let rev_before_reject = manager.metadata().await.unwrap().source.reference.revision;
        let rejected = manager
            .edit_composition(json!({
                "expectedRevision": rev_before_reject,
                "edits": [{
                    "kind": "update",
                    "name": "community-acme--demo",
                    "package": v3_ref
                }]
            }))
            .await
            .unwrap();
        assert_eq!(rejected["status"], json!("rejected"), "{rejected}");
        assert_eq!(
            manager.metadata().await.unwrap().source.reference.revision,
            rev_before_reject
        );
    }

    #[tokio::test]
    async fn in_place_upgrade_rejects_unprovided_new_required_import_and_baseline_removed_import() {
        let (_dir, manager, _backend, _demo_v1, _host_key, _ui_key) =
            setup_manager_with_baseline().await;

        // 1. New revision adds a required import "extra" without caller providing a binding.
        let v2_extra_import = custom_host_package(
            "community.demo",
            "0.3.0",
            json!({
                "type": "object",
                "properties": {
                    "label": { "type": "string" },
                    "count": { "type": "integer" }
                },
                "additionalProperties": false
            }),
            json!({
                "backend": { "contract": backend_contract(), "cardinality": { "kind": "one" } },
                "extra": { "contract": backend_contract(), "cardinality": { "kind": "one" } }
            }),
            json!({}),
        );
        let v2_ref = v2_extra_import.application_ref();
        let meta = manager.metadata().await.unwrap();
        let installed = manager
            .install_package(meta.source.reference.revision, v2_extra_import, meta)
            .await
            .unwrap();
        assert_eq!(installed["status"], json!("committed"));

        let rev = manager.metadata().await.unwrap().source.reference.revision;
        let missing_binding = manager
            .edit_composition(json!({
                "expectedRevision": rev,
                "edits": [{
                    "kind": "update",
                    "name": "community-acme--demo",
                    "package": v2_ref
                }]
            }))
            .await
            .unwrap();
        assert_eq!(missing_binding["status"], json!("rejected"));
        assert_eq!(
            manager.metadata().await.unwrap().source.reference.revision,
            rev
        );

        // 2. Baseline template child with a template-bound import removed in v2 must fail explicitly.
        let dir2 = tempfile::tempdir().unwrap();
        private_directory(dir2.path()).unwrap();
        let root2 = Arc::new(
            RootOwner::create(
                &dir2.path().join("root"),
                &RootNamespaces {
                    ownership: dir2.path().join("ownership"),
                    control: dir2.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store2 = Arc::new(RootStore::open(root2, ROOT_MIGRATIONS).await.unwrap());
        let backend = backend_package();
        let consumer_v1 = custom_host_package(
            "maka.builtin.consumer",
            "1.0.0",
            json!({ "type": "object", "additionalProperties": false }),
            json!({
                "backend": { "contract": backend_contract(), "cardinality": { "kind": "one" } }
            }),
            json!({}),
        );
        let consumer_v2 = custom_host_package(
            "maka.builtin.consumer",
            "2.0.0",
            json!({ "type": "object", "additionalProperties": false }),
            json!({}),
            json!({}),
        );
        let baseline_template = Template {
            ui: None,
            parameters: BTreeMap::new(),
            imports: BTreeMap::new(),
            exports: BTreeMap::new(),
            children: BTreeMap::from([
                (
                    "backend".into(),
                    Node {
                        key: Uuid::new_v4(),
                        package: backend.application_ref().into(),
                        use_package: PackageUse::Host,
                        configuration: Values::default(),
                        parameters: Values::default(),
                        bindings: BTreeMap::new(),
                        disabled: false,
                        overrides: vec![],
                    },
                ),
                (
                    "consumer".into(),
                    Node {
                        key: Uuid::new_v4(),
                        package: consumer_v1.application_ref().into(),
                        use_package: PackageUse::Host,
                        configuration: Values::default(),
                        parameters: Values::default(),
                        bindings: BTreeMap::from([(
                            "backend".into(),
                            vec![Target::Instance {
                                path: vec!["backend".into()],
                                export: "backend".into(),
                            }],
                        )]),
                        disabled: false,
                        overrides: vec![],
                    },
                ),
            ]),
        };
        let baseline = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": "maka.product.installation",
                "displayName": "Baseline",
                "application": { "composition": baseline_template }
            }))
            .unwrap(),
        )]))
        .unwrap();
        let source2 = store2
            .commit_application(
                Uuid::new_v4(),
                0,
                Input {
                    base: Some(RootComposition {
                        package: baseline.application_ref(),
                        parameters: BTreeMap::new(),
                        overrides: vec![],
                        ui: None,
                    }),
                    instances: BTreeMap::new(),
                    ui: None,
                },
                vec![],
                vec![baseline, backend, consumer_v1, consumer_v2.clone()],
            )
            .await
            .unwrap();
        let manager2 = Manager {
            source: source2,
            store: store2,
            writes: Arc::new(tokio::sync::Mutex::new(())),
        };
        let rev2 = manager2.metadata().await.unwrap().source.reference.revision;
        let baseline_rejected = manager2
            .edit_composition(json!({
                "expectedRevision": rev2,
                "edits": [{
                    "kind": "update",
                    "name": "consumer",
                    "package": consumer_v2.application_ref()
                }]
            }))
            .await
            .unwrap();
        assert_eq!(baseline_rejected["status"], json!("rejected"));
        assert!(
            baseline_rejected["diagnostic"]
                .as_str()
                .unwrap_or_default()
                .contains("baseline template binds import \"backend\"")
        );
    }

    #[tokio::test]
    async fn remove_rejects_instance_depended_on_by_third_party_plugin() {
        let (_dir, manager, _backend, _demo_v1, _host_key, _ui_key) =
            setup_manager_with_baseline().await;

        let provider = custom_host_package(
            "community.provider",
            "1.0.0",
            json!({ "type": "object", "additionalProperties": false }),
            json!({}),
            json!({
                "backend": { "contract": backend_contract(), "availability": "required" }
            }),
        );
        let dependent = custom_host_package(
            "community.dependent",
            "1.0.0",
            json!({ "type": "object", "additionalProperties": false }),
            json!({
                "backend": { "contract": backend_contract(), "cardinality": { "kind": "one" } }
            }),
            json!({}),
        );
        let provider_ref = provider.application_ref();
        let dependent_ref = dependent.application_ref();

        for pkg in [provider, dependent] {
            let meta = manager.metadata().await.unwrap();
            let res = manager
                .install_package(meta.source.reference.revision, pkg, meta)
                .await
                .unwrap();
            assert_eq!(res["status"], json!("committed"));
        }

        let rev = manager.metadata().await.unwrap().source.reference.revision;
        let inserted = manager
            .edit_composition(json!({
                "expectedRevision": rev,
                "edits": [
                    {
                        "kind": "insert",
                        "name": "community-acme--provider",
                        "package": provider_ref,
                        "usePackage": "host",
                        "settings": [],
                        "bindings": {}
                    },
                    {
                        "kind": "insert",
                        "name": "community-acme--dependent",
                        "package": dependent_ref,
                        "usePackage": "host",
                        "settings": [],
                        "bindings": {
                            "backend": [{
                                "kind": "instance",
                                "path": ["community-acme--provider"],
                                "export": "backend"
                            }]
                        }
                    }
                ]
            }))
            .await
            .unwrap();
        assert_eq!(inserted["status"], json!("committed"), "{inserted}");

        // Removing the provider while dependent still binds to it must be rejected without
        // mutating or advancing the deployment.
        let rev_after_insert = manager.metadata().await.unwrap().source.reference.revision;
        let remove_rejected = manager
            .edit_composition(json!({
                "expectedRevision": rev_after_insert,
                "edits": [{ "kind": "remove", "name": "community-acme--provider" }]
            }))
            .await
            .unwrap();
        assert_eq!(remove_rejected["status"], json!("rejected"));
        assert_eq!(
            manager.metadata().await.unwrap().source.reference.revision,
            rev_after_insert
        );

        let page = list_instances(&manager).await;
        assert!(
            page.instances
                .iter()
                .any(|item| item.path == ["community-acme--provider"]),
            "provider must remain intact after rejected removal"
        );
    }

    #[tokio::test]
    async fn removable_is_false_without_baseline_and_for_nested_composition_children() {
        let dir = tempfile::tempdir().unwrap();
        private_directory(dir.path()).unwrap();
        let root = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());
        let backend = backend_package();

        // 1. Deployment without baseline (base: None): top-level instances must NOT be removable.
        let source_no_base = store
            .commit_application(
                Uuid::new_v4(),
                0,
                Input {
                    base: None,
                    instances: BTreeMap::from([(
                        "standalone".into(),
                        Node {
                            key: Uuid::new_v4(),
                            package: backend.application_ref().into(),
                            use_package: PackageUse::Host,
                            configuration: Values::default(),
                            parameters: Values::default(),
                            bindings: BTreeMap::new(),
                            disabled: false,
                            overrides: vec![],
                        },
                    )]),
                    ui: None,
                },
                vec![],
                vec![backend.clone()],
            )
            .await
            .unwrap();
        let manager_no_base = Manager {
            source: source_no_base,
            store: store.clone(),
            writes: Arc::new(tokio::sync::Mutex::new(())),
        };
        let page_no_base = list_instances(&manager_no_base).await;
        assert_eq!(page_no_base.instances.len(), 1);
        assert!(
            !page_no_base.instances[0].removable,
            "instances in a non-baseline deployment must never be marked removable"
        );

        // 2. Deployment with baseline AND a user-installed composition containing a nested child:
        //    the top-level composition root is removable, while its nested child is NOT removable.
        let nested_comp_pkg = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": "community.nested",
                "version": "1.0.0",
                "displayName": "Nested Composition",
                "application": {
                    "composition": Template {
                        ui: None,
                        parameters: BTreeMap::new(),
                        imports: BTreeMap::new(),
                        exports: BTreeMap::new(),
                        children: BTreeMap::from([(
                            "inner".into(),
                            Node {
                                key: Uuid::new_v4(),
                                package: backend.application_ref().into(),
                                use_package: PackageUse::Host,
                                configuration: Values::default(),
                                parameters: Values::default(),
                                bindings: BTreeMap::new(),
                                disabled: false,
                                overrides: vec![],
                            },
                        )]),
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap();
        let baseline = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": "maka.product.installation",
                "displayName": "Baseline",
                "application": {
                    "composition": Template {
                        ui: None,
                        parameters: BTreeMap::new(),
                        imports: BTreeMap::new(),
                        exports: BTreeMap::new(),
                        children: BTreeMap::from([(
                            "backend".into(),
                            Node {
                                key: Uuid::new_v4(),
                                package: backend.application_ref().into(),
                                use_package: PackageUse::Host,
                                configuration: Values::default(),
                                parameters: Values::default(),
                                bindings: BTreeMap::new(),
                                disabled: false,
                                overrides: vec![],
                            },
                        )]),
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap();
        let source_nested = store
            .commit_application(
                Uuid::new_v4(),
                0,
                Input {
                    base: Some(RootComposition {
                        package: baseline.application_ref(),
                        parameters: BTreeMap::new(),
                        overrides: vec![],
                        ui: None,
                    }),
                    instances: BTreeMap::from([(
                        "community-acme--nested".into(),
                        Node {
                            key: Uuid::new_v4(),
                            package: nested_comp_pkg.application_ref().into(),
                            use_package: PackageUse::Composition,
                            configuration: Values::default(),
                            parameters: Values::default(),
                            bindings: BTreeMap::new(),
                            disabled: false,
                            overrides: vec![],
                        },
                    )]),
                    ui: None,
                },
                vec![],
                vec![baseline, backend, nested_comp_pkg],
            )
            .await
            .unwrap();
        let manager_nested = Manager {
            source: source_nested,
            store,
            writes: Arc::new(tokio::sync::Mutex::new(())),
        };
        let page_nested = list_instances(&manager_nested).await;
        let root_comp = page_nested
            .instances
            .iter()
            .find(|item| item.path == ["community-acme--nested"])
            .unwrap();
        let nested_child = page_nested
            .instances
            .iter()
            .find(|item| item.path == ["community-acme--nested", "inner"])
            .unwrap();
        assert!(root_comp.removable);
        assert!(
            !nested_child.removable,
            "nested composition child must never be marked removable"
        );
    }
}
