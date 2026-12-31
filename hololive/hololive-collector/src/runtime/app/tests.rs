use super::*;

impl Runtime {
    pub(crate) async fn run_until(
        self,
        stop: impl Future<Output = &'static str>,
    ) -> Result<(), Failure> {
        lifecycle::run_until(self.options(), stop).await
    }
}
