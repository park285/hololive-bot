use aws_lc_rs::error::Unspecified;
use hololive_shared::hex::hex;

pub fn random_token() -> Result<String, Unspecified> {
    let mut bytes = [0_u8; 16];
    aws_lc_rs::rand::fill(&mut bytes)?;
    Ok(hex(&bytes))
}

pub fn random_jitter() -> Result<u64, Unspecified> {
    let mut raw = [0_u8; 8];
    aws_lc_rs::rand::fill(&mut raw)?;
    Ok(u64::from_le_bytes(raw))
}
