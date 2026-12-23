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

//! Explicit Host sources retain their composition while selected package pins advance.
use super::super::{
    Package, baseline, selected,
    update::{Outcome, Scope},
};
use super::{HostError, Input, Preparation, Selection, launch};
use base64::{Engine, engine::general_purpose::STANDARD};
use maka_event_log::applications::{PreparedApplication, launch::Launch};
use maka_event_log::root_store::RootStore;
use maka_plugin_core::{
    composition::{Override, PackageUse},
    package::{PackageRef, PackageSelection},
    plan::{PackageChange, Plan},
};
use std::collections::{BTreeMap, BTreeSet};

pub(in super::super) async fn synchronize(
    store: &RootStore,
    apply: bool,
) -> Result<Outcome, HostError> {
    synchronize_loaded_deployment(store, apply, None).await
}

pub(super) async fn synchronize_loaded_deployment(
    store: &RootStore,
    apply: bool,
    preloaded: Option<&maka_event_log::applications::LoadedDeployment>,
) -> Result<Outcome, HostError> {
    let record = store
        .application_launch()
        .await?
        .ok_or("public Host selection missing")?;
    let reused = preloaded.filter(|loaded| {
        record.pending.is_none() && loaded.source().reference.deployment == record.deployment
    });
    let owned_current = if reused.is_some() {
        None
    } else {
        store.load_application(record.deployment).await?
    };
    let current = reused.or(owned_current.as_ref());
    let base = if let (Some(pending), Some(current)) = (&record.pending, current) {
        let preparation: Preparation = serde_json::from_slice(pending)?;
        let mut reference = current.source().reference.clone();
        reference.revision = preparation.expected_revision.max(1);
        store.load_application_at(&reference).await?
    } else {
        None
    };
    synchronize_loaded(apply.then_some(store), record, current, base).await
}

/// Offline preview reads only the existing control database; no runtime partition opens.
pub(in super::super) async fn preview(
    store: &maka_event_log::EventLog,
) -> Result<Outcome, HostError> {
    let record = store
        .application_launch()
        .await?
        .ok_or("public Host selection missing")?;
    let current = store.load_application(record.deployment).await?;
    let base = if let (Some(pending), Some(current)) = (&record.pending, &current) {
        let preparation: Preparation = serde_json::from_slice(pending)?;
        let mut reference = current.source().reference.clone();
        reference.revision = preparation.expected_revision.max(1);
        store.load_application_at(&reference).await?
    } else {
        None
    };
    synchronize_loaded(None, record, current.as_ref(), base).await
}

async fn synchronize_loaded(
    apply: Option<&RootStore>,
    record: Launch,
    current: Option<&maka_event_log::applications::LoadedDeployment>,
    base: Option<maka_event_log::applications::LoadedDeployment>,
) -> Result<Outcome, HostError> {
    let selection: Selection = serde_json::from_value(record.configuration.clone())?;
    selection.validate()?;
    if let Some(pending) = &record.pending {
        let preparation: Preparation = serde_json::from_slice(pending)?;
        let packages = launch::decode_packages(preparation.packages)?;
        let target = PreparedApplication::new(preparation.input, vec![], packages)?;
        let previous = check_pending(
            current,
            base.as_ref(),
            preparation.expected_revision,
            &target,
        )?;
        let initializing = preparation.expected_revision == 0;
        let mut outcome = Outcome {
            scope: if initializing {
                Scope::Initialization
            } else {
                Scope::SelectedPackages
            },
            changed: true,
            applied: false,
            changes: if initializing {
                Vec::new()
            } else {
                changes(previous.as_ref(), target.input())
            },
        };
        let changes = if initializing {
            let plan = current.map_or(target.plan(), |loaded| loaded.plan());
            super::launch_changes(plan, &record.configuration)?
        } else {
            super::launch_update(
                base.as_ref().ok_or("prepared Host update source missing")?,
                &target,
                &record.configuration,
            )?
            .1
        };
        outcome.changes.extend(changes);
        if let Some(store) = apply {
            // Recover only this frozen operation, even under a newer executable.
            super::prepare_saved(store).await?;
            outcome.applied = true;
        }
        return Ok(outcome);
    }
    let loaded = current.ok_or("public Host source missing")?;
    if !loaded.source().remote_exports.is_empty() {
        return Err("public Host source cannot use remote observations".into());
    }
    let version = super::super::bundle_fingerprint()?;
    if baseline::is_current(&loaded.source().input, loaded.packages(), &version)? {
        return finish_unchanged(apply, &record, loaded).await;
    }
    let (packages, authoring) = tokio::task::spawn_blocking(super::super::load_product).await??;
    synchronize_loaded_packages(apply, record, loaded, packages, &authoring, &version).await
}

/// Read the ordinary management query through the live Host, never its database.
/// Generic Hosts that do not expose product management remain independently owned.
pub(super) fn management_available(
    client: &maka_host_runtime::application::host::Client,
    configuration: &Selection,
    required: &[&str],
) -> bool {
    use maka_plugin_core::contract::{Interface, MethodMode};
    let Ok(description) = client.catalogue().describe("management") else {
        return false;
    };
    let expected = maka_plugin_core::deployment::management::deployment_manager_contract();
    if description.contract.name != expected.name
        || description.contract.version != expected.version
    {
        return false;
    }
    let Interface::Service { methods } = &description.contract.interface else {
        return false;
    };
    let Selection::PublicHost { endpoints, .. } = configuration;
    endpoints.get("management").is_some_and(|endpoint| {
        required.iter().all(|method| {
            endpoint.grant.methods.contains(*method)
                && matches!(methods.get(*method), Some(declaration) if declaration.mode == MethodMode::Query)
        })
    })
}

async fn live_document(
    client: &maka_host_runtime::application::host::Client,
    reference: &maka_plugin_core::deployment::DeploymentRef,
) -> Result<Input, HostError> {
    let mut offset = 0;
    let mut document = String::new();
    loop {
        let page: maka_plugin_core::deployment::management::DeploymentDocumentChunk =
            serde_json::from_value(
                query_management(
                    client,
                    "readDocument",
                    serde_json::json!({
                        "source":reference,"offset":offset,
                    }),
                )
                .await?,
            )?;
        if &page.source != reference || page.offset != offset {
            return Err("product document changed source".into());
        }
        document.push_str(&page.text);
        match page.next {
            Some(next) if next == document.len() && next < page.total_bytes => offset = next,
            None if document.len() == page.total_bytes => break,
            _ => return Err("product document cursor is invalid".into()),
        }
    }
    Ok(
        serde_json::from_str::<maka_plugin_core::deployment::management::DeploymentDocument>(
            &document,
        )?
        .input,
    )
}

#[derive(serde::Deserialize)]
struct LiveBaselineRelease {
    release: String,
}

async fn live_baseline(
    client: &maka_host_runtime::application::host::Client,
    reference: &maka_plugin_core::deployment::DeploymentRef,
    package: &PackageRef,
) -> Result<LiveBaselineRelease, HostError> {
    let mut offset = 0;
    let mut bytes = String::new();
    loop {
        let page: maka_plugin_core::deployment::management::PackageSourceChunk =
            serde_json::from_value(query_management(client, "readPackage", serde_json::json!({
                "source":reference,"package":package,"path":"installation.json","offset":offset,
            })).await?)?;
        bytes.push_str(
            page.text
                .as_deref()
                .ok_or("product baseline metadata unavailable")?,
        );
        match page.next {
            Some(next) if next == bytes.len() && next > offset => offset = next,
            Some(_) => return Err("product baseline cursor did not advance".into()),
            None => break,
        }
    }
    Ok(serde_json::from_str(&bytes)?)
}

pub(crate) async fn live_update_available(
    client: &maka_host_runtime::application::host::Client,
) -> Result<bool, HostError> {
    let publication = client.publication().await?;
    if !management_available(client, &publication.configuration, &["read", "instances"]) {
        // An explicitly narrowed custom publication does not opt into the
        // product updater's inspection queries.
        return Ok(false);
    }
    let metadata: maka_plugin_core::deployment::management::ManagedDeployment =
        serde_json::from_value(query_management(client, "read", serde_json::json!({})).await?)?;
    if metadata.source.reference.state_domain != client.source().state_domain
        || metadata.source.reference.deployment != client.source().deployment
    {
        return Err("Host management read returned another deployment".into());
    }
    let version = super::super::bundle_fingerprint()?;
    if let Some(base) = &metadata.source.input.base
        && base.package.id == baseline::ID
    {
        // Product instances and user pins have different owners. Inspect only
        // the immutable baseline generation inputs, not every user-selected pin.
        if !management_available(client, &publication.configuration, &["readPackage"]) {
            return Ok(false);
        }
        let desired = live_baseline(client, &metadata.source.reference, &base.package).await?;
        if desired.release != version {
            return Ok(true);
        }
        if metadata.source.reference != *client.source()
            && management_available(client, &publication.configuration, &["readDocument"])
        {
            let original = live_document(client, client.source()).await?;
            if let Some(original) = &original.base
                && original.package.id == baseline::ID
            {
                let saved = live_baseline(client, client.source(), &original.package).await?;
                return Ok(saved.release != version);
            }
        }
        return Ok(false);
    }
    let (packages, _) = tokio::task::spawn_blocking(super::super::load_product).await??;
    let replacements = bundled_replacements(&packages)?;

    if pins(&metadata.source.input)
        .values()
        .any(|package| replacement(package, &replacements).is_some())
        || ((metadata.source.input.base.is_some()
            || metadata
                .source
                .input
                .instances
                .values()
                .any(|node| node.use_package == PackageUse::Composition))
            && live_plan_needs_update(client, &metadata.source.reference, &replacements).await?)
    {
        return Ok(true);
    }
    if metadata.source.reference == *client.source() {
        return Ok(false);
    }
    // Management reads the desired head; this incarnation's initial source may
    // still select older bundled pins while asynchronous adoption is pending.
    // A revision change by itself never authorizes a restart.
    live_plan_needs_update(client, client.source(), &replacements).await
}

pub(super) async fn query_management(
    client: &maka_host_runtime::application::host::Client,
    method: &str,
    input: serde_json::Value,
) -> Result<serde_json::Value, HostError> {
    use maka_host_runtime::application::transport::Reply;
    use maka_plugin_core::contract::{Interface, MethodMode};
    let description = client.catalogue().describe("management")?;
    if !matches!(&description.contract.interface, Interface::Service { methods } if matches!(methods.get(method), Some(declaration) if declaration.mode == MethodMode::Query))
    {
        return Err(format!("Host management {method} is not a query").into());
    }
    let mut call = client
        .call("management", method.into(), input, Default::default())
        .await?;
    let result = async {
        call.start().await?;
        match call.receive().await? {
            Reply::Finished { result, cleanup } => {
                cleanup?;
                Ok::<_, HostError>(result?)
            }
            _ => Err(format!("Host management {method} returned an unexpected reply").into()),
        }
    }
    .await;
    let cleanup = call.close().await;
    let value = result?;
    cleanup?;
    Ok(value)
}

async fn live_plan_needs_update(
    client: &maka_host_runtime::application::host::Client,
    source: &maka_plugin_core::deployment::DeploymentRef,
    replacements: &BTreeMap<String, PackageRef>,
) -> Result<bool, HostError> {
    use maka_plugin_core::deployment::management::ManagedInstancesPage;
    let mut after = None;
    loop {
        let page: ManagedInstancesPage = serde_json::from_value(
            query_management(
                client,
                "instances",
                serde_json::json!({"kind": "continue", "source": source, "after": after}),
            )
            .await?,
        )?;
        if page.source != *source
            || page.instances.iter().any(|instance| {
                after
                    .as_ref()
                    .is_some_and(|after| &instance.instance <= after)
            })
        {
            return Err("Host selected instances changed during paging".into());
        }
        if page
            .instances
            .iter()
            .any(|instance| replacement(&instance.package, replacements).is_some())
        {
            return Ok(true);
        }
        match page.next {
            Some(next)
                if page
                    .instances
                    .last()
                    .is_some_and(|last| last.instance == next)
                    && after.as_ref().is_none_or(|after| &next > after) =>
            {
                after = Some(next);
            }
            None => return Ok(false),
            _ => return Err("Host selected instances returned an invalid page".into()),
        }
    }
}

async fn finish_unchanged(
    apply: Option<&RootStore>,
    record: &Launch,
    loaded: &maka_event_log::applications::LoadedDeployment,
) -> Result<Outcome, HostError> {
    let (_, changes) = super::launch_update_unchanged(loaded, &record.configuration)?;
    let changed = !changes.is_empty();
    let mut outcome = Outcome {
        scope: Scope::SelectedPackages,
        changed,
        changes,
        ..Default::default()
    };
    if let Some(store) = apply {
        super::publication::synchronize(store, loaded).await?;
        outcome.applied = outcome.changed;
    }
    Ok(outcome)
}

async fn synchronize_loaded_packages(
    apply: Option<&RootStore>,
    record: Launch,
    loaded: &maka_event_log::applications::LoadedDeployment,
    bundled: BTreeMap<String, Package>,
    source: &str,
    release: &str,
) -> Result<Outcome, HostError> {
    let replacements = bundled_replacements(&bundled)?;
    let mut available = BTreeMap::new();
    for package in loaded.packages().iter().chain(bundled.values()) {
        available.insert(package.application_ref(), package.clone());
    }
    let available: Vec<_> = available.into_values().collect();
    let rebuilt = baseline::rebase(
        &loaded.source().input,
        loaded.packages(),
        &bundled,
        record.deployment,
        source,
        release,
    )
    .await?;
    let mut bundled_ids: BTreeSet<String> = replacements.keys().cloned().collect();
    bundled_ids.insert(baseline::ID.to_owned());
    let mut available = available;
    let (next, isolated) = if let Some((mut input, package)) = rebuilt {
        available.push(package);
        let declarations = declarations_from(&available)?;
        let (_, isolated) =
            isolate_incompatible_third_party(&mut input, &declarations, &bundled_ids, |_| None)?;
        (input, isolated)
    } else if loaded
        .source()
        .input
        .base
        .as_ref()
        .is_some_and(|base| base.package.id == baseline::ID)
    {
        (loaded.source().input.clone(), Vec::new())
    } else {
        updated_source(
            loaded.source().input.clone(),
            &available,
            &replacements,
            &bundled_ids,
        )?
    };
    let mut change_lines = changes(Some(&loaded.source().input), &next);
    for item in &isolated {
        let escaped = item
            .path
            .iter()
            .map(|seg| seg.replace('~', "~0").replace('/', "~1"))
            .collect::<Vec<_>>()
            .join("/");
        change_lines.push(format!(
            "/instances/{escaped}/disabled: false -> true (auto-disabled incompatible third-party plugin {}: {})",
            item.package, item.reason
        ));
    }
    let mut outcome = Outcome {
        scope: Scope::SelectedPackages,
        changed: next != loaded.source().input,
        changes: change_lines,
        ..Default::default()
    };
    if !outcome.changed {
        return finish_unchanged(apply, &record, loaded).await;
    }
    let mut old_required: BTreeSet<_> = loaded
        .plan()
        .instances()
        .values()
        .map(|instance| instance.package.clone())
        .collect();
    if let Some(base) = &loaded.source().input.base {
        old_required.insert(base.package.clone());
    }
    let mut inventory: BTreeMap<_, _> = loaded
        .packages()
        .iter()
        .filter(|package| !old_required.contains(&package.application_ref()))
        .map(|package| (package.application_ref(), package.clone()))
        .collect();
    for package in selected(&next, &[], &available)? {
        inventory.insert(package.application_ref(), package);
    }
    let packages: Vec<_> = inventory.into_values().collect();
    let target = PreparedApplication::new(next, vec![], packages)?;
    let (selection, changes) = super::launch_update(loaded, &target, &record.configuration)?;
    outcome.changes.extend(changes);
    if let Some(store) = apply {
        let previous = &loaded.source().reference;
        let publication = serde_json::from_value(record.configuration)?;
        // Freeze the target for crash recovery, but commit the already checked bytes.
        let revision = previous.revision;
        let (target, pending) = tokio::task::spawn_blocking(move || {
            let preparation = Preparation {
                expected_revision: revision,
                input: target.input().clone(),
                packages: target
                    .packages()
                    .iter()
                    .map(|package| {
                        package
                            .files()
                            .iter()
                            .map(|(path, bytes)| (path.clone(), STANDARD.encode(bytes)))
                            .collect()
                    })
                    .collect(),
            };
            serde_json::to_vec(&preparation).map(|pending| (target, pending))
        })
        .await??;
        store
            .begin_application_restore(record.deployment, pending)
            .await?;
        launch::commit_replacement(store, previous, &publication, target).await?;
        store
            .complete_application_launch(record.deployment, serde_json::to_value(selection)?)
            .await?;
        for item in &isolated {
            eprintln!(
                "maka: auto-disabled incompatible third-party plugin {} ({}): {}",
                item.path.join("/"),
                item.package,
                item.reason
            );
        }
        outcome.applied = true;
    }
    Ok(outcome)
}

fn bundled_replacements(
    bundled: &BTreeMap<String, Package>,
) -> Result<BTreeMap<String, PackageRef>, HostError> {
    let mut replacements = BTreeMap::new();
    for package in bundled.values() {
        let reference = package.application_ref();
        if replacements
            .insert(reference.id.clone(), reference)
            .is_some()
        {
            return Err("current bundle contains duplicate package IDs".into());
        }
    }
    Ok(replacements)
}

fn replacement<'a>(
    package: &PackageRef,
    replacements: &'a BTreeMap<String, PackageRef>,
) -> Option<&'a PackageRef> {
    replacements
        .get(&package.id)
        .filter(|next| *next != package)
}

struct IsolatedPlugin {
    path: Vec<String>,
    package: String,
    reason: String,
}

fn declarations_from(
    available: &[Package],
) -> Result<maka_plugin_core::package::Packages, HostError> {
    maka_packages::application_packages(available).map_err(|e| HostError::from(e.to_string()))
}

fn has_disabled_prefix(overrides: &[Override], path: &[String]) -> bool {
    overrides.iter().any(|patch| {
        patch.disabled == Some(true) && !patch.path.is_empty() && path.starts_with(&patch.path)
    })
}

fn is_disabled_in_input(input: &Input, path: &[String]) -> bool {
    let Some((root, relative)) = path.split_first() else {
        return false;
    };
    if let Some(node) = input.instances.get(root) {
        node.disabled || (!relative.is_empty() && has_disabled_prefix(&node.overrides, relative))
    } else {
        input
            .base
            .as_ref()
            .is_some_and(|base| has_disabled_prefix(&base.overrides, path))
    }
}

fn disable_in_input(input: &mut Input, path: &[String]) -> Result<(), HostError> {
    if path.len() == 1
        && let Some(node) = input.instances.get_mut(&path[0])
    {
        node.disabled = true;
        return Ok(());
    }
    input.override_mut(path)?.disabled = Some(true);
    Ok(())
}

/// Keeps built-in product upgrades and cold start resilient when a genuinely
/// breaking release conflicts with an installed third-party plugin: disables
/// only the offending third-party instance(s) in place at their exact path
/// (preserving healthy siblings, baseline packages, data, configuration, and
/// optional bindings) while still failing closed on any built-in core error.
fn isolate_incompatible_third_party(
    input: &mut Input,
    declarations: &maka_plugin_core::package::Packages,
    bundled_ids: &BTreeSet<String>,
    replace: impl Fn(&PackageRef) -> Option<PackageRef>,
) -> Result<(Vec<PackageChange>, Vec<IsolatedPlugin>), HostError> {
    let mut isolated: Vec<IsolatedPlugin> = Vec::new();
    let mut attempted: BTreeSet<Vec<String>> = BTreeSet::new();
    loop {
        match Plan::prepare_replacing_diagnosed(input, declarations, &Default::default(), &replace)
        {
            Ok((_, changes)) => return Ok((changes, isolated)),
            Err(diag) => {
                let ui_path = diag.ui_path.as_deref();
                let pick = |node: &maka_plugin_core::plan::DiagnosticNode| -> Option<(Vec<String>, String)> {
                    if node.path.is_empty()
                        || attempted.contains(&node.path)
                        || is_disabled_in_input(input, &node.path)
                    {
                        return None;
                    }
                    if ui_path.is_some_and(|ui| ui.starts_with(&node.path)) {
                        return None;
                    }
                    let pkg = node.package.as_ref()?;
                    if bundled_ids.contains(&pkg.id) {
                        return None;
                    }
                    Some((node.path.clone(), format!("{}@{}", pkg.id, pkg.revision)))
                };
                let target = diag
                    .instance
                    .as_ref()
                    .and_then(pick)
                    .or_else(|| diag.provider.as_ref().and_then(pick))
                    .or_else(|| diag.cycle.iter().find_map(pick));
                let Some((path, package)) = target else {
                    if isolated.is_empty() {
                        return Err(diag.error.into());
                    }
                    let causes = isolated
                        .iter()
                        .map(|item| {
                            format!(
                                "{} ({}): {}",
                                item.path.join("/"),
                                item.package,
                                item.reason
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("; ");
                    return Err(format!(
                        "{} (after attempting to isolate incompatible third-party plugin(s): {causes})",
                        diag.error
                    )
                    .into());
                };
                attempted.insert(path.clone());
                disable_in_input(input, &path)?;
                isolated.push(IsolatedPlugin {
                    path,
                    package,
                    reason: diag.error.to_string(),
                });
            }
        }
    }
}

fn updated_source(
    mut input: Input,
    available: &[Package],
    replacements: &BTreeMap<String, PackageRef>,
    bundled_ids: &BTreeSet<String>,
) -> Result<(Input, Vec<IsolatedPlugin>), HostError> {
    super::decisions::source(&mut input, replacements)?;
    let declarations = declarations_from(available)?;
    let (changes, isolated) =
        isolate_incompatible_third_party(&mut input, &declarations, bundled_ids, |package| {
            replacement(package, replacements).cloned()
        })?;
    for PackageChange { path, package } in changes {
        let Some((root, relative)) = path.split_first() else {
            input.base.as_mut().ok_or("root baseline missing")?.package = package;
            continue;
        };
        if !input.instances.contains_key(root) {
            let overrides = &mut input
                .base
                .as_mut()
                .ok_or("inherited root missing")?
                .overrides;
            if let Some(patch) = overrides.iter_mut().find(|patch| patch.path == path) {
                patch.package = Some(package);
            } else {
                overrides.push(Override {
                    path,
                    package: Some(package),
                    ..Override::default()
                });
            }
            continue;
        }
        let node = input
            .instances
            .get_mut(root)
            .ok_or("selected root missing")?;
        if relative.is_empty() {
            node.package = package.into();
        } else if let Some(override_) = node
            .overrides
            .iter_mut()
            .find(|entry| entry.path == relative)
        {
            override_.package = Some(package);
        } else {
            node.overrides.push(Override {
                path: relative.to_vec(),
                package: Some(package),
                ..Default::default()
            });
        }
    }
    // Check the real edited source against unchanged immutable package bytes.
    Plan::prepare(&input, &declarations, &Default::default())?;
    Ok((input, isolated))
}
fn pins(input: &Input) -> BTreeMap<String, &PackageRef> {
    let mut pins = BTreeMap::new();
    for (name, node) in &input.instances {
        let name = name.replace('~', "~0").replace('/', "~1");
        if let PackageSelection::Pinned { package } = &node.package {
            pins.insert(format!("/instances/{name}/package"), package);
        }
        for (index, override_) in node.overrides.iter().enumerate() {
            if let Some(package) = &override_.package {
                pins.insert(
                    format!("/instances/{name}/overrides/{index}/package"),
                    package,
                );
            }
        }
    }
    pins
}
fn changes(previous: Option<&Input>, next: &Input) -> Vec<String> {
    let old_pins = previous.map(pins).unwrap_or_default();
    let mut changes: Vec<_> = pins(next)
        .into_iter()
        .filter_map(|(path, package)| {
            let old = old_pins.get(&path).copied();
            (old != Some(package)).then(|| {
                let old = old.map_or_else(
                    || "(unselected)".into(),
                    |old| format!("{}@{}", old.id, old.revision),
                );
                format!("{path}: {old} -> {}@{}", package.id, package.revision)
            })
        })
        .collect();
    if previous.and_then(|input| input.base.as_ref()) != next.base.as_ref() {
        changes.push("/base: update product baseline and user overrides".into());
    }
    if let Some(previous) = previous {
        for (name, node) in &next.instances {
            if let Some(old) = previous.instances.get(name) {
                let name = name.replace('~', "~0").replace('/', "~1");
                if old.configuration != node.configuration {
                    changes.push(format!(
                        "/instances/{name}/configuration: update source overrides"
                    ));
                }
                if old.bindings != node.bindings {
                    changes.push(format!(
                        "/instances/{name}/bindings: update source overrides"
                    ));
                }
            }
        }
    }
    changes
}

fn check_pending(
    current: Option<&maka_event_log::applications::LoadedDeployment>,
    base: Option<&maka_event_log::applications::LoadedDeployment>,
    expected_revision: u64,
    target: &PreparedApplication,
) -> Result<Option<Input>, HostError> {
    if expected_revision == 0 {
        if current.is_some() {
            let original = base.ok_or("original public Host source missing")?;
            if !matches_target(original, target.input(), target.packages()) {
                return Err(
                    "original product initialization source conflicts with stored revision 1"
                        .into(),
                );
            }
        }
        return Ok(None);
    }
    let current = current.ok_or("public Host source missing")?;
    let revision = current.source().reference.revision;
    if revision != expected_revision
        && !(revision
            == expected_revision
                .checked_add(1)
                .ok_or("public Host revision exhausted")?
            && matches_target(current, target.input(), target.packages()))
    {
        return Err("prepared Host update conflicts with a later source revision".into());
    }
    let previous = base.ok_or("prepared Host update source missing")?;
    Ok(Some(previous.source().input.clone()))
}
fn matches_target(
    loaded: &maka_event_log::applications::LoadedDeployment,
    input: &Input,
    packages: &[Package],
) -> bool {
    let mut actual: Vec<_> = loaded
        .packages()
        .iter()
        .map(Package::application_ref)
        .collect();
    let mut desired: Vec<_> = packages.iter().map(Package::application_ref).collect();
    actual.sort();
    desired.sort();
    actual == desired
        && loaded.source().remote_exports.is_empty()
        && loaded.source().input == *input
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_plugin_core::{
        composition::{Configuration as NodeConfig, Node, Target},
        contract::{
            Availability, Cardinality, Contract, Export, Import, Interface, Method, MethodMode,
            Transport,
        },
    };
    use serde_json::json;
    use uuid::Uuid;

    fn method(input: serde_json::Value, output: serde_json::Value) -> Method {
        Method {
            mode: MethodMode::Query,
            progress: None,
            input: input.into(),
            output: output.into(),
            resources: BTreeMap::new(),
        }
    }

    fn agent_contract(include_catalog: bool, has_system_prompt: bool) -> Contract {
        let mut session_props =
            serde_json::Map::from_iter([("id".into(), json!({ "type": "string" }))]);
        let mut session_req = vec![json!("id")];
        if has_system_prompt {
            session_props.insert("hasSystemPrompt".into(), json!({ "type": "boolean" }));
            session_req.push(json!("hasSystemPrompt"));
        }
        let session_schema = json!({
            "type": "object",
            "properties": session_props,
            "required": session_req,
            "additionalProperties": false
        });
        let empty_obj = json!({ "type": "object", "additionalProperties": false });
        let mut methods = BTreeMap::from([
            (
                "models".into(),
                method(empty_obj.clone(), empty_obj.clone()),
            ),
            (
                "sample".into(),
                method(empty_obj.clone(), empty_obj.clone()),
            ),
        ]);
        if include_catalog {
            methods.insert(
                "catalog".into(),
                method(
                    empty_obj,
                    json!({
                        "type": "object",
                        "properties": {
                            "sessions": { "type": "array", "items": session_schema }
                        },
                        "required": ["sessions"],
                        "additionalProperties": false
                    }),
                ),
            );
        }
        Contract {
            name: "maka.agent.Agent".into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service { methods },
        }
    }

    fn tool_provider_contract(tools_is_array: bool) -> Contract {
        let tools_schema = if tools_is_array {
            json!({ "type": "array", "items": { "type": "string" } })
        } else {
            json!({ "type": "string" })
        };
        Contract {
            name: "maka.agent.ToolProvider".into(),
            version: 1,
            transport: Transport::Local,
            interface: Interface::Service {
                methods: BTreeMap::from([(
                    "listTools".into(),
                    method(
                        json!({ "type": "object", "additionalProperties": false }),
                        json!({
                            "type": "object",
                            "properties": { "tools": tools_schema },
                            "required": ["tools"],
                            "additionalProperties": false
                        }),
                    ),
                )]),
            },
        }
    }

    fn bridge_contract() -> Contract {
        Contract {
            name: "community.Bridge".into(),
            version: 1,
            transport: Transport::Local,
            interface: Interface::Service {
                methods: BTreeMap::from([(
                    "ping".into(),
                    method(
                        json!({ "type": "object", "additionalProperties": false }),
                        json!({ "type": "object", "additionalProperties": false }),
                    ),
                )]),
            },
        }
    }

    fn host_pkg(
        id: &str,
        imports: BTreeMap<String, Import>,
        exports: BTreeMap<String, Export>,
    ) -> Package {
        Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": id,
                "displayName": id,
                "application": {
                    "host": {
                        "implementation": { "kind": "native", "implementation": id },
                        "configuration": { "type": "object" },
                        "imports": imports,
                        "exports": exports
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap()
    }

    fn pinned_node(key: u128, pkg: &Package, bindings: BTreeMap<String, Vec<Target>>) -> Node {
        Node {
            key: Uuid::from_u128(key),
            package: pkg.application_ref().into(),
            use_package: PackageUse::Host,
            configuration: NodeConfig::default(),
            parameters: NodeConfig::default(),
            bindings,
            disabled: false,
            overrides: Vec::new(),
        }
    }

    #[test]
    fn additive_output_field_upgrade_keeps_third_party_plugins_enabled() {
        let old_agent = host_pkg(
            "maka.agent",
            BTreeMap::from([(
                "toolProviders".into(),
                Import {
                    contract: tool_provider_contract(true),
                    cardinality: Cardinality::Many { min: 0, max: 32 },
                },
            )]),
            BTreeMap::from([(
                "agent".into(),
                Export {
                    contract: agent_contract(true, false),
                    availability: Availability::Required,
                },
            )]),
        );
        let new_agent = host_pkg(
            "maka.agent",
            BTreeMap::from([(
                "toolProviders".into(),
                Import {
                    contract: tool_provider_contract(true),
                    cardinality: Cardinality::Many { min: 0, max: 32 },
                },
            )]),
            BTreeMap::from([(
                "agent".into(),
                Export {
                    contract: agent_contract(true, true),
                    availability: Availability::Required,
                },
            )]),
        );
        let bridge = host_pkg(
            "community.open-artifacts.bridge",
            BTreeMap::from([(
                "agent".into(),
                Import {
                    contract: agent_contract(true, false),
                    cardinality: Cardinality::One,
                },
            )]),
            BTreeMap::from([(
                "bridge".into(),
                Export {
                    contract: bridge_contract(),
                    availability: Availability::Required,
                },
            )]),
        );
        let tools = host_pkg(
            "community.open-artifacts.tools",
            BTreeMap::new(),
            BTreeMap::from([(
                "tools".into(),
                Export {
                    contract: tool_provider_contract(true),
                    availability: Availability::Required,
                },
            )]),
        );

        let input = Input {
            base: None,
            instances: BTreeMap::from([
                (
                    "agent".into(),
                    pinned_node(
                        1,
                        &old_agent,
                        BTreeMap::from([(
                            "toolProviders".into(),
                            vec![Target::Instance {
                                path: vec!["open-artifacts-tools".into()],
                                export: "tools".into(),
                            }],
                        )]),
                    ),
                ),
                (
                    "open-artifacts-bridge".into(),
                    pinned_node(
                        2,
                        &bridge,
                        BTreeMap::from([(
                            "agent".into(),
                            vec![Target::Instance {
                                path: vec!["agent".into()],
                                export: "agent".into(),
                            }],
                        )]),
                    ),
                ),
                (
                    "open-artifacts-tools".into(),
                    pinned_node(3, &tools, BTreeMap::new()),
                ),
            ]),
            ui: None,
        };

        let available = vec![old_agent, new_agent.clone(), bridge, tools];
        let replacements = BTreeMap::from([("maka.agent".into(), new_agent.application_ref())]);
        let bundled_ids = BTreeSet::from(["maka.agent".into(), baseline::ID.into()]);
        let (next, isolated) =
            updated_source(input, &available, &replacements, &bundled_ids).unwrap();
        assert!(
            isolated.is_empty(),
            "additive output field must not disable plugins"
        );
        assert!(!next.instances["open-artifacts-bridge"].disabled);
        assert!(!next.instances["open-artifacts-tools"].disabled);
    }

    #[tokio::test]
    async fn breaking_upgrade_isolates_only_incompatible_third_party_plugins_and_commits_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let root_dir = dir.path().join("root");
        std::fs::create_dir(&root_dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&root_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let root = std::sync::Arc::new(
            maka_event_log::root::RootOwner::create(
                &root_dir,
                &maka_event_log::root::RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = RootStore::open(root, maka_event_log::ROOT_MIGRATIONS)
            .await
            .unwrap();

        let old_agent = host_pkg(
            "maka.agent",
            BTreeMap::from([(
                "toolProviders".into(),
                Import {
                    contract: tool_provider_contract(true),
                    cardinality: Cardinality::Many { min: 0, max: 32 },
                },
            )]),
            BTreeMap::from([(
                "agent".into(),
                Export {
                    contract: agent_contract(true, false),
                    availability: Availability::Required,
                },
            )]),
        );
        // Breaking upgrade: removes catalog and expects ToolProvider.listTools.tools as string.
        let new_agent = host_pkg(
            "maka.agent",
            BTreeMap::from([(
                "toolProviders".into(),
                Import {
                    contract: tool_provider_contract(false),
                    cardinality: Cardinality::Many { min: 0, max: 32 },
                },
            )]),
            BTreeMap::from([(
                "agent".into(),
                Export {
                    contract: agent_contract(false, false),
                    availability: Availability::Required,
                },
            )]),
        );
        let broken_bridge = host_pkg(
            "community.broken.bridge",
            BTreeMap::from([(
                "agent".into(),
                Import {
                    contract: agent_contract(true, false),
                    cardinality: Cardinality::One,
                },
            )]),
            BTreeMap::from([(
                "bridge".into(),
                Export {
                    contract: bridge_contract(),
                    availability: Availability::Required,
                },
            )]),
        );
        let broken_ui = host_pkg(
            "community.broken.ui",
            BTreeMap::from([(
                "bridge".into(),
                Import {
                    contract: bridge_contract(),
                    cardinality: Cardinality::One,
                },
            )]),
            BTreeMap::new(),
        );
        let broken_tools = host_pkg(
            "community.broken.tools",
            BTreeMap::new(),
            BTreeMap::from([(
                "tools".into(),
                Export {
                    contract: tool_provider_contract(true),
                    availability: Availability::Required,
                },
            )]),
        );
        // Narrow third-party plugin importing only stable {models, sample} stays active!
        let healthy_narrow = host_pkg(
            "community.healthy.narrow",
            BTreeMap::from([(
                "agent".into(),
                Import {
                    contract: agent_contract(false, false),
                    cardinality: Cardinality::One,
                },
            )]),
            BTreeMap::new(),
        );

        let initial_input = Input {
            base: None,
            instances: BTreeMap::from([
                (
                    "agent".into(),
                    pinned_node(
                        1,
                        &old_agent,
                        BTreeMap::from([(
                            "toolProviders".into(),
                            vec![Target::Instance {
                                path: vec!["broken-tools".into()],
                                export: "tools".into(),
                            }],
                        )]),
                    ),
                ),
                (
                    "broken-bridge".into(),
                    pinned_node(
                        2,
                        &broken_bridge,
                        BTreeMap::from([(
                            "agent".into(),
                            vec![Target::Instance {
                                path: vec!["agent".into()],
                                export: "agent".into(),
                            }],
                        )]),
                    ),
                ),
                (
                    "broken-ui".into(),
                    pinned_node(
                        3,
                        &broken_ui,
                        BTreeMap::from([(
                            "bridge".into(),
                            vec![Target::Instance {
                                path: vec!["broken-bridge".into()],
                                export: "bridge".into(),
                            }],
                        )]),
                    ),
                ),
                (
                    "broken-tools".into(),
                    pinned_node(4, &broken_tools, BTreeMap::new()),
                ),
                (
                    "healthy-narrow".into(),
                    pinned_node(
                        5,
                        &healthy_narrow,
                        BTreeMap::from([(
                            "agent".into(),
                            vec![Target::Instance {
                                path: vec!["agent".into()],
                                export: "agent".into(),
                            }],
                        )]),
                    ),
                ),
            ]),
            ui: None,
        };

        let deployment = Uuid::new_v4();
        let prepared = PreparedApplication::new(
            initial_input,
            vec![],
            vec![
                old_agent.clone(),
                broken_bridge.clone(),
                broken_ui.clone(),
                broken_tools.clone(),
                healthy_narrow.clone(),
            ],
        )
        .unwrap();
        let loaded = store
            .commit_prepared_application(deployment, 0, prepared)
            .await
            .unwrap();
        let launch_cfg = Selection::PublicHost {
            endpoints: BTreeMap::from([(
                "agent".into(),
                maka_host_runtime::application::transport::HostEndpoint {
                    consumer: maka_plugin_core::composition::InstanceId(vec![Uuid::from_u128(5)]),
                    import: "agent".into(),
                    grant: maka_host_runtime::application::transport::Grant {
                        methods: BTreeSet::from(["models".into(), "sample".into()]),
                        recovery: false,
                    },
                },
            )]),
            product_methods: BTreeSet::new(),
        };
        store
            .select_committed_application_launch(
                loaded.source().reference.clone(),
                serde_json::to_value(&launch_cfg).unwrap(),
            )
            .await
            .unwrap();
        let preview_record = store.application_launch().await.unwrap().unwrap();
        let record = store.application_launch().await.unwrap().unwrap();
        let bundled = BTreeMap::from([("agent".into(), new_agent.clone())]);

        // Dry-run preview and live apply produce the exact same isolation changes.
        let preview = synchronize_loaded_packages(
            None,
            preview_record,
            &loaded,
            bundled.clone(),
            "",
            "test-release",
        )
        .await
        .unwrap();
        assert!(preview.changed && !preview.applied);
        assert!(
            preview
                .changes
                .iter()
                .any(|c| c.contains("broken-bridge") && c.contains("catalog")),
            "expected precise bridge diagnostic in preview: {:?}",
            preview.changes
        );
        assert!(
            preview.changes.iter().any(|c| c.contains("broken-ui")),
            "expected cascading ui isolation in preview: {:?}",
            preview.changes
        );
        assert!(
            preview
                .changes
                .iter()
                .any(|c| c.contains("broken-tools") && c.contains("listTools")),
            "expected precise tools diagnostic in preview: {:?}",
            preview.changes
        );

        let applied = synchronize_loaded_packages(
            Some(&store),
            record,
            &loaded,
            bundled.clone(),
            "",
            "test-release",
        )
        .await
        .unwrap();
        assert!(applied.changed && applied.applied);
        assert_eq!(preview.changes, applied.changes);

        // Verify persisted deployment state: built-in upgraded, healthy plugin active,
        // incompatible third-party plugins disabled with wiring & packages preserved.
        let upgraded = store.load_application(deployment).await.unwrap().unwrap();
        let instances = &upgraded.source().input.instances;
        assert!(!instances["agent"].disabled);
        assert!(!instances["healthy-narrow"].disabled);
        assert!(instances["broken-bridge"].disabled);
        assert!(instances["broken-ui"].disabled);
        assert!(instances["broken-tools"].disabled);
        assert_eq!(
            instances["agent"].bindings["toolProviders"].len(),
            1,
            "optional toolProviders wiring must be preserved for future re-enable"
        );
        assert!(
            upgraded
                .packages()
                .iter()
                .any(|p| p.application_ref() == broken_bridge.application_ref()),
            "disabled third-party package bytes must be preserved"
        );

        // Re-running synchronization on the upgraded deployment is a clean no-op.
        let record_after = store.application_launch().await.unwrap().unwrap();
        let rerun = synchronize_loaded_packages(
            Some(&store),
            record_after,
            &upgraded,
            bundled,
            "",
            "test-release",
        )
        .await
        .unwrap();
        assert!(!rerun.changed && !rerun.applied);
    }

    #[test]
    fn builtin_core_incompatibility_still_fails_closed() {
        let old_agent = host_pkg(
            "maka.agent",
            BTreeMap::new(),
            BTreeMap::from([(
                "agent".into(),
                Export {
                    contract: agent_contract(true, false),
                    availability: Availability::Required,
                },
            )]),
        );
        let new_agent = host_pkg(
            "maka.agent",
            BTreeMap::new(),
            BTreeMap::from([(
                "agent".into(),
                Export {
                    contract: agent_contract(false, false),
                    availability: Availability::Required,
                },
            )]),
        );
        let core_consumer = host_pkg(
            "maka.workbench.core",
            BTreeMap::from([(
                "agent".into(),
                Import {
                    contract: agent_contract(true, false),
                    cardinality: Cardinality::One,
                },
            )]),
            BTreeMap::new(),
        );
        let input = Input {
            base: None,
            instances: BTreeMap::from([
                ("agent".into(), pinned_node(1, &old_agent, BTreeMap::new())),
                (
                    "core".into(),
                    pinned_node(
                        2,
                        &core_consumer,
                        BTreeMap::from([(
                            "agent".into(),
                            vec![Target::Instance {
                                path: vec!["agent".into()],
                                export: "agent".into(),
                            }],
                        )]),
                    ),
                ),
            ]),
            ui: None,
        };
        let available = vec![old_agent, new_agent.clone(), core_consumer];
        let replacements = BTreeMap::from([("maka.agent".into(), new_agent.application_ref())]);
        let bundled_ids = BTreeSet::from([
            "maka.agent".into(),
            "maka.workbench.core".into(),
            baseline::ID.into(),
        ]);
        let err = updated_source(input, &available, &replacements, &bundled_ids)
            .err()
            .expect("built-in core mismatch must fail closed")
            .to_string();
        assert!(err.contains("catalog"), "unexpected error: {err}");
    }

    #[test]
    fn baseline_wrapped_deployment_isolates_incompatible_third_party_without_touching_baseline() {
        let new_agent = host_pkg(
            "maka.agent",
            BTreeMap::from([(
                "toolProviders".into(),
                Import {
                    contract: tool_provider_contract(false),
                    cardinality: Cardinality::Many { min: 0, max: 32 },
                },
            )]),
            BTreeMap::from([(
                "agent".into(),
                Export {
                    contract: agent_contract(false, false),
                    availability: Availability::Required,
                },
            )]),
        );
        let baseline_pkg = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": baseline::ID,
                "displayName": "Maka baseline",
                "application": {
                    "composition": {
                        "children": {
                            "agent": {
                                "key": Uuid::from_u128(1),
                                "package": { "source": "pinned", "package": new_agent.application_ref() },
                                "usePackage": "host"
                            }
                        }
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap();
        let broken_bridge = host_pkg(
            "community.broken.bridge",
            BTreeMap::from([(
                "agent".into(),
                Import {
                    contract: agent_contract(true, false),
                    cardinality: Cardinality::One,
                },
            )]),
            BTreeMap::new(),
        );
        let broken_tools = host_pkg(
            "community.broken.tools",
            BTreeMap::new(),
            BTreeMap::from([(
                "tools".into(),
                Export {
                    contract: tool_provider_contract(true),
                    availability: Availability::Required,
                },
            )]),
        );
        let healthy = host_pkg(
            "community.healthy.narrow",
            BTreeMap::from([(
                "agent".into(),
                Import {
                    contract: agent_contract(false, false),
                    cardinality: Cardinality::One,
                },
            )]),
            BTreeMap::new(),
        );

        let mut input = Input {
            base: Some(
                serde_json::from_value(json!({
                    "package": baseline_pkg.application_ref(),
                    "overrides": [{
                        "path": ["agent"],
                        "bindings": {
                            "toolProviders": [{
                                "kind": "instance",
                                "path": ["broken-tools"],
                                "export": "tools"
                            }]
                        }
                    }]
                }))
                .unwrap(),
            ),
            instances: BTreeMap::from([
                (
                    "broken-bridge".into(),
                    pinned_node(
                        2,
                        &broken_bridge,
                        BTreeMap::from([(
                            "agent".into(),
                            vec![Target::Instance {
                                path: vec!["agent".into()],
                                export: "agent".into(),
                            }],
                        )]),
                    ),
                ),
                (
                    "broken-tools".into(),
                    pinned_node(3, &broken_tools, BTreeMap::new()),
                ),
                (
                    "healthy".into(),
                    pinned_node(
                        4,
                        &healthy,
                        BTreeMap::from([(
                            "agent".into(),
                            vec![Target::Instance {
                                path: vec!["agent".into()],
                                export: "agent".into(),
                            }],
                        )]),
                    ),
                ),
            ]),
            ui: None,
        };

        let declarations = declarations_from(&[
            new_agent,
            baseline_pkg,
            broken_bridge,
            broken_tools,
            healthy,
        ])
        .unwrap();
        let bundled_ids = BTreeSet::from(["maka.agent".into(), baseline::ID.into()]);
        let (_, isolated) =
            isolate_incompatible_third_party(&mut input, &declarations, &bundled_ids, |_| None)
                .unwrap();
        assert_eq!(isolated.len(), 2);
        assert!(input.instances["broken-bridge"].disabled);
        assert!(input.instances["broken-tools"].disabled);
        assert!(!input.instances["healthy"].disabled);
        assert!(Plan::prepare(&input, &declarations, &Default::default()).is_ok());
    }

    #[test]
    fn composite_pack_isolates_only_broken_child_preserving_healthy_sibling_and_ui() {
        let new_agent = host_pkg(
            "maka.agent",
            BTreeMap::from([(
                "toolProviders".into(),
                Import {
                    contract: tool_provider_contract(false),
                    cardinality: Cardinality::Many { min: 0, max: 32 },
                },
            )]),
            BTreeMap::new(),
        );
        let broken_tools = host_pkg(
            "community.pack.tools",
            BTreeMap::new(),
            BTreeMap::from([(
                "tools".into(),
                Export {
                    contract: tool_provider_contract(true),
                    availability: Availability::Required,
                },
            )]),
        );
        let healthy_notes = host_pkg("community.pack.notes", BTreeMap::new(), BTreeMap::new());
        let pack_ui = Package::new(BTreeMap::from([
            (
                "maka.extension.json".into(),
                serde_json::to_vec(&json!({
                    "schemaVersion": 1,
                    "id": "community.pack.ui",
                    "displayName": "Pack UI",
                    "application": {
                        "ui": {
                            "module": "ui/index.js",
                            "configuration": { "type": "object" },
                            "imports": {},
                            "contributions": { "main": { "kind": "root" } }
                        }
                    }
                }))
                .unwrap(),
            ),
            ("ui/index.js".into(), b"export default {};".to_vec()),
        ]))
        .unwrap();
        let pack_comp = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": "community.pack",
                "displayName": "Community Pack",
                "application": {
                    "composition": {
                        "children": {
                            "tools": {
                                "key": Uuid::from_u128(10),
                                "package": { "source": "pinned", "package": broken_tools.application_ref() },
                                "usePackage": "host"
                            },
                            "notes": {
                                "key": Uuid::from_u128(11),
                                "package": { "source": "pinned", "package": healthy_notes.application_ref() },
                                "usePackage": "host"
                            },
                            "ui": {
                                "key": Uuid::from_u128(12),
                                "package": { "source": "pinned", "package": pack_ui.application_ref() },
                                "usePackage": "ui"
                            }
                        }
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap();

        let mut input = Input {
            base: None,
            ui: Some(maka_plugin_core::composition::UiTarget {
                path: vec!["pack".into(), "ui".into()],
                id: "main".into(),
            }),
            instances: BTreeMap::from([
                (
                    "agent".into(),
                    pinned_node(
                        1,
                        &new_agent,
                        BTreeMap::from([(
                            "toolProviders".into(),
                            vec![Target::Instance {
                                path: vec!["pack".into(), "tools".into()],
                                export: "tools".into(),
                            }],
                        )]),
                    ),
                ),
                (
                    "pack".into(),
                    Node {
                        key: Uuid::from_u128(2),
                        package: pack_comp.application_ref().into(),
                        use_package: PackageUse::Composition,
                        configuration: NodeConfig::default(),
                        parameters: NodeConfig::default(),
                        bindings: BTreeMap::new(),
                        disabled: false,
                        overrides: Vec::new(),
                    },
                ),
            ]),
        };

        let declarations =
            declarations_from(&[new_agent, broken_tools, healthy_notes, pack_ui, pack_comp])
                .unwrap();
        let bundled_ids = BTreeSet::from(["maka.agent".into(), baseline::ID.into()]);
        let (_, isolated) =
            isolate_incompatible_third_party(&mut input, &declarations, &bundled_ids, |_| None)
                .unwrap();
        assert_eq!(isolated.len(), 1);
        assert_eq!(isolated[0].path, vec!["pack", "tools"]);
        assert!(!input.instances["pack"].disabled);

        let plan = Plan::prepare(&input, &declarations, &Default::default()).unwrap();
        let by_path = |path: &[&str]| {
            plan.instances()
                .values()
                .find(|inst| {
                    inst.path.len() == path.len() && inst.path.iter().zip(path).all(|(a, b)| a == b)
                })
                .expect("instance exists")
        };
        assert!(by_path(&["pack", "tools"]).disabled);
        assert!(!by_path(&["pack", "notes"]).disabled);
        assert!(!by_path(&["pack", "ui"]).disabled);
    }

    #[test]
    fn baseline_overridden_third_party_slot_is_isolated_via_base_override() {
        let new_agent = host_pkg(
            "maka.agent",
            BTreeMap::from([(
                "toolProviders".into(),
                Import {
                    contract: tool_provider_contract(false),
                    cardinality: Cardinality::Many { min: 0, max: 32 },
                },
            )]),
            BTreeMap::new(),
        );
        let default_slot = host_pkg(
            "maka.default.tools",
            BTreeMap::new(),
            BTreeMap::from([(
                "tools".into(),
                Export {
                    contract: tool_provider_contract(false),
                    availability: Availability::Required,
                },
            )]),
        );
        let third_party_tools = host_pkg(
            "community.tools",
            BTreeMap::new(),
            BTreeMap::from([(
                "tools".into(),
                Export {
                    contract: tool_provider_contract(true),
                    availability: Availability::Required,
                },
            )]),
        );
        let baseline_pkg = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": baseline::ID,
                "displayName": "Maka baseline",
                "application": {
                    "composition": {
                        "children": {
                            "agent": {
                                "key": Uuid::from_u128(1),
                                "package": { "source": "pinned", "package": new_agent.application_ref() },
                                "usePackage": "host",
                                "bindings": {
                                    "toolProviders": [{
                                        "kind": "instance",
                                        "path": ["tool-slot"],
                                        "export": "tools"
                                    }]
                                }
                            },
                            "tool-slot": {
                                "key": Uuid::from_u128(2),
                                "package": { "source": "pinned", "package": default_slot.application_ref() },
                                "usePackage": "host"
                            }
                        }
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap();

        let mut input = Input {
            base: Some(
                serde_json::from_value(json!({
                    "package": baseline_pkg.application_ref(),
                    "overrides": [{
                        "path": ["tool-slot"],
                        "package": third_party_tools.application_ref()
                    }]
                }))
                .unwrap(),
            ),
            instances: BTreeMap::new(),
            ui: None,
        };
        let declarations =
            declarations_from(&[new_agent, default_slot, third_party_tools, baseline_pkg]).unwrap();
        let bundled_ids = BTreeSet::from([
            "maka.agent".into(),
            "maka.default.tools".into(),
            baseline::ID.into(),
        ]);
        let (_, isolated) =
            isolate_incompatible_third_party(&mut input, &declarations, &bundled_ids, |_| None)
                .unwrap();
        assert_eq!(isolated.len(), 1);
        assert_eq!(isolated[0].path, vec!["tool-slot"]);
        assert_eq!(
            input.base.as_ref().unwrap().overrides[0].disabled,
            Some(true)
        );
        assert!(Plan::prepare(&input, &declarations, &Default::default()).is_ok());
    }

    #[test]
    fn mixed_dependency_cycle_isolates_third_party_while_pure_core_cycle_fails_closed() {
        let make_node_pkg = |id: &str, import_name: &str, export_name: &str, card: Cardinality| {
            host_pkg(
                id,
                BTreeMap::from([(
                    import_name.into(),
                    Import {
                        contract: bridge_contract(),
                        cardinality: card,
                    },
                )]),
                BTreeMap::from([(
                    export_name.into(),
                    Export {
                        contract: bridge_contract(),
                        availability: Availability::Required,
                    },
                )]),
            )
        };
        let core_a = make_node_pkg("maka.a", "ext", "a", Cardinality::Optional);
        let core_b = make_node_pkg("maka.b", "a", "b", Cardinality::One);
        let third_x = make_node_pkg("community.x", "b", "x", Cardinality::One);
        let declarations =
            declarations_from(&[core_a.clone(), core_b.clone(), third_x.clone()]).unwrap();
        let bundled_ids = BTreeSet::from(["maka.a".into(), "maka.b".into(), baseline::ID.into()]);

        let mut mixed_input = Input {
            base: None,
            ui: None,
            instances: BTreeMap::from([
                (
                    "a".into(),
                    pinned_node(
                        1,
                        &core_a,
                        BTreeMap::from([(
                            "ext".into(),
                            vec![Target::Instance {
                                path: vec!["x".into()],
                                export: "x".into(),
                            }],
                        )]),
                    ),
                ),
                (
                    "x".into(),
                    pinned_node(
                        2,
                        &third_x,
                        BTreeMap::from([(
                            "b".into(),
                            vec![Target::Instance {
                                path: vec!["b".into()],
                                export: "b".into(),
                            }],
                        )]),
                    ),
                ),
                (
                    "b".into(),
                    pinned_node(
                        3,
                        &core_b,
                        BTreeMap::from([(
                            "a".into(),
                            vec![Target::Instance {
                                path: vec!["a".into()],
                                export: "a".into(),
                            }],
                        )]),
                    ),
                ),
            ]),
        };
        let (_, isolated) =
            isolate_incompatible_third_party(&mut mixed_input, &declarations, &bundled_ids, |_| {
                None
            })
            .unwrap();
        assert_eq!(isolated.len(), 1);
        assert_eq!(isolated[0].path, vec!["x"]);
        assert!(mixed_input.instances["x"].disabled);
        assert!(Plan::prepare(&mixed_input, &declarations, &Default::default()).is_ok());

        // Pure built-in cycle must still fail closed.
        let mut pure_input = Input {
            base: None,
            ui: None,
            instances: BTreeMap::from([
                (
                    "a".into(),
                    pinned_node(
                        1,
                        &core_a,
                        BTreeMap::from([(
                            "ext".into(),
                            vec![Target::Instance {
                                path: vec!["b".into()],
                                export: "b".into(),
                            }],
                        )]),
                    ),
                ),
                (
                    "b".into(),
                    pinned_node(
                        3,
                        &core_b,
                        BTreeMap::from([(
                            "a".into(),
                            vec![Target::Instance {
                                path: vec!["a".into()],
                                export: "a".into(),
                            }],
                        )]),
                    ),
                ),
            ]),
        };
        let err =
            isolate_incompatible_third_party(&mut pure_input, &declarations, &bundled_ids, |_| {
                None
            })
            .err()
            .expect("pure built-in cycle must fail closed")
            .to_string();
        assert!(err.contains("cyclic capability dependency"), "{err}");
    }

    #[test]
    fn required_builtin_binding_and_base_ui_fail_closed_preserving_root_cause() {
        let new_agent = host_pkg(
            "maka.agent",
            BTreeMap::from([(
                "requiredTool".into(),
                Import {
                    contract: tool_provider_contract(false),
                    cardinality: Cardinality::One,
                },
            )]),
            BTreeMap::from([(
                "agent".into(),
                Export {
                    contract: agent_contract(false, false),
                    availability: Availability::Required,
                },
            )]),
        );
        let broken_tools = host_pkg(
            "community.broken.tools",
            BTreeMap::new(),
            BTreeMap::from([(
                "tools".into(),
                Export {
                    contract: tool_provider_contract(true),
                    availability: Availability::Required,
                },
            )]),
        );
        let declarations = declarations_from(&[new_agent.clone(), broken_tools.clone()]).unwrap();
        let bundled_ids = BTreeSet::from(["maka.agent".into(), baseline::ID.into()]);
        let mut req_input = Input {
            base: None,
            ui: None,
            instances: BTreeMap::from([
                (
                    "agent".into(),
                    pinned_node(
                        1,
                        &new_agent,
                        BTreeMap::from([(
                            "requiredTool".into(),
                            vec![Target::Instance {
                                path: vec!["broken-tools".into()],
                                export: "tools".into(),
                            }],
                        )]),
                    ),
                ),
                (
                    "broken-tools".into(),
                    pinned_node(2, &broken_tools, BTreeMap::new()),
                ),
            ]),
        };
        let err =
            isolate_incompatible_third_party(&mut req_input, &declarations, &bundled_ids, |_| None)
                .err()
                .expect("built-in Cardinality::One on incompatible third-party must fail closed")
                .to_string();
        assert!(
            err.contains("listTools") && err.contains("disabled provider"),
            "expected fail-closed error preserving contract root cause, got: {err}"
        );

        // Third-party UI selected via base.ui must be protected and return the contract error directly.
        let agent_no_req = host_pkg(
            "maka.agent",
            BTreeMap::new(),
            BTreeMap::from([(
                "agent".into(),
                Export {
                    contract: agent_contract(false, false),
                    availability: Availability::Required,
                },
            )]),
        );
        let third_party_ui = Package::new(BTreeMap::from([
            (
                "maka.extension.json".into(),
                serde_json::to_vec(&json!({
                    "schemaVersion": 1,
                    "id": "community.custom.ui",
                    "displayName": "Custom UI",
                    "application": {
                        "ui": {
                            "module": "ui/index.js",
                            "configuration": { "type": "object" },
                            "imports": {
                                "agent": {
                                    "contract": agent_contract(true, false),
                                    "cardinality": { "kind": "one" }
                                }
                            },
                            "contributions": { "main": { "kind": "root" } }
                        }
                    }
                }))
                .unwrap(),
            ),
            ("ui/index.js".into(), b"export default {};".to_vec()),
        ]))
        .unwrap();
        let baseline_pkg = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": baseline::ID,
                "displayName": "Maka baseline",
                "application": {
                    "composition": {
                        "children": {
                            "agent": {
                                "key": Uuid::from_u128(1),
                                "package": { "source": "pinned", "package": agent_no_req.application_ref() },
                                "usePackage": "host"
                            }
                        }
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap();
        let ui_decls =
            declarations_from(&[agent_no_req, third_party_ui.clone(), baseline_pkg.clone()])
                .unwrap();
        let mut ui_input = Input {
            base: Some(
                serde_json::from_value(json!({
                    "package": baseline_pkg.application_ref(),
                    "ui": { "path": ["custom-ui"], "id": "main" }
                }))
                .unwrap(),
            ),
            instances: BTreeMap::from([(
                "custom-ui".into(),
                Node {
                    key: Uuid::from_u128(9),
                    package: third_party_ui.application_ref().into(),
                    use_package: PackageUse::Ui,
                    configuration: NodeConfig::default(),
                    parameters: NodeConfig::default(),
                    bindings: BTreeMap::from([(
                        "agent".into(),
                        vec![Target::Instance {
                            path: vec!["agent".into()],
                            export: "agent".into(),
                        }],
                    )]),
                    disabled: false,
                    overrides: Vec::new(),
                },
            )]),
            ui: None,
        };
        let ui_err =
            isolate_incompatible_third_party(&mut ui_input, &ui_decls, &bundled_ids, |_| None)
                .err()
                .expect("selected base.ui must not be auto-disabled")
                .to_string();
        assert!(
            ui_err.contains("catalog") && !ui_err.contains("disabled"),
            "expected direct contract error for protected base.ui, got: {ui_err}"
        );
    }

    #[test]
    fn forwarded_contract_narrowing_attributes_and_isolates_third_party_forwarder() {
        let gateway = host_pkg(
            "maka.gateway",
            BTreeMap::from([(
                "agent".into(),
                Import {
                    contract: agent_contract(true, false),
                    cardinality: Cardinality::Optional,
                },
            )]),
            BTreeMap::new(),
        );
        let agent = host_pkg(
            "maka.agent",
            BTreeMap::new(),
            BTreeMap::from([(
                "agent".into(),
                Export {
                    contract: agent_contract(true, false),
                    availability: Availability::Required,
                },
            )]),
        );
        // Third-party structural forwarder narrows agent export away from catalog.
        let forward = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": "community.forward",
                "displayName": "Community Forwarder",
                "application": {
                    "composition": {
                        "imports": {
                            "agent": {
                                "contract": agent_contract(false, false),
                                "cardinality": { "kind": "one" }
                            }
                        },
                        "exports": {
                            "agent": { "kind": "import", "name": "agent" }
                        },
                        "children": {}
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap();

        let mut input = Input {
            base: None,
            ui: None,
            instances: BTreeMap::from([
                (
                    "gateway".into(),
                    pinned_node(
                        1,
                        &gateway,
                        BTreeMap::from([(
                            "agent".into(),
                            vec![Target::Instance {
                                path: vec!["forward".into()],
                                export: "agent".into(),
                            }],
                        )]),
                    ),
                ),
                (
                    "forward".into(),
                    Node {
                        key: Uuid::from_u128(2),
                        package: forward.application_ref().into(),
                        use_package: PackageUse::Composition,
                        configuration: NodeConfig::default(),
                        parameters: NodeConfig::default(),
                        bindings: BTreeMap::from([(
                            "agent".into(),
                            vec![Target::Instance {
                                path: vec!["agent".into()],
                                export: "agent".into(),
                            }],
                        )]),
                        disabled: false,
                        overrides: Vec::new(),
                    },
                ),
                ("agent".into(), pinned_node(3, &agent, BTreeMap::new())),
            ]),
        };

        let declarations = declarations_from(&[gateway, agent, forward]).unwrap();
        let bundled_ids = BTreeSet::from([
            "maka.gateway".into(),
            "maka.agent".into(),
            baseline::ID.into(),
        ]);
        let (_, isolated) =
            isolate_incompatible_third_party(&mut input, &declarations, &bundled_ids, |_| None)
                .unwrap();
        assert_eq!(isolated.len(), 1);
        assert_eq!(isolated[0].path, vec!["forward"]);
        assert!(input.instances["forward"].disabled);
        assert!(!input.instances["gateway"].disabled);
        assert!(!input.instances["agent"].disabled);
        assert!(Plan::prepare(&input, &declarations, &Default::default()).is_ok());
    }

    #[test]
    fn mixed_cycle_prefers_omittable_third_party_edge_over_lexicographically_earlier_required_node()
    {
        let make_node_pkg = |id: &str, import_name: &str, export_name: &str, card: Cardinality| {
            host_pkg(
                id,
                BTreeMap::from([(
                    import_name.into(),
                    Import {
                        contract: bridge_contract(),
                        cardinality: card,
                    },
                )]),
                BTreeMap::from([(
                    export_name.into(),
                    Export {
                        contract: bridge_contract(),
                        availability: Availability::Required,
                    },
                )]),
            )
        };
        // Core C --(One)--> thirdparty a --(Optional)--> thirdparty b --(One)--> Core D --(One)--> Core C
        let core_c = make_node_pkg("maka.c", "dep", "c", Cardinality::One);
        let third_a = make_node_pkg("community.a", "dep", "a", Cardinality::Optional);
        let third_b = make_node_pkg("community.b", "dep", "b", Cardinality::One);
        let core_d = make_node_pkg("maka.d", "dep", "d", Cardinality::One);
        let declarations = declarations_from(&[
            core_c.clone(),
            third_a.clone(),
            third_b.clone(),
            core_d.clone(),
        ])
        .unwrap();
        let bundled_ids = BTreeSet::from(["maka.c".into(), "maka.d".into(), baseline::ID.into()]);

        let mut input = Input {
            base: None,
            ui: None,
            instances: BTreeMap::from([
                (
                    "c".into(),
                    pinned_node(
                        1,
                        &core_c,
                        BTreeMap::from([(
                            "dep".into(),
                            vec![Target::Instance {
                                path: vec!["a".into()],
                                export: "a".into(),
                            }],
                        )]),
                    ),
                ),
                (
                    "a".into(),
                    pinned_node(
                        2,
                        &third_a,
                        BTreeMap::from([(
                            "dep".into(),
                            vec![Target::Instance {
                                path: vec!["b".into()],
                                export: "b".into(),
                            }],
                        )]),
                    ),
                ),
                (
                    "b".into(),
                    pinned_node(
                        3,
                        &third_b,
                        BTreeMap::from([(
                            "dep".into(),
                            vec![Target::Instance {
                                path: vec!["d".into()],
                                export: "d".into(),
                            }],
                        )]),
                    ),
                ),
                (
                    "d".into(),
                    pinned_node(
                        4,
                        &core_d,
                        BTreeMap::from([(
                            "dep".into(),
                            vec![Target::Instance {
                                path: vec!["c".into()],
                                export: "c".into(),
                            }],
                        )]),
                    ),
                ),
            ]),
        };

        let (_, isolated) =
            isolate_incompatible_third_party(&mut input, &declarations, &bundled_ids, |_| None)
                .unwrap();
        assert_eq!(isolated.len(), 1);
        assert_eq!(isolated[0].path, vec!["b"]);
        assert!(input.instances["b"].disabled);
        assert!(!input.instances["a"].disabled);
        assert!(!input.instances["c"].disabled);
        assert!(!input.instances["d"].disabled);
        assert!(Plan::prepare(&input, &declarations, &Default::default()).is_ok());
    }

    #[test]
    fn forwarded_mixed_cycle_isolates_intermediate_third_party_forwarder() {
        // Core gateway --(Optional)--> thirdparty forward --(One)--> Core agent --(One)--> Core gateway
        let gateway = host_pkg(
            "maka.gateway",
            BTreeMap::from([(
                "agent".into(),
                Import {
                    contract: agent_contract(false, false),
                    cardinality: Cardinality::Optional,
                },
            )]),
            BTreeMap::from([(
                "gateway".into(),
                Export {
                    contract: bridge_contract(),
                    availability: Availability::Required,
                },
            )]),
        );
        let agent = host_pkg(
            "maka.agent",
            BTreeMap::from([(
                "gateway".into(),
                Import {
                    contract: bridge_contract(),
                    cardinality: Cardinality::One,
                },
            )]),
            BTreeMap::from([(
                "agent".into(),
                Export {
                    contract: agent_contract(false, false),
                    availability: Availability::Required,
                },
            )]),
        );
        let forward = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": "community.forward",
                "displayName": "Community Forwarder",
                "application": {
                    "composition": {
                        "imports": {
                            "agent": {
                                "contract": agent_contract(false, false),
                                "cardinality": { "kind": "one" }
                            }
                        },
                        "exports": {
                            "agent": { "kind": "import", "name": "agent" }
                        },
                        "children": {}
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap();

        let mut input = Input {
            base: None,
            ui: None,
            instances: BTreeMap::from([
                (
                    "gateway".into(),
                    pinned_node(
                        1,
                        &gateway,
                        BTreeMap::from([(
                            "agent".into(),
                            vec![Target::Instance {
                                path: vec!["forward".into()],
                                export: "agent".into(),
                            }],
                        )]),
                    ),
                ),
                (
                    "forward".into(),
                    Node {
                        key: Uuid::from_u128(2),
                        package: forward.application_ref().into(),
                        use_package: PackageUse::Composition,
                        configuration: NodeConfig::default(),
                        parameters: NodeConfig::default(),
                        bindings: BTreeMap::from([(
                            "agent".into(),
                            vec![Target::Instance {
                                path: vec!["agent".into()],
                                export: "agent".into(),
                            }],
                        )]),
                        disabled: false,
                        overrides: Vec::new(),
                    },
                ),
                (
                    "agent".into(),
                    pinned_node(
                        3,
                        &agent,
                        BTreeMap::from([(
                            "gateway".into(),
                            vec![Target::Instance {
                                path: vec!["gateway".into()],
                                export: "gateway".into(),
                            }],
                        )]),
                    ),
                ),
            ]),
        };

        let declarations = declarations_from(&[gateway, agent, forward]).unwrap();
        let bundled_ids = BTreeSet::from([
            "maka.gateway".into(),
            "maka.agent".into(),
            baseline::ID.into(),
        ]);
        let (_, isolated) =
            isolate_incompatible_third_party(&mut input, &declarations, &bundled_ids, |_| None)
                .unwrap();
        assert_eq!(isolated.len(), 1);
        assert_eq!(isolated[0].path, vec!["forward"]);
        assert!(input.instances["forward"].disabled);
        assert!(!input.instances["gateway"].disabled);
        assert!(!input.instances["agent"].disabled);
        assert!(Plan::prepare(&input, &declarations, &Default::default()).is_ok());
    }

    #[test]
    fn upgrade_declarations_and_selected_preserve_pure_room_space_packages() {
        let agent = host_pkg(
            "maka.agent",
            BTreeMap::new(),
            BTreeMap::from([(
                "agent".into(),
                Export {
                    contract: agent_contract(false, false),
                    availability: Availability::Required,
                },
            )]),
        );
        let pure_room = Package::new(BTreeMap::from([
            (
                "maka.extension.json".into(),
                serde_json::to_vec(&json!({
                    "id": "m4n5ter.room-poker",
                    "displayName": "Texas Hold'em Poker",
                    "version": "0.1.0",
                    "roomSpaces": [{
                        "id": "poker",
                        "displayName": "Texas Hold'em",
                        "description": "Poker",
                        "hostEntry": "dist/room.host.js",
                        "uiEntry": "dist/room.ui.js",
                        "capabilities": ["reliable", "datagram"]
                    }]
                }))
                .unwrap(),
            ),
            ("dist/room.host.js".into(), b"export default {};".to_vec()),
            (
                "dist/room.ui.js".into(),
                b"export default () => null;".to_vec(),
            ),
        ]))
        .unwrap();

        let declarations = declarations_from(&[agent.clone(), pure_room.clone()]).unwrap();
        assert!(declarations.get(&agent.application_ref()).is_some());
        assert!(declarations.get(&pure_room.application_ref()).is_none());

        let input = Input {
            base: None,
            ui: None,
            instances: BTreeMap::from([("agent".into(), pinned_node(1, &agent, BTreeMap::new()))]),
        };
        let kept =
            crate::application::product::selected(&input, &[], &[agent.clone(), pure_room.clone()])
                .unwrap();
        let kept_ids: Vec<&str> = kept.iter().map(|p| p.manifest().id.as_str()).collect();
        assert!(kept_ids.contains(&"maka.agent"));
        assert!(kept_ids.contains(&"m4n5ter.room-poker"));
    }
}
