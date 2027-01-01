use hololive_model::contracts::sourceobservation::{Completeness, Continuity};
use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminationReason {
    Exhausted,
    MaxPages,
    MaxResults,
    MaxSuccessResponseBytes,
    CursorLoop,
    ContinuationTransient,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pagination {
    pub page_count: u32,
    pub exhausted: bool,
    pub continuity: Continuity,
    pub termination_reason: TerminationReason,
}

impl Pagination {
    pub const fn validate(self) -> Result<(), &'static str> {
        if self.page_count < 1 || self.page_count > 100 {
            return Err("validate pagination: page_count must be between 1 and 100");
        }
        match self.termination_reason {
            TerminationReason::Exhausted => self.exhausted_tuple(),
            TerminationReason::MaxPages
            | TerminationReason::MaxResults
            | TerminationReason::MaxSuccessResponseBytes => self.partial_tuple(),
            TerminationReason::CursorLoop | TerminationReason::ContinuationTransient => {
                self.interrupted_tuple()
            }
        }
    }

    const fn exhausted_tuple(self) -> Result<(), &'static str> {
        if !self.exhausted {
            return Err("validate pagination: exhausted reason requires exhausted=true");
        }
        match self.continuity {
            Continuity::Contiguous | Continuity::NotApplicable => Ok(()),
            Continuity::GapUnresolved => {
                Err("validate pagination: exhausted reason has invalid continuity")
            }
        }
    }

    const fn partial_tuple(self) -> Result<(), &'static str> {
        if self.exhausted {
            return Err("validate pagination: partial reason requires exhausted=false");
        }
        match self.continuity {
            Continuity::GapUnresolved | Continuity::NotApplicable => Ok(()),
            Continuity::Contiguous => {
                Err("validate pagination: partial reason has invalid continuity")
            }
        }
    }

    const fn interrupted_tuple(self) -> Result<(), &'static str> {
        if !self.exhausted && matches!(self.continuity, Continuity::GapUnresolved) {
            Ok(())
        } else {
            Err("validate pagination: interrupted reason requires unresolved continuity")
        }
    }

    pub const fn quality(self) -> Result<(Completeness, Continuity), &'static str> {
        if let Err(error) = self.validate() {
            return Err(error);
        }
        let completeness = if matches!(self.termination_reason, TerminationReason::Exhausted) {
            Completeness::Complete
        } else {
            Completeness::Partial
        };
        Ok((completeness, self.continuity))
    }
}
