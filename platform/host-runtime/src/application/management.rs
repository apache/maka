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

//! Explicitly composed management of a fixed deployment in the original Root.
use super::*;
use maka_event_log::root_store::RootStore;
use maka_event_log::{StoreError, applications::PreparedApplication};
use maka_plugin_core::contract::binary_resource_type;
use maka_plugin_core::deployment::management::{
    DeploymentDocument, DeploymentDocumentChunk, DeploymentDocumentRead, DeploymentInstances,
    DeploymentRead, DeploymentReplace, InstalledRoomSpacePackage, InstalledRoomSpaces,
    InstanceSetEnabled, ManagedInstance, ManagedInstancesPage, ManagementRejection,
    ManagementResult, PackageBundleExport, PackageBundleRead, PackageEntries, PackageInstall,
    PackageInstalled, RoomSpacesRead, deployment_manager_contract,
};
use serde::Deserialize;

mod authoring;
mod download;
pub use download::download_bundle;
mod composition;
mod settings;

mod ui;

pub const DEPLOYMENT_MANAGER: &str = "maka.application.management";

/// Trusted launcher handle. Every operation uses the original Root and deployment.
#[derive(Clone)]
pub struct ManagementTarget(Manager);
impl ManagementTarget {
    pub async fn from_source(store: Arc<RootStore>, source: DeploymentRef) -> Result<Self> {
        store
            .read_application_metadata_at(&source)
            .await
            .map_err(|error| error.to_string())?
            .ok_or("managed source not found")?;
        Ok(Self(Manager {
            source,
            store,
            writes: Arc::new(tokio::sync::Mutex::new(())),
            read_cache: Arc::new(ReadCache::default()),
        }))
    }
}

pub(super) struct ReadSnapshot {
    pub(super) source: DeploymentRef,
    pub(super) plan: maka_plugin_core::plan::Plan,
    ui_catalog: tokio::sync::OnceCell<Value>,
    presentations: BTreeMap<PackageRef, maka_plugin_core::package::PackagePresentation>,
    versions: BTreeMap<PackageRef, String>,
    removable_roots: std::collections::BTreeSet<String>,
}
impl ReadSnapshot {
    pub(super) fn presentation(
        &self,
        package: &PackageRef,
    ) -> maka_plugin_core::package::PackagePresentation {
        self.presentations.get(package).cloned().unwrap_or_default()
    }
    pub(super) fn version(&self, package: &PackageRef) -> Option<String> {
        self.versions.get(package).cloned()
    }
    pub(super) fn is_removable(&self, path: &[String]) -> bool {
        path.len() == 1 && self.removable_roots.contains(&path[0])
    }
}

#[derive(Default)]
struct ReadCache {
    slot: std::sync::Mutex<Option<Arc<ReadSnapshot>>>,
    loads: tokio::sync::Mutex<()>,
}
impl ReadCache {
    fn get(&self, source: &DeploymentRef) -> Option<Arc<ReadSnapshot>> {
        self.slot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|entry| &entry.source == source)
            .cloned()
    }
    fn store(&self, entry: Arc<ReadSnapshot>) {
        *self.slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(entry);
    }
    fn evict(&self, source: &DeploymentRef) {
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|entry| &entry.source == source) {
            *slot = None;
        }
    }
}

#[derive(Clone)]
struct Manager {
    source: DeploymentRef,
    store: Arc<RootStore>,
    writes: Arc<tokio::sync::Mutex<()>>,
    read_cache: Arc<ReadCache>,
}
impl Manager {
    async fn metadata(
        &self,
    ) -> Result<maka_plugin_core::deployment::management::ManagedDeployment> {
        self.store
            .read_application_metadata(self.source.deployment)
            .await
            .map_err(|error| error.to_string())?
            .ok_or("managed deployment not found".into())
    }
    pub(super) async fn read_snapshot(&self, source: &DeploymentRef) -> Result<Arc<ReadSnapshot>> {
        if source.state_domain != self.source.state_domain
            || source.deployment != self.source.deployment
        {
            return Err("foreign managed deployment source".into());
        }
        // Committed revisions are immutable while retained, but superseded
        // revisions can be deleted from SQLite; verify retention on cache hits
        // without holding any lock across SQLite I/O.
        if let Some(entry) = self.read_cache.get(source) {
            if self
                .store
                .read_application_metadata_at(source)
                .await
                .map_err(|e| e.to_string())?
                .is_some()
            {
                return Ok(entry);
            }
            self.read_cache.evict(source);
            return Err("managed source not found".into());
        }
        let _load = self.read_cache.loads.lock().await;
        if let Some(entry) = self.read_cache.get(source) {
            return Ok(entry);
        }
        let loaded = self
            .store
            .load_application_at(source)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("managed source not found")?;
        let presentations = loaded
            .packages()
            .iter()
            .map(|package| (package.application_ref(), package.manifest().presentation()))
            .collect();
        let versions = loaded
            .packages()
            .iter()
            .filter_map(|package| {
                package
                    .manifest()
                    .version
                    .clone()
                    .map(|version| (package.application_ref(), version))
            })
            .collect();
        let (loaded_source, _, plan, _) = loaded.into_parts();
        let removable_roots = if loaded_source.input.base.is_some() {
            loaded_source.input.instances.keys().cloned().collect()
        } else {
            std::collections::BTreeSet::new()
        };
        let entry = Arc::new(ReadSnapshot {
            source: source.clone(),
            plan,
            ui_catalog: tokio::sync::OnceCell::new(),
            presentations,
            versions,
            removable_roots,
        });
        self.read_cache.store(Arc::clone(&entry));
        Ok(entry)
    }
    async fn instances(&self, input: Value) -> Result<Value> {
        let request: DeploymentInstances =
            serde_json::from_value(input).map_err(|e| e.to_string())?;
        let (source, after) = match request {
            DeploymentInstances::Start {} => (self.metadata().await?.source.reference, None),
            DeploymentInstances::Continue { source, after } => (source, after),
        };
        let snapshot = self.read_snapshot(&source).await?;
        let plan = &snapshot.plan;
        if after
            .as_ref()
            .is_some_and(|after| !plan.instances().contains_key(after))
        {
            return Err("managed instance cursor not found".into());
        }
        let mut remaining = plan.instances().values().filter(|instance| {
            after
                .as_ref()
                .is_none_or(|after| &instance.identity > after)
        });
        let instances: Vec<_> = remaining
            .by_ref()
            .take(8)
            .map(|instance| ManagedInstance {
                instance: instance.identity.clone(),
                path: instance.path.clone(),
                package: instance.package.clone(),
                version: snapshot.version(&instance.package),
                presentation: snapshot.presentation(&instance.package),
                use_package: instance.use_package.clone(),
                structural: instance.entry.is_none(),
                disabled: instance.disabled,
                parent_disabled: instance
                    .parent
                    .as_ref()
                    .is_some_and(|parent| plan.instances()[parent].disabled),
                removable: snapshot.is_removable(&instance.path),
                desktop_capabilities: instance
                    .ui_entry()
                    .map(|entry| entry.desktop_capabilities.clone())
                    .unwrap_or_default(),
                contributions: instance
                    .ui_entry()
                    .map(|entry| entry.contributions.clone())
                    .unwrap_or_default(),
            })
            .collect();
        let next = remaining.next().map(|_| {
            instances
                .last()
                .expect("full managed page")
                .instance
                .clone()
        });
        serde_json::to_value(ManagedInstancesPage {
            source,
            instances,
            next,
        })
        .map_err(|e| e.to_string())
    }
    async fn read_document(&self, input: Value) -> Result<Value> {
        let request: DeploymentDocumentRead =
            serde_json::from_value(input).map_err(|e| e.to_string())?;
        if request.source.state_domain != self.source.state_domain
            || request.source.deployment != self.source.deployment
        {
            return Err("foreign managed deployment source".into());
        }
        let metadata = self
            .store
            .read_application_metadata_at(&request.source)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("managed source not found")?;
        let text = document_text(DeploymentDocument {
            input: metadata.source.input,
            remote_exports: metadata.source.remote_exports,
            packages: metadata.packages,
        })?;
        if request.offset > text.len() || !text.is_char_boundary(request.offset) {
            return Err("invalid document byte offset".into());
        }
        let mut end = text
            .len()
            .min(request.offset.saturating_add(RESOURCE_CHUNK_LIMIT));
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        serde_json::to_value(DeploymentDocumentChunk {
            source: request.source,
            offset: request.offset,
            total_bytes: text.len(),
            text: text[request.offset..end].into(),
            next: (end < text.len()).then_some(end),
        })
        .map_err(|e| e.to_string())
    }
    async fn set_enabled(&self, input: Value) -> Result<Value> {
        let request: InstanceSetEnabled =
            serde_json::from_value(input).map_err(|e| e.to_string())?;
        let _write = self.writes.lock().await;
        let metadata = self.metadata().await?;
        if request.expected_revision != metadata.source.reference.revision {
            return conflict(metadata.source.reference.revision);
        }
        let loaded = self
            .store
            .load_application_at(&metadata.source.reference)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("managed source not found")?;
        let (mut source, packages, plan, _) = loaded.into_parts();
        let mut targets = Vec::with_capacity(1 + request.related.len());
        targets.push(&request.instance);
        for id in &request.related {
            if !targets.contains(&id) {
                targets.push(id);
            }
        }
        for target in &targets {
            let Some(instance) = plan.instances().get(*target) else {
                return rejected(ManagementRejection::InstanceUnavailable);
            };
            if request.enabled
                && instance.parent.as_ref().is_some_and(|parent| {
                    plan.instances()[parent].disabled && !targets.contains(&parent)
                })
            {
                return rejected(ManagementRejection::ParentDisabled);
            }
        }
        for target in targets {
            let instance = &plan.instances()[target];
            if instance.path.len() == 1 && source.input.instances.contains_key(&instance.path[0]) {
                source
                    .input
                    .instances
                    .get_mut(&instance.path[0])
                    .unwrap()
                    .disabled = !request.enabled;
            } else {
                source
                    .input
                    .override_mut(&instance.path)
                    .map_err(|error| error.to_string())?
                    .disabled = Some(!request.enabled);
            }
        }
        // Effective disabled may come from an ancestor. Persist the user's own
        // explicit intent even when that effective projection already matches.
        self.commit(
            request.expected_revision,
            source.input,
            source.remote_exports,
            packages,
            |source| source,
        )
        .await
    }
    async fn install(&self, input: Value, context: Context) -> Result<Value> {
        let request: PackageInstall =
            serde_json::from_value(input).map_err(|error| error.to_string())?;
        let _write = self.writes.lock().await;
        let metadata = self.metadata().await?;
        if request.expected_revision != metadata.source.reference.revision {
            return conflict(metadata.source.reference.revision);
        }
        let resource = context
            .attachments()
            .get("package")
            .ok_or("package bundle required")?
            .clone();
        let mut ticket = context
            .scope()
            .resources
            .reserve()
            .map_err(|error| error.to_string())?;
        ticket.start();
        let parsed = tokio::task::spawn_blocking(move || {
            let parsed = read_bundle(&resource);
            drop(resource);
            ticket.complete(Ok(()));
            parsed
        })
        .await
        .map_err(|error| format!("package validation worker failed: {error}"))?;
        let package = match parsed {
            Ok(package) => package,
            Err(_) => return rejected(ManagementRejection::InvalidBundle),
        };
        self.install_package(request.expected_revision, package, metadata)
            .await
    }
    async fn room_spaces(&self, input: Value) -> Result<Value> {
        serde_json::from_value::<RoomSpacesRead>(input).map_err(|error| error.to_string())?;
        let metadata = self.metadata().await?;
        let loaded = self
            .store
            .load_application_at(&metadata.source.reference)
            .await
            .map_err(|error| error.to_string())?
            .ok_or("managed source not found")?;
        let mut packages: Vec<_> = loaded
            .packages()
            .iter()
            .filter(|package| !package.manifest().room_spaces.is_empty())
            .map(|package| {
                let manifest = package.manifest();
                InstalledRoomSpacePackage {
                    package: package.application_ref(),
                    version: manifest.version.clone(),
                    presentation: manifest.presentation(),
                    spaces: manifest.room_spaces.iter().map(Into::into).collect(),
                }
            })
            .collect();
        // Loaded packages are grouped by ID but ordered by digest, not installation.
        for builds in packages.chunk_by_mut(|a, b| a.package.id == b.package.id) {
            if builds.len() == 1 {
                continue;
            }
            let order = self
                .store
                .application_package_install_order_at(
                    &metadata.source.reference,
                    &builds[0].package.id,
                )
                .await
                .map_err(|error| error.to_string())?;
            if order.is_empty() {
                return Err("managed source not found".into());
            }
            let rank: BTreeMap<_, _> = order
                .into_iter()
                .enumerate()
                .map(|(i, pkg)| (pkg, i))
                .collect();
            builds.sort_by_key(|build| rank[&build.package]);
        }
        serde_json::to_value(InstalledRoomSpaces {
            source: metadata.source.reference,
            packages,
        })
        .map_err(|error| error.to_string())
    }
    async fn install_package(
        &self,
        expected_revision: u64,
        package: Package,
        metadata: maka_plugin_core::deployment::management::ManagedDeployment,
    ) -> Result<Value> {
        let reference = package.application_ref();
        let loaded = self
            .store
            .load_application_at(&metadata.source.reference)
            .await
            .map_err(|error| error.to_string())?
            .ok_or("managed source not found")?;
        let room_spaces: Vec<maka_plugin_core::package::RoomSpaceSummary> = package
            .manifest()
            .room_spaces
            .iter()
            .map(Into::into)
            .collect();
        let entries = package
            .manifest()
            .application
            .as_ref()
            .map(|decl| {
                let d = decl.declaration();
                PackageEntries {
                    host: d.host.is_some(),
                    hosts: d.hosts.keys().cloned().collect(),
                    ui: d.ui.is_some(),
                    composition: d.composition.is_some(),
                    room_spaces: room_spaces.clone(),
                }
            })
            .unwrap_or_else(|| PackageEntries {
                room_spaces,
                ..Default::default()
            });
        let (source, mut packages, _, _) = loaded.into_parts();
        if !packages
            .iter()
            .any(|old| old.application_ref() == reference)
        {
            packages.push(package);
        }
        self.commit(
            expected_revision,
            source.input,
            source.remote_exports,
            packages,
            move |source| PackageInstalled {
                source,
                package: reference,
                entries,
            },
        )
        .await
    }
    async fn replace(&self, input: Value, context: Context) -> Result<Value> {
        let request: DeploymentReplace =
            serde_json::from_value(input).map_err(|error| error.to_string())?;
        let _write = self.writes.lock().await;
        let metadata = self.metadata().await?;
        if request.expected_revision != metadata.source.reference.revision {
            return conflict(metadata.source.reference.revision);
        }
        let resource = context
            .attachments()
            .get("document")
            .ok_or("source document required")?
            .clone();
        let bundles = context.attachments().get("packages").cloned();
        let mut ticket = context
            .scope()
            .resources
            .reserve()
            .map_err(|e| e.to_string())?;
        ticket.start();
        let parsed = tokio::task::spawn_blocking(move || {
            let parsed = (|| {
                let document = read_document_resource(&resource)
                    .map_err(|error| (ManagementRejection::InvalidDocument, error))?;
                let packages = match &bundles {
                    Some(resource) => read_package_bundles(resource)
                        .map_err(|error| (ManagementRejection::InvalidBundle, error))?,
                    None => Vec::new(),
                };
                Ok((document, packages))
            })();
            drop(resource);
            drop(bundles);
            ticket.complete(Ok(()));
            parsed
        })
        .await
        .map_err(|e| format!("document validation worker failed: {e}"))?;
        let (document, packages) = match parsed {
            Ok(parsed) => parsed,
            Err((reason, error)) => return rejected_diagnostic(reason, error),
        };
        self.replace_document(request.expected_revision, document, metadata, packages)
            .await
    }
    async fn replace_document(
        &self,
        expected_revision: u64,
        document: DeploymentDocument,
        metadata: maka_plugin_core::deployment::management::ManagedDeployment,
        supplied: Vec<Package>,
    ) -> Result<Value> {
        if !document.remote_exports.is_empty() {
            return rejected_diagnostic(
                ManagementRejection::InvalidSource,
                "Host deployments do not use remote observations".into(),
            );
        }
        let desired: BTreeSet<_> = document.packages.iter().cloned().collect();
        if desired.len() != document.packages.len() {
            return rejected_diagnostic(
                ManagementRejection::InvalidDocument,
                "duplicate document package reference".into(),
            );
        }
        let mut added = BTreeMap::new();
        for package in supplied {
            let reference = package.application_ref();
            if !desired.contains(&reference) || added.insert(reference, package).is_some() {
                return rejected_diagnostic(
                    ManagementRejection::InvalidBundle,
                    "supplied packages must be distinct and selected by the document".into(),
                );
            }
        }
        if desired.iter().any(|reference| {
            !metadata.packages.contains(reference) && !added.contains_key(reference)
        }) {
            return rejected(ManagementRejection::PackageUnavailable);
        }
        let loaded = self
            .store
            .load_application_at(&metadata.source.reference)
            .await
            .map_err(|error| error.to_string())?
            .ok_or("managed source not found")?;
        let mut available: BTreeMap<_, _> = loaded
            .packages()
            .iter()
            .map(|package| (package.application_ref(), package.clone()))
            .collect();
        available.extend(added);
        let packages = document
            .packages
            .into_iter()
            .map(|reference| {
                available
                    .get(&reference)
                    .cloned()
                    .ok_or("installed package disappeared".to_string())
            })
            .collect::<Result<Vec<_>>>()?;
        self.commit(
            expected_revision,
            document.input,
            document.remote_exports,
            packages,
            |source| source,
        )
        .await
    }
    async fn export_package(&self, input: Value, context: Context) -> Result<Value> {
        let request: PackageBundleRead =
            serde_json::from_value(input).map_err(|error| error.to_string())?;
        let mut ticket = context
            .scope()
            .resources
            .reserve()
            .map_err(|error| error.to_string())?;
        // The UI exports each plugin's package while it starts. Loading the whole
        // source here would read and hash every installed package per export.
        let package = self
            .package_at(
                &request.source,
                &request.package,
                "package is not installed in this source",
            )
            .await?;
        ticket.start();
        let bytes = tokio::task::spawn_blocking(move || {
            let bytes = package.to_bundle();
            drop(package);
            ticket.complete(Ok(()));
            bytes
        })
        .await
        .map_err(|error| format!("package export worker failed: {error}"))?;
        let text = String::from_utf8(bytes).map_err(|error| error.to_string())?;
        let mut offset = 0;
        while offset < text.len() {
            let mut end = (offset + 16 * 1024).min(text.len());
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            context
                .emit(
                    serde_json::to_value(PackageBundleExport::Chunk {
                        offset,
                        total_bytes: text.len(),
                        text: text[offset..end].into(),
                    })
                    .map_err(|error| error.to_string())?,
                )
                .await?;
            offset = end;
        }
        serde_json::to_value(PackageBundleExport::Complete {}).map_err(|error| error.to_string())
    }
    async fn commit<T: serde::Serialize>(
        &self,
        expected: u64,
        input: Input,
        observations: Vec<maka_plugin_core::deployment::RemoteObservation>,
        packages: Vec<Package>,
        result: impl FnOnce(DeploymentRef) -> T,
    ) -> Result<Value> {
        let prepared = tokio::task::spawn_blocking(move || {
            PreparedApplication::new(input, observations, packages)
        })
        .await
        .map_err(|error| error.to_string())?;
        let prepared = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                return rejected_diagnostic(ManagementRejection::InvalidSource, error.to_string());
            }
        };
        match self
            .store
            .commit_prepared_application(self.source.deployment, expected, prepared)
            .await
        {
            Ok(loaded) => {
                let (source, _, _, _) = loaded.into_parts();
                serde_json::to_value(ManagementResult::Committed {
                    value: result(source.reference),
                })
                .map_err(|error| error.to_string())
            }
            Err(StoreError::RevisionConflict { actual, .. }) => conflict(
                actual
                    .parse()
                    .map_err(|_| "invalid managed revision conflict")?,
            ),
            // SQL and COMMIT uncertainty must never be converted to a known refusal.
            Err(error) => Err(error.to_string()),
        }
    }
}
fn rejected(reason: ManagementRejection) -> Result<Value> {
    serde_json::to_value(ManagementResult::<DeploymentRef>::Rejected {
        reason,
        diagnostic: None,
    })
    .map_err(|error| error.to_string())
}
fn rejected_diagnostic(reason: ManagementRejection, message: String) -> Result<Value> {
    serde_json::to_value(ManagementResult::<DeploymentRef>::Rejected {
        reason,
        diagnostic: Some(message),
    })
    .map_err(|e| e.to_string())
}
fn conflict(current_revision: u64) -> Result<Value> {
    serde_json::to_value(ManagementResult::<DeploymentRef>::Conflict { current_revision })
        .map_err(|error| error.to_string())
}

impl Handler for Manager {
    fn call(
        &self,
        method: String,
        input: Value,
        context: Context,
    ) -> BoxFuture<'static, HandlerResult> {
        let manager = self.clone();
        let result = async move {
            let constrained = !matches!(
                context.scope().sandbox_floor(),
                maka_sandbox::Sandbox::Disabled
            );
            match method.as_str() {
                "configure" | "configureBatch" | "editComposition" | "setEnabled"
                | "install" | "installSource" | "installUrl" | "replaceSource" | "replace"
                | "read" | "readDocument" | "readSettings" if constrained => {
                    Err("IsolationUnavailable: host configuration access cannot enforce the caller's resource floor".into())
                }
                "read" => {
                    serde_json::from_value::<DeploymentRead>(input)
                        .map_err(|error| error.to_string())?;
                    serde_json::to_value(manager.metadata().await?)
                        .map_err(|error| error.to_string())
                }
                "instances" => manager.instances(input).await,
                "readUi" => manager.read_ui(input).await,
                "roomSpaces" => manager.room_spaces(input).await,
                "watch" => manager.watch(input, context).await,
                "readDocument" => manager.read_document(input).await,
                "readSettings" => manager.read_settings(input).await,
                "configure" => manager.configure(input).await,
                "configureBatch" => manager.configure_batch(input).await,
                "bindingCandidates" => manager.binding_candidates(context.scope().sandbox_floor(), input).await,
                "packageSettings" => manager.package_settings(input).await,
                "editComposition" => manager.edit_composition(input).await,
                "setEnabled" => manager.set_enabled(input).await,
                "install" => manager.install(input, context).await,
                "installSource" => manager.install_source(input).await,
                "installUrl" => manager.install_url(input, context).await,
                "readPackage" => manager.read_package(input).await,
                "exportPackage" => manager.export_package(input, context).await,
                "replaceSource" => manager.replace_source(input).await,
                "replace" => manager.replace(input, context).await,
                _ => Err("unknown deployment management method".into()),
            }
        };
        Box::pin(async move {
            let result: std::result::Result<Value, String> = result.await;
            result.map(HandlerValue::Json).map_err(HandlerError::from)
        })
    }
}
impl NativeOwner for Manager {
    fn prepare_retirement(&self) -> Option<Box<dyn crate::application::NativeRetirement>> {
        Some(Box::new(()))
    }
    fn execution_basis(&self) -> Option<Value> {
        Some(serde_json::json!({
            "stateDomain": self.source.state_domain,
            "deployment": self.source.deployment,
        }))
    }
    fn close(&self) -> BoxFuture<'static, Result<()>> {
        // Accepted requests and their blocking/SQL work belong to original
        // Host execution Scopes; no independent activation work is started.
        Box::pin(async { Ok(()) })
    }
}
fn document_text(document: DeploymentDocument) -> Result<String> {
    serde_json::to_string_pretty(&document).map_err(|error| error.to_string())
}
fn read_document_resource(
    resource: &Arc<dyn maka_capabilities::call::ReadResource>,
) -> Result<DeploymentDocument> {
    use maka_capabilities::call::ResourceEncoding;
    if resource.resource_type() != maka_plugin_core::contract::text_resource_type()
        || resource.encoding() != ResourceEncoding::Utf8
        || resource.bytes() == 0
    {
        return Err("source document must be nonempty immutable UTF-8".into());
    }
    let length = resource.bytes();
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length)
        .map_err(|_| "package resource allocation failed")?;
    while bytes.len() < length {
        let offset = bytes.len();
        let mut end = length.min(offset + RESOURCE_CHUNK_LIMIT);
        let mut chunk = resource.read(offset..end);
        // Snapshots reject ranges inside a Unicode scalar. Try at most its
        // three possible trailing byte boundaries, as the original transport does.
        for _ in 0..3 {
            if chunk.is_ok() || end <= offset + 1 {
                break;
            }
            end -= 1;
            chunk = resource.read(offset..end);
        }
        let chunk = chunk?;
        if chunk.len() != end - offset || chunk.is_empty() {
            return Err("document snapshot length changed".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}
fn read_bundle(resource: &Arc<dyn maka_capabilities::call::ReadResource>) -> Result<Package> {
    let bytes = read_binary_resource(resource)?;
    Package::from_bundle(&bytes).map_err(|error| error.to_string())
}
fn read_package_bundles(
    resource: &Arc<dyn maka_capabilities::call::ReadResource>,
) -> Result<Vec<Package>> {
    let bytes = read_binary_resource(resource)?;
    let bundles: Vec<&serde_json::value::RawValue> =
        serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    bundles
        .into_iter()
        .map(|bundle| {
            Package::from_bundle(bundle.get().as_bytes()).map_err(|error| error.to_string())
        })
        .collect()
}
fn read_binary_resource(
    resource: &Arc<dyn maka_capabilities::call::ReadResource>,
) -> Result<Vec<u8>> {
    use maka_capabilities::call::ResourceEncoding;
    let length = resource.bytes();
    if resource.resource_type() != binary_resource_type()
        || resource.encoding() != ResourceEncoding::Bytes
    {
        return Err("invalid immutable package bundle resource".into());
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length)
        .map_err(|_| "package resource allocation failed")?;
    for offset in (0..length).step_by(RESOURCE_CHUNK_LIMIT) {
        let end = offset.saturating_add(RESOURCE_CHUNK_LIMIT).min(length);
        let chunk = resource.read(offset..end)?;
        if chunk.len() != end - offset {
            return Err("package bundle snapshot length changed".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub(super) fn provide(native: &mut NativeRegistry) -> Result<()> {
    provide_manager(native, self::native().implementation, None)
}

/// Makes a fixed target available to an explicitly composed native entry. This
/// does not start an entry, publish a binding, or grant a caller any permission.
pub fn provide_target(
    native: &mut NativeRegistry,
    implementation: String,
    target: ManagementTarget,
) -> Result<()> {
    provide_manager(native, implementation, Some(target))
}

fn provide_manager(
    native: &mut NativeRegistry,
    implementation: String,
    target: Option<ManagementTarget>,
) -> Result<()> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Configuration {}
    // All explicitly composed manager instances in this original Application
    // share one bounded source-materialization lane. CAS remains the SQL authority.
    let writes = Arc::new(tokio::sync::Mutex::new(()));
    native.insert(
        implementation,
        Arc::new(move |context, configuration| {
            let writes = writes.clone();
            let target = target.clone();
            Box::pin(async move {
                let manager = (|| {
                    serde_json::from_value::<Configuration>(configuration)
                        .map_err(|error| error.to_string())?;
                    let persistence = context
                        .persistence()
                        .ok_or("deployment management requires the original persisted Root")?;
                    let manager = match target {
                        Some(target) => {
                            if !Arc::ptr_eq(persistence.store(), &target.0.store) {
                                return Err(
                                    "management target requires the same original Root owner"
                                        .into(),
                                );
                            }
                            target.0
                        }
                        None => Manager {
                            source: persistence.source().clone(),
                            store: persistence.store().clone(),
                            writes,
                            read_cache: Arc::new(ReadCache::default()),
                        },
                    };
                    Ok::<_, String>(Arc::new(manager))
                })();
                match manager {
                    Ok(manager) => NativeActivation {
                        exports: Ok(BTreeMap::from([(
                            "Management".into(),
                            Published {
                                contract: deployment_manager_contract(),
                                value: manager.clone() as Arc<dyn Handler>,
                            },
                        )])),
                        owner: manager,
                    },
                    Err(error) => NativeActivation {
                        exports: Err(error),
                        owner: Arc::new(Uninitialized),
                    },
                }
            })
        }),
    )
}

struct Uninitialized;
impl NativeOwner for Uninitialized {
    fn prepare_retirement(&self) -> Option<Box<dyn crate::application::NativeRetirement>> {
        Some(Box::new(()))
    }
    fn close(&self) -> BoxFuture<'static, Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

pub fn native() -> maka_plugin_core::package::NativeDefinition {
    maka_plugin_core::package::NativeDefinition::new(
        DEPLOYMENT_MANAGER,
        serde_json::json!({"type":"object","properties":{},"required":[],"additionalProperties":false}),
        [(
            "Management",
            maka_plugin_core::deployment::management::deployment_manager_contract(),
        )],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_event_log::{
        ROOT_MIGRATIONS,
        root::{RootNamespaces, RootOwner, private_directory},
    };
    use maka_packages::Package;
    use serde_json::json;

    #[tokio::test]
    async fn released_revision_is_rejected_after_prior_reads() {
        let temp = tempfile::tempdir().unwrap();
        let root_path = temp.path().join("root");
        let ownership = temp.path().join("ownership");
        let control = temp.path().join("control");
        private_directory(&ownership).unwrap();
        private_directory(&control).unwrap();
        let namespaces = RootNamespaces { ownership, control };
        maka_event_log::root::initialize(&root_path, &namespaces).unwrap();
        let owner = RootOwner::open(&root_path, &namespaces).unwrap();
        let store = Arc::new(
            RootStore::open(Arc::new(owner), ROOT_MIGRATIONS)
                .await
                .unwrap(),
        );
        let package = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": "test.cache.pkg",
                "application": {
                    "host": {
                        "implementation": { "kind": "native", "implementation": DEPLOYMENT_MANAGER },
                        "configuration": { "type": "object" },
                        "exports": {
                            "Management": {
                                "contract": deployment_manager_contract(),
                                "availability": "required"
                            }
                        }
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap();
        let ui_package = Package::new(BTreeMap::from([
            (
                "maka.extension.json".into(),
                serde_json::to_vec(&json!({
                    "schemaVersion": 1,
                    "id": "test.cache.ui",
                    "application": { "ui": {
                        "module": "ui.js",
                        "configuration": { "type": "object" },
                        "imports": {},
                        "contributions": {}
                    }}
                }))
                .unwrap(),
            ),
            ("ui.js".into(), b"export default {};".to_vec()),
        ]))
        .unwrap();
        let deployment = uuid::Uuid::new_v4();
        let key = uuid::Uuid::new_v4();
        let input = serde_json::from_value(json!({
            "instances": {
                "management": {
                    "key": key,
                    "package": { "source": "pinned", "package": package.application_ref() },
                    "usePackage": "host"
                },
                "panel": {
                    "key": uuid::Uuid::new_v4(),
                    "package": { "source": "pinned", "package": ui_package.application_ref() },
                    "usePackage": "ui"
                }
            }
        }))
        .unwrap();
        let rev1 = store
            .commit_application(
                deployment,
                0,
                input,
                Vec::new(),
                vec![package.clone(), ui_package],
            )
            .await
            .unwrap();
        let manager = ManagementTarget::from_source(store.clone(), rev1.clone())
            .await
            .unwrap()
            .0;

        let page = manager.instances(json!({ "kind": "start" })).await.unwrap();
        let instance_id = page["instances"]
            .as_array()
            .unwrap()
            .iter()
            .find(|instance| instance["path"] == json!(["management"]))
            .unwrap()["instance"]
            .clone();
        assert!(!instance_id.is_null());
        let ui = manager.read_ui(json!({ "source": rev1 })).await.unwrap();
        assert_eq!(ui["source"], json!(rev1));
        assert_eq!(ui["instances"][0]["module"], "ui.js");
        assert_eq!(manager.read_ui(json!({})).await.unwrap(), ui);
        let settings = manager
            .read_settings(json!({
                "source": rev1,
                "instance": instance_id,
                "path": [],
                "after": null,
            }))
            .await
            .unwrap();
        assert_eq!(settings["source"], json!(rev1));

        let input_v2 = serde_json::from_value(json!({
            "instances": {
                "management": {
                    "key": key,
                    "package": { "source": "pinned", "package": package.application_ref() },
                    "usePackage": "host",
                    "disabled": true
                }
            }
        }))
        .unwrap();
        let rev2 = store
            .commit_application(
                deployment,
                rev1.revision,
                input_v2,
                Vec::new(),
                vec![package],
            )
            .await
            .unwrap();
        store
            .release_superseded_application_sources(&rev2)
            .await
            .unwrap();

        for (label, result) in [
            (
                "instances",
                manager
                    .instances(json!({
                        "kind": "continue",
                        "source": rev1,
                        "after": instance_id,
                    }))
                    .await,
            ),
            ("readUi", manager.read_ui(json!({ "source": rev1 })).await),
            (
                "readSettings",
                manager
                    .read_settings(json!({
                        "source": rev1,
                        "instance": instance_id,
                        "path": [],
                        "after": null,
                    }))
                    .await,
            ),
        ] {
            let err = result
                .err()
                .unwrap_or_else(|| panic!("{label} must reject released revision"));
            assert!(
                err.to_string().contains("managed source not found"),
                "{label} returned unexpected error: {err}"
            );
        }

        let rev2_page = manager.instances(json!({ "kind": "start" })).await.unwrap();
        assert_eq!(rev2_page["source"], json!(rev2));
        assert_eq!(rev2_page["instances"][0]["disabled"], json!(true));
        let rev2_ui = manager.read_ui(json!({})).await.unwrap();
        assert_eq!(rev2_ui["source"], json!(rev2));
        assert_eq!(rev2_ui["instances"], json!([]));

        store.drain().await;
    }
}
