use hololive_db::postgres::{Querier, Row, Statement, ToSql};
use hololive_model::contracts::sourceobservation::{ChannelProfileV1, Completeness, FieldValue};
use hololive_youtube_reconcile::profile::{
    self, CanonicalField, Decision, Evidence, Head, Policy, Sample, State,
};

use super::super::super::application::reconciled;
use super::super::super::error::Error;
use super::super::super::observation::Observation;
use super::super::super::rows::column;
use super::super::super::types::Reconciled;
use super::super::{payload::decode, policy::ChannelPolicy};
use super::{conflict, lock};

const LOAD_STATE: Statement =
    Statement::asset(include_str!("../../queries/load_profile_state.sql"));
const PERSIST_EVIDENCE: Statement =
    Statement::asset(include_str!("../../queries/persist_profile_evidence.sql"));
const PERSIST_HEAD: Statement =
    Statement::asset(include_str!("../../queries/persist_profile_head.sql"));
const LOAD_ACTION: &str = "load channel profile head";

fn present(field: &FieldValue<String>) -> Option<String> {
    field.present.then(|| field.value.clone())
}

fn evidence(observation: &Observation) -> Result<Evidence, Error> {
    let payload: ChannelProfileV1 = decode(observation, "decode channel profile payload")?;
    Ok(Evidence {
        observation_id: observation.id,
        provider: observation.provider(),
        sample: Sample {
            channel_id: observation.subject_key().to_owned(),
            provider: observation.provider(),
            handle: present(&payload.handle),
            description: present(&payload.description),
            country: present(&payload.country),
            joined_date: present(&payload.joined_date),
            complete: observation.envelope.completeness == Completeness::Complete,
            observation_id: observation.id,
            scheduled_for: observation.scheduled_for(),
            effective_at: observation.effective_at,
            received_at: observation.received_at,
        },
    })
}

fn field(row: &Row, first: usize, emptiable: bool) -> Result<CanonicalField, Error> {
    let set: bool = column(row, first, LOAD_ACTION)?;
    let value: String = column(row, first + 1, LOAD_ACTION)?;
    let mut field = CanonicalField {
        value: set.then_some(value),
        effective_at: column(row, first + 2, LOAD_ACTION)?,
        ..CanonicalField::default()
    };
    if emptiable {
        field.empty_slots = column(row, first + 3, LOAD_ACTION)?;
        field.empty_first_scheduled_for = column(row, first + 4, LOAD_ACTION)?;
        field.empty_last_scheduled_for = column(row, first + 5, LOAD_ACTION)?;
        field.empty_first_received_at = column(row, first + 6, LOAD_ACTION)?;
    }
    Ok(field)
}

async fn load(querier: &impl Querier, channel_id: &str) -> Result<State, Error> {
    let mut state = State {
        channel_id: channel_id.to_owned(),
        head: Head {
            channel_id: channel_id.to_owned(),
            ..Head::default()
        },
    };
    let row = querier
        .query_opt(&LOAD_STATE, &[&channel_id])
        .await
        .map_err(Error::query(LOAD_ACTION))?;
    if let Some(row) = row {
        state.head = Head {
            channel_id: column(&row, 0, LOAD_ACTION)?,
            handle: field(&row, 1, false)?,
            description: field(&row, 4, true)?,
            country: field(&row, 11, true)?,
            joined_date: field(&row, 18, false)?,
        };
    }
    Ok(state)
}

pub(in super::super) async fn reconcile(
    querier: &impl Querier,
    observation: &Observation,
    policy: ChannelPolicy,
) -> Result<Reconciled, Error> {
    let evidence = evidence(observation)?;
    let channel_id = evidence.sample.channel_id.clone();
    lock(querier, "profile", &channel_id).await?;
    let state = load(querier, &channel_id).await?;
    let policy = Policy {
        clear_min_observations: policy.profile_clear_min_observations,
        clear_stability: policy.profile_clear_stability,
    };
    let decision = profile::reduce(&state, evidence, policy).map_err(Error::ProfileReduce)?;
    persist_evidence(querier, observation, &decision.sample).await?;
    if decision.write_head {
        persist_head(querier, &decision.head).await?;
    }
    persist_conflicts(querier, observation, &decision).await?;
    Ok(Reconciled {
        applications: reconciled(decision.applications),
        ..Reconciled::default()
    })
}

async fn persist_evidence(
    querier: &impl Querier,
    observation: &Observation,
    sample: &Sample,
) -> Result<(), Error> {
    let fields = [
        &sample.handle,
        &sample.description,
        &sample.country,
        &sample.joined_date,
    ]
    .map(|value| (value.is_some(), value.as_deref().unwrap_or_default()));
    querier
        .execute(
            &PERSIST_EVIDENCE,
            &[
                &sample.channel_id,
                &sample.scheduled_for,
                &observation.provider().as_str(),
                &observation.id,
                &fields[0].0,
                &fields[0].1,
                &fields[1].0,
                &fields[1].1,
                &fields[2].0,
                &fields[2].1,
                &fields[3].0,
                &fields[3].1,
                &sample.complete,
                &sample.effective_at,
                &sample.received_at,
            ],
        )
        .await
        .map_err(Error::query("upsert channel profile evidence"))?;
    Ok(())
}

struct FieldParams<'a> {
    field: &'a CanonicalField,
    set: bool,
    value: &'a str,
}

impl<'a> FieldParams<'a> {
    fn new(field: &'a CanonicalField) -> Self {
        Self {
            field,
            set: field.value.is_some(),
            value: field.value.as_deref().unwrap_or_default(),
        }
    }

    fn values(&self) -> [&(dyn ToSql + Sync); 3] {
        [&self.set, &self.value, &self.field.effective_at]
    }

    fn empties(&self) -> [&(dyn ToSql + Sync); 4] {
        let field = self.field;
        [
            &field.empty_slots,
            &field.empty_first_scheduled_for,
            &field.empty_last_scheduled_for,
            &field.empty_first_received_at,
        ]
    }
}

async fn persist_head(querier: &impl Querier, head: &Head) -> Result<(), Error> {
    let handle = FieldParams::new(&head.handle);
    let description = FieldParams::new(&head.description);
    let country = FieldParams::new(&head.country);
    let joined = FieldParams::new(&head.joined_date);
    let mut values: Vec<&(dyn ToSql + Sync)> = vec![&head.channel_id];
    values.extend(handle.values());
    values.extend(description.values());
    values.extend(description.empties());
    values.extend(country.values());
    values.extend(country.empties());
    values.extend(joined.values());
    querier
        .execute(&PERSIST_HEAD, &values)
        .await
        .map_err(Error::query("upsert channel profile head"))?;
    Ok(())
}

async fn persist_conflicts(
    querier: &impl Querier,
    observation: &Observation,
    decision: &Decision,
) -> Result<(), Error> {
    for item in &decision.conflicts {
        conflict(
            querier,
            observation,
            "youtube_channel_profile",
            item.field.into_str(),
            item.existing_value_sha256.as_str(),
            item.attempted_value_sha256.as_str(),
        )
        .await?;
    }
    Ok(())
}
