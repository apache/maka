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

use super::*;

mod upload;
use maka_agent_api::{contract::WorkspaceAccess, session::ResolvedConfiguration};
use maka_agent_facts::interaction::{Decision, GrantCapability, GrantScope, GrantTarget};
use maka_computer_use::{
    AuthorizationFuture, BrowserAccess, BrowserAttachmentAuthorization, BrowserAttachmentOrigin,
    BrowserAuthorization, BrowserDocument,
};
use maka_sandbox::workspace::PermissionBasis;
use maka_sandbox::{Destination, Network, Sandbox};

/// Origin consent belongs to the captured Agent Session, shared across its
/// browser connections. It cannot be supplied by a model or borrowed by a
/// later invocation through a retained desktop transport callback.
#[derive(Clone)]
pub(super) struct Access {
    owner: Arc<Computer>,
    call: Call,
    basis: PermissionBasis,
    producer: CancellationToken,
    attachment: Arc<Attachment>,
    input_resources: Option<maka_host_runtime::application::ResourceCapturer>,
}

impl Access {
    pub fn new(
        owner: Arc<Computer>,
        call: Call,
        basis: PermissionBasis,
        producer: CancellationToken,
        input_resources: Option<maka_host_runtime::application::ResourceCapturer>,
    ) -> Arc<Self> {
        let attachment = Arc::new(Attachment {
            owner: Arc::downgrade(&owner),
            basis,
            authority: call.authority.clone(),
            network: ceiling(call.scope.sandbox_floor()),
            floor: call.scope.sandbox_floor().clone(),
        });
        Arc::new(Self {
            owner,
            call,
            basis,
            producer,
            attachment,
            input_resources,
        })
    }

    async fn current(
        &self,
        access: &BrowserAccess,
        cancellation: &CancellationToken,
    ) -> Result<(ResolvedConfiguration, Option<GrantTarget>), ToolError> {
        if cancellation.is_cancelled() || self.producer.is_cancelled() {
            return Err(failed("Browser authorization cancelled"));
        }
        let (configuration, _) = access::current(&self.owner, &self.call, "Browser").await?;
        if configuration.permission_basis() != self.basis {
            return Err(failed("Browser permission boundary changed"));
        }
        let Some(origin) = access.origin()? else {
            return Ok((configuration, None));
        };
        network_allowed(&self.attachment.network, &origin)?;
        if cancellation.is_cancelled() || self.producer.is_cancelled() {
            return Err(failed("Browser authorization cancelled"));
        }
        Ok((configuration, Some(target(origin))))
    }
    async fn download_targets(
        &self,
        document: &BrowserDocument,
        source_origin: &BrowserAttachmentOrigin,
        url: &str,
        cancellation: &CancellationToken,
    ) -> Result<(ResolvedConfiguration, Vec<GrantTarget>), ToolError> {
        let (configuration, page) = self
            .current(
                &BrowserAccess::ReadDocument {
                    document: document.clone(),
                    origin: source_origin.clone(),
                },
                cancellation,
            )
            .await?;
        let destination = BrowserAccess::Download {
            document: document.clone(),
            source_origin: source_origin.clone(),
            url: url.to_owned(),
        }
        .origin()?
        .ok_or_else(|| failed("Browser download requires an HTTP(S) download origin"))?;
        network_allowed(&self.attachment.network, &destination)?;
        if cancellation.is_cancelled() || self.producer.is_cancelled() {
            return Err(failed("Browser authorization cancelled"));
        }
        let mut targets = Vec::new();
        if let Some(page) = page {
            let GrantScope::BrowserOrigin { origin } = &page.scope else {
                unreachable!("current browser authorization returns an origin target");
            };
            targets.push(download_target(origin.clone()));
            targets.insert(0, page);
        }
        if !targets.iter().any(|target| target.capability == GrantCapability::BrowserDownload
            && matches!(&target.scope, GrantScope::BrowserOrigin { origin } if origin == &destination)) {
            targets.push(download_target(destination));
        }
        Ok((configuration, targets))
    }

    async fn check_target(&self, target: &GrantTarget) -> Result<(), ToolError> {
        if access::browser_decision(&self.owner, &self.call, self.basis, target).await?
            != Some(Decision::Allow)
        {
            return Err(failed(format!(
                "{} access has not been granted",
                if target.capability == GrantCapability::BrowserDownload {
                    "Browser file download"
                } else {
                    "Browser site"
                }
            )));
        }
        Ok(())
    }

    async fn check_download(
        &self,
        document: &BrowserDocument,
        source_origin: &BrowserAttachmentOrigin,
        url: &str,
        cancellation: &CancellationToken,
    ) -> Result<(), ToolError> {
        let (_, targets) = self
            .download_targets(document, source_origin, url, cancellation)
            .await?;
        for target in &targets {
            self.check_target(target).await?;
        }
        if cancellation.is_cancelled() || self.producer.is_cancelled() {
            return Err(failed("Browser authorization cancelled"));
        }
        Ok(())
    }

    async fn approve_download(
        &self,
        document: &BrowserDocument,
        source_origin: &BrowserAttachmentOrigin,
        url: &str,
        cancellation: &CancellationToken,
    ) -> Result<(), ToolError> {
        let (_, targets) = self
            .download_targets(document, source_origin, url, cancellation)
            .await?;
        for (index, target) in targets.iter().enumerate() {
            let (configuration, _) = self
                .download_targets(document, source_origin, url, cancellation)
                .await?;
            for prior in &targets[..index] {
                self.check_target(prior).await?;
            }
            access::approve_target(
                &self.owner,
                &self.call,
                &configuration,
                cancellation,
                target.clone(),
            )
            .await?;
        }
        // A later origin prompt can span revocation of an earlier consent.
        self.check_download(document, source_origin, url, cancellation)
            .await
    }
}

impl BrowserAuthorization for Access {
    fn prepare_upload(
        &self,
        request: maka_computer_use::BrowserUploadRequest,
        cancellation: CancellationToken,
    ) -> maka_computer_use::BrowserUploadFuture {
        self.prepare_upload_request(request, cancellation)
    }
    fn check_upload(
        &self,
        request: maka_computer_use::BrowserUploadRequest,
        cancellation: CancellationToken,
    ) -> AuthorizationFuture {
        self.check_upload_request(request, cancellation)
    }

    fn attachment(&self) -> Option<Arc<dyn BrowserAttachmentAuthorization>> {
        Some(self.attachment.clone())
    }

    fn authorize(
        &self,
        browser: BrowserAccess,
        cancellation: CancellationToken,
    ) -> AuthorizationFuture {
        let access = self.clone();
        Box::pin(async move {
            let child = cancellation.child_token();
            let authorization = async {
                match &browser {
                    BrowserAccess::PageAssetDownload {
                        document,
                        source_origin,
                    } => {
                        return access
                            .approve_download(document, source_origin, &document.url, &child)
                            .await;
                    }
                    BrowserAccess::PageAssetFallbackFetch {
                        document,
                        source_origin,
                        url,
                    } => {
                        return access
                            .approve_download(
                                document,
                                source_origin,
                                &asset_fallback_url(document, url)?,
                                &child,
                            )
                            .await;
                    }
                    _ => {}
                }
                if let BrowserAccess::Download {
                    document,
                    source_origin,
                    url,
                } = &browser
                {
                    return access
                        .approve_download(document, source_origin, url, &child)
                        .await;
                }
                let (configuration, target) = access.current(&browser, &child).await?;
                if let Some(target) = target {
                    access::approve_target(
                        &access.owner,
                        &access.call,
                        &configuration,
                        &child,
                        target,
                    )
                    .await?;
                    // A prompt can span a workspace-policy edit or permission CAS.
                    let (_, target) = access.current(&browser, &child).await?;
                    if access::browser_decision(
                        &access.owner,
                        &access.call,
                        access.basis,
                        &target.expect("HTTP origin remains the same captured request"),
                    )
                    .await?
                        != Some(Decision::Allow)
                    {
                        return Err(failed("Browser site approval is no longer current"));
                    }
                }
                Ok(())
            };
            tokio::pin!(authorization);
            tokio::select! {
                result = &mut authorization => result,
                () = access.producer.cancelled() => {
                    child.cancel();
                    authorization.await
                },
            }
        })
    }

    fn check(
        &self,
        browser: BrowserAccess,
        cancellation: CancellationToken,
    ) -> AuthorizationFuture {
        let access = self.clone();
        Box::pin(async move {
            match &browser {
                BrowserAccess::PageAssetDownload {
                    document,
                    source_origin,
                } => {
                    return access
                        .check_download(document, source_origin, &document.url, &cancellation)
                        .await;
                }
                BrowserAccess::PageAssetFallbackFetch {
                    document,
                    source_origin,
                    url,
                } => {
                    return access
                        .check_download(
                            document,
                            source_origin,
                            &asset_fallback_url(document, url)?,
                            &cancellation,
                        )
                        .await;
                }
                _ => {}
            }
            if let BrowserAccess::Download {
                document,
                source_origin,
                url,
            } = &browser
            {
                return access
                    .check_download(document, source_origin, url, &cancellation)
                    .await;
            }
            let (_, target) = access.current(&browser, &cancellation).await?;
            if let Some(target) = target
                && access::browser_decision(&access.owner, &access.call, access.basis, &target)
                    .await?
                    != Some(Decision::Allow)
            {
                return Err(failed("Browser site access has not been granted"));
            }
            Ok(())
        })
    }
}

pub(super) fn ceiling(floor: &Sandbox) -> Network {
    match floor {
        Sandbox::Managed { network, .. } | Sandbox::External { network } => network.clone(),
        Sandbox::Disabled => Network::Allowed,
    }
}
pub(super) fn network_allowed(network: &Network, origin: &str) -> Result<(), ToolError> {
    let url = url::Url::parse(origin).map_err(failed)?;
    let destination = Destination::new(
        url.host_str()
            .ok_or_else(|| failed("Browser URL has no host"))?,
        url.port_or_known_default()
            .ok_or_else(|| failed("Browser URL has no network port"))?,
    )
    .map_err(failed)?;
    if !network.allows(&destination) {
        return Err(failed(
            "Workspace network policy does not allow this browser site",
        ));
    }
    Ok(())
}

/// A Host attachment checks canonical authority without retaining an Agent Run.
/// This is Maka admission policy, not an extra permission prompt in the original bridge.
#[derive(Clone)]
pub(super) struct Attachment {
    pub(super) network: Network,
    pub(super) floor: Sandbox,
    pub(super) authority: Arc<dyn maka_agent_authority::computer::ComputerAccess>,
    owner: std::sync::Weak<Computer>,
    basis: PermissionBasis,
}
impl Attachment {
    pub(super) fn alive(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<Arc<Computer>, ToolError> {
        let owner = self
            .owner
            .upgrade()
            .ok_or_else(|| failed("Computer Host service is closed"))?;
        if owner.stopping.is_cancelled() || cancellation.is_cancelled() {
            return Err(failed("Browser attachment cancelled"));
        }
        Ok(owner)
    }

    pub(super) async fn current_global(
        &self,
        owner: &Computer,
    ) -> Result<ResolvedConfiguration, ToolError> {
        if owner.stopping.is_cancelled() {
            return Err(failed("Computer Host service is closed"));
        }
        let configuration = self.authority.current().await?;
        if configuration.permission_basis() != self.basis {
            return Err(failed("Browser permission boundary changed"));
        }
        if configuration.permissions.access == WorkspaceAccess::ReadOnly {
            return Err(failed("Explore mode does not allow Computer Use"));
        }
        if configuration
            .tools
            .as_ref()
            .is_some_and(|tools| !tools.iter().any(|tool| tool == "Browser"))
        {
            return Err(failed(
                "Computer Use tool is outside the current Session ceiling",
            ));
        }
        if !configuration.host_capabilities.browser {
            return Err(failed("Browser disabled"));
        }
        Ok(configuration)
    }

    pub(super) async fn current(
        &self,
        owner: &Computer,
        origin: &str,
    ) -> Result<ResolvedConfiguration, ToolError> {
        let configuration = self.current_global(owner).await?;
        network_allowed(&self.network, origin)?;
        if access::full_access(configuration.permissions.access, &self.floor) {
            return Ok(configuration);
        }
        if self
            .authority
            .client_grant(&target(origin.to_owned()))
            .await?
            .is_none_or(|grant| grant.basis != Some(self.basis))
        {
            return Err(failed("Browser site access has not been granted"));
        }
        Ok(configuration)
    }
}
impl BrowserAttachmentAuthorization for Attachment {
    fn check_metadata(&self, cancellation: CancellationToken) -> AuthorizationFuture {
        let attachment = self.clone();
        Box::pin(async move {
            let owner = attachment.alive(&cancellation)?;
            attachment.current_global(&owner).await?;
            attachment.alive(&cancellation)?;
            Ok(())
        })
    }

    fn check(
        &self,
        origin: BrowserAttachmentOrigin,
        cancellation: CancellationToken,
    ) -> AuthorizationFuture {
        let attachment = self.clone();
        Box::pin(async move {
            let owner = attachment.alive(&cancellation)?;
            let BrowserAttachmentOrigin::Site(origin) = origin else {
                return Err(failed(
                    "Browser clipboard requires a non-opaque HTTP(S) origin",
                ));
            };
            let url = url::Url::parse(&origin).map_err(failed)?;
            if !matches!(url.scheme(), "http" | "https") {
                return Err(failed("Browser clipboard requires an HTTP(S) origin"));
            }
            let origin = url.origin().ascii_serialization();
            attachment.current(&owner, &origin).await?;
            attachment.alive(&cancellation)?;
            Ok(())
        })
    }
}

pub(super) fn target(origin: String) -> GrantTarget {
    GrantTarget {
        capability: GrantCapability::Browser,
        scope: GrantScope::BrowserOrigin { origin },
        ..api::target()
    }
}

fn download_target(origin: String) -> GrantTarget {
    GrantTarget {
        capability: GrantCapability::BrowserDownload,
        scope: GrantScope::BrowserOrigin { origin },
        ..api::target()
    }
}

// Same-origin and non-network page fetches reuse the initial page decision.
// Cross-origin HTTP(S) fallback requires its independent destination download.
fn asset_fallback_url(document: &BrowserDocument, url: &str) -> Result<String, ToolError> {
    match url::Url::parse(url).ok().as_ref().map(url::Url::scheme) {
        Some("http" | "https") => Ok(url.to_owned()),
        Some("file") => Err(failed(
            "The current Host browser policy does not allow file asset transfers",
        )),
        _ => Ok(document.url.clone()),
    }
}
