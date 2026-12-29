use std::{net::Ipv4Addr, sync::Arc};

use anyhow::{Context, Result, ensure};
use aws_lc_rs::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair};
use rustls::{
    CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, DistinguishedName,
    Error, ServerConfig, SignatureScheme,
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
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

pub(super) const PROTOCOL: &[u8] = b"zed-personal";
const SCHEME: SignatureScheme = SignatureScheme::ECDSA_NISTP256_SHA256;

#[derive(Clone)]
pub struct Identity {
    secret: Arc<Zeroizing<Vec<u8>>>,
    certified_key: Arc<CertifiedKey>,
    fingerprint: [u8; 32],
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
        let public_key = key.public_key().context("Missing public key")?;
        check_key(&public_key, &[])?;
        let fingerprint = Sha256::digest(public_key.as_ref()).into();
        let certificate = CertificateDer::from(public_key.to_vec());
        Ok(Self {
            secret: Arc::new(Zeroizing::new(secret.to_vec())),
            certified_key: Arc::new(CertifiedKey::new(vec![certificate], key)),
            fingerprint,
        })
    }

    pub fn secret_bytes(&self) -> Vec<u8> {
        self.secret.to_vec()
    }

    pub fn pin(&self) -> String {
        hex::encode(self.fingerprint)
    }

    pub fn device_id(&self) -> String {
        hex::encode(self.fingerprint)
    }

    pub(super) fn server_config(&self) -> Result<Arc<ServerConfig>> {
        let mut config =
            ServerConfig::builder_with_provider(Arc::new(provider::default_provider()))
                .with_protocol_versions(&[&TLS13])?
                .with_client_cert_verifier(Arc::new(DeviceVerifier))
                .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(
                    self.certified_key.clone(),
                )));
        config.alpn_protocols = vec![PROTOCOL.to_vec()];
        config.send_tls13_tickets = 0;
        config.session_storage = Arc::new(NoServerSessionStorage {});
        Ok(Arc::new(config))
    }

    pub(super) fn client(&self, address: Ipv4Addr, pin: &str) -> Result<ClientConnection> {
        let mut fingerprint = [0; 32];
        hex::decode_to_slice(pin.trim(), &mut fingerprint)
            .context("Enter the full server pin displayed on the laptop")?;
        let mut config =
            ClientConfig::builder_with_provider(Arc::new(provider::default_provider()))
                .with_protocol_versions(&[&TLS13])?
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(PinnedServer(fingerprint)))
                .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(
                    self.certified_key.clone(),
                )));
        config.alpn_protocols = vec![PROTOCOL.to_vec()];
        config.resumption = Resumption::disabled();
        Ok(ClientConnection::new(Arc::new(config), address.into())?)
    }
}

pub(super) fn peer_id(connection: &rustls::Connection) -> Result<String> {
    ensure!(!connection.is_handshaking(), "TLS handshake incomplete");
    let [key] = connection.peer_certificates().context("Missing peer key")? else {
        anyhow::bail!("Expected a single peer key");
    };
    Ok(hex::encode(Sha256::digest(key.as_ref())))
}

fn check_key(key: &[u8], intermediates: &[CertificateDer<'_>]) -> Result<(), Error> {
    // A blocklist entry must cover the key regardless of how a peer encodes it.
    // Accept only the canonical DER encoding of one uncompressed P-256 point.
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
struct PinnedServer([u8; 32]);

impl ServerCertVerifier for PinnedServer {
    fn verify_server_cert(
        &self,
        key: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        check_key(key, intermediates)?;
        if <[u8; 32]>::from(Sha256::digest(key.as_ref())) != self.0 {
            return Err(Error::General(
                "Server pin mismatch. Check the laptop identity.".into(),
            ));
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

#[derive(Debug)]
struct DeviceVerifier;

impl ClientCertVerifier for DeviceVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        key: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        // First-time devices have no trust anchor. Rustls checks possession in
        // CertificateVerify before the application can request local consent.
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
#[cfg(test)]
#[test]
fn neither_peer_can_present_another_devices_key() -> Result<()> {
    use super::tests::{TEST_PASSWORD, rejection};
    use super::{Listener, Password};
    use std::net::SocketAddrV4;

    let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0);
    let server = Identity::generate()?;
    let device = Identity::generate()?;
    let mut invalid = Identity::generate()?;
    invalid.certified_key = Arc::new(CertifiedKey::new(
        device.certified_key.cert.clone(),
        invalid.certified_key.key.clone(),
    ));
    let password = Password::new(TEST_PASSWORD)?;
    let listener = Listener::bind(address, &server, &password)?;
    let (host_error, _) = rejection(&listener, &server.pin(), &invalid, TEST_PASSWORD)?;
    assert!(
        host_error.to_string().contains("BadSignature"),
        "{host_error}"
    );
    let listener = Listener::bind(address, &invalid, &password)?;
    let (_, client_error) = rejection(&listener, &device.pin(), &server, TEST_PASSWORD)?;
    assert!(
        client_error.to_string().contains("BadSignature"),
        "{client_error}"
    );
    Ok(())
}
