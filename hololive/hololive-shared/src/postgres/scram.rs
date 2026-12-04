use super::ConfigError;

pub fn scram_verifier(password: &str) -> Result<String, ConfigError> {
    let compatible =
        !password.is_empty() && password.bytes().all(|byte| byte.is_ascii() && byte != 0);
    if !compatible {
        return Err(ConfigError::PasswordIncompatible);
    }
    Ok(postgres_protocol::password::scram_sha_256(
        password.as_bytes(),
    ))
}
