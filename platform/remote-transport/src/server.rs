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

use crate::{Result, peer::validate_bearer, tls};
use iroh_relay::server::{
    Access, AccessControl, CertConfig, ClientRequest, QuicConfig, RelayConfig, RelayService,
    Server, ServerConfig, TlsConfig, http_server::TlsConfig as HttpTlsConfig,
};
use maka_remote_pairing::{DevicePublicKey, RELAY_GRANT_PREFIX, RelaySecret};
use rustls::{
    ServerConfig as RustlsConfig,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, pem::PemObject},
};
use sha2::{Digest, Sha256};
use std::{
    net::SocketAddr,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use tokio::{net::TcpListener, task::JoinSet};

pub struct RelayTls {
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredSelfSigned {
    sans: Vec<String>,
    cert_der: String,
    key_der: String,
}

enum CommitNoclobberError {
    AlreadyExists {
        path: std::path::PathBuf,
        sans: Vec<String>,
    },
    Other(Box<dyn std::error::Error + Send + Sync>),
}

enum LoadStoredError {
    SanMismatch(Vec<u8>),
    Fatal(Box<dyn std::error::Error + Send + Sync>),
}

impl From<LoadStoredError> for Box<dyn std::error::Error + Send + Sync> {
    fn from(value: LoadStoredError) -> Self {
        match value {
            LoadStoredError::SanMismatch(_) => {
                "the requested TLS SANs differ from server-tls.json".into()
            }
            LoadStoredError::Fatal(error) => error,
        }
    }
}

/// Error returned by `StagedTlsCommit::commit`.
#[derive(Debug)]
pub struct CommitTlsError {
    pub error: Box<dyn std::error::Error + Send + Sync>,
    /// True when `server-tls.json` was replaced with the candidate certificate and
    /// restoring the previous on-disk identity also failed. Callers must NOT mint
    /// a new replacement certificate or report a restored running identity.
    pub identity_dirty: bool,
}

impl std::fmt::Display for CommitTlsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for CommitTlsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.error.as_ref())
    }
}

/// A newly generated or rotated self-signed TLS identity staged in memory.
/// Dropping it leaves any previously persisted `server-tls.json` untouched;
/// if directory sync fails after replacing the file during `commit`, any
/// previous on-disk bytes are restored before returning the error.
pub struct StagedTlsCommit {
    state_dir: std::path::PathBuf,
    path: std::path::PathBuf,
    sans: Vec<String>,
    payload: Vec<u8>,
    previous_bytes: Option<Vec<u8>>,
}

impl StagedTlsCommit {
    fn write_tempfile(
        state_dir: &std::path::Path,
        payload: &[u8],
    ) -> Result<tempfile::NamedTempFile> {
        use std::io::Write;
        #[cfg(unix)]
        let mut file = {
            use std::os::unix::fs::PermissionsExt;
            let private = std::fs::Permissions::from_mode(0o600);
            let file = tempfile::Builder::new()
                .permissions(private.clone())
                .tempfile_in(state_dir)?;
            file.as_file().set_permissions(private)?;
            file
        };
        #[cfg(not(unix))]
        let mut file = tempfile::NamedTempFile::new_in(state_dir)?;
        file.write_all(payload)?;
        file.as_file().sync_all()?;
        Ok(file)
    }

    /// Atomically replace `server-tls.json` on disk after bind and config persistence succeed.
    pub async fn commit(self) -> std::result::Result<(), CommitTlsError> {
        self.commit_with_dir_sync(|state_dir| {
            #[cfg(unix)]
            std::fs::File::open(state_dir)?.sync_all()?;
            #[cfg(not(unix))]
            let _ = state_dir;
            Ok(())
        })
        .await
    }

    async fn commit_with_dir_sync<F>(
        self,
        mut sync_dir: F,
    ) -> std::result::Result<(), CommitTlsError>
    where
        F: FnMut(&std::path::Path) -> std::io::Result<()> + Send + 'static,
    {
        tokio::task::spawn_blocking(move || {
            let file = Self::write_tempfile(&self.state_dir, &self.payload).map_err(|error| {
                CommitTlsError {
                    error,
                    identity_dirty: false,
                }
            })?;
            file.persist(&self.path).map_err(|error| CommitTlsError {
                error: error.error.into(),
                identity_dirty: false,
            })?;
            if let Err(sync_err) = sync_dir(&self.state_dir) {
                // Attempt to restore previous cert/key bytes and verify full durability before
                // telling the caller it is safe to roll back to the previous TLS pin.
                if let Some(previous) = &self.previous_bytes {
                    let restore_result: Result<()> = (|| {
                        let restore = Self::write_tempfile(&self.state_dir, previous)?;
                        restore.persist(&self.path).map_err(|error| error.error)?;
                        sync_dir(&self.state_dir)?;
                        Ok(())
                    })();
                    return match restore_result {
                        Ok(()) => Err(CommitTlsError {
                            error: sync_err.into(),
                            identity_dirty: false,
                        }),
                        Err(restore_err) => Err(CommitTlsError {
                            error: format!(
                                "failed to sync directory after replacing TLS identity ({sync_err}); restoring previous TLS identity also failed ({restore_err})"
                            )
                            .into(),
                            identity_dirty: true,
                        }),
                    };
                }
                return Err(CommitTlsError {
                    error: sync_err.into(),
                    identity_dirty: true,
                });
            }
            Ok(())
        })
        .await
        .map_err(|error| CommitTlsError {
            error: error.into(),
            identity_dirty: true,
        })?
    }

    async fn commit_noclobber(self) -> std::result::Result<(), CommitNoclobberError> {
        tokio::task::spawn_blocking(move || {
            let file = Self::write_tempfile(&self.state_dir, &self.payload)
                .map_err(CommitNoclobberError::Other)?;
            match file.persist_noclobber(&self.path) {
                Ok(_) => {
                    #[cfg(unix)]
                    std::fs::File::open(&self.state_dir)
                        .and_then(|dir| dir.sync_all())
                        .map_err(|e| CommitNoclobberError::Other(e.into()))?;
                    Ok(())
                }
                Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                    Err(CommitNoclobberError::AlreadyExists {
                        path: self.path,
                        sans: self.sans,
                    })
                }
                Err(error) => Err(CommitNoclobberError::Other(error.into())),
            }
        })
        .await
        .map_err(|e| CommitNoclobberError::Other(e.into()))?
    }
}

impl RelayTls {
    pub fn from_pem(cert: &[u8], key: &[u8]) -> Result<Self> {
        let chain =
            CertificateDer::pem_slice_iter(cert).collect::<std::result::Result<Vec<_>, _>>()?;
        if chain.is_empty() {
            return Err("relay certificate PEM contains no certificates".into());
        }
        Ok(Self {
            chain,
            key: PrivateKeyDer::from_pem_slice(key)?,
        })
    }

    pub fn self_signed(sans: Vec<String>) -> Result<Self> {
        if sans.is_empty() {
            return Err("self-signed relay TLS requires at least one SAN".into());
        }
        let cert = rcgen::generate_simple_self_signed(sans)?;
        Ok(Self {
            chain: vec![cert.cert.der().clone()],
            key: PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
        })
    }

    /// Reuse an existing self-signed certificate and key across Maka Server restarts.
    pub async fn persistent_self_signed(
        state_dir: std::path::PathBuf,
        sans: Vec<String>,
    ) -> Result<Self> {
        let (creds, staged) = Self::prepare_self_signed(state_dir, sans, false).await?;
        if let Some(staged) = staged {
            match staged.commit_noclobber().await {
                Ok(()) => Ok(creds),
                Err(CommitNoclobberError::AlreadyExists { path, sans }) => {
                    tokio::task::spawn_blocking(move || {
                        let meta = std::fs::symlink_metadata(&path)?;
                        Self::load_stored(&path, meta, &sans).map_err(Into::into)
                    })
                    .await?
                }
                Err(CommitNoclobberError::Other(error)) => Err(error),
            }
        } else {
            Ok(creds)
        }
    }

    /// Reuse an existing self-signed certificate when its SANs match, or stage a rotated
    /// candidate in memory without overwriting `server-tls.json` until the caller commits
    /// after binding and saving configuration succeed.
    pub async fn stage_self_signed_or_rotate(
        state_dir: std::path::PathBuf,
        sans: Vec<String>,
    ) -> Result<(Self, Option<StagedTlsCommit>)> {
        Self::prepare_self_signed(state_dir, sans, true).await
    }

    /// Reuse an existing persisted self-signed certificate whenever it already covers every
    /// entry in `required_sans` (preserving the published TLS leaf pin across upgrades and
    /// transient interface changes). When creating a new certificate or rotating for a missing
    /// required SAN, generate a certificate covering all `desired_sans`.
    pub async fn stage_self_signed_covering(
        state_dir: std::path::PathBuf,
        required_sans: Vec<String>,
        any_of_sans: Vec<String>,
        desired_sans: Vec<String>,
    ) -> Result<(Self, Vec<String>, Option<StagedTlsCommit>)> {
        use std::{fs, io};
        tokio::task::spawn_blocking(move || {
            let state_dir = maka_event_log::root::prepare_directory(&state_dir)?;
            let path = state_dir.join("server-tls.json");
            let mut previous_bytes = None;
            match fs::symlink_metadata(&path) {
                Ok(metadata) => match Self::load_stored_covering(&path, metadata, &required_sans, &any_of_sans) {
                    Ok((creds, stored_sans)) => return Ok((creds, stored_sans, None)),
                    Err(LoadStoredError::SanMismatch(old_bytes)) => {
                        tracing::info!(
                            "staging rotated built-in Maka Server self-signed TLS certificate for updated SANs"
                        );
                        previous_bytes = Some(old_bytes);
                    }
                    Err(error) => return Err(error.into()),
                },
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            let credentials = Self::self_signed(desired_sans.clone())?;
            let stored = StoredSelfSigned {
                sans: desired_sans.clone(),
                cert_der: hex::encode(credentials.certificate_der()),
                key_der: hex::encode(credentials.key.secret_der()),
            };
            let payload = serde_json::to_vec(&stored)?;
            Ok((
                credentials,
                desired_sans.clone(),
                Some(StagedTlsCommit {
                    state_dir,
                    path,
                    sans: desired_sans,
                    payload,
                    previous_bytes,
                }),
            ))
        })
        .await?
    }

    fn load_stored_covering(
        path: &std::path::Path,
        metadata: std::fs::Metadata,
        required_sans: &[String],
        any_of_sans: &[String],
    ) -> std::result::Result<(Self, Vec<String>), LoadStoredError> {
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;
        if !metadata.is_file() {
            return Err(LoadStoredError::Fatal(
                "server-tls.json must be a regular file".into(),
            ));
        }
        #[cfg(unix)]
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(LoadStoredError::Fatal(
                "server-tls.json contains a private key and must be accessible only to the owner"
                    .into(),
            ));
        }
        let bytes = std::fs::read(path).map_err(|e| LoadStoredError::Fatal(e.into()))?;
        let stored: StoredSelfSigned =
            serde_json::from_slice(&bytes).map_err(|e| LoadStoredError::Fatal(e.into()))?;
        let covers_required = required_sans
            .iter()
            .all(|req| stored.sans.iter().any(|existing| existing == req));
        let covers_any = any_of_sans.is_empty()
            || any_of_sans
                .iter()
                .any(|cand| stored.sans.iter().any(|existing| existing == cand));
        if !covers_required || !covers_any {
            return Err(LoadStoredError::SanMismatch(bytes));
        }
        let cert_der =
            hex::decode(stored.cert_der).map_err(|e| LoadStoredError::Fatal(e.into()))?;
        let key_der = hex::decode(stored.key_der).map_err(|e| LoadStoredError::Fatal(e.into()))?;
        let key = PrivateKeyDer::try_from(key_der)
            .map_err(|e| LoadStoredError::Fatal(e.to_string().into()))?;
        Ok((
            Self {
                chain: vec![CertificateDer::from(cert_der)],
                key,
            },
            stored.sans,
        ))
    }

    fn load_stored(
        path: &std::path::Path,
        metadata: std::fs::Metadata,
        sans: &[String],
    ) -> std::result::Result<Self, LoadStoredError> {
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;
        if !metadata.is_file() {
            return Err(LoadStoredError::Fatal(
                "server-tls.json must be a regular file".into(),
            ));
        }
        #[cfg(unix)]
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(LoadStoredError::Fatal(
                "server-tls.json contains a private key and must be accessible only to the owner"
                    .into(),
            ));
        }
        let bytes = std::fs::read(path).map_err(|e| LoadStoredError::Fatal(e.into()))?;
        let stored: StoredSelfSigned =
            serde_json::from_slice(&bytes).map_err(|e| LoadStoredError::Fatal(e.into()))?;
        if stored.sans != sans {
            return Err(LoadStoredError::SanMismatch(bytes));
        }
        let cert_der =
            hex::decode(stored.cert_der).map_err(|e| LoadStoredError::Fatal(e.into()))?;
        let key_der = hex::decode(stored.key_der).map_err(|e| LoadStoredError::Fatal(e.into()))?;
        let key = PrivateKeyDer::try_from(key_der)
            .map_err(|e| LoadStoredError::Fatal(e.to_string().into()))?;
        Ok(Self {
            chain: vec![CertificateDer::from(cert_der)],
            key,
        })
    }

    async fn prepare_self_signed(
        state_dir: std::path::PathBuf,
        sans: Vec<String>,
        rotate_on_san_change: bool,
    ) -> Result<(Self, Option<StagedTlsCommit>)> {
        use std::{fs, io};
        tokio::task::spawn_blocking(move || {
            let state_dir = maka_event_log::root::prepare_directory(&state_dir)?;
            let path = state_dir.join("server-tls.json");
            let mut previous_bytes = None;
            match fs::symlink_metadata(&path) {
                Ok(metadata) => match Self::load_stored(&path, metadata, &sans) {
                    Ok(creds) => return Ok((creds, None)),
                    Err(LoadStoredError::SanMismatch(old_bytes)) if rotate_on_san_change => {
                        tracing::info!(
                            "staging rotated built-in Maka Server self-signed TLS certificate for updated SANs"
                        );
                        previous_bytes = Some(old_bytes);
                    }
                    Err(error) => return Err(error.into()),
                },
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            let credentials = Self::self_signed(sans.clone())?;
            let stored = StoredSelfSigned {
                sans: sans.clone(),
                cert_der: hex::encode(credentials.certificate_der()),
                key_der: hex::encode(credentials.key.secret_der()),
            };
            let payload = serde_json::to_vec(&stored)?;
            Ok((
                credentials,
                Some(StagedTlsCommit {
                    state_dir,
                    path,
                    sans,
                    payload,
                    previous_bytes,
                }),
            ))
        })
        .await?
    }

    pub fn certificate_der(&self) -> &[u8] {
        self.chain[0].as_ref()
    }

    pub fn cert_sha256(&self) -> [u8; 32] {
        Sha256::digest(self.certificate_der()).into()
    }

    /// Verify that the leaf certificate is currently within its validity window.
    pub fn verify_leaf_currently_valid(&self) -> Result<()> {
        let (_, cert) = x509_parser::parse_x509_certificate(self.certificate_der())
            .map_err(|_| "invalid X.509 leaf certificate encoding")?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i128;
        let validity = cert.validity();
        if now < i128::from(validity.not_before.timestamp()) {
            return Err("TLS leaf certificate is not yet valid".into());
        }
        if now > i128::from(validity.not_after.timestamp()) {
            return Err("TLS leaf certificate has expired".into());
        }
        Ok(())
    }

    /// Return true when the leaf certificate's SANs match `host` (bare hostname or IP).
    pub fn leaf_covers_host(&self, host: &str) -> bool {
        let trimmed = host.trim().trim_matches(['[', ']']);
        let name = if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
            rustls::pki_types::ServerName::from(ip)
        } else if let Ok(dns) = rustls::pki_types::ServerName::try_from(trimmed.to_owned()) {
            dns
        } else {
            return false;
        };
        let Ok(parsed) = rustls::server::ParsedCertificate::try_from(&self.chain[0]) else {
            return false;
        };
        rustls::client::verify_server_name(&parsed, &name).is_ok()
    }

    pub(crate) fn config(
        &self,
        versions: &[&'static rustls::SupportedProtocolVersion],
    ) -> Result<RustlsConfig> {
        Ok(RustlsConfig::builder_with_provider(tls::provider())
            .with_protocol_versions(versions)?
            .with_no_client_auth()
            .with_single_cert(self.chain.clone(), self.key.clone_key())?)
    }
}

#[derive(Debug)]
struct QuicBindError {
    addr: SocketAddr,
    source: iroh_relay::server::SpawnError,
}

impl std::fmt::Display for QuicBindError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "failed to bind QUIC UDP listener on {}", self.addr)?;
        let mut cursor = std::error::Error::source(&self.source);
        while let Some(cause) = cursor {
            write!(f, ": {cause}")?;
            cursor = cause.source();
        }
        Ok(())
    }
}

impl std::error::Error for QuicBindError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

#[derive(Debug)]
struct RelayAccessControl(RelaySecret);

impl AccessControl for RelayAccessControl {
    async fn on_connect(&self, request: &ClientRequest) -> Access {
        if let Some(token) = request.auth_token() {
            let actual: [u8; 32] = Sha256::digest(token.as_bytes()).into();
            if bool::from(self.0.root_digest().ct_eq(&actual)) {
                return Access::Allow;
            }
            if token.starts_with(RELAY_GRANT_PREFIX)
                && let Ok(peer) = DevicePublicKey::from_bytes(request.endpoint_id().as_bytes())
                && let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH)
                && self.0.verify_grant(&token, &peer, now.as_secs()).is_ok()
            {
                return Access::Allow;
            }
        }
        Access::Deny {
            reason: Some("invalid relay Bearer token".into()),
        }
    }
}

pub struct RelayServer {
    server: Server,
    supervisor_joined: bool,
    cert_sha256: Option<[u8; 32]>,
    http_addr: Option<SocketAddr>,
    plain_listener: JoinSet<Result<()>>,
}

impl RelayServer {
    /// HTTP and HTTPS listeners share iroh's same client registry.
    /// Expose plaintext only on a trusted network or behind a TLS proxy.
    pub async fn bind(
        http: Option<SocketAddr>,
        https: Option<SocketAddr>,
        quic: Option<SocketAddr>,
        credentials: Option<&RelayTls>,
        auth_token: Option<&str>,
    ) -> Result<Self> {
        if http.is_none() && https.is_none() {
            return Err("relay requires an HTTP or HTTPS listener".into());
        }
        if credentials.is_some() != (https.is_some() || quic.is_some()) {
            return Err(
                "TLS credentials are required exactly when HTTPS or QUIC is enabled".into(),
            );
        }

        let plain = match (http, https) {
            (Some(addr), Some(_)) => {
                let tcp = TcpListener::bind(addr).await?;
                let addr = tcp.local_addr()?;
                Some((tcp, addr))
            }
            _ => None,
        };
        // With TLS iroh's HTTP socket only serves captive-portal probes. Keep
        // it private; when requested, mount the same relay service on HTTP.
        let portal = SocketAddr::from(([127, 0, 0, 1], 0));
        let mut relay = RelayConfig::new(if https.is_some() {
            portal
        } else {
            http.expect("validated HTTP listener")
        });
        if let Some(token) = auth_token {
            validate_bearer(token)?;
            let secret = RelaySecret::new(token)?;
            relay.access = Arc::new(RelayAccessControl(secret));
        }
        let mut companion_tls_config = None;
        if let Some(addr) = https {
            let mut server_config = credentials
                .expect("validated HTTPS credentials")
                .config(&[&rustls::version::TLS13, &rustls::version::TLS12])?;
            server_config.alpn_protocols = vec![b"http/1.1".to_vec()];
            if addr.ip() == std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED) {
                companion_tls_config = Some(HttpTlsConfig::new(Arc::new(server_config.clone())));
            }
            relay.tls = Some(TlsConfig::new(addr, CertConfig::Manual { server_config }));
        }
        let mut config = ServerConfig::default();
        config.relay = Some(relay);
        if let Some(addr) = quic {
            let mut qad = QuicConfig::new(addr);
            qad.server_config = Some(
                credentials
                    .expect("validated QAD credentials")
                    .config(&[&rustls::version::TLS13])?,
            );
            config.quic = Some(qad);
        }
        let server = Server::spawn(config).await.map_err(|error| {
            if let Some(addr) = quic
                && matches!(error, iroh_relay::server::SpawnError::QuicSpawn { .. })
            {
                Box::new(QuicBindError {
                    addr,
                    source: error,
                }) as Box<dyn std::error::Error + Send + Sync>
            } else {
                Box::new(error)
            }
        })?;
        let mut plain_listener = JoinSet::new();
        let service = server
            .relay_service()
            .expect("configured relay service")
            .clone();
        let http_addr = if let Some((tcp, addr)) = plain {
            plain_listener.spawn(serve_listener(tcp, service.clone(), None));
            Some(addr)
        } else if https.is_none() {
            server.http_addr()
        } else {
            None
        };
        // Attach a companion IPv6-only listener on the same port sharing RelayService when
        // listening on 0.0.0.0 so IPv6 clients work identically across macOS/Linux/Windows.
        if let Some(bound_https) = server.https_addr()
            && bound_https.ip() == std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
            && let Some(tls_cfg) = companion_tls_config
            && let Some(v6_tcp) = crate::network::bind_ipv6_companion(bound_https.port())
        {
            plain_listener.spawn(serve_listener(v6_tcp, service.clone(), Some(tls_cfg)));
        } else if https.is_none()
            && let Some(bound_http) = server.http_addr()
            && bound_http.ip() == std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
            && let Some(v6_tcp) = crate::network::bind_ipv6_companion(bound_http.port())
        {
            plain_listener.spawn(serve_listener(v6_tcp, service, None));
        }
        Ok(Self {
            server,
            supervisor_joined: false,
            cert_sha256: credentials.map(RelayTls::cert_sha256),
            http_addr,
            plain_listener,
        })
    }

    pub fn http_addr(&self) -> Option<SocketAddr> {
        self.http_addr
    }

    pub fn https_addr(&self) -> Option<SocketAddr> {
        self.server.https_addr()
    }

    pub fn quic_addr(&self) -> Option<SocketAddr> {
        self.server.quic_addr()
    }

    pub fn cert_sha256(&self) -> Option<[u8; 32]> {
        self.cert_sha256
    }

    pub async fn join(&mut self) -> Result<()> {
        if self.supervisor_joined {
            return Err("relay supervisor has already exited".into());
        }
        tokio::select! {
            result = self.server.join() => {
                self.supervisor_joined = true;
                result??;
                Ok(())
            }
            Some(result) = self.plain_listener.join_next() => result?,
        }
    }

    pub async fn shutdown(mut self) -> Result<()> {
        self.plain_listener.shutdown().await;
        if !self.supervisor_joined {
            self.server.shutdown().await?;
        }
        Ok(())
    }
}

async fn serve_listener(
    listener: TcpListener,
    service: RelayService,
    tls: Option<HttpTlsConfig>,
) -> Result<()> {
    // Same TLS/HTTP establishment and upgrade budget as iroh-relay's listener.
    const IROH_ESTABLISH_TIMEOUT: Duration = Duration::from_secs(30);
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            Some(result) = tasks.join_next() => result?,
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                tasks.spawn(service.clone().handle_connection(
                    stream,
                    tls.clone(),
                    IROH_ESTABLISH_TIMEOUT,
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stage_rotation_restores_previous_pin_when_dir_sync_fails() {
        let dir = tempfile::tempdir().unwrap();
        let initial_sans = vec!["127.0.0.1".to_owned(), "localhost".to_owned()];
        let initial = RelayTls::persistent_self_signed(dir.path().to_owned(), initial_sans.clone())
            .await
            .unwrap();
        let pin_a = initial.cert_sha256();

        let rotated_sans = vec![
            "127.0.0.1".to_owned(),
            "localhost".to_owned(),
            "maka-rotated.local".to_owned(),
        ];
        let (candidate, staged) =
            RelayTls::stage_self_signed_or_rotate(dir.path().to_owned(), rotated_sans)
                .await
                .unwrap();
        assert_ne!(candidate.cert_sha256(), pin_a);
        let staged = staged.expect("SAN change must stage a rotated certificate");

        let mut calls = 0usize;
        let commit_err = staged
            .commit_with_dir_sync(move |state_dir| {
                calls += 1;
                if calls == 1 {
                    return Err(std::io::Error::other("injected dir sync failure"));
                }
                #[cfg(unix)]
                std::fs::File::open(state_dir)?.sync_all()?;
                #[cfg(not(unix))]
                let _ = state_dir;
                Ok(())
            })
            .await
            .expect_err("injected directory sync failure must fail commit");
        assert!(
            !commit_err.identity_dirty,
            "successful restore must report identity_dirty = false"
        );

        let reloaded = RelayTls::persistent_self_signed(dir.path().to_owned(), initial_sans)
            .await
            .unwrap();
        assert_eq!(
            reloaded.cert_sha256(),
            pin_a,
            "previous TLS pin A must be restored on disk when directory sync fails after persist"
        );
    }

    #[tokio::test]
    async fn stage_rotation_marks_identity_dirty_when_restore_also_fails() {
        let dir = tempfile::tempdir().unwrap();
        let initial_sans = vec!["127.0.0.1".to_owned(), "localhost".to_owned()];
        let _initial = RelayTls::persistent_self_signed(dir.path().to_owned(), initial_sans)
            .await
            .unwrap();

        let rotated_sans = vec![
            "127.0.0.1".to_owned(),
            "localhost".to_owned(),
            "maka-rotated.local".to_owned(),
        ];
        let (_candidate, staged) =
            RelayTls::stage_self_signed_or_rotate(dir.path().to_owned(), rotated_sans)
                .await
                .unwrap();
        let staged = staged.expect("SAN change must stage a rotated certificate");

        let commit_err = staged
            .commit_with_dir_sync(|_| Err(std::io::Error::other("persistent storage failure")))
            .await
            .expect_err("persistent directory sync failure must fail commit");
        assert!(
            commit_err.identity_dirty,
            "when restore also fails, identity_dirty must be true so rollback does not mint a third cert"
        );
        let msg = commit_err.to_string();
        assert!(
            msg.contains("restoring previous TLS identity also failed"),
            "{msg}"
        );
    }
}
