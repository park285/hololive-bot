use std::future::Future;

use iris_client::Error as IrisError;

use super::message::Inbound;
use crate::bot::orchestration::ProcessError;

pub trait MessageProcessor: Send + Sync {
    fn process(&self, message: &Inbound) -> impl Future<Output = Result<(), ProcessError>> + Send;
}

impl MessageProcessor for crate::bot::orchestration::ProdBot {
    async fn process(&self, message: &Inbound) -> Result<(), ProcessError> {
        match message {
            Inbound::Iris(message) => Box::pin(self.process_message(message)).await,
            Inbound::Official(message) => Box::pin(self.process_official(message)).await,
        }
    }
}

pub trait ReplyDeliveryClient: crate::bot::orchestration::transport::ReplyClient {
    fn probe_ready(&self) -> impl Future<Output = Result<(), IrisError>> + Send;

    fn get_reply_status(
        &self,
        request_id: &str,
    ) -> impl Future<Output = Result<iris_client::ReplyStatusSnapshot, iris_client::Error>> + Send;
}

impl ReplyDeliveryClient for iris_client::Client {
    async fn probe_ready(&self) -> Result<(), IrisError> {
        self.ping().await
    }

    fn get_reply_status(
        &self,
        request_id: &str,
    ) -> impl Future<Output = Result<iris_client::ReplyStatusSnapshot, iris_client::Error>> + Send
    {
        Self::get_reply_status(self, request_id)
    }
}
