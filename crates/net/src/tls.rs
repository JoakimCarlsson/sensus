//! Encryption, done by rustls.

use crate::Error;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, ring};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, RootCertStore, SignatureScheme,
};
use std::io::{Read, Write};
use std::sync::{Arc, OnceLock};

/// Details of an encrypted connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TlsInfo {
    /// The version of TLS, such as `TLS 1.3`.
    pub protocol: String,
    /// The cipher, such as `AES_128_GCM`.
    pub cipher: String,
    /// The group of the key exchange, such as `X25519`.
    pub group: String,
    /// The certificates of the server, its own first.
    pub certificates: Vec<Vec<u8>>,
}

/// Accepts every certificate.
#[derive(Debug)]
struct AcceptAll(Arc<CryptoProvider>);

impl ServerCertVerifier for AcceptAll {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// Returns the settings for connections, made on first use.
#[allow(deprecated)]
fn config(insecure: bool, http2: bool) -> Arc<ClientConfig> {
    static CONFIGS: [OnceLock<Arc<ClientConfig>>; 4] = [const { OnceLock::new() }; 4];
    let slot = usize::from(insecure) * 2 + usize::from(http2);
    CONFIGS[slot]
        .get_or_init(|| {
            let provider = Arc::new(ring::default_provider());
            let builder = ClientConfig::builder_with_provider(provider.clone())
                .with_safe_default_protocol_versions()
                .expect("the provider supports the usual versions");
            let mut config = if insecure {
                builder
                    .dangerous()
                    .with_custom_certificate_verifier(Arc::new(AcceptAll(provider)))
                    .with_no_client_auth()
            } else {
                let roots = RootCertStore {
                    roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
                };
                builder.with_root_certificates(roots).with_no_client_auth()
            };
            if http2 {
                config.alpn_protocols.push(b"h2".to_vec());
            }
            config.alpn_protocols.push(b"http/1.1".to_vec());
            Arc::new(config)
        })
        .clone()
}

/// Turns an error of rustls into ours.
fn explain(error: &rustls::Error) -> Error {
    match error {
        rustls::Error::InvalidCertificate(reason) => Error::Certificate(format!("{reason:?}")),
        other => Error::Tls(other.to_string()),
    }
}

/// One encrypted session.
pub(crate) struct Session(Box<ClientConnection>);

impl Session {
    /// Starts a session with a host.
    ///
    /// # Errors
    ///
    /// Fails when the host is not a valid name.
    pub(crate) fn new(host: &str, insecure: bool, http2: bool) -> Result<Self, Error> {
        let host = host.trim_matches(['[', ']']).trim_end_matches('.');
        let name = ServerName::try_from(host.to_owned())
            .map_err(|_| Error::Tls("bad host name".into()))?;
        ClientConnection::new(config(insecure, http2), name)
            .map(|session| Session(Box::new(session)))
            .map_err(|error| explain(&error))
    }

    /// Decrypts `input` and appends the result to `out`. Returns whether the
    /// server ended the session.
    ///
    /// # Errors
    ///
    /// Fails when the server or its certificate is not acceptable.
    pub(crate) fn receive(&mut self, mut input: &[u8], out: &mut Vec<u8>) -> Result<bool, Error> {
        let mut ended = false;
        while !input.is_empty() && !ended {
            self.0
                .read_tls(&mut input)
                .map_err(|error| Error::Tls(error.to_string()))?;
            let state = self
                .0
                .process_new_packets()
                .map_err(|error| explain(&error))?;
            ended = state.peer_has_closed();
            let start = out.len();
            out.resize(start + state.plaintext_bytes_to_read(), 0);
            self.0
                .reader()
                .read_exact(&mut out[start..])
                .map_err(|error| Error::Tls(error.to_string()))?;
        }
        Ok(ended)
    }

    /// Encrypts `input` and appends all bytes to be sent to `out`.
    pub(crate) fn send(&mut self, input: &[u8], out: &mut Vec<u8>) {
        for part in input.chunks(32 * 1024) {
            self.0
                .writer()
                .write_all(part)
                .expect("the buffer was emptied");
            self.flush(out);
        }
        self.flush(out);
    }

    /// Appends all bytes to be sent to `out`.
    fn flush(&mut self, out: &mut Vec<u8>) {
        while self.0.wants_write() {
            self.0
                .write_tls(out)
                .expect("writing to memory cannot fail");
        }
    }

    /// Reports whether the handshake goes on.
    pub(crate) fn is_handshaking(&self) -> bool {
        self.0.is_handshaking()
    }

    /// Reports whether the server chose HTTP/2.
    pub(crate) fn is_http2(&self) -> bool {
        self.0.alpn_protocol() == Some(b"h2")
    }

    /// Returns the details of the session.
    pub(crate) fn info(&self) -> TlsInfo {
        let version = self.0.protocol_version();
        let suite = self
            .0
            .negotiated_cipher_suite()
            .and_then(|suite| suite.suite().as_str())
            .unwrap_or_default();
        let cipher = suite
            .split_once("WITH_")
            .map_or(suite, |(_, cipher)| cipher);
        let cipher = cipher.trim_start_matches("TLS13_");
        TlsInfo {
            protocol: match version {
                Some(rustls::ProtocolVersion::TLSv1_2) => "TLS 1.2".into(),
                _ => "TLS 1.3".into(),
            },
            cipher: cipher
                .rsplit_once("_SHA")
                .map_or(cipher, |(cipher, _)| cipher)
                .to_owned(),
            group: self
                .0
                .negotiated_key_exchange_group()
                .map(|group| format!("{:?}", group.name()))
                .unwrap_or_default(),
            certificates: self
                .0
                .peer_certificates()
                .unwrap_or_default()
                .iter()
                .map(|certificate| certificate.to_vec())
                .collect(),
        }
    }
}
