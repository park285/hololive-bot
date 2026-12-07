use std::sync::Arc;
use std::time::SystemTime;

use hololive_shared::failure::Failure;
use workercontract::{LoadedProfile, ProfileFileChecker, Registration, Registry, RegistryBuilder};

pub struct InstalledWorkers {
    pub registry: Arc<Registry>,
    pub checker: Arc<ProfileFileChecker>,
}

pub fn build_registry(
    loaded: &LoadedProfile,
    bot_registrations: Vec<Registration>,
    youtube_registration: Registration,
) -> Result<InstalledWorkers, Failure> {
    let checker = Arc::new(ProfileFileChecker::new(loaded, SystemTime::now()));
    let mut builder = RegistryBuilder::new(loaded.clone(), Arc::clone(&checker));
    for registration in bot_registrations {
        builder
            .register(registration)
            .map_err(|error| Failure::wrap("register bot worker", error))?;
    }
    builder
        .register(youtube_registration)
        .map_err(|error| Failure::wrap("register youtube worker", error))?;
    let registry = builder
        .seal()
        .map_err(|error| Failure::wrap("seal API worker registry", error))?;
    Ok(InstalledWorkers {
        registry: Arc::new(registry),
        checker,
    })
}
