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

use base64::{Engine as _, engine::general_purpose::STANDARD};
use maka_agent_facts::configuration::policy::{
    DictationAudioDestination, DictationPolicy, DictationTarget,
};
use maka_config::ConfigurationStore;
use maka_event_log::root::{RootNamespaces, RootOwner};
use maka_settings_native::contract::DictationInput;
use maka_settings_native::dictation::catalog::{CuratedModelSpec, ModelFileSpec};
use maka_settings_native::dictation::models::{ManagedLocalModelPhase, ManagedModelManager};
use maka_settings_native::dictation::sidecar::{
    SidecarAuthError, SidecarManager, SidecarRuntimeSpec, validate_sidecar_request_headers,
};
use maka_settings_native::dictation::{
    dictation_status_with_managed, transcribe_inner_with_managed,
};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn sample_wav_b64() -> String {
    let mut wav = Vec::from(*b"RIFF\x24\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00\x80\x3e\x00\x00\x00\x7d\x00\x00\x02\x00\x10\x00data\x00\x00\x00\x00");
    wav.extend_from_slice(&[0u8; 32]);
    STANDARD.encode(wav)
}

async fn test_store() -> (tempfile::TempDir, ConfigurationStore) {
    let temp = tempfile::tempdir().unwrap();
    let owner = Arc::new(
        RootOwner::create(temp.path(), &RootNamespaces::for_current_account().unwrap()).unwrap(),
    );
    let store = ConfigurationStore::for_root(owner).await.unwrap();
    (temp, store)
}

#[tokio::test]
async fn downloader_supports_mirror_fallback_range_resume_sha256_rejection_and_cancel_cleanup() {
    let payload: Vec<u8> = (0..16384u32).map(|i| (i % 251) as u8).collect();
    let digest = sha256_hex(&payload);
    let split_at = 6000usize;

    let failing_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let failing_addr = failing_listener.local_addr().unwrap();
    let failing_hits = Arc::new(AtomicUsize::new(0));
    let failing_hits_bg = failing_hits.clone();
    let failing_server = tokio::spawn(async move {
        while let Ok((mut socket, _)) = failing_listener.accept().await {
            failing_hits_bg.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 2048];
            let _ = socket.read(&mut buf).await;
            let _ = socket
                .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
        }
    });

    let mirror2_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mirror2_addr = mirror2_listener.local_addr().unwrap();
    let saw_range_resume = Arc::new(AtomicUsize::new(0));
    let saw_range_resume_bg = saw_range_resume.clone();
    let payload_bg = payload.clone();
    let mirror2_server = tokio::spawn(async move {
        let mut req_num = 0usize;
        while let Ok((mut socket, _)) = mirror2_listener.accept().await {
            req_num += 1;
            let mut buf = [0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let range_start = req
                .lines()
                .find(|l| l.to_ascii_lowercase().starts_with("range:"))
                .and_then(|l| l.split('=').nth(1))
                .and_then(|r| r.split('-').next())
                .and_then(|s| s.trim().parse::<usize>().ok());

            if req.contains("/corrupt.bin") {
                let mut bad = payload_bg.clone();
                bad[0] ^= 0xff;
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bad.len()
                );
                let _ = socket.write_all(hdr.as_bytes()).await;
                let _ = socket.write_all(&bad).await;
                continue;
            }

            if req.contains("/slow.bin") {
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload_bg.len()
                );
                let _ = socket.write_all(hdr.as_bytes()).await;
                let _ = socket.write_all(&payload_bg[..2048]).await;
                let _ = socket.flush().await;
                tokio::time::sleep(Duration::from_secs(10)).await;
                continue;
            }

            if req_num == 1 && range_start.is_none() {
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload_bg.len()
                );
                let _ = socket.write_all(hdr.as_bytes()).await;
                let _ = socket.write_all(&payload_bg[..split_at]).await;
                let _ = socket.flush().await;
            } else if let Some(start) = range_start {
                saw_range_resume_bg.fetch_add(1, Ordering::SeqCst);
                let slice = &payload_bg[start..];
                let hdr = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    start,
                    payload_bg.len() - 1,
                    payload_bg.len(),
                    slice.len()
                );
                let _ = socket.write_all(hdr.as_bytes()).await;
                let _ = socket.write_all(slice).await;
            }
        }
    });

    let temp = tempfile::tempdir().unwrap();
    let catalog = vec![
        CuratedModelSpec {
            id: "test-whisper".into(),
            name: "Test Whisper".into(),
            summary: "Test model".into(),
            languages: "Multilingual".into(),
            repo: "test/repo".into(),
            revision: "rev1".into(),
            files: vec![ModelFileSpec {
                path: "weights.bin".into(),
                size: payload.len() as u64,
                sha256: digest.clone(),
            }],
        },
        CuratedModelSpec {
            id: "bad-sha-model".into(),
            name: "Bad SHA Model".into(),
            summary: "Corrupt test".into(),
            languages: "Multilingual".into(),
            repo: "test/repo".into(),
            revision: "rev1".into(),
            files: vec![ModelFileSpec {
                path: "corrupt.bin".into(),
                size: payload.len() as u64,
                sha256: digest.clone(),
            }],
        },
        CuratedModelSpec {
            id: "slow-cancel-model".into(),
            name: "Slow Cancel Model".into(),
            summary: "Cancel test".into(),
            languages: "Multilingual".into(),
            repo: "test/repo".into(),
            revision: "rev1".into(),
            files: vec![ModelFileSpec {
                path: "slow.bin".into(),
                size: payload.len() as u64,
                sha256: digest,
            }],
        },
    ];
    let manager = ManagedModelManager::with_catalog_and_mirrors(
        temp.path().join("dictation-models"),
        catalog,
        vec![
            format!("http://{failing_addr}"),
            format!("http://{mirror2_addr}"),
        ],
    );

    manager.start_download("test-whisper", None).unwrap();
    manager.wait_for_download("test-whisper").await;
    let paused = manager.status_for("test-whisper", None).unwrap();
    assert_eq!(paused.phase, ManagedLocalModelPhase::Failed);
    assert!(paused.resumable, "partial .part must mark model resumable");
    assert_eq!(paused.downloaded_bytes, split_at as u64);
    assert!(failing_hits.load(Ordering::SeqCst) >= 1);
    assert!(manager.installed_model_dir("test-whisper").is_none());

    manager.start_download("test-whisper", None).unwrap();
    manager.wait_for_download("test-whisper").await;
    let installed = manager
        .status_for("test-whisper", Some("test-whisper"))
        .unwrap();
    assert_eq!(installed.phase, ManagedLocalModelPhase::Installed);
    assert_eq!(installed.downloaded_bytes, payload.len() as u64);
    assert!(installed.active);
    assert_eq!(
        installed.audio_destination,
        DictationAudioDestination::DeviceOnly
    );
    assert!(saw_range_resume.load(Ordering::SeqCst) >= 1);
    let installed_dir = manager.installed_model_dir("test-whisper").unwrap();
    assert!(installed_dir.join("manifest.verified.json").is_file());
    assert!(installed_dir.join("weights.bin").is_file());
    assert!(!installed_dir.join(".staging").exists());

    manager.start_download("bad-sha-model", None).unwrap();
    manager.wait_for_download("bad-sha-model").await;
    let failed = manager.status_for("bad-sha-model", None).unwrap();
    assert_eq!(failed.phase, ManagedLocalModelPhase::Failed);
    assert!(
        !failed.resumable,
        "corrupt .part must be removed on checksum failure"
    );
    assert!(
        failed
            .error
            .as_deref()
            .is_some_and(|e| e.contains("Checksum verification failed"))
    );
    assert!(manager.installed_model_dir("bad-sha-model").is_none());

    manager.start_download("slow-cancel-model", None).unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    let cancelled = manager
        .cancel_download("slow-cancel-model", true, None)
        .await
        .unwrap();
    assert_eq!(cancelled.phase, ManagedLocalModelPhase::NotInstalled);
    assert_eq!(cancelled.downloaded_bytes, 0);
    assert!(!cancelled.resumable);
    assert!(
        !temp
            .path()
            .join("dictation-models/slow-cancel-model/.staging")
            .exists()
    );

    failing_server.abort();
    mirror2_server.abort();
}

#[tokio::test]
async fn supervised_sidecar_enforces_token_origin_single_slot_idle_unload_and_orphan_exit() {
    assert_eq!(
        validate_sidecar_request_headers(
            Some("Bearer secret"),
            Some("https://evil.example"),
            "secret"
        ),
        Err(SidecarAuthError::ForbiddenOrigin)
    );
    assert_eq!(
        validate_sidecar_request_headers(Some("Bearer wrong"), None, "secret"),
        Err(SidecarAuthError::UnauthorizedToken)
    );
    assert_eq!(
        validate_sidecar_request_headers(Some("Bearer secret"), None, "secret"),
        Ok(())
    );

    let temp = tempfile::tempdir().unwrap();
    let stub_script = temp.path().join("sidecar_stub.mjs");
    let stub_code = r#"
import http from "node:http";
import readline from "node:readline";

const args = process.argv.slice(2);
if (!args.includes("--supervised")) process.exit(2);
const modelIdIdx = args.indexOf("--model-id");
const modelId = modelIdIdx >= 0 ? args[modelIdIdx + 1] : "";

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
let expectedToken = null;
let server = null;

rl.on("line", (line) => {
  if (expectedToken !== null) return;
  const init = JSON.parse(line);
  expectedToken = init.token;
  if (args.includes(expectedToken)) process.exit(3);
  server = http.createServer((req, res) => {
    if (req.headers.origin) {
      res.writeHead(403, { "content-type": "application/json" });
      res.end(JSON.stringify({ error: "forbidden_origin" }));
      return;
    }
    if (req.headers.authorization !== "Bearer " + expectedToken) {
      res.writeHead(401, { "content-type": "application/json" });
      res.end(JSON.stringify({ error: "unauthorized" }));
      return;
    }
    const chunks = [];
    req.on("data", (c) => chunks.push(c));
    req.on("end", () => {
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ text: "transcribed:" + modelId + ":" + process.pid }));
    });
  });
  server.listen(0, "127.0.0.1", () => {
    const addr = server.address();
    process.stdout.write(JSON.stringify({ status: "ready", port: addr.port, modelId }) + "\n");
  });
});

process.stdin.on("end", () => {
  if (server) server.close();
  process.exit(0);
});
"#;
    std::fs::write(&stub_script, stub_code).unwrap();

    let node_bin = std::env::var_os("PATH")
        .and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join(if cfg!(windows) { "node.exe" } else { "node" }))
                .find(|p| p.is_file())
        })
        .expect("node executable must exist for sidecar boundary test");

    let data_a = b"model-a-weights-payload".to_vec();
    let data_b = b"model-b-weights-payload".to_vec();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let da = data_a.clone();
    let db = data_b.clone();
    let file_server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 2048];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let body = if req.contains("a.bin") { &da } else { &db };
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = sock.write_all(hdr.as_bytes()).await;
            let _ = sock.write_all(body).await;
        }
    });

    let catalog = vec![
        CuratedModelSpec {
            id: "model-a".into(),
            name: "Model A".into(),
            summary: "A".into(),
            languages: "EN".into(),
            repo: "test/a".into(),
            revision: "r1".into(),
            files: vec![ModelFileSpec {
                path: "a.bin".into(),
                size: data_a.len() as u64,
                sha256: sha256_hex(&data_a),
            }],
        },
        CuratedModelSpec {
            id: "model-b".into(),
            name: "Model B".into(),
            summary: "B".into(),
            languages: "EN".into(),
            repo: "test/b".into(),
            revision: "r1".into(),
            files: vec![ModelFileSpec {
                path: "b.bin".into(),
                size: data_b.len() as u64,
                sha256: sha256_hex(&data_b),
            }],
        },
    ];
    let models = ManagedModelManager::with_catalog_and_mirrors(
        temp.path().join("dictation-models"),
        catalog,
        vec![format!("http://{addr}")],
    );

    let (_store_tmp, store) = test_store().await;
    store
        .set_dictation(
            0,
            DictationPolicy {
                target: Some(DictationTarget::ManagedLocal {
                    model_id: "model-a".into(),
                }),
                allow_loopback: false,
                language: None,
                prompt: None,
            },
        )
        .await
        .unwrap();

    let sidecar = SidecarManager::new(Some(SidecarRuntimeSpec {
        executable: PathBuf::from(node_bin),
        prefix_args: vec![stub_script.to_string_lossy().into_owned()],
        startup_timeout: Duration::from_secs(10),
        request_timeout: Duration::from_secs(10),
        idle_timeout: Duration::from_millis(350),
    }));

    let status_before = dictation_status_with_managed(&store, Some(&models), Some(&sidecar))
        .await
        .unwrap();
    let resolved_before = status_before.resolved.unwrap();
    assert!(!resolved_before.ready);
    assert_eq!(
        resolved_before.blocked_reason.as_deref(),
        Some("managed_model_not_installed")
    );
    assert_eq!(
        resolved_before.audio_destination,
        Some(DictationAudioDestination::DeviceOnly)
    );
    assert_eq!(resolved_before.endpoint_host, None);

    models.start_download("model-a", Some("model-a")).unwrap();
    models.wait_for_download("model-a").await;
    models.start_download("model-b", Some("model-a")).unwrap();
    models.wait_for_download("model-b").await;

    let status_ready = dictation_status_with_managed(&store, Some(&models), Some(&sidecar))
        .await
        .unwrap();
    assert!(status_ready.resolved.as_ref().unwrap().ready);
    assert_eq!(
        status_ready.resolved.as_ref().unwrap().audio_destination,
        Some(DictationAudioDestination::DeviceOnly)
    );

    let out_a = transcribe_inner_with_managed(
        &store,
        DictationInput {
            connection: None,
            managed_local_model_id: Some("model-a".into()),
            audio: sample_wav_b64(),
            protocol: None,
            model: None,
            language: None,
            prompt: None,
        },
        Some(&models),
        Some(&sidecar),
    )
    .await
    .unwrap();
    assert!(out_a.starts_with("transcribed:model-a:"), "got {out_a}");
    assert_eq!(sidecar.loaded_model_id().await.as_deref(), Some("model-a"));

    let port_a = sidecar.loaded_port().await.expect("live port");
    let raw_client = reqwest::Client::builder().no_proxy().build().unwrap();
    let origin_res = raw_client
        .post(format!("http://127.0.0.1:{port_a}/v1/audio/transcriptions"))
        .header("Origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(origin_res.status().as_u16(), 403);

    let unauth_res = raw_client
        .post(format!("http://127.0.0.1:{port_a}/v1/audio/transcriptions"))
        .header("Authorization", "Bearer wrong-token")
        .send()
        .await
        .unwrap();
    assert_eq!(unauth_res.status().as_u16(), 401);

    let out_b = transcribe_inner_with_managed(
        &store,
        DictationInput {
            connection: None,
            managed_local_model_id: Some("model-b".into()),
            audio: sample_wav_b64(),
            protocol: None,
            model: None,
            language: None,
            prompt: None,
        },
        Some(&models),
        Some(&sidecar),
    )
    .await
    .unwrap();
    assert!(out_b.starts_with("transcribed:model-b:"), "got {out_b}");
    assert_eq!(sidecar.loaded_model_id().await.as_deref(), Some("model-b"));
    let port_b = sidecar.loaded_port().await.expect("live port b");
    assert_ne!(port_a, port_b);
    assert!(
        raw_client
            .post(format!("http://127.0.0.1:{port_a}/v1/audio/transcriptions"))
            .send()
            .await
            .is_err(),
        "model-a sidecar must be terminated on single-slot switch"
    );

    let deleted = models
        .delete_model("model-b", &sidecar, None)
        .await
        .unwrap();
    assert_eq!(deleted.phase, ManagedLocalModelPhase::NotInstalled);
    assert_eq!(sidecar.loaded_model_id().await, None);
    assert!(models.installed_model_dir("model-b").is_none());

    let _ = transcribe_inner_with_managed(
        &store,
        DictationInput {
            connection: None,
            managed_local_model_id: Some("model-a".into()),
            audio: sample_wav_b64(),
            protocol: None,
            model: None,
            language: None,
            prompt: None,
        },
        Some(&models),
        Some(&sidecar),
    )
    .await
    .unwrap();
    assert_eq!(sidecar.loaded_model_id().await.as_deref(), Some("model-a"));
    tokio::time::sleep(Duration::from_millis(550)).await;
    assert_eq!(
        sidecar.loaded_model_id().await,
        None,
        "idle lease timer must automatically unload resident sidecar"
    );

    sidecar.shutdown().await;
    file_server.abort();
}

#[test]
fn mirror_url_allowlist_and_redirect_ssrf_guard() {
    use maka_settings_native::dictation::catalog::{
        is_safe_download_redirect_url, resolve_file_url,
    };

    assert!(resolve_file_url("https://huggingface.co", "org/repo", "abc123", "model.bin").is_ok());
    assert!(
        resolve_file_url(
            "https://hf-mirror.com",
            "org/repo",
            "abc123",
            "dir/model.bin"
        )
        .is_ok()
    );

    // Reject HTTP, non-allowlisted hosts, userinfo, query/fragment, and invalid revisions.
    for (mirror, rev) in [
        ("http://huggingface.co", "abc123"),
        ("https://evil.example.com", "abc123"),
        ("https://127.0.0.1", "abc123"),
        ("https://user:pass@huggingface.co", "abc123"),
        ("https://huggingface.co?x=1", "abc123"),
        ("https://huggingface.co#frag", "abc123"),
        ("https://huggingface.co", "../main"),
        ("https://huggingface.co", "a/b"),
        ("https://huggingface.co", ""),
    ] {
        assert!(
            resolve_file_url(mirror, "org/repo", rev, "model.bin").is_err(),
            "expected mirror={mirror:?} rev={rev:?} to be rejected"
        );
    }

    // Redirect target safety guard: allow public HTTPS CDN, reject downgrade & private/loopback.
    assert!(is_safe_download_redirect_url(
        &reqwest::Url::parse("https://cdn-lfs.hf.co/repos/blob").unwrap()
    ));
    for bad in [
        "http://cdn-lfs.hf.co/repos/blob",
        "https://127.0.0.1/secret",
        "https://[::1]/secret",
        "https://localhost/secret",
        "https://foo.localhost/secret",
        "https://printer.local/secret",
        "https://10.0.0.1/secret",
        "https://172.16.0.5/secret",
        "https://192.168.1.10/secret",
        "https://169.254.169.254/latest/meta-data",
        "https://100.64.0.1/secret",
        "https://[::ffff:127.0.0.1]/secret",
        "https://[fd00::1]/secret",
        "https://[fe80::1]/secret",
        "https://user:pass@cdn-lfs.hf.co/blob",
    ] {
        assert!(
            !is_safe_download_redirect_url(&reqwest::Url::parse(bad).unwrap()),
            "expected redirect target {bad:?} to be blocked"
        );
    }
}

#[tokio::test]
async fn downloader_enforces_idle_timeout_strict_content_range_and_corrupt_full_part_recovery() {
    let payload = b"recovered-valid-model-weights-0123456789".to_vec();
    let expected_sha = sha256_hex(&payload);
    let total_len = payload.len() as u64;

    // 1. Stalled server: sends 200 OK headers with Content-Length but stalls body chunks.
    let stall_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stall_addr = stall_listener.local_addr().unwrap();
    let stall_task = tokio::spawn(async move {
        if let Ok((mut sock, _)) = stall_listener.accept().await {
            let mut req = [0u8; 1024];
            let _ = sock.read(&mut req).await;
            let hdr = format!("HTTP/1.1 200 OK\r\nContent-Length: {total_len}\r\n\r\n");
            let _ = sock.write_all(hdr.as_bytes()).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });

    let temp = tempfile::tempdir().unwrap();
    let spec = CuratedModelSpec {
        id: "timeout-model".into(),
        name: "Timeout Model".into(),
        summary: "Test".into(),
        languages: "EN".into(),
        repo: "test/timeout".into(),
        revision: "r1".into(),
        files: vec![ModelFileSpec {
            path: "weights.bin".into(),
            size: total_len,
            sha256: expected_sha.clone(),
        }],
    };
    let stall_mgr = ManagedModelManager::with_catalog_and_mirrors(
        temp.path().join("stall-models"),
        vec![spec.clone()],
        vec![format!("http://{stall_addr}")],
    )
    .with_timeouts(Duration::from_millis(250), Duration::from_millis(250));

    stall_mgr.start_download("timeout-model", None).unwrap();
    tokio::time::timeout(
        Duration::from_secs(3),
        stall_mgr.wait_for_download("timeout-model"),
    )
    .await
    .expect("stalled download must fail promptly via idle timeout");
    let st = stall_mgr.status_for("timeout-model", None).unwrap();
    assert_eq!(st.phase, ManagedLocalModelPhase::Failed);
    assert!(
        st.error.as_deref().unwrap_or("").contains("stalled"),
        "expected stall timeout message, got: {:?}",
        st.error
    );
    // Calling wait_for_download again after completion must return immediately (no missed wakeup).
    tokio::time::timeout(
        Duration::from_millis(200),
        stall_mgr.wait_for_download("timeout-model"),
    )
    .await
    .expect("post-completion wait_for_download must not hang");
    stall_task.abort();

    // 2. Bad Content-Range total on 206 deletes .part and falls back to mirror 2 cleanly.
    let bad_range_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bad_range_addr = bad_range_listener.local_addr().unwrap();
    let bad_range_task = tokio::spawn(async move {
        if let Ok((mut sock, _)) = bad_range_listener.accept().await {
            let mut req = [0u8; 1024];
            let _ = sock.read(&mut req).await;
            let body = b"bogus";
            // Wrong total length (9999 != total_len).
            let hdr = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 5-9/9999\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = sock.write_all(hdr.as_bytes()).await;
            let _ = sock.write_all(body).await;
        }
    });

    let good_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let good_addr = good_listener.local_addr().unwrap();
    let good_payload = payload.clone();
    let good_task = tokio::spawn(async move {
        while let Ok((mut sock, _)) = good_listener.accept().await {
            let mut req = [0u8; 1024];
            let _ = sock.read(&mut req).await;
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                good_payload.len()
            );
            let _ = sock.write_all(hdr.as_bytes()).await;
            let _ = sock.write_all(&good_payload).await;
        }
    });

    let range_root = temp.path().join("range-models");
    let staging = range_root.join("timeout-model").join(".staging");
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(staging.join("weights.bin.part"), &payload[..5]).unwrap();

    let range_mgr = ManagedModelManager::with_catalog_and_mirrors(
        range_root,
        vec![spec.clone()],
        vec![
            format!("http://{bad_range_addr}"),
            format!("http://{good_addr}"),
        ],
    );
    range_mgr.start_download("timeout-model", None).unwrap();
    range_mgr.wait_for_download("timeout-model").await;
    assert_eq!(
        range_mgr.status_for("timeout-model", None).unwrap().phase,
        ManagedLocalModelPhase::Installed
    );
    bad_range_task.abort();

    // 3. Corrupt full-size .part file is verified, discarded, and re-downloaded cleanly.
    let corrupt_root = temp.path().join("corrupt-full-part");
    let corrupt_staging = corrupt_root.join("timeout-model").join(".staging");
    std::fs::create_dir_all(&corrupt_staging).unwrap();
    std::fs::write(
        corrupt_staging.join("weights.bin.part"),
        vec![0xFFu8; payload.len()],
    )
    .unwrap();

    let recover_mgr = ManagedModelManager::with_catalog_and_mirrors(
        corrupt_root,
        vec![spec],
        vec![format!("http://{good_addr}")],
    );
    recover_mgr.start_download("timeout-model", None).unwrap();
    recover_mgr.wait_for_download("timeout-model").await;
    assert_eq!(
        recover_mgr.status_for("timeout-model", None).unwrap().phase,
        ManagedLocalModelPhase::Installed
    );
    good_task.abort();
}
