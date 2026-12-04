use std::fmt::{self, Write as _};
use std::io;
use std::path::Path;

use sha2::{Digest as _, Sha256};

use super::Error;
use super::manifest::{ManifestError, parse_manifest};
use crate::postgres::{Fragment, Querier, Statement, Template, Tx};
use crate::sqlsplit;

pub const BASELINE: &str = "001_schema_epoch4_baseline.sql";
const MANIFEST: &str = "manifest.txt";

const PREPARE_SESSION: Statement = Statement::asset(include_str!(
    "../../pkg/migrationsource/queries/prepare_migration_session.sql"
));
const SETTLE_CONSTRAINTS: Statement = Statement::asset(include_str!(
    "../../pkg/migrationsource/queries/settle_constraints.sql"
));
const PHYSICAL_CONTRACT: Template = Template::asset(include_str!(
    "../../pkg/migrationsource/queries/physical_contract.sql.tpl"
));

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub name: String,
    pub checksum: String,
    pub sql: String,
    pub contract: String,
}

#[derive(Debug)]
pub enum LoadError {
    ReadManifest(io::Error),
    Manifest(ManifestError),
    BaselineFirst,
    InvalidName { position: usize, name: String },
    Read { name: String, source: io::Error },
    ReadContract { name: String, source: io::Error },
    NotUtf8 { name: String },
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadManifest(source) => write!(f, "read migration manifest: {source}"),
            Self::Manifest(source) => write!(f, "read migration manifest: {source}"),
            Self::BaselineFirst => write!(f, "manifest must start with {BASELINE}"),
            Self::InvalidName { position, name } => {
                write!(f, "invalid epoch-4 migration {position}: {name}")
            }
            Self::Read { name, source } => write!(f, "read {name}: {source}"),
            Self::ReadContract { name, source } => {
                write!(f, "read physical contract for {name}: {source}")
            }
            Self::NotUtf8 { name } => write!(f, "{name} is not valid UTF-8"),
        }
    }
}

impl std::error::Error for LoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::ReadManifest(source)
            | Self::Read { source, .. }
            | Self::ReadContract { source, .. } => Some(source),
            Self::Manifest(source) => Some(source),
            Self::BaselineFirst | Self::InvalidName { .. } | Self::NotUtf8 { .. } => None,
        }
    }
}

pub fn load_dir(dir: &Path) -> Result<Vec<File>, LoadError> {
    load(|name| std::fs::read(dir.join(name)))
}

pub fn load(mut read: impl FnMut(&str) -> io::Result<Vec<u8>>) -> Result<Vec<File>, LoadError> {
    let manifest = read(MANIFEST).map_err(LoadError::ReadManifest)?;
    let manifest = utf8(MANIFEST, manifest)?;
    let names = parse_manifest(&manifest).map_err(LoadError::Manifest)?;
    if names[0] != BASELINE {
        return Err(LoadError::BaselineFirst);
    }
    names
        .into_iter()
        .enumerate()
        .map(|(index, name)| load_file(&mut read, index + 1, name))
        .collect()
}

fn load_file(
    read: &mut impl FnMut(&str) -> io::Result<Vec<u8>>,
    position: usize,
    name: String,
) -> Result<File, LoadError> {
    if position > 1 && !(suffix_name(&name) && name.starts_with(&format!("{position:03}_"))) {
        return Err(LoadError::InvalidName { position, name });
    }
    let raw = match read(&name) {
        Ok(raw) => raw,
        Err(source) => return Err(LoadError::Read { name, source }),
    };
    let contract = match read(&format!("contracts/{name}")) {
        Ok(contract) => utf8(&name, contract)?,
        Err(source) => return Err(LoadError::ReadContract { name, source }),
    };
    let checksum = sha256_hex([raw.as_slice()]);
    let sql = utf8(&name, raw)?;
    Ok(File {
        name,
        checksum,
        sql,
        contract,
    })
}

fn utf8(name: &str, bytes: Vec<u8>) -> Result<String, LoadError> {
    String::from_utf8(bytes).map_err(|_| LoadError::NotUtf8 {
        name: name.to_owned(),
    })
}

fn suffix_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".sql") else {
        return false;
    };
    let Some((digits, rest)) = stem.split_at_checked(3) else {
        return false;
    };
    digits.bytes().all(|byte| byte.is_ascii_digit())
        && rest.strip_prefix("_epoch4_").is_some_and(|tail| {
            !tail.is_empty()
                && tail
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        })
}

pub fn sha256_hex<'a>(parts: impl IntoIterator<Item = &'a [u8]>) -> String {
    let mut digest = Sha256::new();
    for part in parts {
        digest.update(part);
    }
    digest
        .finalize()
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

pub fn receipts(files: &[File]) -> String {
    files
        .iter()
        .map(|file| format!("{}  {}", file.checksum, file.name))
        .collect::<Vec<_>>()
        .join("\n")
}

struct Predicate<'a>(&'a str);

impl Fragment for Predicate<'_> {
    fn text(&self) -> &str {
        self.0
    }
}

impl File {
    pub async fn apply(&self, tx: &Tx<'_>) -> Result<(), Error> {
        let segments = sqlsplit::segments(&self.sql).map_err(|source| Error::Split {
            file: self.name.clone(),
            source,
        })?;
        let [segment] = segments.as_slice() else {
            return Err(self.not_single_block());
        };
        if !segment.transactional || segment.statements.is_empty() {
            return Err(self.not_single_block());
        }
        prepare_session(tx).await?;
        for statement in &segment.statements {
            tx.batch_execute(statement)
                .await
                .map_err(|source| Error::Apply {
                    file: self.name.clone(),
                    source,
                })?;
        }
        Ok(())
    }

    pub async fn verify(&self, tx: &Tx<'_>) -> Result<(), Error> {
        prepare_session(tx).await?;
        let contract = self.contract.trim();
        let predicate = contract.strip_suffix(';').unwrap_or(contract);
        let statement = PHYSICAL_CONTRACT
            .with("{{predicate}}", &Predicate(predicate))
            .finish();
        let inspect = |source| Error::InspectContract {
            file: self.name.clone(),
            source,
        };
        let row = tx
            .query_one_unprepared(statement.sql())
            .await
            .map_err(inspect)?;
        match row.try_get::<_, bool>(0) {
            Ok(true) => Ok(()),
            Ok(false) => Err(Error::ContractUnsatisfied {
                file: self.name.clone(),
            }),
            Err(source) => Err(inspect(crate::postgres::Error::Db(source))),
        }
    }

    fn not_single_block(&self) -> Error {
        Error::NotSingleBlock {
            file: self.name.clone(),
        }
    }
}

pub async fn settle_constraints(tx: &Tx<'_>) -> Result<(), Error> {
    prepare_session(tx).await?;
    tx.batch_execute(SETTLE_CONSTRAINTS.sql())
        .await
        .map_err(Error::Settle)
}

async fn prepare_session(tx: &Tx<'_>) -> Result<(), Error> {
    tx.batch_execute(PREPARE_SESSION.sql())
        .await
        .map_err(Error::PrepareSession)
}
