use hololive_shared::member::Member;
use time::OffsetDateTime;

use super::error::HandlerError;
use super::ports::MemberLookup;
use super::reply::{ReplySink, send_error};
use crate::bot::formatter::Formatter;
use crate::bot::matcher::{Channel, Lookup};
use crate::bot::messaging::ErrorKey;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LookupOutcome<T> {
    Resolved(T),
    Handled,
}

pub struct LookupContext<'a, L, R> {
    pub lookup: &'a L,
    pub reply: &'a R,
    pub formatter: &'a Formatter,
    pub room: &'a str,
    pub now: OffsetDateTime,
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
    let channel = match find_member_with_candidates(ctx, member_name, command_example).await? {
        LookupOutcome::Resolved(channel) => channel,
        LookupOutcome::Handled => return Ok(LookupOutcome::Handled),
    };
    if block_graduated_member(ctx, &channel.id).await? {
        return Ok(LookupOutcome::Handled);
    }
    Ok(LookupOutcome::Resolved(channel))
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
