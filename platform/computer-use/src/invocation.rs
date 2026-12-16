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

use maka_agent_facts::tools::ToolError;
use serde::{Deserialize, Serialize};
use std::{future::Future, pin::Pin, sync::Arc};
use tokio_util::sync::CancellationToken;

pub type AuthorizationFuture = Pin<Box<dyn Future<Output = Result<(), ToolError>> + Send>>;

/// The remainder of an already dispatched request whose physical result has
/// been independently confirmed. Completion observes that same request's reply.
pub type SettlementFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;
/// The original required request remainder, including a failure to settle it.
pub type CheckedSettlementFuture =
    Pin<Box<dyn Future<Output = Result<(), ToolError>> + Send + 'static>>;
/// Notification that an admitted Host effect no longer has confirmed custody.

/// Per-call custody supplied by the original Host invocation. A rejection must
/// return the future intact so the caller can drain it before returning.
pub trait OperationSettlement: Send + Sync {
    fn retain(&self, pending: SettlementFuture) -> Result<(), (ToolError, SettlementFuture)>;
    /// Retain the same required request with its checked settlement result.
    /// A refusal returns that original future for the caller to drain.
    fn retain_checked(
        &self,
        pending: CheckedSettlementFuture,
    ) -> Result<(), (ToolError, CheckedSettlementFuture)> {
        Err((
            ToolError::Failed("checked remote settlement is unavailable".into()),
            pending,
        ))
    }
}

/// The security origin reported by the bound browser execution context. An
/// about:blank frame can inherit a site origin; its URL cannot substitute here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum BrowserAttachmentOrigin {
    Site(String),
    Opaque,
}

/// Check-only authority for an actual attached page between Agent calls. This
/// capability expires with the Run.
pub trait BrowserAttachmentAuthorization: Send + Sync {
    /// Check the captured Host turn for fixed browser metadata or presentation
    /// on an independently verified opaque document. This grants no site read
    /// and does not replace clipboard origin admission.
    fn check_metadata(&self, _cancellation: CancellationToken) -> AuthorizationFuture {
        Box::pin(async {
            Err(ToolError::Failed(
                "browser metadata attachment authority is unavailable".into(),
            ))
        })
    }

    fn check(
        &self,
        origin: BrowserAttachmentOrigin,
        cancellation: CancellationToken,
    ) -> AuthorizationFuture;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserDocument {
    pub browser_id: String,
    pub generation: String,
    pub tab_id: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BrowserAccess {
    /// Admission for fixed browser metadata and attachment transport only.
    /// This never authorizes content preparation or a site read.
    Metadata {
        document: BrowserDocument,
    },
    /// Read the runtime-verified effective origin of this bound document.
    ReadDocument {
        document: BrowserDocument,
        origin: BrowserAttachmentOrigin,
    },
    Read {
        document: BrowserDocument,
    },
    Navigate {
        document: BrowserDocument,
        url: String,
    },
    PageAssetDownload {
        document: BrowserDocument,
        source_origin: BrowserAttachmentOrigin,
    },
    PageAssetFallbackFetch {
        document: BrowserDocument,
        source_origin: BrowserAttachmentOrigin,
        url: String,
    },
    Download {
        document: BrowserDocument,
        source_origin: BrowserAttachmentOrigin,
        url: String,
    },
}

impl BrowserAccess {
    pub fn document(&self) -> &BrowserDocument {
        match self {
            Self::ReadDocument { document, .. }
            | Self::Metadata { document }
            | Self::Read { document }
            | Self::Navigate { document, .. }
            | Self::Download { document, .. }
            | Self::PageAssetDownload { document, .. }
            | Self::PageAssetFallbackFetch { document, .. } => document,
        }
    }

    pub fn url(&self) -> &str {
        match self {
            Self::ReadDocument { document, .. }
            | Self::Metadata { document }
            | Self::Read { document }
            | Self::PageAssetDownload { document, .. } => &document.url,
            Self::Navigate { url, .. }
            | Self::Download { url, .. }
            | Self::PageAssetFallbackFetch { url, .. } => url,
        }
    }

    pub fn origin(&self) -> Result<Option<String>, ToolError> {
        if matches!(self, Self::Metadata { .. }) {
            return Ok(None);
        }
        if let Self::PageAssetDownload {
            document,
            source_origin,
        }
        | Self::PageAssetFallbackFetch {
            document,
            source_origin,
            ..
        } = self
        {
            if let Self::PageAssetFallbackFetch { url, .. } = self
                && let Ok(url) = reqwest::Url::parse(url)
                && matches!(url.scheme(), "http" | "https")
            {
                return Ok(Some(url.origin().ascii_serialization()));
            }
            return Self::ReadDocument {
                document: document.clone(),
                origin: source_origin.clone(),
            }
            .origin();
        }
        if let Self::ReadDocument { origin, .. } = self {
            return match origin {
                BrowserAttachmentOrigin::Opaque => Ok(None),
                BrowserAttachmentOrigin::Site(origin) => {
                    let url = reqwest::Url::parse(origin).map_err(|error| {
                        ToolError::Failed(format!("invalid browser document origin: {error}"))
                    })?;
                    if !matches!(url.scheme(), "http" | "https")
                        || url.origin().ascii_serialization() != *origin
                    {
                        return Err(ToolError::Failed(
                            "browser document origin must be a canonical HTTP(S) origin".into(),
                        ));
                    }
                    Ok(Some(origin.clone()))
                }
            };
        }
        if matches!(self, Self::Navigate { url, .. } if url == "about:blank") {
            return Ok(None);
        }
        let url = reqwest::Url::parse(self.url())
            .map_err(|error| ToolError::Failed(format!("invalid browser URL: {error}")))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(ToolError::Failed(
                "browser document access requires a verified origin; navigation supports HTTP(S) and about:blank".into(),
            ));
        }
        Ok(Some(url.origin().ascii_serialization()))
    }
}

/// Implemented by the embedding Host using its actual invocation and grants.
/// `check` never requests a new grant, including for asynchronous page events.
pub trait BrowserAuthorization: Send + Sync {
    fn authorize(
        &self,
        access: BrowserAccess,
        cancellation: CancellationToken,
    ) -> AuthorizationFuture;
    fn check(&self, access: BrowserAccess, cancellation: CancellationToken) -> AuthorizationFuture;
    /// Independent Host upload consent plus sandboxed, immutable source reads.
    /// Paths are input requests, never browser-side filesystem authority.
    fn prepare_upload(
        &self,
        _request: crate::BrowserUploadRequest,
        _cancellation: CancellationToken,
    ) -> crate::BrowserUploadFuture {
        Box::pin(async {
            Err(ToolError::Failed(
                "Browser file upload requires Host authorization".into(),
            ))
        })
    }
    /// Recheck the same upload boundary without requesting another grant.
    fn check_upload(
        &self,
        _request: crate::BrowserUploadRequest,
        _cancellation: CancellationToken,
    ) -> AuthorizationFuture {
        Box::pin(async {
            Err(ToolError::Failed(
                "Browser file upload requires Host authorization".into(),
            ))
        })
    }

    fn attachment(&self) -> Option<Arc<dyn BrowserAttachmentAuthorization>> {
        None
    }
}

#[cfg(feature = "native-desktop")]
pub(crate) struct InvocationCompletion(
    futures_util::future::BoxFuture<'static, Result<serde_json::Value, ToolError>>,
);
#[cfg(feature = "native-desktop")]
impl InvocationCompletion {
    pub(crate) fn pending(
        future: impl Future<Output = Result<serde_json::Value, ToolError>> + Send + 'static,
    ) -> Self {
        Self(Box::pin(future))
    }
    pub(crate) async fn wait(self) -> Result<serde_json::Value, ToolError> {
        self.0.await
    }
}

/// Trusted Host context. It is never deserialized from a model command.
#[derive(Clone)]
pub struct InvocationContext<'a> {
    pub(crate) safety: Option<Arc<dyn crate::Safety>>,
    session: &'a str,
    turn: &'a str,
    execution: crate::ExecutionCorrelation,
    operation_id: Option<String>,
    browser_authorization: Option<Arc<dyn BrowserAuthorization>>,
    operation_settlement: Option<Arc<dyn OperationSettlement>>,
    browser_asset_files: Option<Arc<dyn crate::BrowserAssetFiles>>,
    browser_group_title: Option<String>,
}

impl<'a> InvocationContext<'a> {
    pub fn new(session: &'a str, turn: &'a str, execution: crate::ExecutionCorrelation) -> Self {
        Self {
            safety: None,
            session,
            turn,
            execution,
            operation_id: None,
            browser_authorization: None,
            operation_settlement: None,
            browser_asset_files: None,
            browser_group_title: None,
        }
    }

    /// Explicit settings from the embedding Host, never model command fields.
    pub fn with_safety(mut self, safety: Arc<dyn crate::Safety>) -> Self {
        self.safety = Some(safety);
        self
    }
    pub fn with_operation_id(mut self, operation_id: String) -> Self {
        self.operation_id = Some(operation_id);
        self
    }
    pub fn with_browser_group_title(mut self, title: impl Into<String>) -> Self {
        let title = title.into();
        let trimmed = title.trim();
        if !trimmed.is_empty() {
            self.browser_group_title = Some(trimmed.to_owned());
        }
        self
    }
    #[cfg(feature = "native-desktop")]
    pub(crate) fn browser_group_title(&self) -> Option<&str> {
        self.browser_group_title.as_deref()
    }

    pub fn execution_correlation(&self) -> &crate::ExecutionCorrelation {
        &self.execution
    }
    pub fn session(&self) -> &str {
        self.session
    }

    pub fn with_browser_authorization(
        mut self,
        authorization: Arc<dyn BrowserAuthorization>,
    ) -> Self {
        self.browser_authorization = Some(authorization);
        self
    }

    pub fn with_operation_settlement(mut self, settlement: Arc<dyn OperationSettlement>) -> Self {
        self.operation_settlement = Some(settlement);
        self
    }

    pub fn with_browser_asset_files(mut self, files: Arc<dyn crate::BrowserAssetFiles>) -> Self {
        self.browser_asset_files = Some(files);
        self
    }

    #[cfg(feature = "native-desktop")]
    pub(crate) fn operation_settlement(&self) -> Option<Arc<dyn OperationSettlement>> {
        self.operation_settlement.clone()
    }

    /// Freeze the native subject for this invocation. Approval remains Host-owned.
    pub fn turn(&self) -> &str {
        self.turn
    }

    #[cfg(feature = "native-desktop")]
    pub(crate) fn browser_authorization(&self) -> Option<Arc<dyn BrowserAuthorization>> {
        self.browser_authorization.clone()
    }

    #[cfg(feature = "native-desktop")]
    pub(crate) async fn authorize_browser(
        &self,
        access: BrowserAccess,
        cancellation: &CancellationToken,
    ) -> Result<(), ToolError> {
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed("Browser authorization cancelled".into()));
        }
        // A verified opaque document has no site grant, but still requires the
        // original Host's current Computer Use, Session and policy admission.
        if access.origin()?.is_none()
            && !matches!(
                access,
                BrowserAccess::Metadata { .. }
                    | BrowserAccess::ReadDocument { .. }
                    | BrowserAccess::Download { .. }
                    | BrowserAccess::PageAssetDownload { .. }
                    | BrowserAccess::PageAssetFallbackFetch { .. }
            )
        {
            return Ok(());
        }
        let authorization = self.browser_authorization.as_ref().ok_or_else(|| {
            ToolError::Failed("Browser site access requires Host authorization".into())
        })?;
        authorization
            .authorize(access, cancellation.clone())
            .await?;
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed("Browser authorization cancelled".into()));
        }
        Ok(())
    }
}
