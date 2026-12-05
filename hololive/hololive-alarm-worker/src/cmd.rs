pub mod alarm_worker;

pub const REVISION: &str = match option_env!("HOLOLIVE_BUILD_REVISION") {
    Some(revision) => revision,
    None => "unknown",
};
pub const VERSION: &str = match option_env!("HOLOLIVE_BUILD_VERSION") {
    Some(version) => version,
    None => "dev",
};
