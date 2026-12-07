use std::collections::BTreeMap;

use hololive_shared::contracts::sourceobservation::{ChannelPhotoV1, Completeness, PhotoVariantV1};
use hololive_shared::contracts::youtube::Thumbnail;
use hololive_shared::postgres::{Json, Querier, Row, Statement};

use super::super::super::application::reconciled;
use super::super::super::column;
use super::super::super::error::Error;
use super::super::super::observation::Observation;
use super::super::super::types::Reconciled;
use super::super::{ChannelPolicy, decode};
use super::{conflict, lock};
use crate::youtube::reconcile::photo::{
    self, Canonical, Decision, Evidence, Head, PhotoKind, Policy, Sample, State, Variant,
};

const LOAD_STATE: Statement = Statement::asset(include_str!("../../queries/load_photo_state.sql"));
const PERSIST_VARIANT: Statement =
    Statement::asset(include_str!("../../queries/persist_photo_variant.sql"));
const PERSIST_HEAD: Statement =
    Statement::asset(include_str!("../../queries/persist_photo_head.sql"));
const PERSIST_PRODUCT: Statement =
    Statement::asset(include_str!("../../queries/persist_photo_product.sql"));
const SCAN_HEAD: &str = "scan channel photo head";

fn kind(label: &str) -> Result<PhotoKind, Error> {
    label
        .parse()
        .map_err(|_| Error::Inconsistent("channel photo kind outside vocabulary"))
}

fn dimension(value: i64) -> Result<i32, Error> {
    i32::try_from(value).map_err(|_| Error::Inconsistent("channel photo dimension exceeds integer"))
}

fn variant(variant: &PhotoVariantV1) -> Result<Variant, Error> {
    Ok(Variant {
        kind: kind(&variant.kind)?,
        url: variant.url.clone(),
        width: dimension(variant.width)?,
        height: dimension(variant.height)?,
        stable_media_id: variant.stable_media_id.clone(),
        content_fingerprint: variant.content_fingerprint.clone(),
    })
}

fn evidence(observation: &Observation) -> Result<Evidence, Error> {
    let payload: ChannelPhotoV1 = decode(observation, "decode channel photo payload")?;
    Ok(Evidence {
        observation_id: observation.id,
        provider: observation.provider(),
        sample: Sample {
            channel_id: payload.channel_id,
            provider: observation.provider(),
            variants: payload
                .variants
                .iter()
                .map(variant)
                .collect::<Result<_, _>>()?,
            complete: observation.envelope.completeness == Completeness::Complete,
            observation_id: observation.id,
            scheduled_for: observation.scheduled_for(),
            effective_at: observation.effective_at,
            received_at: observation.received_at,
        },
    })
}

fn canonical(row: &Row) -> Result<Canonical, Error> {
    Ok(Canonical {
        identity: column(row, 1, SCAN_HEAD)?,
        url: column(row, 2, SCAN_HEAD)?,
        width: column(row, 3, SCAN_HEAD)?,
        height: column(row, 4, SCAN_HEAD)?,
        effective_at: column(row, 5, SCAN_HEAD)?,
        candidate_identity: column(row, 6, SCAN_HEAD)?,
        candidate_url: column(row, 7, SCAN_HEAD)?,
        candidate_width: column(row, 8, SCAN_HEAD)?,
        candidate_height: column(row, 9, SCAN_HEAD)?,
        candidate_slots: column(row, 10, SCAN_HEAD)?,
        candidate_first_scheduled_for: column(row, 11, SCAN_HEAD)?,
        candidate_last_scheduled_for: column(row, 12, SCAN_HEAD)?,
        candidate_first_received_at: column(row, 13, SCAN_HEAD)?,
    })
}

async fn load(querier: &impl Querier, channel_id: &str) -> Result<State, Error> {
    let rows = querier
        .query(&LOAD_STATE, &[&channel_id])
        .await
        .map_err(Error::query("load channel photo heads"))?;
    let mut kinds = BTreeMap::new();
    for row in &rows {
        kinds.insert(kind(column(row, 0, SCAN_HEAD)?)?, canonical(row)?);
    }
    Ok(State {
        channel_id: channel_id.to_owned(),
        head: Head {
            channel_id: channel_id.to_owned(),
            kinds,
        },
    })
}

pub(in super::super) async fn reconcile(
    querier: &impl Querier,
    observation: &Observation,
    policy: ChannelPolicy,
) -> Result<Reconciled, Error> {
    let evidence = evidence(observation)?;
    let channel_id = evidence.sample.channel_id.clone();
    lock(querier, "photo", &channel_id).await?;
    let state = load(querier, &channel_id).await?;
    let policy = Policy {
        change_min_observations: policy.photo_change_min_observations,
        change_stability: policy.photo_change_stability,
    };
    let decision = photo::reduce(&state, evidence, policy).map_err(Error::PhotoReduce)?;
    persist(querier, observation, &decision).await?;
    Ok(Reconciled {
        applications: reconciled(decision.applications),
        ..Reconciled::default()
    })
}

async fn persist(
    querier: &impl Querier,
    observation: &Observation,
    decision: &Decision,
) -> Result<(), Error> {
    for variant in &decision.sample.variants {
        persist_variant(querier, observation, &decision.sample, variant).await?;
    }
    let tracked = decision.head.kinds.iter().filter(|(_, canonical)| {
        !canonical.identity.is_empty() || !canonical.candidate_identity.is_empty()
    });
    for (kind, canonical) in tracked {
        persist_head(querier, &decision.head.channel_id, *kind, canonical).await?;
    }
    persist_product(querier, decision).await?;
    for item in &decision.conflicts {
        let field = (
            item.field.label(),
            item.existing_value_sha256.as_str(),
            item.attempted_value_sha256.as_str(),
        );
        conflict(querier, observation, "youtube_channel_photo", field).await?;
    }
    Ok(())
}

async fn persist_variant(
    querier: &impl Querier,
    observation: &Observation,
    sample: &Sample,
    variant: &Variant,
) -> Result<(), Error> {
    querier
        .execute(
            &PERSIST_VARIANT,
            &[
                &sample.channel_id,
                &variant.kind.label(),
                &observation.provider().as_str(),
                &sample.scheduled_for,
                &variant.url,
                &variant.width,
                &variant.height,
                &variant.stable_media_id,
                &variant.content_fingerprint,
                &observation.id,
                &sample.effective_at,
                &sample.received_at,
            ],
        )
        .await
        .map_err(Error::query("upsert channel photo variant"))?;
    Ok(())
}

async fn persist_head(
    querier: &impl Querier,
    channel_id: &str,
    kind: PhotoKind,
    canonical: &Canonical,
) -> Result<(), Error> {
    querier
        .execute(
            &PERSIST_HEAD,
            &[
                &channel_id,
                &kind.label(),
                &canonical.identity,
                &canonical.url,
                &canonical.width,
                &canonical.height,
                &canonical.effective_at,
                &canonical.candidate_identity,
                &canonical.candidate_url,
                &canonical.candidate_width,
                &canonical.candidate_height,
                &canonical.candidate_slots,
                &canonical.candidate_first_scheduled_for,
                &canonical.candidate_last_scheduled_for,
                &canonical.candidate_first_received_at,
            ],
        )
        .await
        .map_err(Error::query("upsert channel photo head"))?;
    Ok(())
}

fn thumbnails(decision: &Decision, kind: PhotoKind) -> Option<Json<Vec<Thumbnail>>> {
    decision.write_product.get(&kind).map(|item| {
        Json(vec![Thumbnail {
            url: item.url.clone(),
            width: i64::from(item.width),
            height: i64::from(item.height),
        }])
    })
}

async fn persist_product(querier: &impl Querier, decision: &Decision) -> Result<(), Error> {
    if decision.write_product.is_empty() {
        return Ok(());
    }
    querier
        .execute(
            &PERSIST_PRODUCT,
            &[
                &decision.sample.channel_id,
                &thumbnails(decision, PhotoKind::Avatar),
                &thumbnails(decision, PhotoKind::Banner),
                &decision.sample.effective_at,
            ],
        )
        .await
        .map_err(Error::query("upsert channel photo product"))?;
    Ok(())
}
