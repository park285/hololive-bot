use hololive_db::postgres::{
    self, FromSql, IsolationLevel, Querier, Row, Statement, ToSql, Tx, TxOptions,
};
use hololive_shared::rfc3339::Timestamp;
use time::OffsetDateTime;

use super::error::{contended, db};
use super::model::{
    GroupItem, quarantine_ids, replay_block, stored, validate_replay, validate_settlement,
};
use super::sql::{
    ACTIONS, DETAIL, ERROR_CODE_EXPRESSION, FAILURES, GROUP, GROUP_LOCKED, REQUEUE, SETTLE,
    SUMMARY, page,
};
use super::{
    Action, ActionPage, Delivery, DeliveryId, Detail, Error, FAILURE_BREAKDOWN_LIMIT,
    FailureBreakdown, FailureCount, Filter, MAX_REPLAY_SIZE, PAGE_SIZE, Page, Replay, Replayed,
    Repository, Revision, Settle, SettleAction, Status, StatusCount, Summary,
};

fn get<'a, T: FromSql<'a>>(row: &'a Row, index: usize, action: &'static str) -> Result<T, Error> {
    row.try_get(index).map_err(|source| Error::Db {
        action,
        source: postgres::Error::Db(source),
    })
}

fn stamp(row: &Row, index: usize, action: &'static str) -> Result<Timestamp, Error> {
    get::<OffsetDateTime>(row, index, action).map(stored)
}

fn optional_stamp(
    row: &Row,
    index: usize,
    action: &'static str,
) -> Result<Option<Timestamp>, Error> {
    Ok(get::<Option<OffsetDateTime>>(row, index, action)?.map(stored))
}

fn now() -> Timestamp {
    Timestamp::new(OffsetDateTime::now_utc()).unwrap_or_default()
}

const SCAN_DELIVERY: &str = "scan dispatch delivery";

fn delivery(row: &Row) -> Result<GroupItem, Error> {
    let text = |index| get::<String>(row, index, SCAN_DELIVERY);
    let updated_at: OffsetDateTime = get(row, 12, SCAN_DELIVERY)?;
    let id = text(0)?;
    let delivery = Delivery {
        event_id: text(1)?,
        room_id: text(2)?,
        send_unit_id: text(3)?,
        alarm_type: text(4)?,
        channel_id: text(5)?,
        stream_id: text(6)?,
        status: text(7)?,
        attempt_count: get(row, 8, SCAN_DELIVERY)?,
        error_code: text(9)?,
        next_attempt_at: stamp(row, 10, SCAN_DELIVERY)?,
        created_at: stamp(row, 11, SCAN_DELIVERY)?,
        updated_at: stored(updated_at),
        lock_expires_at: optional_stamp(row, 13, SCAN_DELIVERY)?,
        sending_at: optional_stamp(row, 14, SCAN_DELIVERY)?,
        sent_at: optional_stamp(row, 15, SCAN_DELIVERY)?,
        dlq_at: optional_stamp(row, 16, SCAN_DELIVERY)?,
        quarantined_at: optional_stamp(row, 17, SCAN_DELIVERY)?,
        cancelled_at: optional_stamp(row, 18, SCAN_DELIVERY)?,
        id: id.clone(),
    };
    Ok(GroupItem {
        id: id.parse()?,
        delivery,
        updated_at,
    })
}

fn deliveries(rows: &[Row]) -> Result<Vec<GroupItem>, Error> {
    rows.iter().map(delivery).collect()
}

fn ids(rows: &[Row], action: &'static str) -> Result<Vec<String>, Error> {
    rows.iter().map(|row| get(row, 0, action)).collect()
}

fn cut<T>(mut items: Vec<T>, next: impl Fn(&T) -> String) -> (Vec<T>, String) {
    if items.len() <= PAGE_SIZE {
        return (items, String::new());
    }
    items.truncate(PAGE_SIZE);
    let cursor = items.last().map_or_else(String::new, next);
    (items, cursor)
}

async fn finish<T>(tx: Tx<'_>, result: Result<T, Error>, action: &'static str) -> Result<T, Error> {
    match result {
        Ok(value) => {
            tx.commit().await.map_err(contended(action))?;
            Ok(value)
        }
        Err(error) => {
            if let Err(rollback) = tx.rollback().await {
                tracing::error!(error = %rollback, "dispatch operation rollback failed");
            }
            Err(error)
        }
    }
}

async fn group(tx: &impl Querier, id: DeliveryId, locked: bool) -> Result<Vec<GroupItem>, Error> {
    let statement = if locked { &*GROUP_LOCKED } else { &*GROUP };
    let limit = i64::try_from(MAX_REPLAY_SIZE + 1).unwrap_or(i64::MAX);
    let rows = tx
        .query(statement, &[&id.get(), &limit])
        .await
        .map_err(contended("query dispatch replay group"))?;
    deliveries(&rows)
}

const SERIALIZABLE: TxOptions = TxOptions {
    isolation: Some(IsolationLevel::Serializable),
    read_only: false,
    deferrable: false,
};

const SNAPSHOT: TxOptions = TxOptions {
    isolation: Some(IsolationLevel::RepeatableRead),
    read_only: true,
    deferrable: false,
};

type Param<'a> = &'a (dyn ToSql + Sync);
type Candidate<'a> = (&'a str, Option<Param<'a>>);

fn param<T: ToSql + Sync>(value: &T) -> Param<'_> {
    value
}

fn list_statement<'a>(
    terminal_only: bool,
    candidates: [Candidate<'a>; 6],
    limit: Param<'a>,
) -> (Statement, Vec<Param<'a>>) {
    let mut predicates = Vec::with_capacity(7);
    let mut params = Vec::with_capacity(7);
    if terminal_only {
        predicates.push("d.status IN ('dlq', 'quarantined')".to_owned());
    }
    for (predicate, value) in candidates {
        if let Some(value) = value {
            params.push(value);
            predicates.push(format!("{predicate} ${}", params.len()));
        }
    }
    params.push(limit);
    (page(&predicates, params.len()), params)
}

struct Settlement {
    action: SettleAction,
    quarantine: Vec<i64>,
}

struct Mutation<'a> {
    ids: Vec<i64>,
    audit: &'a super::Audit,
    settle: Option<Settlement>,
}

impl Repository {
    pub async fn summary(&self) -> Result<Summary, Error> {
        const ACTION: &str = "query dispatch summary";
        let rows = self
            .lease()
            .await?
            .query(&SUMMARY, &[])
            .await
            .map_err(db(ACTION))?;
        let counts = rows
            .iter()
            .map(|row| {
                Ok(StatusCount {
                    status: get(row, 0, ACTION)?,
                    count: get(row, 1, ACTION)?,
                    oldest_at: stamp(row, 2, ACTION)?,
                })
            })
            .collect::<Result<_, Error>>()?;
        Ok(Summary {
            counts,
            observed_at: now(),
        })
    }

    pub async fn failures(&self) -> Result<FailureBreakdown, Error> {
        const ACTION: &str = "query dispatch failures";
        let rows = self
            .lease()
            .await?
            .query(&FAILURES, &[&FAILURE_BREAKDOWN_LIMIT])
            .await
            .map_err(db(ACTION))?;
        let mut result = FailureBreakdown {
            total: "0".to_owned(),
            error_codes: Vec::new(),
            alarm_types: Vec::new(),
            channels: Vec::new(),
            rooms: Vec::new(),
            observed_at: now(),
        };
        for row in &rows {
            let kind: String = get(row, 0, ACTION)?;
            let item = FailureCount {
                value: get(row, 1, ACTION)?,
                count: get(row, 2, ACTION)?,
            };
            match kind.as_str() {
                "total" => result.total = item.count,
                "errorCodes" => result.error_codes.push(item),
                "alarmTypes" => result.alarm_types.push(item),
                "channels" => result.channels.push(item),
                "rooms" => result.rooms.push(item),
                _ => {}
            }
        }
        Ok(result)
    }

    pub async fn list(&self, filter: &Filter) -> Result<Page, Error> {
        let status = filter.status.map(|value| value.into_str());
        let before = filter.before.map(DeliveryId::get);
        let limit = i64::try_from(PAGE_SIZE + 1).unwrap_or(i64::MAX);
        let error_code = format!("{ERROR_CODE_EXPRESSION} =");
        let candidates: [Candidate<'_>; 6] = [
            ("d.status =", status.as_ref().map(param)),
            ("d.room_id =", filter.room_id.as_ref().map(param)),
            ("e.channel_id =", filter.channel_id.as_ref().map(param)),
            ("d.id <", before.as_ref().map(param)),
            (
                "e.alarm_type::text =",
                filter.alarm_type.as_ref().map(param),
            ),
            (error_code.as_str(), filter.error_code.as_ref().map(param)),
        ];
        let (statement, params) = list_statement(status.is_none(), candidates, &limit);
        let rows = self
            .lease()
            .await?
            .query(&statement, &params)
            .await
            .map_err(db("query dispatch deliveries"))?;
        let items = deliveries(&rows)?
            .into_iter()
            .map(|item| item.delivery)
            .collect();
        let (items, next_before_id) = cut(items, |item: &Delivery| item.id.clone());
        Ok(Page {
            items,
            next_before_id,
        })
    }

    pub async fn detail(&self, id: DeliveryId) -> Result<Detail, Error> {
        let mut lease = self.lease().await?;
        let tx = lease
            .transaction_with(SNAPSHOT)
            .await
            .map_err(db("begin dispatch detail"))?;
        let result = detail(&tx, id).await;
        finish(tx, result, "commit dispatch detail").await
    }

    pub async fn actions(
        &self,
        id: DeliveryId,
        before: Option<DeliveryId>,
    ) -> Result<ActionPage, Error> {
        const ACTION: &str = "query dispatch actions";
        let before = before.map(DeliveryId::get);
        let limit = i64::try_from(PAGE_SIZE + 1).unwrap_or(i64::MAX);
        let rows = self
            .lease()
            .await?
            .query(&ACTIONS, &[&id.get(), &before, &limit])
            .await
            .map_err(db(ACTION))?;
        let items = rows
            .iter()
            .map(|row| {
                Ok(Action {
                    id: get(row, 0, ACTION)?,
                    delivery_id: get(row, 1, ACTION)?,
                    action: get(row, 2, ACTION)?,
                    operator_id: get(row, 3, ACTION)?,
                    reason: get(row, 4, ACTION)?,
                    from_status: get(row, 5, ACTION)?,
                    to_status: get(row, 6, ACTION)?,
                    duplicate_risk_ack: get(row, 7, ACTION)?,
                    created_at: stamp(row, 8, ACTION)?,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let (items, next_before_id) = cut(items, |item: &Action| item.id.clone());
        Ok(ActionPage {
            items,
            next_before_id,
        })
    }

    pub async fn requeue(&self, id: DeliveryId, replay: &Replay) -> Result<Replayed, Error> {
        let mut lease = self.lease().await?;
        let tx = lease
            .transaction_with(SERIALIZABLE)
            .await
            .map_err(db("begin dispatch requeue"))?;
        let result = async {
            let group = group(&tx, id, true).await?;
            if group.is_empty() {
                return Err(Error::NotFound);
            }
            validate_replay(&group, &replay.targets)?;
            mutate(
                &tx,
                &group,
                Mutation {
                    ids: ids_of(&group),
                    audit: &replay.audit,
                    settle: None,
                },
            )
            .await
        }
        .await;
        finish(tx, result, "commit dispatch requeue").await
    }

    pub async fn settle(&self, id: DeliveryId, settle: &Settle) -> Result<Replayed, Error> {
        let mut lease = self.lease().await?;
        let tx = lease
            .transaction_with(SERIALIZABLE)
            .await
            .map_err(db("begin dispatch settlement"))?;
        let result = async {
            let group = group(&tx, id, true).await?;
            if group.is_empty() {
                return Err(Error::NotFound);
            }
            validate_settlement(&group, settle)?;
            let quarantine = quarantine_ids(&group, settle.action);
            let mutation = Mutation {
                ids: ids_of(&group),
                audit: &settle.audit,
                settle: Some(Settlement {
                    action: settle.action,
                    quarantine,
                }),
            };
            mutate(&tx, &group, mutation).await
        }
        .await;
        finish(tx, result, "commit dispatch settlement").await
    }
}

fn ids_of(group: &[GroupItem]) -> Vec<i64> {
    group.iter().map(|item| item.id.get()).collect()
}

async fn mutate(
    tx: &Tx<'_>,
    group: &[GroupItem],
    mutation: Mutation<'_>,
) -> Result<Replayed, Error> {
    const ACTION: &str = "update dispatch replay group";
    let audit = mutation.audit;
    let rows = match &mutation.settle {
        None => {
            tx.query(
                &REQUEUE,
                &[&mutation.ids, &audit.operator_id, &audit.reason],
            )
            .await
        }
        Some(Settlement { action, quarantine }) => {
            let cancel = *action == SettleAction::Cancel;
            let status = if cancel {
                Status::Cancelled.into_str()
            } else {
                Status::Quarantined.into_str()
            };
            tx.query(
                &SETTLE,
                &[
                    &mutation.ids,
                    &audit.operator_id,
                    &audit.reason,
                    &action.into_str(),
                    &status,
                    &cancel,
                    quarantine,
                ],
            )
            .await
        }
    }
    .map_err(contended(ACTION))?;
    let updated = ids(&rows, ACTION)?;
    if updated.len() != group.len() {
        return Err(Error::Conflict);
    }
    Ok(Replayed { ids: updated })
}

async fn detail(tx: &Tx<'_>, id: DeliveryId) -> Result<Detail, Error> {
    let row = tx
        .query_opt(&DETAIL, &[&id.get()])
        .await
        .map_err(db("read dispatch detail"))?
        .ok_or(Error::NotFound)?;
    let item = delivery(&row)?;
    let members = group(tx, id, false).await?;
    let replay_blocked = replay_block(&members);
    let replay_targets = if replay_blocked.is_empty() {
        members
            .iter()
            .map(|member| Revision {
                id: member.delivery.id.clone(),
                updated_at: member.delivery.updated_at,
            })
            .collect()
    } else {
        Vec::new()
    };
    let group_truncated = members.len() > MAX_REPLAY_SIZE;
    let group: Vec<Delivery> = members
        .into_iter()
        .take(MAX_REPLAY_SIZE)
        .map(|member| member.delivery)
        .collect();
    Ok(Detail {
        delivery: item.delivery,
        group,
        group_truncated,
        replay_targets,
        replay_blocked,
    })
}
