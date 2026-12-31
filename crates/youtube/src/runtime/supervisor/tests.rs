use super::*;

impl<S> Supervisor<S> {
    pub(in crate::runtime) const fn slots(&self) -> &Semaphore {
        &self.slots
    }

    pub(in crate::runtime) fn stop_token(&self) -> CancellationToken {
        self.stop.clone()
    }
}

impl<S: Store> Supervisor<S> {
    pub(in crate::runtime) async fn store_claim_for_test(
        &self,
        deadline: std::time::Instant,
    ) -> Result<hololive_youtube_observation::ClaimedBatch, hololive_youtube_observation::Error>
    {
        self.store.claim(&self.settings.claim, deadline).await
    }
}
