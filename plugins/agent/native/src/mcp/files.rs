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

//! Portable MCP configuration is normalized once at the filesystem boundary.
use cap_std::fs::{Dir, OpenOptions};
use maka_agent_facts::configuration::mcp::{ServerConfiguration, Transport};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::{self, Read},
    path::{Path, PathBuf},
};

const FILENAME: &str = "mcp.json";

#[derive(Clone, Debug, Default, Serialize)]
pub(super) struct FileConfiguration {
    pub path: Option<PathBuf>,
    content_digest: Option<String>,
    // A disabled entry masks an inherited server with the same name.
    pub servers: BTreeMap<String, Option<ServerConfiguration>>,
    #[serde(skip)]
    pub server_locations: BTreeMap<String, maka_skills::LocationId>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    #[serde(rename = "type")]
    transport: Option<String>,
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    cwd: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    pass_env: Vec<String>,
    url: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    header_env: BTreeMap<String, String>,
    #[serde(default)]
    disabled: bool,
    tools: Option<Vec<String>>,
    #[serde(default)]
    read_only_tools: Vec<String>,
    #[serde(default)]
    preapproved: bool,
    startup_timeout_ms: Option<u64>,
    call_timeout_ms: Option<u64>,
}

pub(crate) struct DocumentFile {
    pub value: serde_json::Value,
    pub revision: String,
}
pub(crate) fn document(dir: &Dir) -> Result<DocumentFile, String> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = match dir.open_with(FILENAME, &options) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if dir.symlink_metadata(FILENAME).is_ok() {
                return Err("MCP configuration is unavailable".into());
            }
            return Ok(DocumentFile {
                value: serde_json::json!({"mcpServers":{}}),
                revision: maka_agent_facts::artifact::content_digest(b""),
            });
        }
        Err(_) => return Err("MCP configuration is unavailable".into()),
    };
    if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Err("MCP configuration must be a regular file".into());
    }
    let mut bytes = Vec::new();
    (&file)
        .read_to_end(&mut bytes)
        .map_err(|_| "MCP configuration is unavailable")?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|error| {
        format!(
            "Invalid MCP configuration at line {}, column {}",
            error.line(),
            error.column()
        )
    })?;
    if !value.is_object()
        || value
            .get("mcpServers")
            .is_some_and(|servers| !servers.is_object())
    {
        return Err("MCP configuration must contain an object of mcpServers".into());
    }
    Ok(DocumentFile {
        value,
        revision: maka_agent_facts::artifact::content_digest(&bytes),
    })
}
pub(crate) fn normalize_server(
    name: &str,
    value: serde_json::Value,
    directory: &Path,
) -> Result<Option<ServerConfiguration>, String> {
    let entry: Entry =
        serde_json::from_value(value).map_err(|_| "Invalid MCP server configuration")?;
    if entry.disabled {
        return Ok(None);
    }
    entry.normalize(name.into(), directory).map(Some)
}
pub(crate) fn validate_server(
    name: &str,
    value: serde_json::Value,
    directory: &Path,
) -> Result<(), String> {
    normalize_server(name, value, directory).map(|_| ())
}
pub(crate) fn server_config_digest(config: &ServerConfiguration) -> String {
    maka_agent_facts::artifact::content_digest(
        &serde_json::to_vec(config).expect("normalized MCP server configuration"),
    )
}
fn configuration(
    documents: Vec<(PathBuf, maka_skills::LocationId, DocumentFile)>,
) -> Result<FileConfiguration, String> {
    let mut result = FileConfiguration::default();
    let mut raw = BTreeMap::new();
    let mut revisions = Vec::new();
    for (directory, location_id, file) in documents {
        if file.revision == maka_agent_facts::artifact::content_digest(b"") {
            continue;
        }
        result.path = Some(directory.join(FILENAME));
        revisions.push((directory.clone(), file.revision));
        if let Some(servers) = file.value["mcpServers"].as_object() {
            for (name, value) in servers {
                raw.insert(
                    name.clone(),
                    (directory.clone(), location_id, value.clone()),
                );
            }
        }
    }
    for (name, (directory, location_id, value)) in raw {
        let entry: Entry =
            serde_json::from_value(value).map_err(|_| "Invalid MCP server configuration")?;
        let server = if entry.disabled {
            None
        } else {
            Some(entry.normalize(name.clone(), &directory)?)
        };
        result.server_locations.insert(name.clone(), location_id);
        result.servers.insert(name, server);
    }
    result.content_digest = result.path.as_ref().map(|_| {
        maka_agent_facts::artifact::content_digest(
            &serde_json::to_vec(&revisions).expect("MCP file revisions"),
        )
    });
    Ok(result)
}
pub(super) fn global(home: Option<(&Dir, &Path)>) -> Result<FileConfiguration, String> {
    match home {
        Some((home, path)) => layered_locations(
            home,
            path,
            maka_skills::LocationId::UserAgents,
            maka_skills::LocationId::UserMaka,
        ),
        None => Ok(FileConfiguration::default()),
    }
}
pub(super) fn layered(root: &Dir, path: &Path) -> Result<FileConfiguration, String> {
    layered_locations(
        root,
        path,
        maka_skills::LocationId::ProjectAgents,
        maka_skills::LocationId::ProjectMaka,
    )
}
fn layered_locations(
    root: &Dir,
    path: &Path,
    agents: maka_skills::LocationId,
    maka: maka_skills::LocationId,
) -> Result<FileConfiguration, String> {
    use cap_fs_ext::DirExt;
    let mut documents = Vec::new();
    for (name, location_id) in [(".agents", agents), (".maka", maka)] {
        let directory = match root.open_dir_nofollow(name) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Err("MCP configuration directory is unavailable".into()),
        };
        documents.push((path.join(name), location_id, document(&directory)?));
    }
    configuration(documents)
}
impl Entry {
    fn normalize(self, name: String, directory: &Path) -> Result<ServerConfiguration, String> {
        let invalid = || "Invalid or unsupported MCP server transport configuration".to_owned();
        let transport = match (self.command, self.url) {
            (Some(command), None)
                if self.transport.as_deref().is_none_or(|kind| kind == "stdio")
                    && self.headers.is_empty()
                    && self.header_env.is_empty() =>
            {
                let cwd = self
                    .cwd
                    .map(PathBuf::from)
                    .unwrap_or_else(|| directory.to_owned());
                let cwd = if cwd.is_absolute() {
                    cwd
                } else {
                    directory.join(cwd)
                };
                let command_path = Path::new(&command);
                let command = if command_path.is_relative() && command_path.components().count() > 1
                {
                    cwd.join(command_path)
                        .to_str()
                        .ok_or_else(invalid)?
                        .to_owned()
                } else {
                    command
                };
                Transport::Stdio {
                    command,
                    args: self.args,
                    cwd: cwd.to_str().ok_or_else(invalid)?.into(),
                    env: self.env,
                    pass_env: self.pass_env,
                }
            }
            (None, Some(url))
                if self.transport.as_deref().is_none_or(|kind| {
                    matches!(kind, "http" | "streamable-http" | "streamable_http")
                }) && self.args.is_empty()
                    && self.cwd.is_none()
                    && self.env.is_empty()
                    && self.pass_env.is_empty() =>
            {
                Transport::StreamableHttp {
                    url,
                    headers: self.headers,
                    header_env: self.header_env,
                }
            }
            _ => return Err(invalid()),
        };
        let config = ServerConfiguration {
            name,
            transport,
            tools: self.tools,
            read_only_tools: self.read_only_tools,
            preapproved: self.preapproved,
            startup_timeout_ms: self.startup_timeout_ms.unwrap_or(10_000),
            call_timeout_ms: self.call_timeout_ms.unwrap_or(120_000),
        };
        maka_mcp::validate(&config)?;
        Ok(config)
    }
}

pub(super) fn merge(
    base: &[ServerConfiguration],
    layers: &[&FileConfiguration],
) -> Vec<ServerConfiguration> {
    let mut servers: BTreeMap<_, _> = base
        .iter()
        .cloned()
        .map(|config| (config.name.clone(), config))
        .collect();
    for layer in layers {
        for (name, config) in &layer.servers {
            match config {
                Some(config) => {
                    servers.insert(name.clone(), config.clone());
                }
                None => {
                    servers.remove(name);
                }
            }
        }
    }
    servers.into_values().collect()
}
