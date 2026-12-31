use super::*;

impl Tasks<'_> {
    pub(in super::super::super) fn spawn_worker_for_test(
        &mut self,
        task: impl Future<Output = ()> + Send + 'static,
    ) {
        self.workers.spawn(task);
    }

    pub(in super::super::super) fn spawn_claim_for_test(
        &mut self,
        task: impl Future<Output = ()> + Send + 'static,
    ) {
        self.claim.spawn(task);
    }
}

impl<S: Store> Supervisor<S> {
    pub(in crate::runtime) async fn shutdown_for_test(
        &self,
        tasks: Tasks<'_>,
        outer: Option<Instant>,
    ) -> Vec<Error> {
        self.shutdown(tasks, outer).await
    }
}
