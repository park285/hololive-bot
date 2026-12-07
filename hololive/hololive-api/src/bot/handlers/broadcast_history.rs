use hololive_shared::{mekparkhost, privacylog};
use time::{Duration, OffsetDateTime};

use super::broadcast_history_store::{
    BroadcastHistoryQuery, EndedBroadcast, MAX_HISTORY_DAYS, clamp_history_limit,
};
use super::error::HandlerError;
use super::lookup::{self, LookupOutcome};
use super::ports::{BroadcastHistoryStore, MemberLookup, ThumbnailDownloader};
use super::reply::{DispatchContext, ImageOptions, ReplySink};
use crate::bot::broadcasttype::Type;
use crate::bot::command::BroadcastHistory;
use crate::bot::formatter::{self, BroadcastHistoryFilter};
use crate::bot::messaging::ErrorKey;
use crate::bot::thumbnails::is_valid_youtube_video_id;

const DEFAULT_HISTORY_DAYS: i64 = 7;
const MAX_END_UNCERTAINTY: Duration = Duration::minutes(5);
const LEGACY_LIFECYCLE_ORIGIN: &str = "legacy_unknown";

struct HistoryQueryTarget<'a> {
    query: &'a mut BroadcastHistoryQuery,
    filter: &'a mut BroadcastHistoryFilter,
}

pub struct BroadcastHistoryHandler<H, L> {
    store: H,
    lookup: L,
}

impl<H: BroadcastHistoryStore, L: MemberLookup> BroadcastHistoryHandler<H, L> {
    pub const fn new(store: H, lookup: L) -> Self {
        Self { store, lookup }
    }

    pub async fn execute<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        params: &BroadcastHistory,
    ) -> Result<(), HandlerError> {
        let Some((query, mut filter)) = self.build_query(ctx, params).await? else {
            return Ok(());
        };
        let result = match self.store.list_ended_broadcasts(&query).await {
            Ok(result) => result,
            Err(error) => {
                tracing::error!(error = %error, "broadcast history query failed");
                ctx.send_error(ErrorKey::BroadcastHistoryQueryFailed)
                    .await?;
                return Ok(());
            }
        };
        filter.truncated = result.truncated;
        let entries = to_formatter_entries(&result.entries);
        let message = ctx.reply().broadcast_history(&filter, &entries);
        ctx.send_message(&message).await?;
        Ok(())
    }

    async fn build_query<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        params: &BroadcastHistory,
    ) -> Result<Option<(BroadcastHistoryQuery, BroadcastHistoryFilter)>, HandlerError> {
        let days = normalize_history_days(params.days);
        let limit = clamp_history_limit(usize::try_from(params.limit.max(0)).unwrap_or(0));
        let mut query = BroadcastHistoryQuery {
            channel_ids: Vec::new(),
            broadcast_type: None,
            topic_id: params.topic.clone(),
            since: Some(ctx.now - Duration::days(days)),
            limit,
        };
        let mut filter = BroadcastHistoryFilter {
            member_name: String::new(),
            type_label: String::new(),
            topic_id: params.topic.clone(),
            days,
            limit: i64::try_from(limit).unwrap_or(i64::MAX),
            truncated: false,
        };
        if !params.broadcast_type.is_empty() {
            let Ok(kind) = params.broadcast_type.parse::<Type>() else {
                ctx.send_error(ErrorKey::BroadcastTypeUnknown).await?;
                return Ok(None);
            };
            query.broadcast_type = Some(kind);
            kind.label().clone_into(&mut filter.type_label);
        }
        let mut target = HistoryQueryTarget {
            query: &mut query,
            filter: &mut filter,
        };
        if !self.apply_member(ctx, &params.member, &mut target).await? {
            return Ok(None);
        }
        Ok(Some((query, filter)))
    }

    async fn apply_member<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        member_name: &str,
        target: &mut HistoryQueryTarget<'_>,
    ) -> Result<bool, HandlerError> {
        if member_name.is_empty() {
            return Ok(true);
        }
        if let Some(group) = self.lookup.find_group(member_name).await?
            && !group.members.is_empty()
        {
            target.query.channel_ids = group.channel_ids().into_iter().map(str::to_owned).collect();
            target.filter.member_name = group.name;
            return Ok(true);
        }
        let lookup_ctx = ctx.lookup(&self.lookup);
        match lookup::find_active_member_with_candidates(&lookup_ctx, member_name, "방송 이력")
            .await?
        {
            LookupOutcome::Resolved(channel) => {
                target.query.channel_ids = vec![channel.id];
                target.filter.member_name = channel.name;
                Ok(true)
            }
            LookupOutcome::Handled => Ok(false),
        }
    }
}

pub struct BroadcastThumbnailHandler<H, T> {
    store: H,
    downloader: T,
}

impl<H: BroadcastHistoryStore, T: ThumbnailDownloader> BroadcastThumbnailHandler<H, T> {
    pub const fn new(store: H, downloader: T) -> Self {
        Self { store, downloader }
    }

    pub async fn execute<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        raw_video_id: &str,
    ) -> Result<(), HandlerError> {
        let video_id = raw_video_id.trim();
        if video_id.is_empty() {
            ctx.send_error(ErrorKey::BroadcastThumbnailUsage).await?;
            return Ok(());
        }
        if !is_valid_youtube_video_id(video_id) {
            ctx.send_error(ErrorKey::BroadcastThumbnailNotFound).await?;
            return Ok(());
        }
        let entry = match self.store.get_ended_broadcast(video_id).await {
            Ok(Some(entry)) => entry,
            Ok(None) => {
                ctx.send_error(ErrorKey::BroadcastThumbnailNotFound).await?;
                return Ok(());
            }
            Err(error) => {
                tracing::error!(
                    video_id = %privacylog::pseudonym(video_id),
                    error = %error,
                    "broadcast thumbnail lookup failed"
                );
                ctx.send_error(ErrorKey::BroadcastHistoryQueryFailed)
                    .await?;
                return Ok(());
            }
        };
        self.download_and_send(ctx, &entry).await
    }

    async fn download_and_send<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        entry: &EndedBroadcast,
    ) -> Result<(), HandlerError> {
        let thumb = match self
            .downloader
            .download(&entry.video_id, &entry.thumbnail_url)
            .await
        {
            Ok(thumb) => thumb,
            Err(error) => {
                tracing::error!(video_id = entry.video_id, error = %error, "broadcast thumbnail download failed");
                ctx.send_error(ErrorKey::BroadcastThumbnailDownloadFailed)
                    .await?;
                return Ok(());
            }
        };
        let options = ImageOptions {
            content_type: Some(thumb.content_type),
            reply_identity: None,
        };
        ctx.send_images(&[thumb.data], options).await?;
        Ok(())
    }
}

pub fn to_formatter_entries(entries: &[EndedBroadcast]) -> Vec<formatter::BroadcastHistoryEntry> {
    entries.iter().map(format_entry).collect()
}

fn format_entry(entry: &EndedBroadcast) -> formatter::BroadcastHistoryEntry {
    let ended_at = verified_ended_at(entry);
    let archive_unavailable = is_archive_unavailable(entry, ended_at);
    let (fallback_time, mut fallback_label) = fallback_time_label(entry);
    if archive_unavailable && fallback_label == "종료" {
        fallback_label = "기록";
    }
    formatter::BroadcastHistoryEntry {
        video_id: entry.video_id.clone(),
        member_name: mekparkhost::display_name(&entry.channel_id, &entry.title, &entry.member_name),
        broadcast_type: Some(entry.broadcast_type),
        type_label: entry.broadcast_type.label().to_owned(),
        topic_id: entry.topic_id.clone(),
        title: entry.title.clone(),
        started_at: trusted_started_at(entry),
        ended_at,
        time: Some(fallback_time),
        time_label: fallback_label.to_owned(),
        url: format!("https://www.youtube.com/watch?v={}", entry.video_id),
        has_thumbnail: is_valid_youtube_video_id(&entry.video_id),
        archive_unavailable,
    }
}

fn is_archive_unavailable(entry: &EndedBroadcast, ended_at: Option<OffsetDateTime>) -> bool {
    entry.times_source != "provider"
        && ended_at.is_none()
        && entry.finalization_outcome.as_deref() == Some("exhausted")
        && entry.finalization_reason.as_deref() == Some("identity_missing")
}

pub fn trusted_started_at(entry: &EndedBroadcast) -> Option<OffsetDateTime> {
    if entry.times_source != "provider" && entry.lifecycle_origin == LEGACY_LIFECYCLE_ORIGIN {
        return None;
    }
    entry.started_at
}

pub fn verified_ended_at(entry: &EndedBroadcast) -> Option<OffsetDateTime> {
    let started_at = trusted_started_at(entry)?;
    let ended_at = entry.ended_at?;
    if ended_at < started_at {
        return None;
    }
    if entry.times_source == "provider" {
        return Some(ended_at);
    }
    if entry.times_source != "observed" || entry.lifecycle_origin != "observed" {
        return None;
    }
    let last_positive = entry.last_live_positive_at?;
    let gap = ended_at - last_positive;
    if gap > MAX_END_UNCERTAINTY || gap < -MAX_END_UNCERTAINTY {
        return None;
    }
    Some(ended_at)
}

const fn fallback_time_label(entry: &EndedBroadcast) -> (OffsetDateTime, &'static str) {
    if let Some(ended_at) = entry.ended_at {
        return (ended_at, "종료");
    }
    if let Some(scheduled) = entry.scheduled_start_time {
        return (scheduled, "예정");
    }
    (entry.last_seen_at, "마지막 확인")
}

pub const fn normalize_history_days(days: i64) -> i64 {
    if days <= 0 {
        return DEFAULT_HISTORY_DAYS;
    }
    if days > MAX_HISTORY_DAYS {
        return MAX_HISTORY_DAYS;
    }
    days
}
