use std::path::PathBuf;

use hololive_scripttest::{Cmd, Harness, Output, executable, fails, succeeds, write};

use super::fixture::{API_UNIT, CollectorSlot, central, copy_glob};
use super::origins::UNSUPPORTED_ORIGIN;

const OFFLINE_PRELUDE: &str = r#"unset HOLOLIVE_QUADLET_TEST_ROOT
. "$SCRIPTTEST_ROOT/scripts/deploy/lib/postgres-capacity.sh"
"#;

const CHECK_SERVICE: &str = r#"postgres_capacity_assert_service "$SCRIPTTEST_ROOT" "$ENV_FILE" "$UNITS" "$1" "$UNITS/$1.container""#;

const EFFECTIVE_ENV: &str = r#". "$SCRIPTTEST_ROOT/scripts/deploy/lib/compose-env.sh"
. "$SCRIPTTEST_ROOT/scripts/deploy/lib/postgres-endpoint.sh"
postgres_capacity_effective_env "$SCRIPTTEST_ROOT/scripts/ci/postgres-capacity-policy.tsv" "$ENV_FILE" "$UNITS""#;

const POOL_OVERRIDE: &str = "[Container]\nEnvironment=ADMIN_API_POSTGRES_POOL_MAX_CONNS=5\n";

struct Offline<'h> {
    h: &'h Harness,
    dir: PathBuf,
    units: PathBuf,
    foreign: PathBuf,
    slot: CollectorSlot,
}

impl<'h> Offline<'h> {
    fn new(h: &'h Harness) -> Self {
        let dir = h.temp_dir();
        let o = Self {
            h,
            units: dir.join("units"),
            foreign: dir.join("foreign"),
            slot: central(h),
            dir,
        };
        copy_glob("deploy/quadlet/hololive-bot/*.container", &o.units);
        write(o.dir.join("offline.env"), "APP_ENV=production\n");
        write(
            o.foreign.join("hololive-.container.d/60-pool.conf"),
            POOL_OVERRIDE,
        );
        write(
            o.foreign.join("hololive-api.service.d/60-pool.conf"),
            "[Service]\nEnvironment=ADMIN_API_POSTGRES_POOL_MAX_CONNS=5\n",
        );
        executable(
            o.dir.join("bin/systemctl"),
            "touch \"$MANAGER_CALLED\"\nexit 99\n",
        );
        o
    }

    fn check(&self, service: &str) -> Output {
        self.run(CHECK_SERVICE, &[service])
    }

    fn run(&self, script: &str, args: &[&str]) -> Output {
        self.h.bash(
            &Cmd::new(format!("{OFFLINE_PRELUDE}{script}"))
                .args(args)
                .env("ENV_FILE", self.dir.join("offline.env"))
                .env("UNITS", &self.units)
                .env("QUADLET_UNIT_DIRS", &self.foreign)
                .env("SYSTEMD_UNIT_PATH", &self.foreign)
                .env("MANAGER_CALLED", self.dir.join("manager-called"))
                .bin(self.dir.join("bin")),
        )
    }

    fn assert_manager_untouched(&self) {
        assert!(
            std::fs::metadata(self.dir.join("manager-called")).is_err(),
            "offline capacity check queried the service manager"
        );
    }
}

#[test]
fn offline_capacity_check_ignores_host_origins_but_not_its_own_tree() {
    let h = Harness::new();
    let o = Offline::new(&h);
    succeeds("offline check", &o.check(API_UNIT));
    o.assert_manager_untouched();

    write(
        o.units.join("hololive-.container.d/60-pool.conf"),
        POOL_OVERRIDE,
    );
    let r = o.check(API_UNIT);
    fails("inherited override", &r);
    assert!(
        r.combined().contains(UNSUPPORTED_ORIGIN),
        "inherited override:\n{r}"
    );
    o.assert_manager_untouched();
}

#[test]
fn offline_capacity_check_enforces_collector_role_limits() {
    let h = Harness::new();
    let o = Offline::new(&h);
    let service = o.slot.unit.as_str();
    succeeds("default collector pool", &o.check(service));

    let drop_in = o.units.join(format!("{service}.container.d/60-pool.conf"));
    for (limit, want) in [
        (
            "8",
            "aggregate pools exceed role limit: hololive_collector_c",
        ),
        (
            "7",
            "aggregate pools leave no reserved probe connection: hololive_collector_c",
        ),
    ] {
        write(
            &drop_in,
            format!("[Container]\nEnvironment=POSTGRES_POOL_MAX_CONNS={limit}\n"),
        );
        let r = o.check(service);
        fails(&format!("pool {limit}"), &r);
        assert!(
            r.combined().contains(want),
            "pool {limit}: missing {want:?}:\n{r}"
        );
    }
}

#[test]
fn offline_capacity_env_keeps_each_pool_source() {
    let h = Harness::new();
    let o = Offline::new(&h);
    write(
        o.dir.join("offline.env"),
        "APP_ENV=production\nBOT_POSTGRES_POOL_MAX_CONNS=1\nADMIN_API_POSTGRES_POOL_MAX_CONNS=2\nYOUTUBE_PLANE_POSTGRES_POOL_MAX_CONNS=3\nALARM_WORKER_POSTGRES_POOL_MAX_CONNS=5\n",
    );
    let r = o.run(EFFECTIVE_ENV, &[]);
    succeeds("effective env", &r);
    assert_eq!(
        r.stdout,
        "BOT_POSTGRES_POOL_MAX_CONNS=1\nADMIN_API_POSTGRES_POOL_MAX_CONNS=2\nYOUTUBE_PLANE_POSTGRES_POOL_MAX_CONNS=3\nALARM_WORKER_POSTGRES_POOL_MAX_CONNS=5\nCOLLECTOR_POSTGRES_POOL_MAX_CONNS=5\n",
        "effective env:\n{r}"
    );
}
