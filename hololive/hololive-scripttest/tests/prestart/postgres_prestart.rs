use std::path::PathBuf;

use hololive_scripttest::{Cmd, Harness, executable, write};

use super::fixture::{copy_into, private_mkdir_all};

const PRESTART_PODMAN: &str = r#"case "$1 $2" in
  "volume inspect") echo "$VOLUME_ROOT/$5" ;;
  "volume ls") ls "$VOLUME_ROOT" ;;
  *) exit 2 ;;
esac
"#;

const PRESTART_POSTGRES: &str =
    r#"bash "$SCRIPTTEST_ROOT/scripts/deploy/quadlet-prestart.sh" holo-postgres || true"#;

const COMPOSE_CHECK_REACHED: &str = "compose env file is invalid";

struct PrestartHost<'h> {
    h: &'h Harness,
    root: PathBuf,
    volumes: PathBuf,
}

impl<'h> PrestartHost<'h> {
    fn new(h: &'h Harness) -> Self {
        let dir = h.temp_dir();
        let host = Self {
            h,
            root: dir.join("host"),
            volumes: dir.join("volumes"),
        };
        private_mkdir_all(&host.volumes.join("hololive-bot_holo-pg-data19"));
        copy_into(
            "deploy/quadlet/hololive-bot/holo-pg-data.volume",
            host.root.join("units/holo-pg-data.volume"),
        );
        executable(host.root.join("bin/podman"), PRESTART_PODMAN);
        write(host.root.join("compose.env"), "");
        private_mkdir_all(&host.root.join("var/lib/hololive-bot"));
        host
    }

    fn output(&self) -> String {
        self.h
            .bash(
                &Cmd::new(PRESTART_POSTGRES)
                    .env("HOLOLIVE_QUADLET_TEST_ROOT", &self.root)
                    .env("VOLUME_ROOT", &self.volumes)
                    .bin(self.root.join("bin")),
            )
            .combined()
    }

    fn expect(&self, label: &str, want: &str) {
        let got = self.output();
        assert!(
            got.contains(want),
            "{label}: prestart output missing {want:?}:\n{got}"
        );
    }
}

#[test]
fn prestart_refuses_an_empty_cluster_beside_a_previous_one() {
    let h = Harness::new();
    let host = PrestartHost::new(&h);
    host.expect("fresh cluster", COMPOSE_CHECK_REACHED);
    private_mkdir_all(&host.volumes.join("hololive-bot_holo-pg-data"));
    host.expect("empty cluster beside previous", "holds a previous one");
    write(
        host.volumes
            .join("hololive-bot_holo-pg-data19/pgdata/PG_VERSION"),
        "",
    );
    host.expect("initialized cluster", COMPOSE_CHECK_REACHED);
}
