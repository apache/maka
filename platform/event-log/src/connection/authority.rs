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

use std::sync::Arc;

use crate::{
    StoreError,
    root::{FileLease, RootOwner},
};

/// Authority retained until the database worker has actually closed.
pub enum ConnectionAuthority {
    Temporary,
    Writer {
        lease: Arc<FileLease>,
        root: Option<Arc<RootOwner>>,
    },
    Inspection {
        lease: Arc<FileLease>,
        root: Option<Arc<RootOwner>>,
    },
    Root(Arc<RootOwner>),
}

impl ConnectionAuthority {
    pub(super) fn validate(&self) -> Result<(), StoreError> {
        let root = match self {
            Self::Temporary => None,
            Self::Writer { root, lease } => {
                lease.validate()?;
                root.as_ref()
            }
            Self::Inspection { lease, root } => {
                lease.validate()?;
                root.as_ref()
            }
            Self::Root(root) => Some(root),
        };
        if let Some(root) = root {
            root.validate_current()?;
        }
        Ok(())
    }

    pub(super) fn validate_open_read(&self) -> Result<(), StoreError> {
        let root = match self {
            Self::Temporary => None,
            Self::Writer { root, .. } | Self::Inspection { root, .. } => root.as_deref(),
            Self::Root(root) => Some(root.as_ref()),
        };
        if let Some(root) = root
            && root.is_invalidated()
        {
            return Err(std::io::Error::other("root ownership invalidated").into());
        }
        Ok(())
    }
}
