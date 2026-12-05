use std::fmt;

use envutil::Env;
use hololive_shared::postgres::{
    self, ConfigError, Lease, Pool, Querier, Quoted, Statement, StoredVerifierError, Template, Tx,
    scram_equivalent, scram_verifier, scram_verifier_matches,
};
use hololive_shared::secret::Secret;

use super::Pools;
use super::connection::{self, ConnectionError, Login, raw, raw_or};

const ADMIN_PASSWORD: &str = "POSTGRES_ADMIN_PASSWORD";
const DEFAULT_ADMIN: &str = "postgres_admin";
pub(super) const SCRAPER_GROUP: &str = "hololive_scraper";
const ADMISSION: &str = include_str!("../../cmd/db-migrate/queries/bootstrap_writer_admission.sql");
const CHECK_ROLE: Statement =
    Statement::asset(include_str!("../../cmd/db-migrate/queries/check_role.sql"));
const READ_PASSWORD: Statement = Statement::asset(include_str!(
    "../../cmd/db-migrate/queries/read_role_password.sql"
));
const TERMINATE_SESSIONS: Statement = Statement::asset(include_str!(
    "../../cmd/db-migrate/queries/terminate_role_sessions.sql"
));
const CREATE_LOGIN: Template = Template::asset(include_str!(
    "../../cmd/db-migrate/queries/create_login_role.sql.tpl"
));
const ALTER_LOGIN: Template = Template::asset(include_str!(
    "../../cmd/db-migrate/queries/alter_login_role.sql.tpl"
));
const CONNECTION_LIMIT: Template = Template::asset(include_str!(
    "../../cmd/db-migrate/queries/alter_role_connection_limit.sql.tpl"
));
const CREATE_GROUP: Template = Template::asset(include_str!(
    "../../cmd/db-migrate/queries/create_scraper_group_role.sql.tpl"
));
const ALTER_GROUP: Template = Template::asset(include_str!(
    "../../cmd/db-migrate/queries/alter_scraper_group_role.sql.tpl"
));
const GRANT_CONNECT: Template = Template::asset(include_str!(
    "../../cmd/db-migrate/queries/grant_connect.sql.tpl"
));
const GRANT_MEMBERSHIP: Template = Template::asset(include_str!(
    "../../cmd/db-migrate/queries/grant_scraper_membership.sql.tpl"
));
const GRANT_SCHEMA: Template = Template::asset(include_str!(
    "../../cmd/db-migrate/queries/grant_schema_usage.sql.tpl"
));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LoginRole {
    pub(super) user: &'static str,
    pub(super) env: &'static str,
    pub(super) connection_limit: i64,
    pub(super) collector: bool,
}

pub(super) const LOGIN_ROLES: [LoginRole; 6] = [
    LoginRole {
        user: "hololive_collector_a",
        env: "HOLOLIVE_COLLECTOR_A_PASSWORD",
        connection_limit: 7,
        collector: true,
    },
    LoginRole {
        user: "hololive_collector_b",
        env: "HOLOLIVE_COLLECTOR_B_PASSWORD",
        connection_limit: 7,
        collector: true,
    },
    LoginRole {
        user: "hololive_collector_c",
        env: "HOLOLIVE_COLLECTOR_C_PASSWORD",
        connection_limit: 7,
        collector: true,
    },
    LoginRole {
        user: "hololive_collector_d",
        env: "HOLOLIVE_COLLECTOR_D_PASSWORD",
        connection_limit: 7,
        collector: true,
    },
    LoginRole {
        user: "hololive_alarm_worker",
        env: "HOLOLIVE_ALARM_WORKER_PASSWORD",
        connection_limit: 8,
        collector: false,
    },
    LoginRole {
        user: "hololive_runtime",
        env: "HOLOLIVE_DB_PASSWORD",
        connection_limit: 17,
        collector: false,
    },
];

pub(super) struct Credential {
    pub(super) role: LoginRole,
    pub(super) password: Secret,
}

#[derive(Debug)]
pub enum BootstrapError {
    Connection(ConnectionError),
    PasswordRequired(&'static str),
    PasswordIncompatible(&'static str, ConfigError),
    SharedWithAdmin(&'static str),
    Shared(&'static str, &'static str),
    Step(&'static str, postgres::Error),
    Compare(StoredVerifierError),
    Role(&'static str, Box<Self>),
    Ensure(Box<Self>),
    Group(Box<Self>),
}

impl fmt::Display for BootstrapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connection(source) => source.fmt(f),
            Self::PasswordRequired(env) => write!(f, "{env} is required for login role bootstrap"),
            Self::PasswordIncompatible(env, source) => {
                write!(f, "{env} is not a compatible PostgreSQL password: {source}")
            }
            Self::SharedWithAdmin(env) => write!(f, "{ADMIN_PASSWORD} and {env} must be distinct"),
            Self::Shared(first, second) => write!(f, "{first} and {second} must be distinct"),
            Self::Step(action, source) => write!(f, "bootstrap: {action}: {source}"),
            Self::Compare(source) => write!(f, "bootstrap: compare login password: {source}"),
            Self::Role(user, source) => write!(f, "ensure login role {user}: {source}"),
            Self::Ensure(source) => write!(f, "ensure login roles: {source}"),
            Self::Group(source) => write!(f, "upsert scraper group role: {source}"),
        }
    }
}

impl std::error::Error for BootstrapError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Connection(source) => Some(source),
            Self::PasswordIncompatible(_, source) => Some(source),
            Self::Step(_, source) => Some(source),
            Self::Compare(source) => Some(source),
            Self::Role(_, source) | Self::Ensure(source) | Self::Group(source) => {
                Some(source.as_ref())
            }
            Self::PasswordRequired(_) | Self::SharedWithAdmin(_) | Self::Shared(..) => None,
        }
    }
}

impl From<ConnectionError> for BootstrapError {
    fn from(source: ConnectionError) -> Self {
        Self::Connection(source)
    }
}

fn step(action: &'static str) -> impl FnOnce(postgres::Error) -> BootstrapError {
    move |source| BootstrapError::Step(action, source)
}

pub(super) fn admin_password(env: &Env) -> Result<Option<Secret>, ConnectionError> {
    let password = Secret::new(raw(env, ADMIN_PASSWORD)?);
    Ok((!password.is_blank()).then_some(password))
}

pub(super) async fn configure(env: &Env, pools: &Pools) -> Result<(), BootstrapError> {
    let Some(password) = admin_password(env)? else {
        return Ok(());
    };
    let credentials = credentials(env, password.expose())?;
    let database = connection::database(env)?;
    let login = Login {
        user: raw_or(env, "POSTGRES_ADMIN_USER", DEFAULT_ADMIN)?,
        password,
        database: database.clone(),
    };
    let (config, options) = connection::admin(env, login)?;
    let pool = Pool::open(&config, &options)
        .await
        .map_err(|source| BootstrapError::Ensure(Box::new(step("connect admin")(source))))?;
    pools.track(&pool);
    let applied = apply(&pool, &credentials, &database).await;
    pool.close();
    applied
}

pub(super) fn credentials(env: &Env, admin: &str) -> Result<Vec<Credential>, BootstrapError> {
    let mut credentials: Vec<Credential> = Vec::with_capacity(LOGIN_ROLES.len());
    for role in LOGIN_ROLES {
        let password = Secret::new(raw(env, role.env)?);
        if password.is_blank() {
            return Err(BootstrapError::PasswordRequired(role.env));
        }
        scram_verifier(password.expose())
            .map_err(|source| BootstrapError::PasswordIncompatible(role.env, source))?;
        if scram_equivalent(password.expose(), admin) {
            return Err(BootstrapError::SharedWithAdmin(role.env));
        }
        if let Some(previous) = credentials
            .iter()
            .find(|previous| scram_equivalent(previous.password.expose(), password.expose()))
        {
            return Err(BootstrapError::Shared(previous.role.env, role.env));
        }
        credentials.push(Credential { role, password });
    }
    Ok(credentials)
}

pub(super) async fn apply(
    pool: &Pool,
    credentials: &[Credential],
    database: &str,
) -> Result<(), BootstrapError> {
    let mut lease = pool
        .acquire()
        .await
        .map_err(|source| BootstrapError::Ensure(Box::new(step("connect admin")(source))))?;
    ensure(&mut lease, credentials, database)
        .await
        .map_err(|source| BootstrapError::Ensure(Box::new(source)))?;
    lease
        .execute(&TERMINATE_SESSIONS, &[&SCRAPER_GROUP])
        .await
        .map_err(|source| {
            BootstrapError::Group(Box::new(step("terminate scraper group sessions")(source)))
        })?;
    Ok(())
}

async fn ensure(
    lease: &mut Lease,
    credentials: &[Credential],
    database: &str,
) -> Result<(), BootstrapError> {
    let tx = lease.transaction().await.map_err(step("begin"))?;
    tx.batch_execute(ADMISSION)
        .await
        .map_err(step("configure writer admission"))?;
    upsert_group(&tx)
        .await
        .map_err(|source| BootstrapError::Group(Box::new(source)))?;
    let database = Quoted::identifier(database);
    for credential in credentials {
        ensure_role(&tx, credential, &database)
            .await
            .map_err(|source| BootstrapError::Role(credential.role.user, Box::new(source)))?;
    }
    grant_group(&tx, &database).await?;
    tx.commit().await.map_err(step("commit"))
}

async fn grant_group(tx: &Tx<'_>, database: &Quoted) -> Result<(), BootstrapError> {
    let group = Quoted::identifier(SCRAPER_GROUP);
    tx.batch_execute(GRANT_CONNECT.with_positional(&[database, &group]).sql())
        .await
        .map_err(step("grant connect"))?;
    tx.batch_execute(GRANT_SCHEMA.with_positional(&[&group]).sql())
        .await
        .map_err(step("grant schema usage"))
}

async fn upsert_group(tx: &Tx<'_>) -> Result<(), BootstrapError> {
    let exists: bool = tx
        .query_one(&CHECK_ROLE, &[&SCRAPER_GROUP])
        .await
        .map_err(step("check scraper group role"))?
        .get(0);
    let group = Quoted::identifier(SCRAPER_GROUP);
    if !exists {
        tx.batch_execute(CREATE_GROUP.with_positional(&[&group]).sql())
            .await
            .map_err(step("create scraper group role"))?;
    }
    tx.batch_execute(ALTER_GROUP.with_positional(&[&group]).sql())
        .await
        .map_err(step("alter scraper group role"))
}

async fn ensure_role(
    tx: &Tx<'_>,
    credential: &Credential,
    database: &Quoted,
) -> Result<(), BootstrapError> {
    let role = Quoted::identifier(credential.role.user);
    upsert_login(tx, credential, &role).await?;
    let membership = if credential.role.collector {
        GRANT_MEMBERSHIP.with_positional(&[&Quoted::identifier(SCRAPER_GROUP), &role])
    } else {
        GRANT_CONNECT.with_positional(&[database, &role])
    };
    tx.batch_execute(membership.sql())
        .await
        .map_err(step("grant database access"))?;
    tx.batch_execute(
        CONNECTION_LIMIT
            .with_positional(&[&role, &Quoted::integer(credential.role.connection_limit)])
            .sql(),
    )
    .await
    .map_err(step("limit role connections"))
}

async fn upsert_login(
    tx: &Tx<'_>,
    credential: &Credential,
    role: &Quoted,
) -> Result<(), BootstrapError> {
    let user = credential.role.user;
    let exists: bool = tx
        .query_one(&CHECK_ROLE, &[&user])
        .await
        .map_err(step("check login role"))?
        .get(0);
    let verifier = Quoted::literal(&verifier(tx, credential, exists).await?);
    if !exists {
        tx.batch_execute(CREATE_LOGIN.with_positional(&[role, &verifier]).sql())
            .await
            .map_err(step("create login role"))?;
    }
    tx.batch_execute(ALTER_LOGIN.with_positional(&[role, &verifier]).sql())
        .await
        .map_err(step("alter login role"))
}

async fn verifier(
    tx: &Tx<'_>,
    credential: &Credential,
    exists: bool,
) -> Result<String, BootstrapError> {
    let fresh = scram_verifier(credential.password.expose())
        .map_err(|source| BootstrapError::PasswordIncompatible(credential.role.env, source))?;
    if !exists {
        return Ok(fresh);
    }
    let current: String = tx
        .query_one(&READ_PASSWORD, &[&credential.role.user])
        .await
        .map_err(step("read login password"))?
        .get(0);
    if stored_matches(credential.password.clone(), current.clone()).await? {
        return Ok(current);
    }
    Ok(fresh)
}

async fn stored_matches(password: Secret, verifier: String) -> Result<bool, BootstrapError> {
    tokio::task::spawn_blocking(move || scram_verifier_matches(password.expose(), &verifier))
        .await
        .expect("SCRAM comparison task completes")
        .map_err(BootstrapError::Compare)
}
