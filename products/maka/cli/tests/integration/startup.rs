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

#[test]
fn desktop_reports_an_invalid_root_without_starting_a_host() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("root is a file");
    std::fs::write(&root, b"not a directory").unwrap();
    let expected = std::fs::create_dir_all(&root).unwrap_err().to_string();
    let output = std::process::Command::new(crate::maka_executable())
        .args(["desktop", "--root"])
        .arg(&root)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains(&expected), "{stderr}");
    assert_eq!(std::fs::read(&root).unwrap(), b"not a directory");
}

#[test]
fn finite_host_command_reports_an_invalid_root_in_observer_and_worker() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("root is a file");
    std::fs::write(&root, b"not a directory").unwrap();
    for worker in [false, true] {
        let mut command = std::process::Command::new(crate::maka_executable());
        if worker {
            command.arg("--operation-worker");
        }
        let output = command
            .args(["host", "init", "--root"])
            .arg(&root)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "worker={worker}: {stderr}");
        assert!(!stderr.trim().is_empty());
        assert_eq!(std::fs::read(&root).unwrap(), b"not a directory");
    }
}

#[tokio::test]
async fn scoped_wsl_owner_manages_its_host_without_a_desktop_fleet() -> Result<(), String> {
    use crate::host_support::{Host, Sandbox};
    use maka_app_client::{
        BoxFuture, Client, WslConnectOptions, WslConnection, WslDistroEntry, WslProgress,
        WslProvider,
    };
    use maka_host_runtime::application::host::Client as HostClient;
    use maka_workbench::bindings::{ApplicationHost, Bindings};
    use std::sync::Arc;

    struct Distro(Client);
    impl WslProvider for Distro {
        fn discover(&self) -> BoxFuture<'_, Result<Vec<WslDistroEntry>, String>> {
            Box::pin(async {
                Ok(vec![WslDistroEntry {
                    name: "Ubuntu".into(),
                    wsl_version: 2,
                    is_default: true,
                }])
            })
        }

        fn connect(
            &self,
            distro: String,
            _: WslConnectOptions,
            _: Arc<dyn Fn(WslProgress) + Send + Sync>,
        ) -> BoxFuture<'_, Result<WslConnection, String>> {
            Box::pin(async move {
                assert_eq!(distro, "Ubuntu");
                let (keep_alive, disconnected) = tokio::sync::oneshot::channel();
                let client = self.0.clone();
                Ok(WslConnection {
                    root_id: client.source().state_domain.parse().unwrap(),
                    client: client.clone(),
                    admission: uuid::Uuid::new_v4().to_string(),
                    endpoints: vec![],
                    disconnected,
                    close: Box::new(move || {
                        Box::pin(async move {
                            client.close().await.unwrap();
                            drop(keep_alive);
                        })
                    }),
                })
            })
        }
    }

    async fn launch(sandbox: &Sandbox) -> Result<(Host, HostClient, Client), String> {
        let mut host = Host::spawn_with(
            &crate::maka_executable(),
            &sandbox.root,
            &sandbox.home,
            &sandbox.workspace,
        )?;
        let (control, address) = host.ready().await?;
        let connection = HostClient::connect(&address, Some(control.epoch())).await?;
        let (client, _) = maka_workbench::host::admit(connection, &sandbox.root, "desktop").await?;
        Ok((host, control, client))
    }

    let desktop = Sandbox::new().await?;
    let distro = Sandbox::new().await?;
    let (mut primary, mut primary_control, client) = launch(&desktop).await?;
    let (mut linux, mut linux_control, wsl) = launch(&distro).await?;
    let bindings = Bindings::new(client, tokio::runtime::Handle::current());
    bindings.attach_wsl_provider(Arc::new(Distro(wsl)), None);
    let host = bindings.application_host_factory(None)();
    let root = ApplicationHost::activate_wsl(host.clone(), "Ubuntu".into(), None).await?;
    let scoped = ApplicationHost::scope_root(host.clone(), root.root_id).await?;
    assert!(ApplicationHost::can_manage_host(scoped.clone()).await?);
    let status = ApplicationHost::remote_access_status(scoped.clone(), None).await?;
    assert_eq!(status.get("fleet"), Some(&serde_json::Value::Null));
    assert!(
        ApplicationHost::leave_maka_server(scoped.clone(), "fleet".into())
            .await
            .is_err()
    );
    assert!(
        ApplicationHost::join_maka_server(
            scoped,
            serde_json::json!({
                "serverUrl":"https://example.invalid", "invitation":"unused", "exposeAsHost":false
            })
        )
        .await
        .unwrap_err()
        .contains("primary desktop Host")
    );
    assert!(ApplicationHost::remote_access_status(host, None).await?["fleet"].is_object());
    assert!(
        desktop
            .root
            .join("clients/desktop.device.ed25519")
            .try_exists()
            .unwrap()
    );
    assert!(
        !distro
            .root
            .join("clients/desktop.device.ed25519")
            .try_exists()
            .unwrap()
    );
    bindings.close().await?;
    linux.quit(&mut linux_control).await?;
    primary.quit(&mut primary_control).await
}
