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

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    Error,
    composition::{self, Configuration, Input, InstanceId, Node, Override, PackageUse, Target},
    contract::{Availability, Export, Import, Transport},
    package::{EntryDeclaration, PackageRef, PackageSelection, Packages, UiContribution, UiEntry},
};

/// Remote declarations are observations supplied by the execution adapter.
/// They establish compatibility, never caller authority or runtime readiness.
pub type RemoteExports = BTreeMap<RemoteCapability, Export>;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemoteCapability {
    pub deployment: String,
    pub instance: InstanceId,
    pub export: String,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Provider {
    Local {
        instance: InstanceId,
        export: String,
    },
    Remote {
        capability: RemoteCapability,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Binding {
    pub provider: Provider,
    pub declaration: Arc<Export>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Instance {
    pub identity: InstanceId,
    pub path: Vec<String>,
    pub parent: Option<InstanceId>,
    pub package: PackageRef,
    pub use_package: PackageUse,
    pub disabled: bool,
    pub configuration: Value,
    pub entry: Option<InstanceEntry>,
    pub bindings: BTreeMap<String, Vec<Binding>>,
    pub exports: BTreeMap<String, Binding>,
    #[serde(skip)]
    effective_exports: BTreeMap<String, Arc<crate::contract::Contract>>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", content = "declaration", rename_all = "snake_case")]
pub enum InstanceEntry {
    Host(Arc<EntryDeclaration>),
    Ui(Arc<UiEntry>),
}

impl InstanceEntry {
    pub fn imports(&self) -> &BTreeMap<String, Import> {
        match self {
            Self::Host(entry) => &entry.imports,
            Self::Ui(entry) => &entry.imports,
        }
    }
}

#[derive(PartialEq, Serialize)]
pub(crate) struct ActivationBasis<'a> {
    identity: &'a InstanceId,
    parent: Option<&'a InstanceId>,
    package: Option<&'a PackageRef>,
    disabled: bool,
    configuration: &'a Value,
    entry: Option<&'a InstanceEntry>,
    bindings: BTreeMap<&'a str, &'a [Binding]>,
    exports: &'a BTreeMap<String, Binding>,
}

pub enum Dependency<'a> {
    Local(&'a InstanceId),
    Remote(&'a RemoteCapability),
}

impl Instance {
    pub fn is_dynamic_import(&self, name: &str) -> bool {
        self.entry
            .as_ref()
            .and_then(|entry| entry.imports().get(name))
            .is_some_and(|import| import.cardinality.is_dynamic())
    }

    pub fn static_bindings(&self) -> impl Iterator<Item = (&str, &[Binding])> {
        self.bindings
            .iter()
            .filter(|(name, _)| !self.is_dynamic_import(name))
            .map(|(name, bindings)| (name.as_str(), bindings.as_slice()))
    }

    pub(crate) fn activation_basis(&self) -> ActivationBasis<'_> {
        ActivationBasis {
            identity: &self.identity,
            parent: self.parent.as_ref(),
            package: self.entry.as_ref().map(|_| &self.package),
            disabled: self.disabled,
            configuration: &self.configuration,
            entry: self.entry.as_ref(),
            bindings: self.static_bindings().collect(),
            exports: &self.exports,
        }
    }

    pub(crate) fn configuration_only_change(&self, next: &Self) -> bool {
        let mut basis = self.activation_basis();
        basis.configuration = &next.configuration;
        self.configuration != next.configuration && basis == next.activation_basis()
    }

    pub fn dependencies(&self) -> impl Iterator<Item = Dependency<'_>> {
        self.parent.iter().map(Dependency::Local).chain(
            self.entry
                .iter()
                .flat_map(|_| self.static_bindings().flat_map(|(_, bindings)| bindings))
                .map(|binding| match &binding.provider {
                    Provider::Local { instance, .. } => Dependency::Local(instance),
                    Provider::Remote { capability } => Dependency::Remote(capability),
                }),
        )
    }

    pub fn host_entry(&self) -> Option<&EntryDeclaration> {
        match self.entry.as_ref()? {
            InstanceEntry::Host(entry) => Some(entry),
            InstanceEntry::Ui(_) => None,
        }
    }

    /// Effective export contract after structural forwarding narrowing.
    pub fn effective_export_contract(&self, name: &str) -> Option<&crate::contract::Contract> {
        self.effective_exports
            .get(name)
            .map(Arc::as_ref)
            .or_else(|| self.exports.get(name).map(|b| &b.declaration.contract))
    }

    pub fn ui_entry(&self) -> Option<&UiEntry> {
        match self.entry.as_ref()? {
            InstanceEntry::Host(_) => None,
            InstanceEntry::Ui(entry) => Some(entry),
        }
    }
}

/// A checked projection; callers retain Input as the sole editable authority.
/// Static checking says nothing about effect authorization or live exports.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    instances: BTreeMap<InstanceId, Instance>,
    ui: Option<UiRoot>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UiRoot {
    pub instance: InstanceId,
    pub id: String,
}

#[derive(Debug)]
pub struct PackageChange {
    pub path: Vec<String>,
    pub package: PackageRef,
}

#[derive(Debug, Clone)]
pub struct DiagnosticNode {
    pub path: Vec<String>,
    pub package: Option<PackageRef>,
}

/// Structured compilation failure identifying the offending instance/provider edge
/// or cycle participants so callers (such as bundled-package upgrades) can isolate
/// incompatible third-party instances without parsing prose error strings.
#[derive(Debug)]
pub struct PlanDiagnostic {
    pub error: Error,
    pub instance: Option<DiagnosticNode>,
    pub provider: Option<DiagnosticNode>,
    pub cycle: Vec<DiagnosticNode>,
    pub ui_path: Option<Vec<String>>,
}

impl PlanDiagnostic {
    fn plain(error: Error) -> Box<Self> {
        Box::new(Self {
            error,
            instance: None,
            provider: None,
            cycle: Vec::new(),
            ui_path: None,
        })
    }

    fn at(error: Error, path: Vec<String>, package: Option<PackageRef>) -> Box<Self> {
        Self::node(error, DiagnosticNode { path, package })
    }

    fn node(error: Error, instance: DiagnosticNode) -> Box<Self> {
        Box::new(Self {
            error,
            instance: Some(instance),
            provider: None,
            cycle: Vec::new(),
            ui_path: None,
        })
    }

    fn edge(error: Error, instance: DiagnosticNode, provider: Option<DiagnosticNode>) -> Box<Self> {
        Box::new(Self {
            error,
            instance: Some(instance),
            provider,
            cycle: Vec::new(),
            ui_path: None,
        })
    }

    fn cycle(error: Error, cycle: Vec<DiagnosticNode>) -> Box<Self> {
        let mut seen = BTreeSet::new();
        let cycle = cycle
            .into_iter()
            .filter(|node| seen.insert(node.path.clone()))
            .collect();
        Box::new(Self {
            error,
            instance: None,
            provider: None,
            cycle,
            ui_path: None,
        })
    }

    fn with_ui(mut self: Box<Self>, ui_path: Option<Vec<String>>) -> Box<Self> {
        self.ui_path = ui_path;
        self
    }
}

impl From<Error> for Box<PlanDiagnostic> {
    fn from(error: Error) -> Self {
        PlanDiagnostic::plain(error)
    }
}

impl Plan {
    pub fn prepare(
        input: &Input,
        packages: &Packages,
        remote: &RemoteExports,
    ) -> Result<Self, Error> {
        Self::prepare_replacing(input, packages, remote, |_| None).map(|(plan, _)| plan)
    }

    pub fn prepare_diagnosed(
        input: &Input,
        packages: &Packages,
        remote: &RemoteExports,
    ) -> Result<Self, Box<PlanDiagnostic>> {
        Self::prepare_replacing_diagnosed(input, packages, remote, |_| None).map(|(plan, _)| plan)
    }

    /// Check an atomic package update through the same template expansion and
    /// binding validation as an ordinary source. The returned package changes
    /// must be applied to Input and checked against the real immutable packages
    /// before persistence; this projection is never a second source authority.
    pub fn prepare_replacing(
        input: &Input,
        packages: &Packages,
        remote: &RemoteExports,
        replace: impl Fn(&PackageRef) -> Option<PackageRef>,
    ) -> Result<(Self, Vec<PackageChange>), Error> {
        Self::prepare_replacing_diagnosed(input, packages, remote, replace).map_err(|d| d.error)
    }

    pub fn prepare_replacing_diagnosed(
        input: &Input,
        packages: &Packages,
        remote: &RemoteExports,
        replace: impl Fn(&PackageRef) -> Option<PackageRef>,
    ) -> Result<(Self, Vec<PackageChange>), Box<PlanDiagnostic>> {
        let mut selected = input.clone();
        let mut base_change = None;
        if let Some(base) = &mut selected.base
            && let Some(next) = replace(&base.package).filter(|next| next != &base.package)
        {
            base.package = next.clone();
            base_change = Some(PackageChange {
                path: Vec::new(),
                package: next,
            });
        }
        let input = selected.materialize(packages)?;
        let ui_path = input.ui.as_ref().map(|target| target.path.clone());
        let compile = || -> Result<(Self, Vec<PackageChange>), Box<PlanDiagnostic>> {
            composition::validate_nodes(&input.instances)?;
            if let Some(ui) = &input.ui {
                ui.validate()?;
            }
            let mut builder = Builder {
                packages,
                nodes: BTreeMap::new(),
                aliases: BTreeMap::new(),
                replace: &replace,
                package_changes: base_change.into_iter().collect(),
            };
            builder.expand(&input.instances, &[], None, &BTreeMap::new(), &[], false)?;
            let remote = remote
                .iter()
                .map(|(capability, declaration)| {
                    (capability.clone(), Arc::new(declaration.clone()))
                })
                .collect();
            let resolver = Resolver {
                nodes: &builder.nodes,
                aliases: &builder.aliases,
                remote: &remote,
                resolved: RefCell::new(BTreeMap::new()),
            };
            let mut instances = BTreeMap::new();
            for (id, pending) in &builder.nodes {
                let mut bindings = BTreeMap::new();
                let mut exports = BTreeMap::new();
                let mut effective_exports = BTreeMap::new();
                if !pending.instance.disabled {
                    for name in pending.bindings.keys() {
                        if !pending.imports.contains_key(name) {
                            return Err(PlanDiagnostic::at(
                                Error::Composition(format!(
                                    "undeclared import at {:?}: {name}",
                                    pending.instance.path
                                )),
                                pending.instance.path.clone(),
                                Some(pending.instance.package.clone()),
                            ));
                        }
                    }
                    for name in pending.imports.keys() {
                        bindings.insert(
                            name.clone(),
                            resolver
                                .resolve(Resolving::Import(id.clone(), name.clone()))?
                                .into_iter()
                                .map(|(binding, _)| binding)
                                .collect(),
                        );
                    }
                    for name in pending.exports.keys() {
                        let (binding, effective) = resolver
                            .resolve(Resolving::Export(id.clone(), name.clone()))?
                            .remove(0);
                        exports.insert(name.clone(), binding);
                        effective_exports.insert(name.clone(), effective);
                    }
                }
                let mut instance = pending.instance.clone();
                instance.bindings = bindings;
                instance.exports = exports;
                instance.effective_exports = effective_exports;
                instances.insert(id.clone(), instance);
            }
            validate_dependencies(&instances, &builder.nodes, &resolver.resolved.borrow())?;
            let ui = input
                .ui
                .as_ref()
                .map(|target| {
                    let id = builder.aliases.get(&target.path).ok_or_else(|| {
                        PlanDiagnostic::at(
                            Error::Composition(format!(
                                "selected UI instance does not exist: {:?}",
                                target.path
                            )),
                            target.path.clone(),
                            None,
                        )
                    })?;
                    let instance = &instances[id];
                    if instance.disabled {
                        return Err(PlanDiagnostic::at(
                            Error::Composition("selected UI instance is disabled".into()),
                            target.path.clone(),
                            Some(instance.package.clone()),
                        ));
                    }
                    let entry = instance.ui_entry().ok_or_else(|| {
                        PlanDiagnostic::at(
                            Error::Composition("selected UI instance has no UI entry".into()),
                            target.path.clone(),
                            Some(instance.package.clone()),
                        )
                    })?;
                    if !matches!(
                        entry.contributions.get(&target.id),
                        Some(UiContribution::Root)
                    ) {
                        return Err(PlanDiagnostic::at(
                            Error::Composition(format!(
                                "selected UI contribution is not a root: {}",
                                target.id
                            )),
                            target.path.clone(),
                            Some(instance.package.clone()),
                        ));
                    }
                    Ok(UiRoot {
                        instance: id.clone(),
                        id: target.id.clone(),
                    })
                })
                .transpose()?;
            Ok((Self { instances, ui }, builder.package_changes))
        };
        compile().map_err(|diag| diag.with_ui(ui_path))
    }

    pub fn instances(&self) -> &BTreeMap<InstanceId, Instance> {
        &self.instances
    }

    pub fn ui(&self) -> Option<&UiRoot> {
        self.ui.as_ref()
    }

    /// One instance's own definition, independent of its providers' definitions.
    pub fn definition_basis(&self, instance: &InstanceId) -> Result<String, Error> {
        let instance = self
            .instances
            .get(instance)
            .ok_or_else(|| Error::Composition("definition basis instance is missing".into()))?;
        Ok(hash_basis(instance.activation_basis()))
    }

    /// Source-driven lifetime of one consumer and its transitive effective providers.
    pub fn binding_basis(&self, instance: &InstanceId) -> Result<String, Error> {
        if !self.instances.contains_key(instance) {
            return Err(Error::Composition(
                "binding basis instance is missing".into(),
            ));
        }
        let projection: Vec<_> = self
            .binding_members(instance)
            .into_iter()
            .map(|id| self.instances[id].activation_basis())
            .collect();
        Ok(hash_basis(projection))
    }

    fn binding_members<'a>(&'a self, instance: &'a InstanceId) -> BTreeSet<&'a InstanceId> {
        let mut members = BTreeSet::new();
        let mut pending = vec![instance];
        while let Some(id) = pending.pop() {
            if !members.insert(id) {
                continue;
            }
            for dependency in self.instances[id].dependencies() {
                if let Dependency::Local(id) = dependency {
                    pending.push(id);
                }
            }
        }
        members
    }

    pub fn ui_instances(&self) -> impl Iterator<Item = (&Instance, &UiEntry, String, String)> {
        let mut encoded = BTreeMap::new();
        self.instances.values().filter_map(move |instance| {
            let entry = instance.ui_entry().filter(|_| !instance.disabled)?;
            let members = self.binding_members(&instance.identity);
            for id in &members {
                encoded.entry(*id).or_insert_with(|| {
                    let value = canonical_basis(self.instances[*id].activation_basis());
                    serde_json::value::to_raw_value(&value).expect("activation basis is JSON")
                });
            }
            let definition = digest_basis(encoded[&instance.identity].get().as_bytes());
            let projection: Vec<_> = members.into_iter().map(|id| &encoded[id]).collect();
            let binding =
                digest_basis(&serde_json::to_vec(&projection).expect("activation basis is JSON"));
            Some((instance, entry, definition, binding))
        })
    }
}

fn canonical_basis(projection: impl Serialize) -> Value {
    let mut value = serde_json::to_value(projection).expect("activation basis is JSON");
    value.sort_all_objects();
    value
}

fn hash_basis(projection: impl Serialize) -> String {
    digest_basis(
        &serde_json::to_vec(&canonical_basis(projection)).expect("activation basis is JSON"),
    )
}

fn digest_basis(encoded: &[u8]) -> String {
    format!("sha256-{}", hex::encode(Sha256::digest(encoded)))
}

enum PendingExport {
    Actual(Arc<Export>),
    Forward(Target),
}

struct Pending<'a> {
    instance: Instance,
    bindings: BTreeMap<String, Vec<Target>>,
    imports: &'a BTreeMap<String, Import>,
    exports: BTreeMap<String, PendingExport>,
}

struct Builder<'a> {
    packages: &'a Packages,
    nodes: BTreeMap<InstanceId, Pending<'a>>,
    aliases: BTreeMap<Vec<String>, InstanceId>,
    replace: &'a dyn Fn(&PackageRef) -> Option<PackageRef>,
    package_changes: Vec<PackageChange>,
}

impl<'a> Builder<'a> {
    fn expand(
        &mut self,
        nodes: &BTreeMap<String, Node>,
        namespace: &[String],
        parent: Option<&InstanceId>,
        parameters: &BTreeMap<String, Value>,
        overrides: &[Override],
        ancestor_disabled: bool,
    ) -> Result<(), Box<PlanDiagnostic>> {
        #[derive(PartialEq)]
        struct ExpansionState {
            package: PackageRef,
            overrides: Vec<Override>,
        }
        enum Task {
            Enter {
                alias: String,
                node: Box<Node>,
                namespace: Vec<String>,
                parent: Option<InstanceId>,
                parameters: Arc<BTreeMap<String, Value>>,
                overrides: Arc<[Override]>,
                ancestor_disabled: bool,
            },
            Exit,
        }
        fn schedule(
            tasks: &mut Vec<Task>,
            nodes: &BTreeMap<String, Node>,
            namespace: &[String],
            parent: Option<&InstanceId>,
            parameters: &BTreeMap<String, Value>,
            overrides: &[Override],
            ancestor_disabled: bool,
        ) -> Result<(), Error> {
            composition::validate_nodes(nodes)?;
            composition::validate_overrides(overrides)?;
            for patch in overrides {
                patch.validate()?;
                if !nodes.contains_key(&patch.path[0]) {
                    return Err(Error::Composition(format!(
                        "override target disappeared: {:?}",
                        patch.path
                    )));
                }
            }
            let parameters = Arc::new(parameters.clone());
            let overrides: Arc<[Override]> = overrides.into();
            for (alias, node) in nodes.iter().rev() {
                if overrides
                    .iter()
                    .any(|patch| patch.path == [alias.clone()] && patch.remove)
                {
                    continue;
                }
                tasks.push(Task::Enter {
                    alias: alias.clone(),
                    node: Box::new(node.clone()),
                    namespace: namespace.to_vec(),
                    parent: parent.cloned(),
                    parameters: parameters.clone(),
                    overrides: overrides.clone(),
                    ancestor_disabled,
                });
            }
            Ok(())
        }
        let mut tasks = Vec::new();
        let mut active = Vec::new();
        schedule(
            &mut tasks,
            nodes,
            namespace,
            parent,
            parameters,
            overrides,
            ancestor_disabled,
        )?;
        while let Some(task) = tasks.pop() {
            let Task::Enter {
                alias,
                node,
                namespace,
                parent,
                parameters,
                overrides,
                ancestor_disabled,
            } = task
            else {
                active.pop();
                continue;
            };
            let mut node = *node;
            node.apply_overrides(&alias, &overrides, &parameters)?;
            let child_overrides = node.overrides.clone();
            node.validate()?;
            let mut identity = parent
                .as_ref()
                .map_or_else(Vec::new, |parent| parent.0.clone());
            identity.push(node.key);
            let identity = InstanceId(identity);
            identity.validate()?;
            let mut path = namespace.to_vec();
            path.push(alias.clone());
            let package = match &node.package {
                PackageSelection::Pinned { package } => package.clone(),
                PackageSelection::Current => parent
                    .as_ref()
                    .map(|parent| self.nodes[parent].instance.package.clone())
                    .ok_or_else(|| {
                        Error::Composition(
                            "deployment roots require a pinned package revision".into(),
                        )
                    })?,
            };
            let package = match (self.replace)(&package).filter(|next| next != &package) {
                Some(next) => {
                    self.package_changes.push(PackageChange {
                        path: path.clone(),
                        package: next.clone(),
                    });
                    next
                }
                None => package,
            };
            let declaration = self.packages.get(&package).ok_or_else(|| {
                PlanDiagnostic::at(
                    Error::Composition(format!(
                        "missing pinned package: {}@{}",
                        package.id, package.revision
                    )),
                    path.clone(),
                    Some(package.clone()),
                )
            })?;
            let configuration = Value::Object(
                node.configuration
                    .resolve(&parameters)
                    .map_err(|error| {
                        PlanDiagnostic::at(error, path.clone(), Some(package.clone()))
                    })?
                    .into_iter()
                    .collect(),
            );
            let disabled = ancestor_disabled || node.disabled;
            let (entry, imports, exports) = match &node.use_package {
                PackageUse::Host | PackageUse::HostEntry(_) => {
                    if !child_overrides.is_empty() || node.parameters != Configuration::default() {
                        return Err(PlanDiagnostic::at(
                            Error::Composition(
                                "executable instance cannot own template parameters or child overrides"
                                    .into(),
                            ),
                            path,
                            Some(package),
                        ));
                    }
                    let entry_name = node.use_package.host_entry().flatten();
                    let entry = declaration.host_entry(entry_name).ok_or_else(|| {
                        PlanDiagnostic::at(
                            match entry_name {
                                Some(name) => Error::Composition(format!(
                                    "package {} has no Host entry '{name}'",
                                    package.id
                                )),
                                None => Error::Composition(format!(
                                    "package {} has no Host entry",
                                    package.id
                                )),
                            },
                            path.clone(),
                            Some(package.clone()),
                        )
                    })?;
                    if !disabled {
                        crate::validate_value(&entry.configuration, &configuration).map_err(
                            |error| PlanDiagnostic::at(error, path.clone(), Some(package.clone())),
                        )?;
                    }
                    let exports = entry
                        .exports
                        .iter()
                        .map(|(name, export)| {
                            (
                                name.clone(),
                                PendingExport::Actual(Arc::new(export.clone())),
                            )
                        })
                        .collect();
                    (
                        Some(InstanceEntry::Host(Arc::new(entry.clone()))),
                        &entry.imports,
                        exports,
                    )
                }
                PackageUse::Ui => {
                    if !child_overrides.is_empty() || node.parameters != Configuration::default() {
                        return Err(PlanDiagnostic::at(
                            Error::Composition(
                                "UI instance cannot own template parameters or child overrides"
                                    .into(),
                            ),
                            path,
                            Some(package),
                        ));
                    }
                    let entry = declaration.ui.as_ref().ok_or_else(|| {
                        PlanDiagnostic::at(
                            Error::Composition(format!("package {} has no UI entry", package.id)),
                            path.clone(),
                            Some(package.clone()),
                        )
                    })?;
                    if !disabled {
                        crate::validate_value(&entry.configuration, &configuration).map_err(
                            |error| PlanDiagnostic::at(error, path.clone(), Some(package.clone())),
                        )?;
                    }
                    (
                        Some(InstanceEntry::Ui(Arc::new(entry.clone()))),
                        &entry.imports,
                        BTreeMap::new(),
                    )
                }
                PackageUse::Composition => {
                    if configuration != serde_json::json!({}) {
                        return Err(PlanDiagnostic::at(
                            Error::Composition(
                                "structural instances use template parameters, not executable configuration"
                                    .into(),
                            ),
                            path,
                            Some(package),
                        ));
                    }
                    let template = declaration.composition.as_ref().ok_or_else(|| {
                        PlanDiagnostic::at(
                            Error::Composition(format!(
                                "package {} has no composition",
                                package.id
                            )),
                            path.clone(),
                            Some(package.clone()),
                        )
                    })?;
                    (
                        None,
                        &template.imports,
                        template
                            .exports
                            .iter()
                            .map(|(name, target)| {
                                (name.clone(), PendingExport::Forward(target.clone()))
                            })
                            .collect(),
                    )
                }
            };
            self.aliases.insert(path.clone(), identity.clone());
            self.nodes.insert(
                identity.clone(),
                Pending {
                    instance: Instance {
                        identity: identity.clone(),
                        path: path.clone(),
                        parent: parent.clone(),
                        package: package.clone(),
                        use_package: node.use_package.clone(),
                        disabled,
                        configuration,
                        entry,
                        bindings: BTreeMap::new(),
                        exports: BTreeMap::new(),
                        effective_exports: BTreeMap::new(),
                    },
                    bindings: node.bindings,
                    imports,
                    exports,
                },
            );
            if node.use_package == PackageUse::Composition {
                let template = declaration.composition.as_ref().unwrap();
                let supplied = template
                    .resolve_parameters(node.parameters.resolve(&parameters).map_err(|error| {
                        PlanDiagnostic::at(error, path.clone(), Some(package.clone()))
                    })?)
                    .map_err(|error| {
                        PlanDiagnostic::at(error, path.clone(), Some(package.clone()))
                    })?;
                // Only package selection and effective child overrides determine topology.
                // Repeated packages with shrinking override paths can still terminate.
                let state = ExpansionState {
                    package: package.clone(),
                    overrides: child_overrides.clone(),
                };
                if active.contains(&state) {
                    return Err(PlanDiagnostic::at(
                        Error::Composition("cyclic composition expansion".into()),
                        path,
                        Some(package),
                    ));
                }
                active.push(state);
                tasks.push(Task::Exit);
                schedule(
                    &mut tasks,
                    &template.children,
                    &path,
                    Some(&identity),
                    &supplied,
                    &child_overrides,
                    disabled,
                )?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Resolving {
    Import(InstanceId, String),
    Export(InstanceId, String),
}

#[derive(Clone)]
struct ResolvedBinding {
    binding: Binding,
    effective: Arc<crate::contract::Contract>,
    source: Option<InstanceId>,
    via: Vec<InstanceId>,
}

#[derive(Clone, Default)]
struct Resolved {
    bindings: Vec<ResolvedBinding>,
    disabled: Vec<Provider>,
}

struct Resolver<'a> {
    nodes: &'a BTreeMap<InstanceId, Pending<'a>>,
    aliases: &'a BTreeMap<Vec<String>, InstanceId>,
    remote: &'a BTreeMap<RemoteCapability, Arc<Export>>,
    resolved: RefCell<BTreeMap<Resolving, Resolved>>,
}

impl Resolver<'_> {
    fn diag_node(&self, instance: &InstanceId) -> DiagnosticNode {
        let node = &self.nodes[instance].instance;
        DiagnosticNode {
            path: node.path.clone(),
            package: Some(node.package.clone()),
        }
    }

    fn provider_node(&self, provider: &Provider) -> Option<DiagnosticNode> {
        match provider {
            Provider::Local { instance, .. } => self.nodes.get(instance).map(|n| DiagnosticNode {
                path: n.instance.path.clone(),
                package: Some(n.instance.package.clone()),
            }),
            Provider::Remote { .. } => None,
        }
    }

    fn resolve(
        &self,
        root: Resolving,
    ) -> Result<Vec<(Binding, Arc<crate::contract::Contract>)>, Box<PlanDiagnostic>> {
        let mut resolved = self.resolved.borrow_mut();
        let mut active = BTreeSet::new();
        let mut active_stack: Vec<Resolving> = Vec::new();
        let root_instance = match &root {
            Resolving::Import(inst, _) | Resolving::Export(inst, _) => inst.clone(),
        };
        let mut tasks = vec![(root.clone(), root_instance, false)];
        while let Some((key, referrer, finishing)) = tasks.pop() {
            if !finishing && resolved.contains_key(&key) {
                continue;
            }
            let (instance, name) = match &key {
                Resolving::Import(instance, name) | Resolving::Export(instance, name) => {
                    (instance, name)
                }
            };
            let pending = &self.nodes[instance];
            let (namespace, owner, targets) = match &key {
                Resolving::Import(_, _) => {
                    if pending.instance.disabled {
                        return Err(PlanDiagnostic::edge(
                            Error::Composition("binding to a disabled structural instance".into()),
                            self.diag_node(&referrer),
                            (&referrer != instance).then(|| self.diag_node(instance)),
                        ));
                    }
                    if !pending.imports.contains_key(name) {
                        return Err(PlanDiagnostic::edge(
                            Error::Composition(format!("undeclared imported binding: {name}")),
                            self.diag_node(&referrer),
                            (&referrer != instance).then(|| self.diag_node(instance)),
                        ));
                    }
                    (
                        &pending.instance.path[..pending.instance.path.len() - 1],
                        pending.instance.parent.as_ref(),
                        pending.bindings.get(name).map_or(&[][..], Vec::as_slice),
                    )
                }
                Resolving::Export(_, _) => {
                    let export = pending.exports.get(name).ok_or_else(|| {
                        let referrer_node = self.diag_node(&referrer);
                        PlanDiagnostic::edge(
                            Error::Composition(format!(
                                "missing export '{name}' on {} (referenced by {})",
                                pending.instance.path.join("/"),
                                referrer_node.path.join("/")
                            )),
                            referrer_node,
                            Some(self.diag_node(instance)),
                        )
                    })?;
                    if pending.instance.disabled {
                        let provider = Provider::Local {
                            instance: instance.clone(),
                            export: name.clone(),
                        };
                        resolved.insert(
                            key,
                            Resolved {
                                bindings: Vec::new(),
                                disabled: vec![provider],
                            },
                        );
                        continue;
                    }
                    let targets = match export {
                        PendingExport::Actual(_) => &[][..],
                        PendingExport::Forward(target) => std::slice::from_ref(target),
                    };
                    (pending.instance.path.as_slice(), Some(instance), targets)
                }
            };
            if !finishing {
                if !active.insert(key.clone()) {
                    let message = match key {
                        Resolving::Import(_, _) => "cyclic import forwarding",
                        Resolving::Export(_, _) => "cyclic export forwarding",
                    };
                    let pos = active_stack.iter().position(|k| k == &key).unwrap_or(0);
                    let mut cycle: Vec<_> = active_stack[pos..]
                        .iter()
                        .map(|k| match k {
                            Resolving::Import(inst, _) | Resolving::Export(inst, _) => {
                                self.diag_node(inst)
                            }
                        })
                        .collect();
                    cycle.sort_by(|a, b| a.path.cmp(&b.path));
                    return Err(PlanDiagnostic::cycle(
                        Error::Composition(message.into()),
                        cycle,
                    ));
                }
                active_stack.push(key.clone());
                tasks.push((key.clone(), referrer, true));
                for target in targets.iter().rev() {
                    if let Some(dependency) = self
                        .target_key(target, namespace, owner)
                        .map_err(|error| PlanDiagnostic::node(error, self.diag_node(instance)))?
                    {
                        tasks.push((dependency, instance.clone(), false));
                    }
                }
                continue;
            }
            let mut bindings = Vec::new();
            let mut disabled = Vec::new();
            for target in targets {
                let result = self
                    .target_result(target, namespace, owner, &resolved)
                    .map_err(|error| PlanDiagnostic::node(error, self.diag_node(instance)))?;
                bindings.extend(result.bindings);
                disabled.extend(result.disabled);
            }
            match &key {
                Resolving::Import(_, _) => {
                    let total = bindings.len() + disabled.len();
                    let unique: BTreeSet<_> = bindings
                        .iter()
                        .map(|entry| &entry.binding.provider)
                        .chain(disabled.iter())
                        .collect();
                    if unique.len() != total {
                        return Err(PlanDiagnostic::node(
                            Error::Composition(format!("duplicate provider in binding: {name}")),
                            self.diag_node(instance),
                        ));
                    }
                    let import = &pending.imports[name];
                    for entry in &bindings {
                        if let Err(reason) = import.contract.check_accepts(&entry.effective) {
                            let consumer_path = pending.instance.path.join("/");
                            let consumer_pkg = format!(
                                "{}@{}",
                                pending.instance.package.id, pending.instance.package.revision
                            );
                            let base_label = match &entry.binding.provider {
                                Provider::Local { instance, export } => {
                                    let node = &self.nodes[instance];
                                    format!(
                                        "{} ({}@{}) export '{export}'",
                                        node.instance.path.join("/"),
                                        node.instance.package.id,
                                        node.instance.package.revision
                                    )
                                }
                                Provider::Remote { capability } => format!(
                                    "remote export '{}' (deployment {})",
                                    capability.export, capability.deployment
                                ),
                            };
                            let (provider_label, provider_node) = match &entry.source {
                                Some(source_id) => {
                                    let is_narrowed = !matches!(
                                        &entry.binding.provider,
                                        Provider::Local { instance, .. } if instance == source_id
                                    );
                                    let label = if is_narrowed {
                                        let src = &self.nodes[source_id].instance;
                                        format!(
                                            "{base_label} (narrowed by {} ({}@{}))",
                                            src.path.join("/"),
                                            src.package.id,
                                            src.package.revision
                                        )
                                    } else {
                                        base_label
                                    };
                                    (label, Some(self.diag_node(source_id)))
                                }
                                None => (base_label, None),
                            };
                            return Err(PlanDiagnostic::edge(
                                Error::Contract(format!(
                                    "import {name} at {consumer_path} ({consumer_pkg}) does not accept its bound export {provider_label}: {reason}"
                                )),
                                self.diag_node(instance),
                                provider_node,
                            ));
                        }
                    }
                    let guaranteed = bindings
                        .iter()
                        .filter(|entry| {
                            entry.binding.declaration.availability == Availability::Required
                        })
                        .count();
                    if !import.cardinality.accepts(bindings.len(), guaranteed) {
                        if let Some(first_disabled) = disabled.first() {
                            return Err(PlanDiagnostic::edge(
                                Error::Composition(format!(
                                    "binding selects a disabled provider for import '{name}' at {}",
                                    pending.instance.path.join("/")
                                )),
                                self.diag_node(instance),
                                self.provider_node(first_disabled),
                            ));
                        }
                        return Err(PlanDiagnostic::node(
                            Error::Contract(format!(
                                "import cardinality is not satisfied: {name} at {}",
                                pending.instance.path.join("/")
                            )),
                            self.diag_node(instance),
                        ));
                    }
                    // Narrow the forwarded contract surface to this import's own declaration
                    // so downstream Target::Import / Forward edges cannot re-widen beyond it.
                    let narrowed = Arc::new(import.contract.clone());
                    for entry in &mut bindings {
                        entry.effective = narrowed.clone();
                        entry.source = Some(instance.clone());
                    }
                }
                Resolving::Export(_, _) => match &pending.exports[name] {
                    PendingExport::Actual(declaration) => bindings.push(ResolvedBinding {
                        binding: Binding {
                            provider: Provider::Local {
                                instance: instance.clone(),
                                export: name.clone(),
                            },
                            declaration: declaration.clone(),
                        },
                        effective: Arc::new(declaration.contract.clone()),
                        source: Some(instance.clone()),
                        via: Vec::new(),
                    }),
                    PendingExport::Forward(_) => {
                        if let Some(first_disabled) = disabled.first() {
                            return Err(PlanDiagnostic::edge(
                                Error::Composition(format!(
                                    "binding selects a disabled provider for export '{name}' at {}",
                                    pending.instance.path.join("/")
                                )),
                                self.diag_node(instance),
                                self.provider_node(first_disabled),
                            ));
                        }
                        if bindings.len() != 1 {
                            return Err(PlanDiagnostic::node(
                                Error::Composition(
                                    "structural export must forward exactly one capability".into(),
                                ),
                                self.diag_node(instance),
                            ));
                        }
                        for entry in &mut bindings {
                            if !entry.via.contains(instance) {
                                entry.via.push(instance.clone());
                            }
                        }
                    }
                },
            }
            active.remove(&key);
            active_stack.pop();
            resolved.insert(key, Resolved { bindings, disabled });
        }
        Ok(resolved[&root]
            .bindings
            .iter()
            .map(|entry| (entry.binding.clone(), entry.effective.clone()))
            .collect())
    }

    fn target_key(
        &self,
        target: &Target,
        namespace: &[String],
        import_owner: Option<&InstanceId>,
    ) -> Result<Option<Resolving>, Error> {
        match target {
            Target::Instance { path, export } => {
                let mut absolute = namespace.to_vec();
                absolute.extend(path.iter().cloned());
                let instance = self.aliases.get(&absolute).ok_or_else(|| {
                    Error::Composition(format!("missing provider instance: {absolute:?}"))
                })?;
                Ok(Some(Resolving::Export(instance.clone(), export.clone())))
            }
            Target::Import { name } => {
                let owner = import_owner.ok_or_else(|| {
                    Error::Composition("root input cannot refer to an enclosing import".into())
                })?;
                Ok(Some(Resolving::Import(owner.clone(), name.clone())))
            }
            Target::Remote { .. } => Ok(None),
        }
    }

    fn target_result(
        &self,
        target: &Target,
        namespace: &[String],
        import_owner: Option<&InstanceId>,
        resolved: &BTreeMap<Resolving, Resolved>,
    ) -> Result<Resolved, Error> {
        if let Some(key) = self.target_key(target, namespace, import_owner)? {
            let mut result = resolved[&key].clone();
            if matches!(target, Target::Import { .. })
                && let Some(owner) = import_owner
            {
                for entry in &mut result.bindings {
                    if !entry.via.contains(owner) {
                        entry.via.push(owner.clone());
                    }
                }
            }
            return Ok(result);
        }
        let Target::Remote {
            deployment,
            instance,
            export,
        } = target
        else {
            unreachable!()
        };
        let capability = RemoteCapability {
            deployment: deployment.clone(),
            instance: instance.clone(),
            export: export.clone(),
        };
        let declaration = self.remote.get(&capability).ok_or_else(|| {
            Error::Composition("remote capability has no observed declaration".into())
        })?;
        declaration.contract.validate()?;
        if declaration.contract.transport != Transport::Remote {
            return Err(Error::Contract(
                "local capability cannot cross deployments".into(),
            ));
        }
        Ok(Resolved {
            bindings: vec![ResolvedBinding {
                binding: Binding {
                    provider: Provider::Remote { capability },
                    declaration: declaration.clone(),
                },
                effective: Arc::new(declaration.contract.clone()),
                source: None,
                via: Vec::new(),
            }],
            disabled: Vec::new(),
        })
    }
}

fn binding_uses_instance(entry: &ResolvedBinding, target: &InstanceId) -> bool {
    matches!(&entry.binding.provider, Provider::Local { instance, .. } if instance == target)
        || entry.via.contains(target)
}

fn consumer_can_omit(
    instances: &BTreeMap<InstanceId, Instance>,
    nodes: &BTreeMap<InstanceId, Pending<'_>>,
    resolved: &BTreeMap<Resolving, Resolved>,
    consumer_id: &InstanceId,
    target: &InstanceId,
) -> bool {
    let consumer = &instances[consumer_id];
    let imports = nodes[consumer_id].imports;
    consumer.bindings.keys().all(|import_name| {
        let Some(entry_set) =
            resolved.get(&Resolving::Import(consumer_id.clone(), import_name.clone()))
        else {
            return true;
        };
        let mut touches_target = false;
        let mut remaining_count = 0usize;
        let mut remaining_guaranteed = 0usize;
        for entry in &entry_set.bindings {
            if binding_uses_instance(entry, target) {
                touches_target = true;
            } else {
                remaining_count += 1;
                if entry.binding.declaration.availability == Availability::Required {
                    remaining_guaranteed += 1;
                }
            }
        }
        !touches_target
            || imports[import_name]
                .cardinality
                .accepts(remaining_count, remaining_guaranteed)
    })
}

fn validate_dependencies(
    instances: &BTreeMap<InstanceId, Instance>,
    nodes: &BTreeMap<InstanceId, Pending<'_>>,
    resolved: &BTreeMap<Resolving, Resolved>,
) -> Result<(), Box<PlanDiagnostic>> {
    let mut done = BTreeSet::new();
    for root in instances.keys() {
        let mut active = BTreeSet::new();
        let mut stack = Vec::new();
        let mut tasks = vec![(root, false)];
        while let Some((id, finishing)) = tasks.pop() {
            if finishing {
                active.remove(id);
                stack.pop();
                done.insert(id);
                continue;
            }
            if done.contains(id) {
                continue;
            }
            if !active.insert(id) {
                let pos = stack.iter().position(|&node| node == id).unwrap_or(0);
                let ring = &stack[pos..];
                let mut candidates: Vec<(&InstanceId, &InstanceId)> = Vec::new();
                for (idx, &node_id) in ring.iter().enumerate() {
                    let pred = ring[(idx + ring.len() - 1) % ring.len()];
                    candidates.push((pred, node_id));
                    for import_name in instances[pred].bindings.keys() {
                        if let Some(entry_set) =
                            resolved.get(&Resolving::Import(pred.clone(), import_name.clone()))
                        {
                            for entry in &entry_set.bindings {
                                if matches!(&entry.binding.provider, Provider::Local { instance, .. } if instance == node_id)
                                {
                                    for hop in &entry.via {
                                        if hop != pred && hop != node_id {
                                            candidates.push((pred, hop));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                let mut ranked: Vec<_> = candidates
                    .into_iter()
                    .map(|(pred, node_id)| {
                        let pred_omittable =
                            consumer_can_omit(instances, nodes, resolved, pred, node_id);
                        let all_omittable = instances
                            .keys()
                            .filter(|cid| !instances[*cid].disabled)
                            .all(|cid| consumer_can_omit(instances, nodes, resolved, cid, node_id));
                        let inst = &instances[node_id];
                        (
                            !all_omittable,
                            !pred_omittable,
                            DiagnosticNode {
                                path: inst.path.clone(),
                                package: Some(inst.package.clone()),
                            },
                        )
                    })
                    .collect();
                ranked.sort_by(|a, b| (a.0, a.1, &a.2.path).cmp(&(b.0, b.1, &b.2.path)));
                let cycle = ranked.into_iter().map(|(_, _, node)| node).collect();
                return Err(PlanDiagnostic::cycle(
                    Error::Composition("cyclic capability dependency".into()),
                    cycle,
                ));
            }
            stack.push(id);
            tasks.push((id, true));
            for binding in instances[id].bindings.values().flatten() {
                if let Provider::Local { instance, .. } = &binding.provider {
                    tasks.push((instance, false));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
