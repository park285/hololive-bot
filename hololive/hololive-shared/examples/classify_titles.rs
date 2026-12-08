use std::error::Error;
use std::io::{self, Read};

use hololive_shared::mekparkhost;
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
struct Request {
    video_id: String,
    channel_id: String,
    title: String,
}

#[derive(Serialize)]
struct Classified<'a> {
    video_id: &'a str,
    unit: &'static str,
    hosts: Vec<&'static str>,
    guests: Vec<&'static str>,
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let titles: Vec<Request> = serde_json::from_str(&input)?;
    let classified: Vec<Classified<'_>> = titles
        .iter()
        .map(|title| {
            let identity = mekparkhost::identify(&title.channel_id, &title.title);
            Classified {
                video_id: &title.video_id,
                unit: identity.unit.unwrap_or_default(),
                hosts: identity.hosts.iter().map(|person| person.id).collect(),
                guests: identity.guests.iter().map(|person| person.id).collect(),
            }
        })
        .collect();
    serde_json::to_writer(io::stdout().lock(), &classified)?;
    Ok(())
}
