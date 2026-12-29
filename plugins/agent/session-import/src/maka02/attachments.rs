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

use super::turn::Attachment;
use crate::{Error, ExactContent, ExactMedia, MediaBody, exact::rows::Row};
use maka_capabilities::filesystem::{
    OpenFile, ReadDirectory, ReadError, Symlinks, database::Table,
};
use std::{collections::HashMap, io::ErrorKind};

pub(super) struct Attachments {
    directory: ReadDirectory,
    artifacts: HashMap<String, String>,
}

impl Attachments {
    pub fn new(directory: ReadDirectory, artifacts: &Table) -> Result<Self, Error> {
        let artifacts = Row::all(artifacts)
            .map(|row| {
                let path = format!("artifacts/{}", row.text("relative_path")?);
                Ok((row.text("artifact_id")?.into(), path))
            })
            .collect::<Result<_, Error>>()?;
        Ok(Self {
            directory,
            artifacts,
        })
    }

    pub async fn open(&self, attachment: Attachment) -> Result<ExactContent, Error> {
        let path = attachment
            .artifact
            .as_ref()
            .and_then(|id| self.artifacts.get(id));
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
