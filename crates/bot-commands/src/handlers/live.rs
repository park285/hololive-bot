use hololive_shared::failure;

use super::error::HandlerError;
use super::lookup::{self, LookupOutcome};
use super::ports::{CollabMembersReader, LiveQueryReader, MemberLookup};
use super::reply::{DispatchContext, ReplySink};
use super::stream_map::live_collab_videos;
use crate::formatter;
use crate::livequery::{self, Diagnostics, Reason, Snapshot, Status};
use crate::messaging::ErrorKey;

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
            Ok(snapshot) => snapshot.without_always_on(),
            Err(error) => {
                tracing::error!(error = %error, "live stream query failed");
                ctx.send_error(ErrorKey::LiveStreamQueryFailed).await?;
                return Ok(());
            }
        };
        log_diagnostics(&snapshot);
        let videos = live_collab_videos(&snapshot.items);
        let Ok(collabs) = self
            .collabs
            .display_names(&videos)
            .await
            .inspect_err(|error| {
                tracing::error!(error = %failure::render(error), "live collab lookup failed");
            })
        else {
            ctx.send_error(ErrorKey::LiveStreamQueryFailed).await?;
            return Ok(());
        };
        let channels = match &request.scope {
            livequery::Scope::All => &[][..],
            livequery::Scope::Member { channel_ids, .. } => channel_ids.as_slice(),
        };
        let reply = ctx.reply().for_channels(channels);
        ctx.send_list_or(
            formatter::live_list(&snapshot, &collabs, ctx.list_capacity()),
            || reply.live_query(&snapshot, &label, &collabs),
        )
        .await?;
        Ok(())
    }

    async fn resolve_target<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        member: &str,
    ) -> Result<Option<(livequery::Scope, String)>, HandlerError> {
        if member.is_empty() {
            return Ok(Some((livequery::Scope::All, String::new())));
        }
        let LookupOutcome::Resolved(target) =
            lookup::resolve_target(&ctx.lookup(&self.lookup), member, "라이브").await?
        else {
            return Ok(None);
        };
        let member_name = if target.group {
            String::new()
        } else {
            target.name.clone()
        };
        let scope = livequery::Scope::Member {
            channel_ids: target.channel_ids,
            member_name,
        };
        Ok(Some((scope, target.name)))
    }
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
