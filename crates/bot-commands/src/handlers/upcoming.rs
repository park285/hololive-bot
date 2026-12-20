use std::collections::HashSet;

use super::error::HandlerError;
use super::lookup::{self, LookupOutcome};
use super::ports::{CollabMembersReader, MemberLookup, StreamProvider};
use super::reply::{DispatchContext, ReplySink};
use super::stream_map::{collab_videos, to_formatter_streams};
use crate::command::Upcoming;
use crate::formatter;
use crate::messaging::ErrorKey;

pub const UPCOMING_HOURS: u32 = 24;
const MAX_DISPLAY_LIMIT: usize = 100;

pub struct UpcomingHandler<S, C, L> {
    streams: S,
    collabs: C,
    lookup: L,
}

impl<S: StreamProvider, C: CollabMembersReader, L: MemberLookup> UpcomingHandler<S, C, L> {
    pub const fn new(streams: S, collabs: C, lookup: L) -> Self {
        Self {
            streams,
            collabs,
            lookup,
        }
    }

    pub async fn execute<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        params: &Upcoming,
    ) -> Result<(), HandlerError> {
        if !params.member.is_empty() {
            return self.execute_member(ctx, &params.member).await;
        }
        let limit = normalize_display_limit(params.limit, params.all);
        self.execute_all(ctx, limit).await
    }

    async fn execute_member<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        member_query: &str,
    ) -> Result<(), HandlerError> {
        let Some((label, channel_ids)) = self.resolve_channels(ctx, member_query).await? else {
            return Ok(());
        };
        let Some(raw) = self.fetch_upcoming(ctx).await? else {
            return Ok(());
        };
        let wanted: HashSet<&str> = channel_ids.iter().map(String::as_str).collect();
        let filtered: Vec<hololive_holodex::Stream> = raw
            .into_iter()
            .filter(|stream| wanted.contains(stream.channel_id.as_str()))
            .collect();
        let hours = i64::from(UPCOMING_HOURS);
        if filtered.is_empty() {
            let message = ctx
                .reply()
                .for_channels(&channel_ids)
                .member_no_upcoming(&label, hours)
                .await;
            ctx.send_message(&message).await?;
            return Ok(());
        }
        let Some(formatted) = self.enrich_streams(ctx, &filtered).await? else {
            return Ok(());
        };
        send_upcoming(
            ctx,
            &formatted,
            formatter::upcoming_page_path(&channel_ids),
            &channel_ids,
        )
        .await
    }

    async fn execute_all<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        display_limit: usize,
    ) -> Result<(), HandlerError> {
        let Some(mut raw) = self.fetch_upcoming(ctx).await? else {
            return Ok(());
        };
        if display_limit > 0 && raw.len() > display_limit {
            raw.truncate(display_limit);
        }
        if raw.is_empty() {
            return send_upcoming(ctx, &[], None, &[]).await;
        }
        let Some(formatted) = self.enrich_streams(ctx, &raw).await? else {
            return Ok(());
        };
        send_upcoming(ctx, &formatted, formatter::upcoming_page_path(&[]), &[]).await
    }

    async fn resolve_channels<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        member_query: &str,
    ) -> Result<Option<(String, Vec<String>)>, HandlerError> {
        if let Some(group) = self.lookup.find_group(member_query).await?
            && !group.members.is_empty()
        {
            let channel_ids = group.channel_ids().into_iter().map(str::to_owned).collect();
            return Ok(Some((group.name, channel_ids)));
        }
        let lookup_ctx = ctx.lookup(&self.lookup);
        match lookup::find_active_member_with_candidates(&lookup_ctx, member_query, "예정").await?
        {
            LookupOutcome::Resolved(channel) => Ok(Some((channel.name, vec![channel.id]))),
            LookupOutcome::Handled => Ok(None),
        }
    }

    async fn fetch_upcoming<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
    ) -> Result<Option<Vec<hololive_holodex::Stream>>, HandlerError> {
        match self.streams.upcoming_streams(UPCOMING_HOURS).await {
            Ok(streams) => Ok(Some(streams)),
            Err(error) => {
                tracing::error!(error = %error, "upcoming stream query failed");
                ctx.send_error(ErrorKey::UpcomingStreamQueryFailed).await?;
                Ok(None)
            }
        }
    }

    async fn enrich_streams<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        streams: &[hololive_holodex::Stream],
    ) -> Result<Option<Vec<formatter::Stream>>, HandlerError> {
        let channel_ids = unique_channel_ids(streams);
        let videos = collab_videos(streams);
        let (names_res, collabs_res) = tokio::join!(
            self.lookup.member_display_names(&channel_ids),
            self.collabs.display_names(&videos),
        );
        let display_names = match names_res {
            Ok(names) => names,
            Err(error) => {
                tracing::error!(error = %error, "upcoming member display names failed");
                ctx.send_error(ErrorKey::UpcomingStreamQueryFailed).await?;
                return Ok(None);
            }
        };
        let collabs = match collabs_res {
            Ok(collabs) => collabs,
            Err(error) => {
                tracing::error!(error = %error, "upcoming collab lookup failed");
                ctx.send_error(ErrorKey::UpcomingStreamQueryFailed).await?;
                return Ok(None);
            }
        };
        Ok(Some(to_formatter_streams(
            streams,
            &display_names,
            &collabs,
        )))
    }
}

pub fn normalize_display_limit(limit: i64, all: bool) -> usize {
    if all || limit < 1 {
        return 0;
    }
    usize::try_from(limit)
        .unwrap_or(MAX_DISPLAY_LIMIT)
        .min(MAX_DISPLAY_LIMIT)
}

async fn send_upcoming<R: ReplySink>(
    ctx: &DispatchContext<'_, R>,
    streams: &[formatter::Stream],
    page: Option<String>,
    channels: &[String],
) -> Result<(), HandlerError> {
    let hours = i64::from(UPCOMING_HOURS);
    let reply = ctx.reply().for_channels(channels);
    ctx.send_list_or(
        reply.upcoming_list(streams, hours, ctx.list_space(page)),
        || reply.upcoming_streams(streams, hours),
    )
    .await?;
    Ok(())
}

pub fn unique_channel_ids(streams: &[hololive_holodex::Stream]) -> Vec<String> {
    let mut seen: HashSet<&str> = HashSet::with_capacity(streams.len());
    let mut ids = Vec::with_capacity(streams.len());
    for stream in streams {
        if !stream.channel_id.is_empty() && seen.insert(stream.channel_id.as_str()) {
            ids.push(stream.channel_id.clone());
        }
    }
    ids
}
