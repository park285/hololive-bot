use hololive_api_shared::scheduleposter::{Post, PublishedSchedule};

use super::super::config::Target;

pub(super) const STAGE_CHANGE_TRANSLATE: &str = "change_translate";

pub(super) const QUOTE_HEAD: &str = "\n\nQuoted post by ";

pub(super) const ENTRY_HEAD: &str = "Official schedule entry (this streamer is ";

pub(super) struct Work<'a> {
    pub(super) case: &'a Case<'a>,
    pub(super) members: &'a [hololive_store::member::Member],
    pub(super) deadline: tokio::time::Instant,
}

pub(super) struct Case<'a> {
    pub(super) target: &'a Target,
    pub(super) schedule: &'a PublishedSchedule,
    pub(super) post: &'a Post,
}

pub fn own_words(body: &str) -> &str {
    let quoted = body.find(QUOTE_HEAD).map_or(body, |index| &body[..index]);
    quoted
        .match_indices(ENTRY_HEAD)
        .find(|(index, _)| quoted[..*index].ends_with("\n\n"))
        .map_or(quoted, |(index, _)| &quoted[..index - 2])
}
