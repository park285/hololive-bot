use std::collections::HashSet;
use std::time::SystemTime;

use hololive_db::postgres::{Querier, Statement};
use hololive_model::contracts::sourceobservation::CommunityPayloadV1;
use hololive_youtube_canonical::canonicalwrite::{CommunityBatch, persist_community_posts};
use hololive_youtube_canonical::community::Window;
use hololive_youtube_canonical::model::WatermarkType;

use super::super::application::{Application, Decision, EntityKind};
use super::super::error::Error;
use super::super::observation::Observation;
use super::super::rows::column;
use super::super::types::Reconciled;
use super::payload::{decode, envelope};

const LOCK_SUBJECT: Statement =
    Statement::asset(include_str!("../queries/lock_community_subject.sql"));
const LOAD_HEAD: Statement =
    Statement::asset(include_str!("../queries/load_community_subject_head.sql"));
const SAVE_HEAD: Statement =
    Statement::asset(include_str!("../queries/save_community_subject_head.sql"));
const WINDOW_READY: Statement =
    Statement::asset(include_str!("../queries/load_community_window_ready.sql"));
const KNOWN_POSTS: Statement =
    Statement::asset(include_str!("../queries/load_known_community_post_ids.sql"));
pub(super) const LOAD_WATERMARK: Statement =
    Statement::asset(include_str!("../queries/load_typed_watermark.sql"));

struct Head {
    observation_id: i64,
    effective_at: SystemTime,
}

impl Head {
    fn supersedes(&self, observation: &Observation) -> bool {
        (self.effective_at, self.observation_id) >= (observation.effective_at, observation.id)
    }
}

pub(super) async fn reconcile(
    querier: &impl Querier,
    observation: &Observation,
) -> Result<Reconciled, Error> {
    let mut payload: CommunityPayloadV1 = decode(observation, "decode community payload")?;
    payload
        .validate(observation.subject_key())
        .map_err(envelope("validate community payload"))?;
    let channel_id = payload.channel_id.clone();
    let subject = [
        observation.provider().as_str(),
        observation.kind().as_str(),
        channel_id.as_str(),
    ];
    querier
        .execute(&LOCK_SUBJECT, &[&subject[0], &subject[1], &subject[2]])
        .await
        .map_err(Error::query("lock community subject"))?;
    let head = load_head(querier, subject).await?;
    if head
        .as_ref()
        .is_some_and(|head| head.supersedes(observation))
    {
        return Ok(Reconciled {
            applications: vec![Application::new(
                EntityKind::CommunitySubjectHead,
                channel_id,
                Decision::StaleSkipped,
            )],
            ..Reconciled::default()
        });
    }
    let (initialized, _) =
        typed_watermark(querier, &channel_id, WatermarkType::CommunityPost).await?;
    let window = Window::normalize(&payload);
    let ready_head = head
        .map(|head| head.observation_id)
        .filter(|id| initialized && *id > 0);
    let state = NotificationState::load(querier, ready_head, &channel_id, &window).await?;
    let batch = window.artifacts(state.notify_unseen, &state.known, observation.effective_at);
    let reconciled = reconciled(&channel_id, &batch);
    persist_community_posts(querier, batch).await?;
    save_head(querier, observation).await?;
    Ok(reconciled)
}

fn reconciled(channel_id: &str, batch: &CommunityBatch) -> Reconciled {
    let mut applications = Vec::with_capacity(batch.posts.len() + 2);
    applications.push(Application::new(
        EntityKind::CommunitySubjectHead,
        channel_id,
        Decision::APPLIED,
    ));
    applications.push(Application::new(
        EntityKind::CommunityWindow,
        channel_id,
        Decision::Canonicalized,
    ));
    applications.extend(batch.posts.iter().map(|post| {
        Application::new(
            EntityKind::CommunityPost,
            post.post_id.clone(),
            Decision::APPLIED,
        )
    }));
    Reconciled {
        applications,
        live_runtime_video_ids: Vec::new(),
        notifications_queued: !batch.notifications.is_empty(),
    }
}

async fn load_head(querier: &impl Querier, subject: [&str; 3]) -> Result<Option<Head>, Error> {
    let action = "load community subject head";
    let row = querier
        .query_opt(&LOAD_HEAD, &[&subject[0], &subject[1], &subject[2]])
        .await
        .map_err(Error::query(action))?;
    row.map(|row| {
        Ok(Head {
            observation_id: column(&row, 0, action)?,
            effective_at: column(&row, 1, action)?,
        })
    })
    .transpose()
}

async fn save_head(querier: &impl Querier, observation: &Observation) -> Result<(), Error> {
    let envelope = &observation.envelope;
    querier
        .execute(
            &SAVE_HEAD,
            &[
                &envelope.provider.as_str(),
                &envelope.observation_kind.as_str(),
                &envelope.subject_key,
                &observation.id,
                &envelope.evidence_sha256,
                &observation.effective_at,
            ],
        )
        .await
        .map_err(Error::query("save community subject head"))?;
    Ok(())
}

pub(super) async fn typed_watermark(
    querier: &impl Querier,
    channel_id: &str,
    kind: WatermarkType,
) -> Result<(bool, String), Error> {
    let action = "load typed watermark";
    let row = querier
        .query_opt(&LOAD_WATERMARK, &[&channel_id, &kind.into_str()])
        .await
        .map_err(Error::query(action))?;
    let Some(row) = row else {
        return Ok((false, String::new()));
    };
    let last_content_id: Option<String> = column(&row, 3, action)?;
    Ok((
        column(&row, 2, action)?,
        last_content_id.unwrap_or_default(),
    ))
}

struct NotificationState {
    notify_unseen: bool,
    known: HashSet<String>,
}

impl NotificationState {
    async fn load(
        querier: &impl Querier,
        ready_head: Option<i64>,
        channel_id: &str,
        window: &Window,
    ) -> Result<Self, Error> {
        let ready = match ready_head {
            Some(head_id) => window_ready(querier, head_id, channel_id).await?,
            None => false,
        };
        if !ready {
            return Ok(Self {
                notify_unseen: false,
                known: HashSet::new(),
            });
        }
        let post_ids = window.canonical_post_ids();
        Ok(Self {
            notify_unseen: true,
            known: known_posts(querier, channel_id, &post_ids).await?,
        })
    }
}

async fn window_ready(
    querier: &impl Querier,
    head_id: i64,
    channel_id: &str,
) -> Result<bool, Error> {
    let action = "query community window state";
    let row = querier
        .query_one(
            &WINDOW_READY,
            &[
                &head_id,
                &EntityKind::CommunityWindow.label(),
                &channel_id,
                &Decision::Canonicalized.label(),
            ],
        )
        .await
        .map_err(Error::query(action))?;
    column(&row, 0, action)
}

async fn known_posts(
    querier: &impl Querier,
    channel_id: &str,
    post_ids: &[String],
) -> Result<HashSet<String>, Error> {
    if post_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let action = "query known community posts";
    querier
        .query(&KNOWN_POSTS, &[&channel_id, &post_ids])
        .await
        .map_err(Error::query(action))?
        .iter()
        .map(|row| column(row, 0, action))
        .collect()
}
