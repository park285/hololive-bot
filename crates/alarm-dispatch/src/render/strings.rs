use hololive_store::messagestrings::{
    MISC_ALARM_NO_STREAM, MISC_ALARM_NO_TITLE, MISC_VTUBER_FALLBACK,
};

use std::sync::atomic::Ordering;

use super::{Batch, Broadcast, Error, Members};

impl Batch<'_> {
    pub(super) async fn member_name(
        &self,
        members: &mut Members,
        channel_id: &str,
    ) -> Result<String, Error> {
        let name = members.display_name(channel_id).await?;
        if !name.is_empty() {
            return Ok(name);
        }
        self.missing_names.fetch_add(1, Ordering::Relaxed);
        self.templates
            .literal(MISC_VTUBER_FALLBACK)
            .map_err(Error::Strings)
    }

    pub(super) fn title(&self, broadcast: &Broadcast) -> Result<String, Error> {
        let key = match &broadcast.stream {
            None => MISC_ALARM_NO_STREAM,
            Some(stream) if stream.title.trim().is_empty() => MISC_ALARM_NO_TITLE,
            Some(stream) => return Ok(stream.title.trim().to_owned()),
        };
        self.templates.literal(key).map_err(Error::Strings)
    }
}
