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

//! One renderer's media reads from live evidence or an actual bound Root snapshot.
use maka_agent_facts::artifact::{Artifact, PublishedArtifact};
use maka_agent_state::{
    artifacts::{ArtifactReadScope, ArtifactScope, ArtifactStore, SessionScope},
    session_history::snapshot::Snapshot,
};
use maka_event_log::StoreError;
use std::io::Read;

#[derive(Clone)]
pub enum MediaSource<'a> {
    Live {
        artifacts: &'a ArtifactStore,
        scope: ArtifactReadScope,
    },
    LiveWithSession {
        artifacts: &'a ArtifactStore,
        run: ArtifactScope,
    },
    Snapshot {
        snapshot: &'a Snapshot,
        scope: ArtifactReadScope,
    },
}
impl MediaSource<'_> {
    pub fn session(&self) -> &str {
        let scope = match self {
            Self::Live { scope, .. } | Self::Snapshot { scope, .. } => scope,
            Self::LiveWithSession { run, .. } => return &run.session,
        };
        match scope {
            ArtifactReadScope::Run { scope } => &scope.session,
            ArtifactReadScope::Session { scope } => &scope.session,
        }
    }
    pub async fn get(&self, id: String) -> Result<Option<PublishedArtifact>, StoreError> {
        match self {
            Self::Live { artifacts, scope } => artifacts.get(scope.clone(), id).await,
            Self::LiveWithSession { artifacts, run } => {
                match artifacts.get(run.clone(), id.clone()).await? {
                    Some(record) => Ok(Some(record)),
                    None => artifacts.get(session_scope(run), id).await,
                }
            }
            Self::Snapshot { snapshot, scope } => match scope {
                ArtifactReadScope::Run { scope } => {
                    snapshot
                        .artifact(
                            scope.owner.clone(),
                            scope.session.clone(),
                            Some(scope.run),
                            id,
                        )
                        .await
                }
                ArtifactReadScope::Session { scope } => {
                    snapshot
                        .artifact(scope.owner.clone(), scope.session.clone(), None, id)
                        .await
                }
            },
        }
    }
    pub async fn with_content<T: Send + 'static>(
        &self,
        id: String,
        consume: impl FnOnce(&Artifact, &mut dyn Read) -> T + Send + 'static,
    ) -> Result<Option<T>, StoreError> {
        match self {
            Self::Live { artifacts, scope } => {
                artifacts.with_content(scope.clone(), id, consume).await
            }
            Self::LiveWithSession { artifacts, run } => {
                let scope = if artifacts.get(run.clone(), id.clone()).await?.is_some() {
                    ArtifactReadScope::from(run.clone())
                } else {
                    ArtifactReadScope::from(session_scope(run))
                };
                artifacts.with_content(scope, id, consume).await
            }
            Self::Snapshot { snapshot, scope } => match scope {
                ArtifactReadScope::Run { scope } => {
                    snapshot
                        .with_artifact(
                            scope.owner.clone(),
                            scope.session.clone(),
                            Some(scope.run),
                            id,
                            move |artifact, reader| Ok(consume(artifact, reader)),
                        )
                        .await
                }
                ArtifactReadScope::Session { scope } => {
                    snapshot
                        .with_artifact(
                            scope.owner.clone(),
                            scope.session.clone(),
                            None,
                            id,
                            move |artifact, reader| Ok(consume(artifact, reader)),
                        )
                        .await
                }
            },
        }
    }

    pub async fn chunk(
        &self,
        id: String,
        offset: u64,
        limit: u32,
    ) -> Result<Option<maka_agent_state::artifacts::ArtifactChunk>, StoreError> {
        match self {
            Self::Live { artifacts, scope } => {
                artifacts.chunk(scope.clone(), id, offset, limit).await
            }
            Self::LiveWithSession { artifacts, run } => {
                match artifacts
                    .chunk(run.clone(), id.clone(), offset, limit)
                    .await?
                {
                    Some(chunk) => Ok(Some(chunk)),
                    None => artifacts.chunk(session_scope(run), id, offset, limit).await,
                }
            }
            Self::Snapshot { snapshot, scope } => match scope {
                ArtifactReadScope::Run { scope } => {
                    snapshot
                        .artifact_chunk(
                            scope.owner.clone(),
                            scope.session.clone(),
                            Some(scope.run),
                            id,
                            offset,
                            limit,
                        )
                        .await
                }
                ArtifactReadScope::Session { scope } => {
                    snapshot
                        .artifact_chunk(
                            scope.owner.clone(),
                            scope.session.clone(),
                            None,
                            id,
                            offset,
                            limit,
                        )
                        .await
                }
            },
        }
    }

    pub async fn byte_source(
        &self,
        id: String,
        expected: PublishedArtifact,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> Result<maka_agent_facts::model::prompt::MediaByteSource, StoreError> {
        let backing = match self {
            Self::Live { artifacts, scope } => OwnedMediaBacking::Live {
                artifacts: (*artifacts).clone(),
                scope: scope.clone(),
            },
            Self::LiveWithSession { artifacts, run } => {
                let scope = if artifacts.get(run.clone(), id.clone()).await?.is_some() {
                    ArtifactReadScope::from(run.clone())
                } else {
                    ArtifactReadScope::from(session_scope(run))
                };
                OwnedMediaBacking::Live {
                    artifacts: (*artifacts).clone(),
                    scope,
                }
            }
            Self::Snapshot { snapshot, scope } => OwnedMediaBacking::Snapshot {
                snapshot: (*snapshot).clone(),
                scope: scope.clone(),
            },
        };
        let digest = expected.payload.digest.clone();
        let bytes = expected.payload.bytes;
        let source = std::sync::Arc::new(ArtifactByteSource {
            backing,
            id,
            expected,
            cancellation,
        });
        Ok(maka_agent_facts::model::prompt::MediaByteSource::new(
            source, digest, bytes,
        ))
    }
}

#[derive(Clone)]
enum OwnedMediaBacking {
    Live {
        artifacts: ArtifactStore,
        scope: ArtifactReadScope,
    },
    Snapshot {
        snapshot: Snapshot,
        scope: ArtifactReadScope,
    },
}

struct ArtifactByteSource {
    backing: OwnedMediaBacking,
    id: String,
    expected: PublishedArtifact,
    cancellation: tokio_util::sync::CancellationToken,
}

struct ArtifactByteCursor {
    backing: OwnedMediaBacking,
    id: String,
    expected: PublishedArtifact,
    cancellation: tokio_util::sync::CancellationToken,
    offset: u64,
}

impl maka_agent_facts::model::prompt_source::source::ByteSource for ArtifactByteSource {
    fn len(&self) -> Option<u64> {
        Some(self.expected.payload.bytes)
    }

    fn sha256(&self) -> Option<[u8; 32]> {
        let hex = self.expected.payload.digest.strip_prefix("sha256:")?;
        if hex.len() != 64 {
            return None;
        }
        let mut out = [0u8; 32];
        let (pairs, _) = hex.as_bytes().as_chunks::<2>();
        for (slot, pair) in out.iter_mut().zip(pairs) {
            let hi = (pair[0] as char).to_digit(16)?;
            let lo = (pair[1] as char).to_digit(16)?;
            *slot = ((hi << 4) | lo) as u8;
        }
        Some(out)
    }

    fn open(
        &self,
        _budget: std::sync::Arc<dyn maka_agent_facts::model::prompt_source::source::SourceBudget>,
    ) -> Box<dyn maka_agent_facts::model::prompt_source::source::ByteCursor> {
        Box::new(ArtifactByteCursor {
            backing: self.backing.clone(),
            id: self.id.clone(),
            expected: self.expected.clone(),
            cancellation: self.cancellation.clone(),
            offset: 0,
        })
    }
}

impl maka_agent_facts::model::prompt_source::source::ByteCursor for ArtifactByteCursor {
    fn read_chunk(
        &mut self,
        mut buffer: maka_agent_facts::model::prompt_source::source::ChargedBuffer,
    ) -> maka_agent_facts::model::prompt_source::source::ReadSource<'_> {
        Box::pin(async move {
            if self.cancellation.is_cancelled() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "media read cancelled",
                ));
            }
            let total = self.expected.payload.bytes;
            if self.offset >= total {
                return Ok(maka_agent_facts::model::prompt_source::source::SourceRead {
                    buffer,
                    bytes_read: 0,
                    eof: true,
                });
            }
            let remaining = total - self.offset;
            let cap = buffer.as_mut().len();
            let want = usize::try_from(remaining.min(cap as u64)).unwrap_or(cap);
            let limit = u32::try_from(want).unwrap_or(u32::MAX);
            let chunk = match &self.backing {
                OwnedMediaBacking::Live { artifacts, scope } => {
                    artifacts
                        .chunk(scope.clone(), self.id.clone(), self.offset, limit)
                        .await
                }
                OwnedMediaBacking::Snapshot { snapshot, scope } => match scope {
                    ArtifactReadScope::Run { scope } => {
                        snapshot
                            .artifact_chunk(
                                scope.owner.clone(),
                                scope.session.clone(),
                                Some(scope.run),
                                self.id.clone(),
                                self.offset,
                                limit,
                            )
                            .await
                    }
                    ArtifactReadScope::Session { scope } => {
                        snapshot
                            .artifact_chunk(
                                scope.owner.clone(),
                                scope.session.clone(),
                                None,
                                self.id.clone(),
                                self.offset,
                                limit,
                            )
                            .await
                    }
                },
            }
            .map_err(|error| std::io::Error::other(error.to_string()))?
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "media unavailable at original cut",
                )
            })?;
            if chunk.record != self.expected {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "media changed after capture",
                ));
            }
            let n = chunk.bytes.len();
            if n == 0 && self.offset < total {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "media truncated",
                ));
            }
            buffer.as_mut()[..n].copy_from_slice(&chunk.bytes);
            self.offset += n as u64;
            Ok(maka_agent_facts::model::prompt_source::source::SourceRead {
                buffer,
                bytes_read: n,
                eof: self.offset >= total,
            })
        })
    }
}

fn session_scope(run: &ArtifactScope) -> SessionScope {
    SessionScope {
        owner: run.owner.clone(),
        session: run.session.clone(),
    }
}
