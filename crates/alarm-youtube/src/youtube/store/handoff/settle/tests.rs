use super::*;

impl Store {
    pub(in crate::youtube::store) async fn adjudicate_handoff_commit_for_test(
        &self,
        claim: &HandoffClaim,
        failure: HandoffFailure,
        closed_by_fence: bool,
    ) -> Result<ApplyResult, ApplyError> {
        let settled = if closed_by_fence {
            Settled::Closed(FenceMiss {
                action: failure.action(),
                expected: claim.member_ids.len(),
                applied: 0,
                rows: Vec::new(),
            })
        } else {
            Settled::Applied(claim.member_ids.clone())
        };
        match self
            .settle_unknown(
                claim,
                failure,
                (
                    StoreError::Invalid("simulated commit unknown".to_owned()),
                    settled,
                ),
                super::super::super::apply::RETRY_LIMIT,
            )
            .await
        {
            Unknown::Retry => unreachable!("retry limit already reached"),
            Unknown::Done(done) => done,
        }
    }
}
