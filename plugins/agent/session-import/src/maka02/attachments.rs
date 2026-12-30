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

use super::turn::{Attachment, StoredFile};
use crate::{Error, ExactContent, ExactMedia, MediaBody, exact::rows::Row};
use maka_capabilities::filesystem::{
    OpenFile, ReadDirectory, ReadError, Symlinks, database::Table,
};
use std::{collections::HashMap, io::ErrorKind};

pub(super) const ARTIFACTS: &str = "SELECT * FROM artifact_records
    WHERE session_id=?1 AND json_extract(record_json,'$.status') IS NOT 'deleted'
    ORDER BY artifact_id";
pub(super) const OFFLOADED_FILES: &str = "SELECT r.ref_id,CAST(b.payload AS TEXT) AS path
    FROM context_refs r JOIN context_blobs b ON b.blob_id=r.blob_id
    WHERE r.session_id=?1 AND b.storage_kind='managed_file' ORDER BY r.ref_id";

pub(super) struct Attachments {
    directory: ReadDirectory,
    artifacts: HashMap<String, String>,
    offloaded: HashMap<String, String>,
}

impl Attachments {
    pub fn new(
        directory: ReadDirectory,
        artifacts: &Table,
        offloaded: &Table,
    ) -> Result<Self, Error> {
        Ok(Self {
            directory,
            artifacts: paths(artifacts, "artifact_id", "relative_path", "artifacts")?,
            offloaded: paths(offloaded, "ref_id", "path", "context-offload-values")?,
        })
    }

    pub async fn open(&self, attachment: Attachment) -> Result<ExactContent, Error> {
        let path = match &attachment.file {
            Some(StoredFile::Artifact(id)) => self.artifacts.get(id),
            Some(StoredFile::Offloaded(id)) => self.offloaded.get(id),
            None => None,
        };
        let missing = || Ok(ExactContent::Text(format!("[{}]", attachment.name)));
        let Some(path) = path else {
            return missing();
        };
        let opened = self
            .directory
            .open_file(OpenFile {
                path: path.clone(),
                symlinks: Symlinks::Reject,
            })
            .await;
        match opened {
            Ok(file) => Ok(ExactContent::Media(ExactMedia {
                name: attachment.name,
                mime_type: attachment.mime_type,
                detail: None,
                body: MediaBody::File(file),
            })),
            Err(ReadError::Io(error)) if error.kind() == ErrorKind::NotFound => missing(),
            Err(error) => Err(error.into()),
        }
    }
}

fn paths(
    table: &Table,
    id: &str,
    path: &str,
    folder: &str,
) -> Result<HashMap<String, String>, Error> {
    Row::all(table)
        .map(|row| {
            let path = format!("{folder}/{}", row.text(path)?);
            Ok((row.text(id)?.into(), path))
        })
        .collect()
}
