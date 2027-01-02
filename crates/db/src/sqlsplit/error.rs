use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Construct {
    BlockComment,
    StringLiteral,
    QuotedIdentifier,
    DollarQuote,
}

impl fmt::Display for Construct {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::BlockComment => "block comment",
            Self::StringLiteral => "string literal",
            Self::QuotedIdentifier => "quoted identifier",
            Self::DollarQuote => "dollar-quoted string",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SplitError {
    #[error("unterminated {construct} starting at byte {offset}")]
    Unterminated { construct: Construct, offset: usize },
    #[error("nested BEGIN inside a BEGIN/COMMIT block")]
    NestedBegin,
    #[error("COMMIT without a matching top-level BEGIN")]
    CommitWithoutBegin,
    #[error("top-level BEGIN without a matching COMMIT")]
    MissingCommit,
    #[error("CONCURRENTLY statement inside a BEGIN/COMMIT block")]
    ConcurrentlyInBlock,
    #[error("top-level PREPARE is not supported in a migration")]
    TopLevelPrepare,
    #[error("name the constraint instead of changing transaction-wide constraint timing")]
    ConstraintsAll,
    #[error("unsupported top-level transaction control statement {0:?}")]
    UnsupportedControl(String),
    #[error(
        "unsupported transaction control statement {0:?} (only bare BEGIN/COMMIT forms are replayable)"
    )]
    UnsupportedControlForm(String),
}
