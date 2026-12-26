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

use reqwest::Url;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Component, Path};

pub const DEFAULT_MIRRORS: &[&str] = &["https://huggingface.co", "https://hf-mirror.com"];
pub const ALLOWED_MIRROR_HOSTS: &[&str] = &["huggingface.co", "hf-mirror.com"];
const MAX_REVISION_CHARS: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelFileSpec {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CuratedModelSpec {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub languages: String,
    pub repo: String,
    pub revision: String,
    pub files: Vec<ModelFileSpec>,
}

impl CuratedModelSpec {
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }
}

pub fn curated_models() -> Vec<CuratedModelSpec> {
    vec![
        CuratedModelSpec {
            id: "whisper-base".into(),
            name: "Whisper Base".into(),
            summary: "Fast multilingual speech recognition for everyday dictation".into(),
            languages: "Multilingual".into(),
            repo: "ggerganov/whisper.cpp".into(),
            revision: "5359861c739e955e79d9a303bcbc70fb988958b1".into(),
            files: vec![ModelFileSpec {
                path: "ggml-base.bin".into(),
                size: 147_964_211,
                sha256: "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe".into(),
            }],
        },
        CuratedModelSpec {
            id: "sensevoice-small".into(),
            name: "SenseVoice Small".into(),
            summary: "Low-latency CJK and English recognition optimized for desktop CPUs".into(),
            languages: "Chinese · English · Japanese · Korean".into(),
            repo: "csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17".into(),
            revision: "4181938a9976f5080d0b5d40d65c08cb7c6a0945".into(),
            files: vec![
                ModelFileSpec {
                    path: "model.int8.onnx".into(),
                    size: 239_397_112,
                    sha256: "9b1b1c48b63a02d9d4567b7b7d72d973a5a8a7e5c57f3d5397e2f4b50c3d9b41"
                        .into(),
                },
                ModelFileSpec {
                    path: "tokens.txt".into(),
                    size: 259_008,
                    sha256: "3d8417c0976f0520025a3ad4a2b695163db37a0124ef706f58b6f3641a1e04b2"
                        .into(),
                },
            ],
        },
        CuratedModelSpec {
            id: "whisper-large-v3-turbo".into(),
            name: "Whisper Large v3 Turbo".into(),
            summary: "High-accuracy multilingual transcription with quantized weights".into(),
            languages: "Multilingual".into(),
            repo: "ggerganov/whisper.cpp".into(),
            revision: "5359861c739e955e79d9a303bcbc70fb988958b1".into(),
            files: vec![ModelFileSpec {
                path: "ggml-large-v3-turbo-q5_0.bin".into(),
                size: 574_041_195,
                sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c1ece8291bf39907dbc9".into(),
            }],
        },
    ]
}

pub fn find_curated_model<'a>(
    catalog: &'a [CuratedModelSpec],
    model_id: &str,
) -> Option<&'a CuratedModelSpec> {
    catalog.iter().find(|spec| spec.id == model_id)
}

pub fn validate_model_id(model_id: &str) -> Result<(), String> {
    if model_id.is_empty()
        || model_id.len() > 64
        || model_id == "."
        || model_id == ".."
        || model_id.contains("..")
        || !model_id.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.')
        })
    {
        return Err("Invalid managed dictation model identifier".into());
    }
    Ok(())
}

pub fn validate_revision(revision: &str) -> Result<(), String> {
    if revision.is_empty()
        || revision.len() > MAX_REVISION_CHARS
        || revision == "."
        || revision == ".."
        || revision.contains("..")
        || !revision
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err("Invalid model revision".into());
    }
    Ok(())
}

pub fn validate_relative_file_path(relative: &str) -> Result<&Path, String> {
    if relative.is_empty()
        || relative.contains('\\')
        || relative.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return Err("Invalid model file path".into());
    }
    let path = Path::new(relative);
    if path.is_absolute() {
        return Err("Model file path must be relative".into());
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal = true,
            _ => return Err("Model file path must not traverse directories".into()),
        }
    }
    if !has_normal {
        return Err("Model file path must not be empty".into());
    }
    Ok(path)
}

fn is_allowed_mirror_host(host: &str) -> bool {
    let normalized = host.trim_end_matches('.').to_ascii_lowercase();
    ALLOWED_MIRROR_HOSTS
        .iter()
        .any(|allowed| normalized == *allowed || normalized.ends_with(&format!(".{allowed}")))
}

fn is_disallowed_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        // Shared address space / CGNAT (100.64.0.0/10) and benchmark/reserved blocks.
        || (a == 100 && (64..=127).contains(&b))
        || (a == 198 && (b == 18 || b == 19))
        || a >= 240
}

fn is_disallowed_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_disallowed_ipv4(mapped);
    }
    let seg0 = ip.segments()[0];
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        // Unique local (fc00::/7) and link-local unicast (fe80::/10).
        || (seg0 & 0xfe00) == 0xfc00
        || (seg0 & 0xffc0) == 0xfe80
}

pub fn is_safe_download_redirect_url(url: &Url) -> bool {
    if url.scheme() != "https" {
        return false;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let normalized = host.trim_end_matches('.').to_ascii_lowercase();
    if normalized.is_empty()
        || normalized == "localhost"
        || normalized.ends_with(".localhost")
        || normalized.ends_with(".local")
        || normalized.ends_with(".internal")
    {
        return false;
    }
    if let Ok(ip) = normalized
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
    {
        return match ip {
            IpAddr::V4(v4) => !is_disallowed_ipv4(v4),
            IpAddr::V6(v6) => !is_disallowed_ipv6(v6),
        };
    }
    true
}

pub fn resolve_file_url(
    mirror_base: &str,
    repo: &str,
    revision: &str,
    file_path: &str,
) -> Result<Url, String> {
    resolve_file_url_inner(mirror_base, repo, revision, file_path, true)
}

pub fn resolve_file_url_unrestricted(
    mirror_base: &str,
    repo: &str,
    revision: &str,
    file_path: &str,
) -> Result<Url, String> {
    resolve_file_url_inner(mirror_base, repo, revision, file_path, false)
}

fn resolve_file_url_inner(
    mirror_base: &str,
    repo: &str,
    revision: &str,
    file_path: &str,
    enforce_allowlist: bool,
) -> Result<Url, String> {
    validate_relative_file_path(file_path)?;
    validate_revision(revision)?;
    let mut url = Url::parse(mirror_base).map_err(|_| "Invalid model mirror URL".to_owned())?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Model mirror URL must not contain credentials, query, or fragment".into());
    }
    if enforce_allowlist {
        if url.scheme() != "https" {
            return Err("Model mirror URL must use https".into());
        }
        let host = url
            .host_str()
            .ok_or_else(|| "Model mirror URL is missing host".to_owned())?;
        if !is_allowed_mirror_host(host) {
            return Err("Model mirror host is not in the curated allowlist".into());
        }
    } else if !matches!(url.scheme(), "https" | "http") {
        return Err("Model mirror URL must use http or https".into());
    }
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|_| "Invalid model mirror URL".to_owned())?;
        segments.pop_if_empty();
        let mut repo_segments = 0usize;
        for seg in repo.split('/') {
            if seg.is_empty()
                || seg == "."
                || seg == ".."
                || seg.contains('\\')
                || seg.bytes().any(|b| b < 0x20 || b == 0x7f)
            {
                return Err("Invalid model repository path".into());
            }
            segments.push(seg);
            repo_segments += 1;
        }
        if repo_segments == 0 {
            return Err("Invalid model repository path".into());
        }
        segments.push("resolve");
        segments.push(revision);
        for seg in file_path.split('/') {
            segments.push(seg);
        }
    }
    Ok(url)
}
