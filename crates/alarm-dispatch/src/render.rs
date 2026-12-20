use std::sync::atomic::{AtomicU64, Ordering};

use hololive_alarm_core::payload::{
    Broadcast, Celebration, Event, EventGrade, Outcome, Region, XSpace,
};
use hololive_db::postgres::Pool;
use hololive_model::contracts::alarm::CelebrationKind;
use hololive_shared::mekparkhost;
use hololive_shared::metrics::{Families, Metric};
use hololive_shared::streampage;
use hololive_store::template::{
    self, AlarmDispatch, AlarmDispatchGroup, Context, Format, Request, TemplateKey, XSpaceStarted,
};

mod card;
mod error;
mod strings;
#[cfg(test)]
mod tests;

pub use error::Error;
pub use hololive_store::member::Members;

const MEMBER_NAME_MISSING: Metric<'static> = Metric::counter(
    "hololive_alarm_dispatch_member_name_missing_total",
    "Alarm dispatch notifications rendered with misc/vtuber_fallback because the member has no Korean display name.",
);
const WATCH_URL: &str = "https://youtube.com/watch?v=";
const SHORT_LINK_PATH: &str = "/l/";
const NO_GROUP_MINUTES: i64 = -1;
const BOUNDARY_LABEL: &str = "경계 동점—점수만으로 확정 불가.";
const OUTSIDE_LABEL: &str = "순위권 밖";
const UNAVAILABLE_LABEL: &str = "공개 후 24시간 동안 최종 등급 컷을 확인할 수 없었습니다.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variants {
    pub plain: String,
    pub rich_text: String,
    pub card: Option<String>,
}

impl Variants {
    fn same(message: String) -> Self {
        Self {
            plain: message.clone(),
            rich_text: message,
            card: None,
        }
    }
}

#[derive(Debug)]
pub struct Renderer {
    pool: Pool,
    templates: template::Renderer,
    short_link_origin: Option<String>,
    missing_names: AtomicU64,
}

impl Renderer {
    pub const fn new(
        pool: Pool,
        templates: template::Renderer,
        short_link_origin: Option<String>,
    ) -> Self {
        Self {
            templates,
            pool,
            short_link_origin,
            missing_names: AtomicU64::new(0),
        }
    }

    pub fn members(&self) -> Members {
        Members::new(self.pool.clone())
    }

    pub async fn render(
        &self,
        events: &[&Event],
        members: &mut Members,
        card: bool,
    ) -> Result<Variants, Error> {
        let templates = template::Renderer::new(self.templates.snapshot());
        let batch = Batch {
            templates,
            short_link_origin: self.short_link_origin.as_deref(),
            missing_names: &self.missing_names,
        };
        match events.first().copied() {
            None => Err(Error::Empty),
            Some(Event::EventGrade(grade)) => Ok(Variants::same(grade_message(grade))),
            Some(Event::XSpace(space)) => batch.x_space(space, members).await,
            Some(Event::Celebration(celebration)) => batch.celebration(celebration).await,
            Some(Event::Broadcast(_)) => batch.broadcasts(events, members, card).await,
        }
    }

    pub fn export(&self, families: &mut Families) {
        families.add_count(
            MEMBER_NAME_MISSING,
            &[],
            self.missing_names.load(Ordering::Relaxed),
        );
    }
}

struct Batch<'a> {
    templates: template::Renderer,
    short_link_origin: Option<&'a str>,
    missing_names: &'a AtomicU64,
}

impl Batch<'_> {
    async fn x_space(&self, space: &XSpace, members: &mut Members) -> Result<Variants, Error> {
        let context = XSpaceStarted {
            member_name: self.member_name(members, &space.channel_id).await?,
            title: space.title.clone(),
            url: space.url(),
        };
        self.variants(TemplateKey::XSpaceStarted, &space.channel_id, &context)
            .await
    }

    async fn celebration(&self, celebration: &Celebration) -> Result<Variants, Error> {
        let key = match celebration.kind {
            CelebrationKind::Birthday => TemplateKey::CelebrationBirthday,
            CelebrationKind::Anniversary if celebration.years <= 0 => {
                return Err(Error::Anniversary(celebration.years));
            }
            CelebrationKind::Anniversary => TemplateKey::CelebrationAnniversary,
        };
        let context = template::Celebration {
            kind: celebration.kind,
            member_id: celebration.member_id,
            member_name: celebration.member_name.clone(),
            channel_id: celebration.channel_id.clone(),
            photo: celebration.photo.clone(),
            ordinal: celebration.ordinal,
            years: celebration.years,
            date: celebration.date.clone(),
        };
        self.variants(key, &celebration.channel_id, &context).await
    }

    async fn broadcasts(
        &self,
        events: &[&Event],
        members: &mut Members,
        card: bool,
    ) -> Result<Variants, Error> {
        let broadcasts: Vec<&Broadcast> = events
            .iter()
            .filter_map(|event| match event {
                Event::Broadcast(broadcast) => Some(broadcast.as_ref()),
                _ => None,
            })
            .collect();
        if let [single] = broadcasts.as_slice() {
            let context = self.item(single, NO_GROUP_MINUTES, members).await?;
            let mut variants = self
                .variants(
                    TemplateKey::AlarmDispatchNotification,
                    notification_channel(single),
                    &context,
                )
                .await?;
            if card {
                variants.card = card::single(single, &context)?;
            }
            return Ok(variants);
        }
        let context = self.group(&broadcasts, members).await?;
        let mut variants = self
            .variants(
                TemplateKey::AlarmDispatchNotificationGroup,
                group_channel(&broadcasts),
                &context,
            )
            .await?;
        if card {
            variants.card = card::group(&broadcasts, &context, self.short_link_origin)?;
        }
        Ok(variants)
    }

    async fn group(
        &self,
        broadcasts: &[&Broadcast],
        members: &mut Members,
    ) -> Result<AlarmDispatchGroup, Error> {
        let minutes = group_minutes(broadcasts);
        let mut entries = Vec::with_capacity(broadcasts.len());
        for broadcast in broadcasts {
            let mut entry = self.item(broadcast, minutes, members).await?;
            entry.url = self.group_url(broadcast);
            entries.push(entry);
        }
        Ok(AlarmDispatchGroup {
            minutes_until: minutes,
            is_starting: broadcasts.iter().all(|broadcast| broadcast.is_starting()),
            all_premiere: !broadcasts.is_empty()
                && broadcasts.iter().all(|broadcast| premiere(broadcast)),
            entries,
        })
    }

    async fn item(
        &self,
        broadcast: &Broadcast,
        group_minutes: i64,
        members: &mut Members,
    ) -> Result<AlarmDispatch, Error> {
        let starting = broadcast.is_starting();
        let collab_members = match &broadcast.stream {
            Some(stream) if !stream.collabo_talent_names.is_empty() => members
                .collab_names(&stream.collabo_talent_names, &stream.channel_id)
                .await?
                .join(", "),
            _ => String::new(),
        };
        Ok(AlarmDispatch {
            member_name: self.broadcast_member(broadcast, members).await?,
            title: self.title(broadcast)?,
            url: watch_url(broadcast),
            collab_members,
            schedule_message: broadcast.schedule_change_message.trim().to_owned(),
            minutes_until: broadcast.minutes_until,
            is_starting: starting,
            is_scheduled: !starting
                && group_minutes > 0
                && broadcast.minutes_until == group_minutes,
            is_premiere: premiere(broadcast),
        })
    }

    async fn broadcast_member(
        &self,
        broadcast: &Broadcast,
        members: &mut Members,
    ) -> Result<String, Error> {
        let channel_id = notification_channel(broadcast);
        let name = self.member_name(members, channel_id).await?;
        Ok(match &broadcast.stream {
            Some(stream) => mekparkhost::display_name(channel_id, &stream.title, &name),
            None => name,
        })
    }

    fn group_url(&self, broadcast: &Broadcast) -> String {
        let resolved = watch_url(broadcast);
        let (Some(stream), Some(origin)) = (&broadcast.stream, self.short_link_origin) else {
            return resolved;
        };
        let video = stream.id.trim();
        if resolved.is_empty() || !streampage::is_video_id(video) {
            return resolved;
        }
        format!("{origin}{SHORT_LINK_PATH}{video}")
    }

    async fn variants<C: Context + Sync>(
        &self,
        key: TemplateKey,
        channel: &str,
        context: &C,
    ) -> Result<Variants, Error> {
        let request = |format| {
            Request::new(key, channel, format, context).map_err(|source| Error::Render {
                key,
                format: None,
                source,
            })
        };
        let requests = [request(Format::Plain)?, request(Format::RichText)?];
        let mut rendered = self
            .templates
            .render_batch(requests)
            .await
            .map_err(|source| Error::Render {
                key,
                format: None,
                source,
            })?
            .into_iter();
        let mut next = |format| {
            rendered
                .next()
                .unwrap_or(Err(template::Error::NotFound { key }))
                .map_err(|source| Error::Render {
                    key,
                    format: Some(format),
                    source,
                })
        };
        Ok(Variants {
            plain: next(Format::Plain)?,
            rich_text: next(Format::RichText)?,
            card: None,
        })
    }
}

fn grade_message(grade: &EventGrade) -> String {
    let label = match grade.outcome {
        Outcome::Top(rank) => format!("Top {rank}"),
        Outcome::Outside => OUTSIDE_LABEL.to_owned(),
        Outcome::Boundary => return BOUNDARY_LABEL.to_owned(),
        Outcome::Unavailable => UNAVAILABLE_LABEL.to_owned(),
    };
    let region = match grade.region {
        Region::Jp => "JP",
        Region::Us => "US",
        Region::As => "Global",
    };
    format!("{region} 이벤트 · 제출 점수 {}점: {label}", grade.score)
}

fn group_channel<'a>(broadcasts: &[&'a Broadcast]) -> &'a str {
    let Some((first, rest)) = broadcasts.split_first() else {
        return "";
    };
    let channel = notification_channel(first);
    if rest
        .iter()
        .all(|item| notification_channel(item) == channel)
    {
        channel
    } else {
        ""
    }
}

fn group_minutes(broadcasts: &[&Broadcast]) -> i64 {
    broadcasts.split_first().map_or(0, |(first, rest)| {
        rest.iter().fold(first.minutes_until, |current, broadcast| {
            let next = broadcast.minutes_until;
            if next >= 0 && (current < 0 || next < current) {
                next
            } else {
                current
            }
        })
    })
}

fn premiere(broadcast: &Broadcast) -> bool {
    broadcast
        .stream
        .as_ref()
        .is_some_and(|stream| stream.is_premiere)
}

fn notification_channel(broadcast: &Broadcast) -> &str {
    let streamed = broadcast
        .stream
        .as_ref()
        .map(|stream| stream.channel_id.trim())
        .filter(|channel_id| !channel_id.is_empty());
    streamed
        .or_else(|| broadcast.channel.as_ref().map(|channel| channel.id.trim()))
        .unwrap_or_default()
}

fn watch_url(broadcast: &Broadcast) -> String {
    match &broadcast.stream {
        Some(stream) if stream.id.is_empty() => String::new(),
        Some(stream) if !stream.link.is_empty() => stream.link.clone(),
        Some(stream) => format!("{WATCH_URL}{}", stream.id),
        None => String::new(),
    }
}
