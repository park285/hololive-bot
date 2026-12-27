use hololive_shared::failure;
use hololive_store::member::{Member, normalize};

use std::collections::HashMap;

use super::error::HandlerError;
use super::lookup::{self, LookupOutcome};
use super::ports::{CollabMembersReader, MemberLookup, StreamProvider};
use super::reply::{DispatchContext, MAX_MESSAGE_CHARS, ReplySink};
use super::stream_map::{collab_videos, to_formatter_streams};
use crate::collabmembers;
use crate::command::Schedule;
use crate::formatter::{self, GroupSchedule, MemberStreams};
use crate::matcher::{self, Group};
use crate::messaging::ErrorKey;

const DEFAULT_SCHEDULE_DAYS: i64 = 7;
const MAX_SCHEDULE_DAYS: i64 = 30;

type GroupStreams = Vec<(String, Vec<hololive_holodex::Stream>)>;

struct GroupReplyData {
    name: String,
    days: i64,
    active: GroupStreams,
    idle: Vec<String>,
}

impl GroupReplyData {
    fn push(&mut self, member: &Member, streams: Vec<hololive_holodex::Stream>) {
        let name = matcher::display_name(member).to_owned();
        if streams.is_empty() {
            self.idle.push(name);
        } else {
            self.active.push((name, streams));
        }
    }
}

pub struct ScheduleHandler<S, C, L> {
    streams: S,
    collabs: C,
    lookup: L,
}

impl<S: StreamProvider, C: CollabMembersReader, L: MemberLookup> ScheduleHandler<S, C, L> {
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
        params: &Schedule,
    ) -> Result<(), HandlerError> {
        if params.member.is_empty() {
            if !should_suppress_schedule_prompt(&ctx.cmd.message, &params.raw_command) {
                ctx.send_error(ErrorKey::ScheduleNeedMemberName).await?;
            }
            return Ok(());
        }
        let days = clamp_schedule_days(params.days);
        if let Some(group) = self.lookup.find_group(&params.member).await?
            && !group.members.is_empty()
        {
            return self.execute_group(ctx, &group, days).await;
        }
        self.execute_member(ctx, &params.member, days).await
    }

    async fn execute_member<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        member_query: &str,
        days: i64,
    ) -> Result<(), HandlerError> {
        let lookup_ctx = ctx.lookup(&self.lookup);
        let LookupOutcome::Resolved(channel) =
            lookup::find_active_member_with_candidates(&lookup_ctx, member_query, "일정").await?
        else {
            return Ok(());
        };
        let hours = schedule_hours(days);
        let raw = match self
            .streams
            .channel_schedule(&channel.id, hours, true)
            .await
        {
            Ok(raw) => raw,
            Err(error) => {
                tracing::error!(channel_id = channel.id, error = %error, "schedule query failed");
                return Err(ctx.report_failure(ErrorKey::ScheduleQueryFailed).await);
            }
        };
        let Ok(collabs) = self
            .collabs
            .display_names(&collab_videos(&raw))
            .await
            .inspect_err(|error| {
                tracing::error!(error = %failure::render(error), "schedule collab lookup failed");
            })
        else {
            return Err(ctx.report_failure(ErrorKey::ScheduleQueryFailed).await);
        };
        let streams = to_formatter_streams(&raw, &HashMap::new(), &collabs);
        let reply = ctx.reply().for_channel(&channel.id);
        let mut space = ctx.list_space(None);
        if space.capacity > 0 && !streams.is_empty() {
            space.more_path = formatter::schedule_page_path(&channel.id, days);
        }
        ctx.send_list_or(reply.schedule_list(&channel.name, &streams, space), || {
            reply.channel_schedule(&channel.name, &streams, days)
        })
        .await?;
        Ok(())
    }

    async fn execute_group<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        group: &Group,
        days: i64,
    ) -> Result<(), HandlerError> {
        let Ok(data) = self.group_schedule(group, days).await else {
            return Err(ctx.report_failure(ErrorKey::ScheduleQueryFailed).await);
        };
        self.send_group_reply(ctx, data).await
    }

    async fn group_schedule(
        &self,
        group: &Group,
        days: i64,
    ) -> Result<GroupReplyData, hololive_holodex::Error> {
        let hours = schedule_hours(days);
        let fetch = async |member: &Member| {
            self.streams
                .channel_schedule(&member.channel_id, hours, true)
                .await
                .inspect_err(|error| {
                    tracing::error!(channel_id = member.channel_id, error = %error, "group schedule query failed");
                })
        };
        let mut data = GroupReplyData {
            name: group.name.clone(),
            days,
            active: Vec::with_capacity(group.members.len()),
            idle: Vec::new(),
        };
        let (pairs, tail) = group.members.as_chunks::<2>();
        for [first, second] in pairs {
            let (left, right) = tokio::try_join!(biased; fetch(first), fetch(second))?;
            data.push(first, left);
            data.push(second, right);
        }
        if let [member] = tail {
            data.push(member, fetch(member).await?);
        }
        Ok(data)
    }

    async fn send_group_reply<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        data: GroupReplyData,
    ) -> Result<(), HandlerError> {
        if data.active.is_empty() {
            let message = ctx
                .reply()
                .channel_schedule(&data.name, &[], data.days)
                .await;
            ctx.send_message(&message).await?;
            return Ok(());
        }
        let videos: Vec<collabmembers::Video> = data
            .active
            .iter()
            .flat_map(|(_, items)| items.iter())
            .map(|stream| collabmembers::Video {
                id: stream.id.clone(),
                host_channel_id: stream.channel_id.clone(),
            })
            .collect();
        let Ok(collabs) = self.collabs.display_names(&videos).await.inspect_err(|error| {
            tracing::error!(error = %failure::render(error), "group schedule collab lookup failed");
        }) else {
            return Err(ctx.report_failure(ErrorKey::ScheduleQueryFailed).await);
        };
        let empty = HashMap::new();
        let members: Vec<MemberStreams> = data
            .active
            .into_iter()
            .map(|(name, items)| MemberStreams {
                name,
                streams: to_formatter_streams(&items, &empty, &collabs),
            })
            .collect();
        let schedule = GroupSchedule {
            name: data.name,
            days: data.days,
            members,
            idle: data.idle,
        };
        for chunk in ctx.reply().group_schedule(&schedule, MAX_MESSAGE_CHARS) {
            ctx.send_message(&chunk).await?;
        }
        Ok(())
    }
}

pub const fn clamp_schedule_days(days: i64) -> i64 {
    if days < 1 {
        return DEFAULT_SCHEDULE_DAYS;
    }
    if days > MAX_SCHEDULE_DAYS {
        return MAX_SCHEDULE_DAYS;
    }
    days
}

pub fn schedule_hours(days: i64) -> u32 {
    u32::try_from(days * 24)
        .unwrap_or_else(|_| u32::try_from(MAX_SCHEDULE_DAYS * 24).unwrap_or(720))
}

fn should_suppress_schedule_prompt(message: &str, raw_token: &str) -> bool {
    let token = normalize(raw_token);
    if token == "멤버" || token == "member" {
        return true;
    }
    let trimmed = message
        .trim()
        .trim_start_matches(['!', '/', '\\', '.'])
        .trim();
    if trimmed.is_empty() {
        return false;
    }
    let normalized = normalize(trimmed);
    normalized == "멤버" || normalized == "member"
}
