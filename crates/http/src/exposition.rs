pub(crate) mod process;
#[cfg(test)]
mod tests;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use hololive_db::postgres::{Pool, PoolMetricKind};
use hololive_shared::httpclientmetrics::Recorder;
use hololive_shared::metrics::{Families, Kind, Metric};
use workercontract::{Registry, SampleTime};

use crate::httpserver::{Exposition, Metrics};

const POOL_PREFIX: &str = "hololive_db_pool_";

pub fn export_pool(families: &mut Families, name: &str, pool: &Pool) {
    pool.visit_metrics(|metric| {
        let kind = match metric.kind {
            PoolMetricKind::Counter => Kind::Counter,
            PoolMetricKind::Gauge => Kind::Gauge,
        };
        let family = [POOL_PREFIX, metric.suffix].concat();
        let labels = metric.state.map_or_else(
            || vec![("pool", name)],
            |state| vec![("pool", name), ("state", state)],
        );
        let series = Metric {
            name: &family,
            help: metric.help,
            kind,
        };
        families.add(series, &labels, metric.value);
    });
}

pub type GatherFuture = Pin<Box<dyn Future<Output = Families> + Send>>;
pub type Gather = Arc<dyn Fn(Families) -> GatherFuture + Send + Sync>;

#[derive(Clone, Default)]
pub struct Sources {
    pub pools: Vec<(String, Pool)>,
    pub workers: Option<Arc<Registry>>,
    pub extra: Vec<Gather>,
}

impl Sources {
    fn gather(&self, process: &process::Snapshot) -> Families {
        let mut families = Families::default();
        for (name, pool) in &self.pools {
            export_pool(&mut families, name, pool);
        }
        families.logging(logging::stats());
        Recorder::global().export(&mut families);
        process.record(&mut families);
        if let Some(registry) = &self.workers {
            families.workers(&registry.metrics(SampleTime::now()));
        }
        families
    }

    pub async fn collect(&self) -> Families {
        let process = process::Snapshot::load().await;
        let mut families = self.gather(&process);
        for extra in &self.extra {
            families = extra(families).await;
        }
        families
    }

    pub fn exposition(self) -> Exposition {
        let sources = Arc::new(self);
        Arc::new(move || {
            let sources = Arc::clone(&sources);
            Box::pin(async move { sources.collect().await.render() })
        })
    }

    pub fn metrics(self) -> Metrics {
        Metrics {
            workers: self.workers.clone(),
            exposition: self.exposition(),
        }
    }
}
