use std::sync::Arc;

use hololive_api_shared::acl::Acl;
use hololive_api_shared::officialidentity::Directory;
use hololive_db::postgres::Pool;
use hololive_shared::health::Health;
use hololive_valkey::Valkey;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CardDataChange {
    All,
    Schedule(String),
    ProfileMember(i32),
    ProfileChannels(Vec<String>),
}

pub type OnCardDataChanged = Arc<dyn Fn(CardDataChange) + Send + Sync>;

pub struct Dependencies {
    pub pool: Pool,
    pub valkey: Valkey,
    pub acl: Arc<Acl>,
    pub directory: Arc<Directory>,
    pub holodex: Arc<hololive_holodex::Provider>,
    pub iris_rooms: Option<iris_client::Client>,
    pub health: Arc<Health>,
    pub on_card_data_changed: Option<OnCardDataChanged>,
}
