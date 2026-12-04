use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio_postgres::Client;
use tokio_postgres::config::ChannelBinding;

use super::transport::Transport;
use super::{Config, Endpoint, Error, RuntimeParams};

pub struct Direct {
    client: Client,
    driver: JoinHandle<()>,
}

impl Direct {
    pub async fn connect(
        config: &Config,
        params: &RuntimeParams,
        connect_timeout: Duration,
    ) -> Result<Self, Error> {
        config.validate()?;
        let transport = Transport::new(&config.tls)?;
        let mut client_config = config.client_config(params, connect_timeout);
        client_config.channel_binding(ChannelBinding::Require);
        let (client, driver) = if let Endpoint::Tcp { host, port } = &config.endpoint {
            let stream = tokio::time::timeout(connect_timeout, dial(host, *port))
                .await
                .map_err(|_| Error::ConnectTimeout)??;
            transport.connect_stream(&client_config, host, stream).await
        } else {
            transport.connect(&client_config).await
        }
        .map_err(Error::Connect)?;
        Ok(Self { client, driver })
    }

    pub const fn client(&mut self) -> &mut Client {
        &mut self.client
    }

    pub async fn close(self) {
        drop(self.client);
        let _ = self.driver.await;
    }
}

async fn dial(host: &str, port: u16) -> Result<TcpStream, Error> {
    let addresses = tokio::net::lookup_host((host, port))
        .await
        .map_err(Error::Resolve)?;
    dial_any(addresses).await
}

pub(super) async fn dial_any(
    addresses: impl IntoIterator<Item = SocketAddr>,
) -> Result<TcpStream, Error> {
    let mut refused = None;
    for address in addresses {
        match TcpStream::connect(address).await {
            Ok(stream) => {
                stream.set_nodelay(true).map_err(Error::Dial)?;
                return Ok(stream);
            }
            Err(error) => refused = Some(error),
        }
    }
    Err(refused.map_or_else(
        || Error::Resolve(io::Error::new(io::ErrorKind::NotFound, "no addresses")),
        Error::Dial,
    ))
}
