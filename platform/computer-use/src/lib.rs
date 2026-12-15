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

mod browser_upload;
pub use browser_upload::{BrowserUploadFile, BrowserUploadFuture, BrowserUploadRequest};
#[cfg(feature = "native-desktop")]
mod browser;
mod browser_clipboard;
mod browser_files;
pub use browser_files::{BrowserAssetDirectory, BrowserAssetFiles, FilesFuture};
pub mod cursor;
pub mod desktop;
mod driver;
mod execution;
pub mod extension_browser_host;
#[cfg(feature = "native-desktop")]
mod host_handoff;
#[cfg(feature = "native-desktop")]
mod identity;
pub use execution::ExecutionCorrelation;
mod invocation;
#[cfg(feature = "native-desktop")]
mod language;
#[cfg(all(feature = "native-desktop", target_os = "macos"))]
mod macos;
pub mod preview;
pub mod protocol;
pub use desktop::NativeEpochId;
pub use driver::Driver;
pub use invocation::{
    AuthorizationFuture, BrowserAccess, BrowserAttachmentAuthorization, BrowserAttachmentOrigin,
    BrowserAuthorization, BrowserDocument, BrowserEffectScope, BrowserHostEffects,
    BrowserLeaseChildRequest, BrowserPreparationBinding, BrowserPreparationHeader,
    BrowserPreparationPolicy, BrowserPreparationTarget, BrowserSessionPreparation,
    CheckedSettlementFuture, HostEffectFactory, HostEffectFuture, HostUncertaintyFuture,
    InvocationContext, OperationSettlement, SettlementFuture,
};

mod safety;
pub mod system_permission;
pub use desktop::Session;
pub use safety::*;

#[cfg(feature = "native-desktop")]
use invocation::InvocationCompletion;
