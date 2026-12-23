use hololive_model::contracts::alarm::AlarmKind;
use hololive_model::contracts::alarm::subscription::{Subscribe, Unsubscribe};
use hololive_shared::{failure, mekparkhost, privacylog};

use super::error::HandlerError;
use super::lookup::{self, LookupOutcome};
use super::ports::{AlarmService, MemberLookup};
use super::reply::{DispatchContext, ReplySink};
use crate::command::{AlarmSelection, AlarmTarget};
use crate::formatter::AlarmListEntry;
use crate::messaging::ErrorKey;

struct TargetChannel {
    channel_id: String,
    host_id: String,
    name: String,
}

pub struct AlarmHandler<A, L> {
    alarms: A,
    lookup: L,
}

impl<A: AlarmService, L: MemberLookup> AlarmHandler<A, L> {
    pub const fn new(alarms: A, lookup: L) -> Self {
        Self { alarms, lookup }
    }

    pub async fn add<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        target: &AlarmTarget,
    ) -> Result<(), HandlerError> {
        if target.member.is_empty() {
            ctx.send_error(ErrorKey::AlarmNeedMemberNameAdd).await?;
            return Ok(());
        }
        let alarm_types = alarm_kinds(target.selection);
        tracing::debug!(
            room = %privacylog::pseudonym(&ctx.cmd.room),
            count = alarm_types.len(),
            "Alarm add requested"
        );
        let Some(channel) = self
            .resolve_member(ctx, &target.member, "알람 추가")
            .await?
        else {
            return Ok(());
        };
        let lookup_ctx = ctx.lookup(&self.lookup);
        if lookup::block_graduated_member(&lookup_ctx, &channel.channel_id).await? {
            return Ok(());
        }
        self.subscribe_alarm(ctx, channel, alarm_types).await
    }

    async fn subscribe_alarm<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        channel: TargetChannel,
        alarm_types: Vec<AlarmKind>,
    ) -> Result<(), HandlerError> {
        let request = Subscribe {
            room_id: ctx.cmd.room.clone(),
            channel_id: channel.channel_id,
            host_id: channel.host_id,
            alarm_types,
            user_id: ctx.cmd.user_id.clone(),
            room_name: String::new(),
            user_name: ctx.cmd.user_name.clone(),
        };
        let added = match self.alarms.subscribe(&request).await {
            Ok(added) => added,
            Err(error) => {
                tracing::error!(channel = channel.name, error = %failure::render(&error), "Failed to add alarm");
                return Err(ctx.report_failure(ErrorKey::AlarmAddFailed).await);
            }
        };
        let message = ctx
            .reply()
            .for_channel(&request.channel_id)
            .alarm_added(&channel.name, added)
            .await;
        ctx.send_message(&message).await?;
        Ok(())
    }

    pub async fn remove<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        target: &AlarmTarget,
    ) -> Result<(), HandlerError> {
        if target.member.is_empty() {
            ctx.send_error(ErrorKey::AlarmNeedMemberNameRemove).await?;
            return Ok(());
        }
        let alarm_types = alarm_kinds(target.selection);
        tracing::debug!(
            room = %privacylog::pseudonym(&ctx.cmd.room),
            count = alarm_types.len(),
            "Alarm remove requested"
        );
        let Some(channel) = self
            .resolve_member(ctx, &target.member, "알람 제거")
            .await?
        else {
            return Ok(());
        };
        let request = Unsubscribe {
            room_id: ctx.cmd.room.clone(),
            channel_id: channel.channel_id,
            host_id: channel.host_id,
            alarm_types,
        };
        let removed = match self.alarms.unsubscribe(&request).await {
            Ok(removed) => removed,
            Err(error) => {
                tracing::error!(channel = channel.name, error = %failure::render(&error), "Failed to remove alarm");
                return Err(ctx.report_failure(ErrorKey::AlarmRemoveFailed).await);
            }
        };
        let message = ctx
            .reply()
            .for_channel(&request.channel_id)
            .alarm_removed(&channel.name, removed)
            .await;
        ctx.send_message(&message).await?;
        Ok(())
    }

    pub async fn list<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
    ) -> Result<(), HandlerError> {
        tracing::debug!("Alarm list requested");
        let subscriptions = match self.alarms.room_view(&ctx.cmd.room).await {
            Ok(subscriptions) => subscriptions,
            Err(error) => {
                tracing::error!(error = %failure::render(&error), "Failed to list alarms");
                return Err(ctx.report_failure(ErrorKey::AlarmListFailed).await);
            }
        };
        let entries: Vec<AlarmListEntry> = subscriptions
            .into_iter()
            .map(|entry| AlarmListEntry {
                member_name: entry.member_name,
                kinds: entry.alarm_types,
            })
            .collect();
        let message = ctx.reply().alarm_list(&entries).await;
        ctx.send_message(&message).await?;
        Ok(())
    }

    pub async fn clear<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
    ) -> Result<(), HandlerError> {
        let cleared = match self.alarms.clear(&ctx.cmd.room).await {
            Ok(cleared) => cleared,
            Err(error) => {
                tracing::error!(error = %failure::render(&error), "Failed to clear alarms");
                return Err(ctx.report_failure(ErrorKey::AlarmClearFailed).await);
            }
        };
        let count = usize::try_from(cleared).unwrap_or(usize::MAX);
        let message = ctx.reply().alarm_cleared(count).await;
        ctx.send_message(&message).await?;
        Ok(())
    }

    pub async fn invalid<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
    ) -> Result<(), HandlerError> {
        tracing::info!(room = %privacylog::pseudonym(&ctx.cmd.room), "Invalid alarm command received");
        ctx.send_error(ErrorKey::InvalidAlarmUsage).await?;
        Ok(())
    }

    async fn resolve_member<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        member_name: &str,
        command_example: &str,
    ) -> Result<Option<TargetChannel>, HandlerError> {
        if let Some((channel_id, host)) = mekparkhost::find_subscription_host(member_name) {
            return Ok(Some(TargetChannel {
                channel_id: channel_id.to_owned(),
                host_id: host.id.to_owned(),
                name: host.display_name,
            }));
        }
        let lookup_ctx = ctx.lookup(&self.lookup);
        match lookup::find_member_with_candidates(&lookup_ctx, member_name, command_example).await?
        {
            LookupOutcome::Resolved(channel) => Ok(Some(TargetChannel {
                channel_id: channel.id,
                host_id: String::new(),
                name: channel.name,
            })),
            LookupOutcome::Handled => Ok(None),
        }
    }
}

fn alarm_kinds(selection: Option<AlarmSelection>) -> Vec<AlarmKind> {
    match selection {
        None => vec![AlarmKind::Live],
        Some(AlarmSelection::Kind(kind)) => vec![kind],
        Some(AlarmSelection::All) => AlarmKind::SUBSCRIBABLE.to_vec(),
    }
}
