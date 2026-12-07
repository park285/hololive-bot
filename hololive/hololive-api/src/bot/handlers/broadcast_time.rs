use time::Duration;

use super::broadcast_history::{normalize_history_days, to_formatter_entries};
use super::broadcast_history_store::{BroadcastHistoryQuery, MAX_HISTORY_QUERY_LIMIT};
use super::error::HandlerError;
use super::lookup::{self, LookupOutcome};
use super::ports::{BroadcastHistoryStore, MemberLookup};
use super::reply::{DispatchContext, ReplySink};
use crate::bot::command::BroadcastTime;
use crate::bot::formatter::BroadcastTimeSummary;
use crate::bot::messaging::ErrorKey;

pub struct BroadcastTimeHandler<H, L> {
    store: H,
    lookup: L,
}

impl<H: BroadcastHistoryStore, L: MemberLookup> BroadcastTimeHandler<H, L> {
    pub const fn new(store: H, lookup: L) -> Self {
        Self { store, lookup }
    }

    pub async fn execute<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        params: &BroadcastTime,
    ) -> Result<(), HandlerError> {
        if params.member.is_empty() {
            let usage = ctx.formatter.broadcast_time_usage();
            ctx.send_message(&usage).await?;
            return Ok(());
        }
        let Some((name, channel_ids, show_members)) =
            self.resolve_target(ctx, &params.member).await?
        else {
            return Ok(());
        };
        let days = normalize_history_days(params.days);
        let query = BroadcastHistoryQuery {
            channel_ids,
            broadcast_type: None,
            topic_id: String::new(),
            since: Some(ctx.now - Duration::days(days)),
            limit: MAX_HISTORY_QUERY_LIMIT,
        };
        let result = match self.store.list_ended_broadcasts(&query).await {
            Ok(result) => result,
            Err(error) => {
                tracing::error!(error = %error, "broadcast time query failed");
                ctx.send_error(ErrorKey::BroadcastTimeQueryFailed).await?;
                return Ok(());
            }
        };
        let partial = result.truncated || result.entries.len() >= MAX_HISTORY_QUERY_LIMIT;
        let summary = BroadcastTimeSummary {
            member_name: name,
            show_members,
            days,
            entries: to_formatter_entries(&result.entries),
            partial,
        };
        let message = ctx.reply().broadcast_time(&summary);
        ctx.send_message(&message).await?;
        Ok(())
    }

    async fn resolve_target<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        member_query: &str,
    ) -> Result<Option<(String, Vec<String>, bool)>, HandlerError> {
        if let Some(group) = self.lookup.find_group(member_query).await?
            && !group.members.is_empty()
        {
            let channel_ids = group.channel_ids().into_iter().map(str::to_owned).collect();
            return Ok(Some((group.name, channel_ids, true)));
        }
        let lookup_ctx = ctx.lookup(&self.lookup);
        match lookup::find_active_member_with_candidates(&lookup_ctx, member_query, "방송시간")
            .await?
        {
            LookupOutcome::Resolved(channel) => Ok(Some((channel.name, vec![channel.id], false))),
            LookupOutcome::Handled => Ok(None),
        }
    }
}
