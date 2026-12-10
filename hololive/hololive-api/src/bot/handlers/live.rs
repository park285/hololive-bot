use std::collections::HashMap;

use super::error::HandlerError;
use super::lookup::{self, LookupOutcome};
use super::ports::{CollabMembersReader, LiveQueryReader, MemberLookup};
use super::reply::{DispatchContext, ReplySink};
use super::stream_map::live_collab_videos;
use crate::bot::livequery::{self, Diagnostics, Reason, Snapshot, Status};
use crate::bot::messaging::ErrorKey;

pub struct LiveHandler<Q, C, L> {
    live: Q,
    collabs: C,
    lookup: L,
}

impl<Q: LiveQueryReader, C: CollabMembersReader, L: MemberLookup> LiveHandler<Q, C, L> {
    pub const fn new(live: Q, collabs: C, lookup: L) -> Self {
        Self {
            live,
            collabs,
            lookup,
        }
    }

    pub async fn execute<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        member: &str,
    ) -> Result<(), HandlerError> {
        let Some((scope, label)) = self.resolve_target(ctx, member).await? else {
            return Ok(());
        };
        let request = livequery::Request {
            scope,
            limit: livequery::MAX_ITEMS,
        };
        let snapshot = match self.live.query(&request).await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                tracing::error!(error = %error, "live stream query failed");
                ctx.send_error(ErrorKey::LiveStreamQueryFailed).await?;
                return Ok(());
            }
        };
        log_diagnostics(&snapshot);
        let videos = live_collab_videos(&snapshot.items);
        let Ok(collabs) = self.collabs.display_names(&videos).await else {
            tracing::error!("live collab lookup failed");
            ctx.send_error(ErrorKey::LiveStreamQueryFailed).await?;
            return Ok(());
        };
        send_live(ctx, &snapshot, &label, &collabs).await
    }

    async fn resolve_target<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        member: &str,
    ) -> Result<Option<(livequery::Scope, String)>, HandlerError> {
        if member.is_empty() {
            return Ok(Some((livequery::Scope::All, String::new())));
        }
        if let Some(group) = self.lookup.find_group(member).await?
            && !group.members.is_empty()
        {
            let channel_ids = group.channel_ids().into_iter().map(str::to_owned).collect();
            let scope = livequery::Scope::Member {
                channel_ids,
                member_name: String::new(),
            };
            return Ok(Some((scope, group.name)));
        }
        let lookup_ctx = ctx.lookup(&self.lookup);
        match lookup::find_active_member_with_candidates(&lookup_ctx, member, "라이브").await? {
            LookupOutcome::Resolved(channel) => {
                let scope = livequery::Scope::Member {
                    channel_ids: vec![channel.id],
                    member_name: channel.name.clone(),
                };
                Ok(Some((scope, channel.name)))
            }
            LookupOutcome::Handled => Ok(None),
        }
    }
}

async fn send_live<R: ReplySink>(
    ctx: &DispatchContext<'_, R>,
    snapshot: &Snapshot,
    label: &str,
    collabs: &HashMap<String, Vec<String>>,
) -> Result<(), HandlerError> {
    if let Some(list) = ctx
        .reply()
        .live_list(snapshot, collabs, ctx.list_capacity())
    {
        ctx.send_list(list).await?;
    } else {
        let message = ctx.reply().live_query(snapshot, label, collabs).await;
        ctx.send_message(&message).await?;
    }
    Ok(())
}

fn log_diagnostics(snapshot: &Snapshot) {
    let diagnostics = snapshot.diagnostic_counts();
    if snapshot.status == Status::Complete && diagnostics == Diagnostics::default() {
        return;
    }
    let reasons = snapshot.reason_counts();
    let count = |reason: Reason| reasons.get(&reason).copied().unwrap_or(0);
    let nonblocking = diagnostics.retained_orphan_ends
        + diagnostics.ended_pending_ends
        + diagnostics.ended_head_mismatches;
    tracing::info!(
        status = snapshot.status.as_str(),
        covered = count(Reason::Covered),
        invalid_target = count(Reason::InvalidTarget),
        invalid_projection = count(Reason::InvalidProjection),
        uncollected = count(Reason::Uncollected),
        incomplete = count(Reason::Incomplete),
        stale = count(Reason::Stale),
        invalid_clock = count(Reason::InvalidClock),
        inconsistent = count(Reason::Inconsistent),
        confirming_end = count(Reason::ConfirmingEnd),
        nonblocking_diagnostics = nonblocking,
        items = snapshot.items.len(),
        as_of = %snapshot.as_of,
        "live query incomplete"
    );
}
