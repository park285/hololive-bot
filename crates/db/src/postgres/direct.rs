use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use rustix::net::sockopt;
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio_postgres::Client;
use tokio_postgres::config::ChannelBinding;

use super::config::{
    Config, Endpoint, TCP_KEEPALIVE_IDLE, TCP_KEEPALIVE_INTERVAL, TCP_KEEPALIVE_RETRIES,
};
use super::transport::Transport;
use super::{error::Error, options::RuntimeParams};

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
        let client_config = config.client_config(params, connect_timeout);
        tokio::time::timeout(connect_timeout, open(&transport, config, client_config))
            .await
            .map_err(|_| Error::ConnectTimeout)?
    }

    pub const fn client(&mut self) -> &mut Client {
        &mut self.client
    }

    pub async fn close(self) {
        drop(self.client);
        let _ = self.driver.await;
    }
}

async fn open(
    transport: &Transport,
    config: &Config,
    mut client_config: tokio_postgres::Config,
) -> Result<Direct, Error> {
    let (client, driver) = match &config.endpoint {
        Endpoint::Tcp { host, port } => {
            client_config.channel_binding(ChannelBinding::Require);
            let stream = dial(host, *port).await?;
            transport.connect_stream(&client_config, host, stream).await
        }
        Endpoint::Socket { .. } => transport.connect(&client_config).await,
    }
    .map_err(Error::Connect)?;
    Ok(Direct { client, driver })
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
                probe_idle(&stream).map_err(Error::Dial)?;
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

fn probe_idle(stream: &TcpStream) -> io::Result<()> {
    sockopt::set_socket_keepalive(stream, true)?;
    sockopt::set_tcp_keepidle(stream, TCP_KEEPALIVE_IDLE)?;
    sockopt::set_tcp_keepintvl(stream, TCP_KEEPALIVE_INTERVAL)?;
    sockopt::set_tcp_keepcnt(stream, TCP_KEEPALIVE_RETRIES)?;
    Ok(())
}
