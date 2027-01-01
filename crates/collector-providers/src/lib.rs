pub mod eventgrade;
pub mod holodexcollector;
pub mod officialcollector;
mod pgquery;
mod privatefile;
pub mod xtimeline;

fn decode_object<'de, T: serde::Deserialize<'de>>(text: &'de str) -> Result<T, serde_json::Error> {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let value = hololive_shared::strictjson::deserialize(&mut deserializer)?;
    deserializer.end()?;
    Ok(value)
}
