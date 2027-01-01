use std::sync::Arc;
use std::time::{Duration, Instant};

use hololive_api_shared::acl::Acl;
use hololive_api_shared::alarmhttp;
use hololive_api_shared::officialidentity::Directory;
use hololive_api_shared::scheduleposter::Store;
use hololive_db::postgres::{Lease, Pool};
use hololive_holodex::Provider;
use hololive_shared::health::Health;
use hololive_store::kakaoroom::DeliveryPauses;
use hololive_store::member;
use hololive_store::xspaces::Sessions;
use time::OffsetDateTime;

use super::limit::RateLimit;
use super::settings;
use crate::{dispatchops, settings as adminsettings};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberChange {
    Profile(i32),
    Aliases(i32),
}

pub type OnMemberChanged = Arc<dyn Fn(MemberChange) + Send + Sync>;

pub type Collect = Arc<dyn Fn() -> bool + Send + Sync>;

pub struct Deps {
    pub pool: Pool,
    pub directory: Arc<Directory>,
    pub alarms: Arc<alarmhttp::Client>,
    pub acl: Arc<Acl>,
    pub rooms: Option<iris_client::Client>,
    pub pauses: DeliveryPauses,
    pub dispatch: dispatchops::Repository,
    pub sessions: Option<Arc<Sessions>>,
    pub posters: Store,
    pub collect: Option<Collect>,
    pub health: Arc<Health>,
    pub settings: Arc<adminsettings::Service>,
    pub applier: Arc<adminsettings::Applier>,
    pub streams: Arc<Provider>,
    pub on_member_changed: OnMemberChanged,
    pub now: fn() -> OffsetDateTime,
}

pub(super) struct Api {
    pub(super) deps: Deps,
    pub(super) settings: settings::Gate,
    pub(super) limit: RateLimit,
    pub(super) budget: Duration,
}

impl Api {
    pub(super) fn deadline(&self) -> Instant {
        Instant::now() + self.budget
    }

    pub(super) async fn member_lease(&self, deadline: Instant) -> Result<Lease, member::Error> {
        self.deps
            .pool
            .acquire_until(deadline)
            .await
            .map_err(member::Error::Query)
    }
}
