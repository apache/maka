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

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::Value;

pub(super) const BYTE_MARKER: &str = "__BENCH_LARGE_OUT_OK__ bytes=";

enum Evidence {
    Missing,
    Verified,
    Archive(PathBuf),
}

pub(super) async fn verify(result: &Value, workspace: &Path, bytes: usize) -> bool {
    match evidence(result, bytes) {
        Evidence::Verified => true,
        Evidence::Archive(path) => {
            let workspace = workspace.to_owned();
            match tokio::task::spawn_blocking(move || verify_archive(&workspace, &path, bytes))
                .await
            {
                Ok(verified) => verified,
                Err(error) => {
                    tracing::error!(%error, "large-output archive verification task failed");
                    false
                }
            }
        }
        Evidence::Missing => false,
    }
}

fn marked_bytes(text: &str) -> Option<usize> {
    let (prefix, mark) = text.rsplit_once(BYTE_MARKER)?;
    let valid_start = prefix.is_empty()
        || prefix.ends_with('\n')
        || prefix.ends_with("\\n")
        || prefix.ends_with('"');
    if !valid_start {
        return None;
    }
    let digits = mark.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let rest = &mark[digits..];
    let valid_end = rest.is_empty()
        || rest.starts_with('\n')
        || rest.starts_with('\r')
        || rest.starts_with("\\n")
        || rest.starts_with('"');
    if !valid_end {
        return None;
    }
    mark[..digits].parse().ok()
}

fn stdout_verified(text: &str, bytes: usize, complete: bool) -> bool {
    marked_bytes(text).map_or(complete && text.len() >= bytes, |actual| actual == bytes)
}

fn evidence(result: &Value, bytes: usize) -> Evidence {
    match result {
        Value::String(text) => {
            if text.trim_start().starts_with('{')
                && let Ok(parsed) = serde_json::from_str::<Value>(text)
            {
                return evidence(&parsed, bytes);
            }
            if text.lines().take(5).any(|line| {
                line.strip_prefix("Process exited with code ")
                    .is_some_and(|code| code != "0")
            }) {
                return Evidence::Missing;
            }
            if marked_bytes(text) == Some(bytes) {
                return Evidence::Verified;
            }
            if let Some(path) = text.lines().find_map(|line| {
                line.strip_prefix("Output too large")
                    .and_then(|line| line.split_once("Full output saved to: "))
                    .map(|(_, path)| path.trim())
            }) {
                return Evidence::Archive(PathBuf::from(path));
            }
            if stdout_verified(text, bytes, !text.starts_with("<persisted-output>")) {
                Evidence::Verified
            } else {
                Evidence::Missing
            }
        }
        Value::Array(parts) => parts
            .iter()
            .map(|part| evidence(&part["text"], bytes))
            .find(|evidence| !matches!(evidence, Evidence::Missing))
            .unwrap_or(Evidence::Missing),
        Value::Object(_) => {
            let shell = result.get("value").unwrap_or(result);
            let page = &result["page"];
            if [result, shell, &page["metadata"]].iter().any(|data| {
                super::result_failed(data)
                    || ["exitCode", "exit_code"]
                        .iter()
                        .any(|key| data.get(key).is_some_and(|code| code != 0))
            }) {
                return Evidence::Missing;
            }
            let output = shell.get("output").unwrap_or(shell);
            let complete = output["stdoutTruncated"] != true && output["truncated"] != true;
            if [
                &output["stdoutProof"],
                &output["stderr"],
                &result["tailPreview"],
                &page["content"],
            ]
            .iter()
            .filter_map(|value| value.as_str())
            .any(|text| marked_bytes(text) == Some(bytes))
                || [&output["stdout"], &output["text"]]
                    .iter()
                    .filter_map(|value| value.as_str())
                    .any(|text| stdout_verified(text, bytes, complete))
            {
                return Evidence::Verified;
            }
            if let Some(path) = output["archivePath"].as_str() {
                return Evidence::Archive(PathBuf::from(path));
            }
            Evidence::Missing
        }
        _ => Evidence::Missing,
    }
}

fn verify_archive(workspace: &Path, path: &Path, bytes: usize) -> bool {
    if !path.is_absolute() {
        return false;
    }
    // A harness can return a path in its registered workspace or its isolated lane
    // home. Never open arbitrary paths supplied in a tool receipt.
    let Ok(workspace) = workspace.canonicalize() else {
        return false;
    };
    let Ok(path) = path.canonicalize() else {
        return false;
    };
    let in_lane_home = workspace
        .file_name()
        .is_some_and(|name| name == "workspace")
        && workspace.parent().is_some_and(|lane| {
            path.starts_with(lane.join("isolated"))
                || lane
                    .parent()
                    .is_some_and(|harness_dir| path.starts_with(harness_dir.join("shared-state")))
        });
    let temp_roots = [std::env::temp_dir(), PathBuf::from("/tmp")];
    let in_bench_tmp = temp_roots.iter().any(|root| {
        root.canonicalize().ok().is_some_and(|tmp| {
            path.strip_prefix(&tmp).ok().is_some_and(|rel| {
                rel.components().next().is_some_and(|first| {
                    first
                        .as_os_str()
                        .to_str()
                        .is_some_and(|name| name.starts_with("hb-"))
                })
            })
        })
    });
    if !path.starts_with(&workspace) && !in_lane_home && !in_bench_tmp {
        return false;
    }
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    if !metadata.is_file() || metadata.len() < bytes as u64 {
        return false;
    }
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut tail = [0; 256];
    let count = metadata.len().min(tail.len() as u64) as usize;
    file.seek(SeekFrom::End(-(count as i64))).is_ok()
        && file.read_exact(&mut tail[..count]).is_ok()
        && marked_bytes(&String::from_utf8_lossy(&tail[..count]))
            .map_or(metadata.len() == bytes as u64, |actual| actual == bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn local_archive_is_read_only_evidence_from_the_registered_lane() {
        let root = std::env::temp_dir().join(format!("mock-ai-archive-{:016x}", fastrand::u64(..)));
        let workspace = root.join("lane/workspace");
        let isolated = root.join("lane/isolated");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&isolated).unwrap();
        let inside = isolated.join("output.txt");
        let outside = root.join("output.txt");
        let archived = format!("{}\n__BENCH_LARGE_OUT_OK__ bytes=256\n", "x".repeat(256));
        std::fs::write(&inside, &archived).unwrap();
        std::fs::write(&outside, &archived).unwrap();
        let notice = |path: &Path| {
            json!(format!(
                "Output too large (256B). Full output saved to: {}",
                path.display()
            ))
        };
        let permitted = verify(&notice(&inside), &workspace, 256).await;
        let denied = verify(&notice(&outside), &workspace, 256).await;
        std::fs::write(&inside, "short preview").unwrap();
        let short = verify(&notice(&inside), &workspace, 256).await;
        std::fs::remove_dir_all(&root).unwrap();
        assert!(permitted);
        assert!(!denied);
        assert!(!short);
    }

    #[tokio::test]
    async fn verifies_full_utf8_stdout_without_a_marker_but_not_a_truncated_preview() {
        let workspace = Path::new("/unused");
        let stdout = "雪ab"; // Five UTF-8 bytes.
        assert!(
            verify(
                &json!({"exitCode":0,"output":{"stdout":stdout}}),
                workspace,
                5
            )
            .await
        );
        assert!(
            !verify(
                &json!({"exitCode":0,"output":{"stdout":stdout}}),
                workspace,
                6
            )
            .await
        );
        assert!(
            !verify(
                &json!({"exitCode":0,"output":{"stdout":stdout,"stdoutTruncated":true}}),
                workspace,
                5
            )
            .await
        );
    }
}
