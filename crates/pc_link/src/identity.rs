//! Each PC has its own key. The other PC recognizes it by the hash of the public part.

use std::sync::Arc;

use anyhow::{Context as _, Result, ensure};
use aws_lc_rs::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName, Error, ServerConfig,
    SignatureScheme,
    client::{
        AlwaysResolvesClientRawPublicKeys, Resumption,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::{aws_lc_rs as provider, verify_tls13_signature_with_raw_key},
    pki_types::{
        CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, SubjectPublicKeyInfoDer,
        UnixTime, alg_id,
    },
    server::{
        AlwaysResolvesServerRawPublicKeys, NoServerSessionStorage,
        danger::{ClientCertVerified, ClientCertVerifier},
    },
    sign::{CertifiedKey, public_key_to_spki},
    version::TLS13,
};
use sha2::{Digest as _, Sha256};
use zeroize::Zeroizing;

const PROTOCOL: &[u8] = b"zed-my-pcs/1";
const SCHEME: SignatureScheme = SignatureScheme::ECDSA_NISTP256_SHA256;

/// The hash of a PC's public key, as lowercase hex.
pub type PcId = String;

#[derive(Clone)]
pub struct Identity {
    secret: Arc<Zeroizing<Vec<u8>>>,
    certified_key: Arc<CertifiedKey>,
}

impl Identity {
    pub fn generate() -> Result<Self> {
        let key = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_ASN1_SIGNING)?;
        Self::from_secret(key.to_pkcs8v1()?.as_ref())
    }

    pub fn from_secret(secret: &[u8]) -> Result<Self> {
        let key = provider::sign::any_ecdsa_type(&PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
            secret,
        )))?;
        let public_key = key.public_key().context("missing public key")?;
        check_key(&public_key, &[])?;
        let certificate = CertificateDer::from(public_key.to_vec());
        Ok(Self {
            secret: Arc::new(Zeroizing::new(secret.to_vec())),
            certified_key: Arc::new(CertifiedKey::new(vec![certificate], key)),
        })
    }

    /// Only for the system keychain.
    pub fn secret(&self) -> &[u8] {
        &self.secret
    }

    pub fn id(&self) -> PcId {
        self.certified_key
            .cert
            .iter()
            .map(|key| key_id(key))
            .collect()
    }

    pub(crate) fn server_config(&self) -> Result<Arc<ServerConfig>> {
        let mut config =
            ServerConfig::builder_with_provider(Arc::new(provider::default_provider()))
                .with_protocol_versions(&[&TLS13])?
                .with_client_cert_verifier(Arc::new(AnyPc))
                .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(
                    self.certified_key.clone(),
                )));
        config.alpn_protocols = vec![PROTOCOL.to_vec()];
        config.send_tls13_tickets = 0;
        config.session_storage = Arc::new(NoServerSessionStorage {});
        Ok(Arc::new(config))
    }

    /// Only completes a handshake with the PC that has this id.
    pub(crate) fn client_config(&self, server: &PcId) -> Result<Arc<ClientConfig>> {
        let mut config =
            ClientConfig::builder_with_provider(Arc::new(provider::default_provider()))
                .with_protocol_versions(&[&TLS13])?
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(OnlyPc(server.clone())))
                .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(
                    self.certified_key.clone(),
                )));
        config.alpn_protocols = vec![PROTOCOL.to_vec()];
        config.resumption = Resumption::disabled();
        Ok(Arc::new(config))
    }
}

fn key_id(key: &[u8]) -> PcId {
    hex::encode(Sha256::digest(key))
}

pub(crate) fn peer_id(connection: &rustls::CommonState) -> Result<PcId> {
    ensure!(
        !connection.is_handshaking() && connection.alpn_protocol() == Some(PROTOCOL),
        "expected a connection from Zed"
    );
    let [key] = connection.peer_certificates().context("missing peer key")? else {
        anyhow::bail!("expected a single peer key");
    };
    Ok(key_id(key))
}

fn check_key(key: &[u8], intermediates: &[CertificateDer<'_>]) -> Result<(), Error> {
    // An id must cover the key regardless of how a peer encodes it, so accept
    // only the canonical DER encoding of one uncompressed P-256 point.
    let point = key
        .last_chunk::<65>()
        .ok_or(CertificateError::BadEncoding)?;
    if !intermediates.is_empty()
        || point.first() != Some(&4)
        || public_key_to_spki(&alg_id::ECDSA_P256, point).as_ref() != key
    {
        return Err(CertificateError::BadEncoding.into());
    }
    Ok(())
}

fn verify_signature(
    message: &[u8],
    key: &CertificateDer<'_>,
    signature: &DigitallySignedStruct,
) -> Result<HandshakeSignatureValid, Error> {
    if signature.scheme != SCHEME {
        return Err(CertificateError::BadSignature.into());
    }
    verify_tls13_signature_with_raw_key(
        message,
        &SubjectPublicKeyInfoDer::from(key.as_ref()),
        signature,
        &provider::default_provider().signature_verification_algorithms,
    )
}

#[derive(Debug)]
struct OnlyPc(PcId);

impl ServerCertVerifier for OnlyPc {
    fn verify_server_cert(
        &self,
        key: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        check_key(key, intermediates)?;
        if key_id(key) != self.0 {
            return Err(Error::General("this is a different PC".into()));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_signature(message, key, signature)
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::General("TLS 1.3 required".into()))
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SCHEME]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

/// Only checks that the other PC holds the key it shows. Whether that key may
/// connect is decided after the handshake, because a new PC first has to ask.
#[derive(Debug)]
struct AnyPc;

impl ClientCertVerifier for AnyPc {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        key: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        check_key(key, intermediates)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_signature(message, key, signature)
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::General("TLS 1.3 required".into()))
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SCHEME]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}
