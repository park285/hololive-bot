use super::*;

impl HandoffClaim {
    pub(in crate::youtube::store) fn with_claim_xid(mut self, claim_xid: &str) -> Self {
        claim_xid.clone_into(&mut self.claim_xid);
        self
    }
}
