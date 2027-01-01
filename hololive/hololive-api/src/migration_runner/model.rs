#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Migrate,
    SchemaOnly,
    Check,
    ConfigureLoginRoles,
    Initialize,
}

impl Mode {
    pub(super) const fn migration_window(self) -> bool {
        matches!(self, Self::SchemaOnly | Self::ConfigureLoginRoles)
    }

    pub(super) const fn verify_only(self) -> bool {
        matches!(self, Self::Check | Self::ConfigureLoginRoles)
    }

    pub(super) const fn initialize_only(self) -> bool {
        matches!(self, Self::Initialize)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub applied: usize,
    pub skipped: usize,
    pub total: usize,
}
