use hololive_render::schedulecard::Template;
use hololive_shared::postgres::{IsolationLevel, Querier, TxOptions};

use super::pg::Columns;
use super::sql::{GET_MEMBER_TEMPLATE, LOCK_TEMPLATE_MEMBER, SAVE_MEMBER_TEMPLATE};
use super::types::ChangeTarget;
use super::{Error, Store, begin, db, finish};

pub(super) fn template(columns: &Columns<'_>, index: usize) -> Result<Template, Error> {
    columns.parsed(index, |raw| raw.parse::<Template>().ok())
}

async fn read(querier: &impl Querier, member_id: i32) -> Result<Template, Error> {
    const ACTION: &str = "read member schedule card template";
    let row = querier
        .query_opt(
            &GET_MEMBER_TEMPLATE,
            &[&member_id, &Template::Classic.as_str()],
        )
        .await
        .map_err(db(ACTION))?
        .ok_or(Error::UnknownMember)?;
    template(&Columns::new(&row, ACTION), 0)
}

async fn set(
    tx: &impl Querier,
    member_id: i32,
    expected: Template,
    selected: Template,
) -> Result<bool, Error> {
    let locked = tx
        .execute(&LOCK_TEMPLATE_MEMBER, &[&member_id])
        .await
        .map_err(db("lock template member"))?;
    if locked == 0 {
        return Err(Error::UnknownMember);
    }
    let current = read(tx, member_id).await?;
    if current != expected {
        return Err(Error::RevisionConflict);
    }
    if current == selected {
        return Ok(false);
    }
    tx.execute(&SAVE_MEMBER_TEMPLATE, &[&member_id, &selected.as_str()])
        .await
        .map_err(db("write member schedule card template"))?;
    Ok(true)
}

impl Store {
    pub async fn member_card_template(&self, member_id: i32) -> Result<Template, Error> {
        read(&self.lease().await?, member_id).await
    }

    pub async fn set_member_card_template(
        &self,
        member_id: i32,
        expected: Template,
        selected: Template,
    ) -> Result<(), Error> {
        let mut lease = self.lease().await?;
        let options = TxOptions {
            isolation: Some(IsolationLevel::ReadCommitted),
            ..TxOptions::default()
        };
        let tx = begin(&mut lease, options).await?;
        let result = set(&tx, member_id, expected, selected).await;
        if finish(tx, result).await? {
            self.notify(ChangeTarget::Member(member_id));
        }
        Ok(())
    }
}
