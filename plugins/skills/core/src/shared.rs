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

use crate::{
    DiscoveredSkill, DiscoverySnapshot, SkillDocument, SkillLocation, SkillScope, SkillSource,
};
use maka_agent_facts::artifact::content_digest;
use serde::Deserialize;
use std::{
    io,
    path::{Path, PathBuf},
};

pub const SHARED_CONFIG_STATE: &str = "shared-config.json";

pub fn validate_shared_skill(name: &str, markdown: &str) -> Result<(), String> {
    document(name, markdown).map(|_| ())
}

fn document(name: &str, markdown: &str) -> Result<SkillDocument, String> {
    let document = crate::parse(markdown)
        .map_err(|error| format!("invalid shared skill {name}: {:?}", error.issues))?;
    if document.manifest.name != name {
        return Err(format!(
            "shared skill {name} has a different frontmatter name"
        ));
    }
    Ok(document)
}

#[derive(Deserialize)]
struct LocalState {
    adopted: Option<Adopted>,
}

#[derive(Deserialize)]
struct Adopted {
    config: Manifest,
}

#[derive(Deserialize)]
struct Manifest {
    skills: Vec<Skill>,
}

#[derive(Deserialize)]
struct Skill {
    name: String,
    markdown: String,
}

impl DiscoverySnapshot {
    pub fn include_shared_skills(&mut self, root: &Path, precedence: usize) -> Result<(), String> {
        let state = match std::fs::read(root.join(SHARED_CONFIG_STATE)) {
            Ok(bytes) => serde_json::from_slice::<LocalState>(&bytes).map_err(|e| e.to_string())?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.to_string()),
        };
        let Some(adopted) = state
            .adopted
            .filter(|adopted| !adopted.config.skills.is_empty())
        else {
            return Ok(());
        };
        for skill in adopted.config.skills {
            let root = PathBuf::from("shared");
            let document = document(&skill.name, &skill.markdown)?;
            self.inventory.push(DiscoveredSkill {
                location: SkillLocation {
                    reference: format!("shared:{}", skill.name),
                    path: root.join(&skill.name),
                    discovery_root: root,
                    id: skill.name,
                    scope: SkillScope::Custom,
                    source: SkillSource::Maka,
                    precedence,
                },
                document: std::sync::Arc::new(document),
                content_sha256: content_digest(skill.markdown.as_bytes()),
                shadowed_by: None,
                resources: Default::default(),
            });
        }
        self.resolve_precedence();
        Ok(())
    }
}
