use hololive_store::member::Member;
use time::OffsetDateTime;

use super::error::HandlerError;
use super::ports::MemberLookup;
use super::reply::{DispatchContext, ReplySink, send_error};
use crate::formatter::Formatter;
use crate::matcher::{Channel, Lookup};
use crate::messaging::ErrorKey;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LookupOutcome<T> {
    Resolved(T),
    Handled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub name: String,
    pub channel_ids: Vec<String>,
    pub group: bool,
}

pub struct LookupContext<'a, L, R> {
    pub lookup: &'a L,
    pub reply: &'a R,
    pub formatter: &'a Formatter,
    pub room: &'a str,
    pub now: OffsetDateTime,
}

impl<R: ReplySink> DispatchContext<'_, R> {
    pub fn lookup<'b, L>(&'b self, service: &'b L) -> LookupContext<'b, L, R> {
        LookupContext {
            lookup: service,
            reply: self.reply,
            formatter: self.formatter,
            room: &self.cmd.room,
            now: self.now,
        }
    }
}

pub async fn block_graduated_member<L: MemberLookup, R: ReplySink>(
    ctx: &LookupContext<'_, L, R>,
    channel_id: &str,
) -> Result<bool, HandlerError> {
    let Some(member) = ctx.lookup.member_by_channel_id(channel_id).await? else {
        return Ok(false);
    };
    if !member.is_graduated {
        return Ok(false);
    }
    send_error(
        ctx.reply,
        ctx.formatter,
        ctx.room,
        ErrorKey::GraduatedMemberBlocked,
    )
    .await?;
    Ok(true)
}

pub async fn find_member_with_candidates<L: MemberLookup, R: ReplySink>(
    ctx: &LookupContext<'_, L, R>,
    member_name: &str,
    command_example: &str,
) -> Result<LookupOutcome<Channel>, HandlerError> {
    match find_member_profile(ctx, member_name, command_example).await? {
        LookupOutcome::Resolved(member) => Ok(LookupOutcome::Resolved(Channel::of_member(&member))),
        LookupOutcome::Handled => Ok(LookupOutcome::Handled),
    }
}

pub async fn find_active_member_profile<L: MemberLookup, R: ReplySink>(
    ctx: &LookupContext<'_, L, R>,
    member_name: &str,
    command_example: &str,
) -> Result<LookupOutcome<Member>, HandlerError> {
    let member = match find_member_profile(ctx, member_name, command_example).await? {
        LookupOutcome::Resolved(member) => member,
        LookupOutcome::Handled => return Ok(LookupOutcome::Handled),
    };
    if member.is_graduated {
        send_error(
            ctx.reply,
            ctx.formatter,
            ctx.room,
            ErrorKey::GraduatedMemberBlocked,
        )
        .await?;
        return Ok(LookupOutcome::Handled);
    }
    Ok(LookupOutcome::Resolved(member))
}

pub async fn find_active_member_with_candidates<L: MemberLookup, R: ReplySink>(
    ctx: &LookupContext<'_, L, R>,
    member_name: &str,
    command_example: &str,
) -> Result<LookupOutcome<Channel>, HandlerError> {
    match find_active_member_profile(ctx, member_name, command_example).await? {
        LookupOutcome::Resolved(member) => Ok(LookupOutcome::Resolved(Channel::of_member(&member))),
        LookupOutcome::Handled => Ok(LookupOutcome::Handled),
    }
}

pub async fn resolve_target<L: MemberLookup, R: ReplySink>(
    ctx: &LookupContext<'_, L, R>,
    query: &str,
    command_example: &str,
) -> Result<LookupOutcome<Target>, HandlerError> {
    if let Some(group) = ctx.lookup.find_group(query).await?
        && !group.members.is_empty()
    {
        return Ok(LookupOutcome::Resolved(Target {
            channel_ids: group
                .members
                .into_iter()
                .map(|member| member.channel_id)
                .collect(),
            name: group.name,
            group: true,
        }));
    }
    match find_active_member_with_candidates(ctx, query, command_example).await? {
        LookupOutcome::Resolved(channel) => Ok(LookupOutcome::Resolved(Target {
            name: channel.name,
            channel_ids: vec![channel.id],
            group: false,
        })),
        LookupOutcome::Handled => Ok(LookupOutcome::Handled),
    }
}

async fn find_member_profile<L: MemberLookup, R: ReplySink>(
    ctx: &LookupContext<'_, L, R>,
    member_name: &str,
    command_example: &str,
) -> Result<LookupOutcome<Member>, HandlerError> {
    let reply = ctx.formatter.reply(ctx.reply.format(), ctx.now);
    match ctx.lookup.find_member_profile(member_name).await? {
        Lookup::Found(member) => Ok(LookupOutcome::Resolved(member)),
        Lookup::Ambiguous(candidates) => {
            let message = reply.ambiguous_members(&candidates, command_example).await;
            ctx.reply.send_message(ctx.room, &message).await?;
            Ok(LookupOutcome::Handled)
        }
        Lookup::NotFound => {
            let message = reply.member_not_found(member_name).await;
            ctx.reply.send_message(ctx.room, &message).await?;
            Ok(LookupOutcome::Handled)
        }
    }
}
