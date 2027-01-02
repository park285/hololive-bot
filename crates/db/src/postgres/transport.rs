use std::future::Future;
use std::path::Path;
use std::sync::Arc;

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use rustls::{ClientConfig, RootCertStore};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio_postgres::tls::MakeTlsConnect;
use tokio_postgres::{CancelToken, Client, NoTls};
use tokio_postgres_rustls::MakeRustlsConnect;

use super::{config::Tls, error::ConfigError};

#[derive(Clone)]
pub(super) enum Transport {
    Plain,
    Rustls(MakeRustlsConnect),
}

impl Transport {
    pub(super) fn new(tls: &Tls) -> Result<Self, ConfigError> {
        match tls {
            Tls::Disable => Ok(Self::Plain),
            Tls::VerifyFull { root_cert } => Ok(Self::Rustls(MakeRustlsConnect::new(
                client_config(root_cert)?,
            ))),
        }
    }

    pub(super) async fn connect(
        &self,
        config: &tokio_postgres::Config,
    ) -> Result<(Client, JoinHandle<()>), tokio_postgres::Error> {
        match self {
            Self::Plain => {
                let (client, connection) = config.connect(NoTls).await?;
                Ok((client, drive(connection)))
            }
            Self::Rustls(tls) => {
                let (client, connection) = config.connect(tls.clone()).await?;
                Ok((client, drive(connection)))
            }
        }
    }

    pub(super) async fn connect_stream(
        &self,
        config: &tokio_postgres::Config,
        host: &str,
        stream: TcpStream,
    ) -> Result<(Client, JoinHandle<()>), tokio_postgres::Error> {
        match self {
            Self::Plain => {
                let (client, connection) = config.connect_raw(stream, NoTls).await?;
                Ok((client, drive(connection)))
            }
            Self::Rustls(tls) => {
                let Ok(connect) =
                    MakeTlsConnect::<TcpStream>::make_tls_connect(&mut tls.clone(), host);
                let (client, connection) = config.connect_raw(stream, connect).await?;
                Ok((client, drive(connection)))
            }
        }
    }

    pub(super) async fn cancel(&self, token: &CancelToken) -> Result<(), tokio_postgres::Error> {
        match self {
            Self::Plain => token.cancel_query(NoTls).await,
            Self::Rustls(tls) => token.cancel_query(tls.clone()).await,
        }
    }
}

fn drive(
    connection: impl Future<Output = Result<(), tokio_postgres::Error>> + Send + 'static,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        if let Err(error) = connection.await {
            tracing::debug!(error = %error, "postgres connection closed with an error");
        }
    })
}

fn client_config(root_cert: &Path) -> Result<ClientConfig, ConfigError> {
    let pem = std::fs::read(root_cert)
        .inspect_err(|error| {
            tracing::error!(
                error = %error,
                path = %root_cert.display(),
                "postgres sslrootcert is not readable"
            );
        })
        .map_err(|_| ConfigError::RootCertUnreadable)?;
    let mut roots = RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(&pem) {
        let certificate = certificate.map_err(|_| ConfigError::RootCertInvalid)?;
        roots
            .add(certificate)
            .map_err(|_| ConfigError::RootCertInvalid)?;
    }
    if roots.is_empty() {
        return Err(ConfigError::RootCertInvalid);
    }
    Ok(
        ClientConfig::builder_with_provider(
            Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
        )
        .with_safe_default_protocol_versions()
        .map_err(|_| ConfigError::TlsProtocolUnavailable)?
        .with_root_certificates(roots)
        .with_no_client_auth(),
    )
}
