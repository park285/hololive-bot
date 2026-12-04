use std::io;
use std::time::Duration;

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
        if let Endpoint::Tcp { host, port } = &config.endpoint {
            let address = tokio::time::timeout(
                connect_timeout,
                tokio::net::lookup_host((host.as_str(), *port)),
            )
            .await
            .map_err(|_| Error::ConnectTimeout)?
            .map_err(Error::Resolve)?
            .next()
            .ok_or_else(|| {
                Error::Resolve(io::Error::new(io::ErrorKind::NotFound, "no addresses"))
            })?;
            client_config.hostaddr(address.ip());
        }
        let (client, driver) = transport
            .connect(&client_config)
            .await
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
