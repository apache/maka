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

use iroh_relay::tls::CaTlsConfig;
use rustls::{
    CertificateError, DigitallySignedStruct, Error, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature},
    pki_types::{CertificateDer, ServerName, UnixTime},
    server::ParsedCertificate,
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io,
    sync::{Arc, RwLock},
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TlsTrust {
    #[default]
    System,
    CaDer(Vec<u8>),
    /// Trust this exact leaf and require proof of possession and a matching hostname.
    /// This substitutes for PKI chain validation, not validity dates.
    LeafSha256([u8; 32]),
}

impl TlsTrust {
    /// Build an HTTPS client configuration with this trust policy scoped to the URL's host.
    pub fn client_config(self, url: &url::Url) -> crate::Result<rustls::ClientConfig> {
        let name = server_name(url)?;
        let provider = provider();
        let verifier =
            ca_config(HashMap::from([(name, self)])).server_cert_verifier(provider.clone())?;
        Ok(rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth())
    }
}

#[derive(Clone, Debug)]
pub(crate) struct DynamicTrustStore {
    policies: Arc<RwLock<HashMap<ServerName<'static>, Verify>>>,
    provider: Arc<CryptoProvider>,
}

impl DynamicTrustStore {
    pub(crate) fn from_map(
        trust: HashMap<ServerName<'static>, TlsTrust>,
        provider: Arc<CryptoProvider>,
    ) -> io::Result<Self> {
        let policies = trust
            .iter()
            .map(|(name, trust)| Ok((name.clone(), build_verify(trust, provider.clone())?)))
            .collect::<io::Result<_>>()?;
        Ok(Self {
            policies: Arc::new(RwLock::new(policies)),
            provider,
        })
    }

    pub(crate) fn insert(&self, name: ServerName<'static>, trust: &TlsTrust) -> io::Result<()> {
        let verify = build_verify(trust, self.provider.clone())?;
        self.policies.write().unwrap().insert(name, verify);
        Ok(())
    }

    pub(crate) fn remove(&self, name: &ServerName<'static>) {
        self.policies.write().unwrap().remove(name);
    }

    pub(crate) fn ca_config(&self) -> CaTlsConfig {
        let policies = self.policies.clone();
        CaTlsConfig::custom_server_cert_verifier(Arc::new(move |provider| {
            Ok(Arc::new(Verifier {
                policies: policies.clone(),
                provider,
            }))
        }))
    }
}

fn build_verify(trust: &TlsTrust, provider: Arc<CryptoProvider>) -> io::Result<Verify> {
    match trust {
        TlsTrust::System => Ok(Verify::Pki(
            CaTlsConfig::system().server_cert_verifier(provider)?,
        )),
        TlsTrust::CaDer(der) => Ok(Verify::Pki(
            CaTlsConfig::custom_roots([CertificateDer::from(der.clone())])
                .server_cert_verifier(provider)?,
        )),
        TlsTrust::LeafSha256(pin) => Ok(Verify::Pin(*pin)),
    }
}

pub(crate) fn ca_config(trust: HashMap<ServerName<'static>, TlsTrust>) -> CaTlsConfig {
    CaTlsConfig::custom_server_cert_verifier(Arc::new(move |provider| {
        let store = DynamicTrustStore::from_map(trust.clone(), provider.clone())?;
        Ok(Arc::new(Verifier {
            policies: store.policies,
            provider,
        }))
    }))
}

#[derive(Clone, Debug)]
enum Verify {
    Pki(Arc<dyn ServerCertVerifier>),
    Pin([u8; 32]),
}

#[derive(Debug)]
struct Verifier {
    policies: Arc<RwLock<HashMap<ServerName<'static>, Verify>>>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let rejected = Error::InvalidCertificate(CertificateError::ApplicationVerificationFailure);
        let policy = self
            .policies
            .read()
            .unwrap()
            .get(name)
            .cloned()
            .ok_or(rejected.clone())?;
        match policy {
            Verify::Pki(verifier) => verifier.verify_server_cert(leaf, chain, name, ocsp, now),
            Verify::Pin(pin) => {
                let digest: [u8; 32] = Sha256::digest(leaf.as_ref()).into();
                if digest != pin {
                    return Err(rejected);
                }
                let (_, cert) = x509_parser::parse_x509_certificate(leaf.as_ref())
                    .map_err(|_| Error::InvalidCertificate(CertificateError::BadEncoding))?;
                let validity = cert.validity();
                let now = i128::from(now.as_secs());
                if now < i128::from(validity.not_before.timestamp()) {
                    return Err(Error::InvalidCertificate(CertificateError::NotValidYet));
                }
                if now > i128::from(validity.not_after.timestamp()) {
                    return Err(Error::InvalidCertificate(CertificateError::Expired));
                }
                rustls::client::verify_server_name(&ParsedCertificate::try_from(leaf)?, name)?;
                Ok(ServerCertVerified::assertion())
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(
            msg,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(
            msg,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

pub(crate) fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

pub(crate) fn server_name(url: &url::Url) -> crate::Result<ServerName<'static>> {
    Ok(match url.host().ok_or("TLS URL must contain a host")? {
        url::Host::Domain(host) => ServerName::try_from(host.to_owned())?,
        url::Host::Ipv4(ip) => std::net::IpAddr::V4(ip).into(),
        url::Host::Ipv6(ip) => std::net::IpAddr::V6(ip).into(),
    })
}
