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

//! Provenance for managed physical directories; skill contents remain in the filesystem.
use maka_event_log::RootStore;
use maka_plugin_core::storage::{Data, Mutation, Namespace, Scan};
use maka_skills_api::contract::Installation;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone)]
pub(super) struct Registrations {
    log: Arc<RootStore>,
}
#[derive(Deserialize, Serialize)]
struct Registration {
    path: String,
    installation: Installation,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Revision {
    primary: Option<u64>,
    #[cfg(windows)]
    legacy: Option<(String, Option<u64>)>,
}
pub(super) struct Current {
    pub revision: Revision,
    pub installation: Option<Installation>,
}
const PREFIX: &str = "installations/";
fn namespace() -> Namespace {
    Namespace::new(
        maka_skills_api::IMPLEMENTATION,
        maka_plugin_core::scope::Scope::Profile,
    )
    .expect("built-in skills namespace")
}
fn key(path: &str) -> String {
    format!(
        "{PREFIX}{}",
        maka_agent_facts::artifact::content_digest(path.as_bytes())
    )
}
#[cfg(windows)]
fn legacy_windows_path(path: &str) -> Option<String> {
    if path.starts_with(r"\\?\") {
        return None;
    }
    let verbatim = if let Some(rest) = path.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{rest}")
    } else if path.as_bytes().get(1..3) == Some(b":\\") && path.as_bytes()[0].is_ascii_alphabetic()
    {
        format!(r"\\?\{path}")
    } else {
        return None;
    };
    for (current, legacy) in [
        (r"\.maka\skills\", r"\.maka/skills\"),
        (r"\.agents\skills\", r"\.agents/skills\"),
    ] {
        if let Some((prefix, suffix)) = verbatim.rsplit_once(current)
            && !suffix.is_empty()
            && !suffix.contains('\\')
        {
            return Some(format!("{prefix}{legacy}{suffix}"));
        }
    }
    None
}
#[cfg(windows)]
fn normalize_listed_path(path: String) -> String {
    if !path.starts_with(r"\\?\") {
        return path;
    }
    let normalized = path.replace('/', "\\");
    crate::display_path(std::path::Path::new(&normalized))
        .to_string_lossy()
        .into_owned()
}
impl Registrations {
    pub fn new(log: Arc<RootStore>) -> Self {
        Self { log }
    }

    pub async fn list(&self) -> Result<BTreeMap<String, Installation>, String> {
        let mut result = BTreeMap::new();
        #[cfg(windows)]
        let mut legacy = Vec::new();
        let mut after = None;
        loop {
            let page = self
                .log
                .plugin_data_scan(
                    &namespace(),
                    Scan {
                        prefix: PREFIX.into(),
                        after,
                    },
                )
                .await
                .map_err(|error| error.to_string())?;
            for entry in page.entries {
                if let Data::Present(value) = entry.record.data {
                    let record: Registration =
                        serde_json::from_value(value).map_err(|error| error.to_string())?;
                    #[cfg(windows)]
                    if record.path.starts_with(r"\\?\") {
                        legacy.push((normalize_listed_path(record.path), record.installation));
                        continue;
                    }
                    result.insert(record.path, record.installation);
                }
            }
            match page.next_after {
                Some(next) => after = Some(next),
                None => {
                    #[cfg(windows)]
                    for (path, installation) in legacy {
                        result.entry(path).or_insert(installation);
                    }
                    return Ok(result);
                }
            }
        }
    }
    async fn read_key(
        &self,
        storage_key: &str,
    ) -> Result<(Option<u64>, Option<Installation>), String> {
        let record = self
            .log
            .plugin_data(&namespace(), storage_key)
            .await
            .map_err(|error| error.to_string())?;
        let revision = record.as_ref().map(|record| record.revision);
        let installation = match record.map(|record| record.data) {
            Some(Data::Present(value)) => Some(
                serde_json::from_value::<Registration>(value)
                    .map_err(|error| error.to_string())?
                    .installation,
            ),
            Some(Data::Deleted) | None => None,
        };
        Ok((revision, installation))
    }
    pub async fn read(&self, path: &str) -> Result<Current, String> {
        let (primary, installation) = self.read_key(&key(path)).await?;
        #[cfg(windows)]
        let (installation, legacy) = if let Some(legacy_path) = legacy_windows_path(path) {
            let legacy_key = key(&legacy_path);
            let (legacy_revision, legacy_installation) = self.read_key(&legacy_key).await?;
            let has_legacy = legacy_installation.is_some();
            (
                installation.or(legacy_installation),
                has_legacy.then_some((legacy_key, legacy_revision)),
            )
        } else {
            (installation, None)
        };
        Ok(Current {
            revision: Revision {
                primary,
                #[cfg(windows)]
                legacy,
            },
            installation,
        })
    }
    pub async fn write(
        &self,
        path: &str,
        revision: Revision,
        installation: Option<Installation>,
    ) -> Result<(), String> {
        let data = match installation {
            Some(installation) => Data::Present(
                serde_json::to_value(Registration {
                    path: path.into(),
                    installation,
                })
                .map_err(|error| error.to_string())?,
            ),
            None => Data::Deleted,
        };
        let primary_mutation = Mutation {
            key: key(path),
            expected_revision: revision.primary,
            data,
        };
        #[cfg(windows)]
        let mutations = match revision.legacy {
            Some((legacy_key, legacy_revision)) => vec![
                primary_mutation,
                Mutation {
                    key: legacy_key,
                    expected_revision: legacy_revision,
                    data: Data::Deleted,
                },
            ],
            None => vec![primary_mutation],
        };
        #[cfg(not(windows))]
        let mutations = vec![primary_mutation];
        self.log
            .plugin_data_batch(&namespace(), mutations)
            .await
            .map_err(|error| error.to_string())?;
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use maka_event_log::root::{RootNamespaces, RootOwner};
    use maka_skills_api::contract::SourceSnapshot;

    #[tokio::test]
    async fn windows_registrations_read_migrate_and_delete_legacy_verbatim_keys() {
        let temporary = tempfile::tempdir().unwrap();
        let root = Arc::new(
            RootOwner::create(
                &temporary.path().join("private"),
                &RootNamespaces {
                    ownership: temporary.path().join("owners"),
                    control: temporary.path().join("control"),
                },
            )
            .unwrap(),
        );
        let log = Arc::new(
            RootStore::open(root, maka_event_log::ROOT_MIGRATIONS)
                .await
                .unwrap(),
        );
        let registrations = Registrations::new(log.clone());

        let canonical = r"C:\Users\Alice\.maka\skills\demo";
        let legacy = r"\\?\C:\Users\Alice\.maka/skills\demo";
        assert_eq!(legacy_windows_path(canonical).as_deref(), Some(legacy));

        let initial = Installation {
            source: SourceSnapshot::Directory {
                path: r"C:\Users\Alice\repo".into(),
            },
            directory: "demo".into(),
        };
        log.plugin_data_batch(
            &namespace(),
            vec![Mutation {
                key: key(legacy),
                expected_revision: None,
                data: Data::Present(
                    serde_json::to_value(Registration {
                        path: legacy.into(),
                        installation: initial.clone(),
                    })
                    .unwrap(),
                ),
            }],
        )
        .await
        .unwrap();

        let listed = registrations.list().await.unwrap();
        assert_eq!(listed.get(canonical), Some(&initial));

        let current = registrations.read(canonical).await.unwrap();
        assert_eq!(current.installation, Some(initial.clone()));

        let updated = Installation {
            source: SourceSnapshot::Directory {
                path: r"C:\Users\Alice\repo-v2".into(),
            },
            directory: "demo".into(),
        };
        registrations
            .write(canonical, current.revision, Some(updated.clone()))
            .await
            .unwrap();
        assert_eq!(
            registrations.read(canonical).await.unwrap().installation,
            Some(updated.clone())
        );
        assert_eq!(registrations.read_key(&key(legacy)).await.unwrap().1, None);
        assert_eq!(
            registrations.list().await.unwrap().get(canonical),
            Some(&updated)
        );

        let current = registrations.read(canonical).await.unwrap();
        registrations
            .write(canonical, current.revision, None)
            .await
            .unwrap();
        assert!(registrations.list().await.unwrap().is_empty());
    }
}
