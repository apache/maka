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

use clap::Args;
use maka_host_runtime::HostError;
use maka_remote_transport::server::{RelayServer, RelayTls};
use std::{net::SocketAddr, path::PathBuf};
use tokio_util::sync::CancellationToken;

pub(crate) const DEFAULT_QUIC_PORT: u16 = 7842;

pub(crate) fn resolve_quic_addr(
    https: Option<SocketAddr>,
    quic: Option<SocketAddr>,
    no_quic: bool,
) -> Option<SocketAddr> {
    if no_quic {
        return None;
    }
    quic.or_else(|| {
        https.map(|mut addr| {
            if addr.port() != 0 {
                addr.set_port(DEFAULT_QUIC_PORT);
            }
            addr
        })
    })
}

#[derive(Args)]
pub(super) struct Relay {
    /// Plain HTTP relay listener, typically behind a TLS proxy.
    #[arg(long)]
    http: Option<SocketAddr>,
    /// Relay listener with TLS.
    #[arg(long)]
    https: Option<SocketAddr>,
    /// UDP listener for QUIC Address Discovery (defaults to port 7842 on the --https bind IP when --https is set, or an ephemeral port when --https uses :0).
    #[arg(long)]
    quic: Option<SocketAddr>,
    /// Disable default QUIC Address Discovery when --https is enabled.
    #[arg(long, conflicts_with = "quic")]
    no_quic: bool,
    #[arg(long, requires = "tls_key", conflicts_with = "self_signed")]
    tls_cert: Option<PathBuf>,
    #[arg(long, requires = "tls_cert", conflicts_with = "self_signed")]
    tls_key: Option<PathBuf>,
    /// Generate a new TLS certificate on each start.
    #[arg(long, requires = "tls_san")]
    self_signed: bool,
    /// DNS name or IP address covered by the self-signed certificate (repeatable).
    #[arg(long, requires = "self_signed")]
    tls_san: Vec<String>,
    #[arg(long, requires = "self_signed")]
    cert_der_out: Option<PathBuf>,
    #[arg(long, conflicts_with = "auth_token_env")]
    auth_token: Option<String>,
    /// Read the relay Bearer token from this environment variable.
    #[arg(long)]
    auth_token_env: Option<String>,
}

impl Relay {
    pub(crate) fn effective_quic(&self) -> Option<SocketAddr> {
        resolve_quic_addr(self.https, self.quic, self.no_quic)
    }

    pub async fn run(self) -> Result<(), HostError> {
        let cancel = CancellationToken::new();
        let _signals = crate::signals::watch(cancel.clone())?;
        let quic = self.effective_quic();
        let credentials = match (self.self_signed, self.tls_cert.zip(self.tls_key)) {
            (true, _) => Some(RelayTls::self_signed(self.tls_san)?),
            (false, Some((cert, key))) => Some(RelayTls::from_pem(
                &tokio::fs::read(cert).await?,
                &tokio::fs::read(key).await?,
            )?),
            (false, None) => None,
        };
        let token = bearer(self.auth_token, self.auth_token_env)?;
        let mut server = RelayServer::bind(
            self.http,
            self.https,
            quic,
            credentials.as_ref(),
            token.as_deref(),
        )
        .await?;
        if let Some(path) = self.cert_der_out {
            let cert = credentials.as_ref().expect("clap requires --self-signed");
            if let Err(error) = tokio::fs::write(path, cert.certificate_der()).await {
                return Err::<(), HostError>(error.into()).and(server.shutdown().await);
            }
        }
        println!(
            "{}",
            serde_json::json!({
                "kind": "ready",
                "httpAddr": server.http_addr(),
                "httpsAddr": server.https_addr(),
                "quicAddr": server.quic_addr(),
                "certSha256": server.cert_sha256().map(hex::encode),
            })
        );
        tokio::select! {
            () = cancel.cancelled() => server.shutdown().await,
            result = server.join() => result,
        }
    }
}

pub(super) fn bearer(
    token: Option<String>,
    variable: Option<String>,
) -> Result<Option<String>, HostError> {
    match variable {
        Some(name) => Ok(Some(std::env::var(&name).map_err(|error| {
            std::io::Error::other(format!(
                "cannot read relay Bearer token from {name}: {error}"
            ))
        })?)),
        None => Ok(token),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{Parser, error::ErrorKind};

    #[derive(Parser)]
    struct TestRelay {
        #[command(flatten)]
        relay: Relay,
    }

    fn parse_quic(args: &[&str]) -> Result<Option<SocketAddr>, ErrorKind> {
        let cli_result = crate::args::Cli::try_parse_from(
            ["maka", "relay"].into_iter().chain(args.iter().copied()),
        );
        let parsed = TestRelay::try_parse_from(["relay"].into_iter().chain(args.iter().copied()));
        match (cli_result, parsed) {
            (Ok(_), Ok(test)) => Ok(test.relay.effective_quic()),
            (Err(cli_err), Err(test_err)) => {
                assert_eq!(cli_err.kind(), test_err.kind());
                Err(cli_err.kind())
            }
            (cli, test) => panic!(
                "Cli and TestRelay parse results diverged: cli={:?}, test={:?}",
                cli.err(),
                test.err()
            ),
        }
    }

    #[test]
    fn relay_quic_defaults_and_overrides() {
        assert_eq!(
            parse_quic(&[
                "--https",
                "0.0.0.0:443",
                "--self-signed",
                "--tls-san",
                "relay.example"
            ]),
            Ok(Some("0.0.0.0:7842".parse().unwrap()))
        );
        assert_eq!(
            parse_quic(&[
                "--https",
                "[::]:443",
                "--self-signed",
                "--tls-san",
                "relay.example"
            ]),
            Ok(Some("[::]:7842".parse().unwrap()))
        );
        assert_eq!(
            parse_quic(&[
                "--https",
                "[fe80::1%3]:443",
                "--self-signed",
                "--tls-san",
                "relay.example"
            ]),
            Ok(Some("[fe80::1%3]:7842".parse().unwrap()))
        );
        assert_eq!(
            parse_quic(&[
                "--https",
                "127.0.0.1:0",
                "--self-signed",
                "--tls-san",
                "127.0.0.1"
            ]),
            Ok(Some("127.0.0.1:0".parse().unwrap()))
        );
        assert_eq!(
            parse_quic(&[
                "--https",
                "0.0.0.0:443",
                "--no-quic",
                "--self-signed",
                "--tls-san",
                "relay.example"
            ]),
            Ok(None)
        );
        assert_eq!(
            parse_quic(&[
                "--https",
                "0.0.0.0:443",
                "--quic",
                "0.0.0.0:8443",
                "--self-signed",
                "--tls-san",
                "relay.example"
            ]),
            Ok(Some("0.0.0.0:8443".parse().unwrap()))
        );
        assert_eq!(
            parse_quic(&[
                "--https",
                "0.0.0.0:443",
                "--quic",
                "0.0.0.0:8443",
                "--no-quic",
                "--self-signed",
                "--tls-san",
                "relay.example"
            ]),
            Err(ErrorKind::ArgumentConflict)
        );
        assert_eq!(parse_quic(&["--http", "127.0.0.1:3340"]), Ok(None));
        assert_eq!(
            parse_quic(&[
                "--http",
                "127.0.0.1:3340",
                "--quic",
                "0.0.0.0:7842",
                "--tls-cert",
                "cert.pem",
                "--tls-key",
                "key.pem"
            ]),
            Ok(Some("0.0.0.0:7842".parse().unwrap()))
        );
    }
}
