use super::*;

impl DispatchGate {
    pub(in crate::bot::runtime) fn expire_success_during_renewal(&self) {
        let mut status = self.status();
        assert!(status.probing);
        let Some((until, true)) = &mut status.observation else {
            panic!("expected a successful probe");
        };
        *until = Instant::now();
    }
}
