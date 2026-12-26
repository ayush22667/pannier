//! Encrypted connections to Postgres. `sslmode` in the database URL means what it means to
//! `psql`:
//!
//! - `disable`: never encrypt.
//! - `prefer`, the default: encrypt when the server can.
//! - `require`: refuse a server that cannot encrypt.
//! - `verify-full`: also refuse one whose certificate is not trusted or names another host.
//!
//! As in `psql`, only `verify-full` protects against somebody posing as the server. The others
//! have to accept self-signed certificates, which is what many servers present.

use std::{error::Error, sync::Arc};

use diesel::ConnectionError;
use diesel_async::pooled_connection::ManagerConfig;
use error_stack::{Report, ResultExt};
use futures::FutureExt;
use rustls::{
    ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, aws_lc_rs, verify_tls12_signature, verify_tls13_signature},
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use tokio_postgres_rustls::MakeRustlsConnect;

use super::PgConn;
use crate::errors::{ApiError, AppResult};

const VERIFY_FULL: &str = "sslmode=verify-full";

/// How the pool opens connections to `url`.
pub fn manager_config(url: &str) -> AppResult<ManagerConfig<PgConn>> {
    // The driver has no word for `verify-full`: it leaves certificates to the TLS library.
    let verify = url.contains(VERIFY_FULL);
    let postgres: tokio_postgres::Config = url
        .replacen(VERIFY_FULL, "sslmode=require", 1)
        .parse()
        .change_context(ApiError::Internal)
        .attach("database.url is not valid")?;
    let tls = MakeRustlsConnect::new(client_config(verify)?);

    let mut manager = ManagerConfig::default();
    manager.custom_setup = Box::new(move |_| {
        let (postgres, tls) = (postgres.clone(), tls.clone());
        async move {
            let (client, connection) = postgres.connect(tls).await.map_err(|error| {
                // The driver's own message leaves out why a handshake failed.
                let cause = error.source().map(|cause| format!(": {cause}"));
                ConnectionError::BadConnection(format!("{error}{}", cause.unwrap_or_default()))
            })?;
            PgConn::try_from_client_and_connection(client, connection).await
        }
        .boxed()
    });
    Ok(manager)
}

fn client_config(verify: bool) -> AppResult<ClientConfig> {
    // Named explicitly: other dependencies bring a second provider, so there is no default.
    let provider = Arc::new(aws_lc_rs::default_provider());
    let builder = ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .change_context(ApiError::Internal)?;
    if !verify {
        return Ok(builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AnyCertificate(provider)))
            .with_no_client_auth());
    }

    let found = rustls_native_certs::load_native_certs();
    let mut roots = RootCertStore::empty();
    let (added, _) = roots.add_parsable_certificates(found.certs);
    if added == 0 {
        return Err(Report::new(ApiError::Internal)
            .attach("sslmode=verify-full needs root certificates, and the system has none")
            .attach(format!("{:?}", found.errors)));
    }
    Ok(builder.with_root_certificates(roots).with_no_client_auth())
}

/// Accepts every certificate, but still checks that the server holds its key. Password logins
/// are bound to the certificate, which would mean nothing without that.
#[derive(Debug)]
struct AnyCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}
