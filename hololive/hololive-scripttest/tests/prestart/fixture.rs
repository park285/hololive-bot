use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use hololive_scripttest::{Cmd, Harness, Output, executable, fails, path, succeeds, write};

pub const API_UNIT: &str = "hololive-api";
pub const ALARM_UNIT: &str = "hololive-alarm-worker";

const FAKE_SYSTEMCTL: &str = r#"case "$*" in
  show-environment)
    [[ ! -f "$HOLOLIVE_QUADLET_TEST_ROOT/manager-environment" ]] || cat "$HOLOLIVE_QUADLET_TEST_ROOT/manager-environment" ;;
  'show --property=UnitPath --value')
    printf '%s\n' "$HOLOLIVE_QUADLET_TEST_ROOT/etc/systemd/system" "$HOLOLIVE_QUADLET_TEST_ROOT/custom-systemd" ;;
  show\ *.service\ --property=NeedDaemonReload\ --value)
    if [[ -e "$HOLOLIVE_QUADLET_TEST_ROOT/manager-reload-required" ]]; then echo yes; else echo no; fi ;;
  show\ *.service\ --property=Names\ --value) printf '%s\n' "$2" ;;
  show\ *.service\ --property=LoadState\ --value) echo loaded ;;
  show\ *.service\ --property=FragmentPath\ --value) echo "/run/systemd/generator/$2" ;;
esac
exit 0
"#;

const FAKE_IP: &str = r#"if [[ "$1" == -6 ]]; then
  printf '5: tailscale0    inet6 fd7a:115c:a1e0::8/128 scope global\n'
else
  printf '5: tailscale0    inet 100.100.1.8/32 scope global tailscale0\n'
fi
"#;

const CENTRAL_SLOT: &str = r#". "$SCRIPTTEST_ROOT/scripts/deploy/lib/collector-slots.sh"
table="$SCRIPTTEST_ROOT/scripts/deploy/lib/collector-slots.tsv"
slot="$(collector_slots_where host central "$table")"
unit="$(collector_slot "$slot" collector_unit "$table")"
printf '%s\nHOLOLIVE_COLLECTOR_%s_PASSWORD\n' "${unit%.service}" "${slot^^}"
"#;

const FAKE_TAILSCALE: &str = concat!(
    r#"[[ "$1 $2" == 'ip --assert' && ( "$3" == 100.100.1.8 || "$3" == fd7a:115c:a1e0::8 ) ]]"#,
    "\n"
);

const PRESTART_PRELUDE: &str = "set -a\n. \"$HOLOLIVE_QUADLET_TEST_ROOT/compose.env\"\nset +a\n";

const PRESTART_EXEC: &str =
    "\nexec bash \"$SCRIPTTEST_ROOT/scripts/deploy/quadlet-prestart.sh\" \"$@\"\n";

pub struct Rejection<'a> {
    pub label: &'a str,
    pub want: &'a str,
}

pub struct CollectorSlot {
    pub unit: String,
    pub password_key: String,
}

pub fn central(h: &Harness) -> CollectorSlot {
    let r = h.bash(&Cmd::new(CENTRAL_SLOT));
    succeeds("central collector slot", &r);
    let fields: Vec<&str> = r.stdout.split_whitespace().collect();
    let [unit, password_key] = fields.as_slice() else {
        panic!("central collector slot: {:?}", r.stdout);
    };
    CollectorSlot {
        unit: (*unit).to_owned(),
        password_key: (*password_key).to_owned(),
    }
}

pub fn copy_into(rel: &str, dst: impl AsRef<Path>) {
    let data = fs::read(path(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"));
    write(dst, data);
}

pub fn copy_glob(pattern: &str, units: &Path) {
    let (dir, suffix) = pattern
        .rsplit_once("/*")
        .expect("pattern names dir/*suffix");
    let mut files: Vec<PathBuf> = fs::read_dir(path(dir))
        .unwrap_or_else(|e| panic!("glob {pattern}: {e}"))
        .map(|entry| entry.expect("read dir entry").path())
        .filter(|file| {
            file.file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| name.ends_with(suffix))
        })
        .collect();
    files.sort();
    assert!(!files.is_empty(), "glob {pattern}: no matches");
    for file in files {
        let data = fs::read(&file).unwrap_or_else(|e| panic!("read {}: {e}", file.display()));
        write(units.join(file.file_name().expect("file name")), data);
    }
}

pub fn private_mkdir_all(dir: &Path) {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .unwrap_or_else(|e| panic!("mkdir {}: {e}", dir.display()));
}

pub fn spawn<I, S>(h: &Harness, program: &str, args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    h.run(command, "")
}

pub struct Host<'h> {
    pub h: &'h Harness,
    pub root: PathBuf,
    pub compose: Vec<String>,
    pub slot: CollectorSlot,
}

impl<'h> Host<'h> {
    pub fn new(h: &'h Harness) -> Self {
        let mut host = Self {
            h,
            root: h.temp_dir(),
            compose: Vec::new(),
            slot: central(h),
        };
        host.install_files();
        host.install_fake_commands();
        host.compose = [
            "HOLOLIVE_DB_PASSWORD=runtime-secret",
            "LIVE_LOGS_PATH=/var/log/hololive",
            "VALKEY_BIND_IP=100.100.1.8",
            "HOLOLIVE_API_PORT_BIND_IP=100.100.1.8",
            "HOLOLIVE_ADMIN_API_PORT_BIND_IP=100.100.1.8",
            "HOLOLIVE_H3_SERVER_NAME=100.100.1.8",
            "HOLOLIVE_ALARM_WORKER_PASSWORD=alarm-secret",
        ]
        .map(str::to_owned)
        .to_vec();
        host.compose
            .push(format!("{}=collector-secret", host.slot.password_key));
        host.write_compose();
        host
    }

    fn install_files(&self) {
        self.copy_glob("deploy/quadlet/hololive-bot/*.container");
        copy_into(
            "scripts/ci/postgres-capacity-policy.tsv",
            self.path("deploy/scripts/ci/postgres-capacity-policy.tsv"),
        );
        copy_into(
            "scripts/systemd/admin-dashboard-ingress.nft",
            self.path("deploy/scripts/systemd/admin-dashboard-ingress.nft"),
        );
        copy_into(
            "scripts/systemd/admin-dashboard-ingress.nft",
            self.path("installed.nft"),
        );
        copy_into(
            "deploy/topology/hosts.conf",
            self.path("deploy/deploy/topology/hosts.conf"),
        );
        write(
            self.path("deploy/hololive/hololive-api/VERSION"),
            "13.3.0\n",
        );
        write(self.path("secrets/bot.env"), "API_SECRET_KEY=x\n");
        write(self.path("secrets/alarm-worker.env"), "FIXTURE=worker\n");
        write(self.path("secrets/collector.env"), "FIXTURE=collector\n");
        private_mkdir_all(&self.path("secrets/certs"));
    }

    fn install_fake_commands(&self) {
        executable(self.path("bin/tailscale"), FAKE_TAILSCALE);
        executable(self.path("bin/systemctl"), FAKE_SYSTEMCTL);
        executable(
            self.path("bin/nft"),
            &format!(
                "cat {}\n",
                path("scripts/deploy/testdata/ingress-firewall.json").display()
            ),
        );
        executable(self.path("bin/ip"), FAKE_IP);
        executable(self.path("bin/podman"), "exit 2\n");
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    pub fn copy_glob(&self, pattern: &str) {
        copy_glob(pattern, &self.path("units"));
    }

    pub fn set(&mut self, key: &str, value: &str) {
        let prefix = format!("{key}=");
        let line = format!("{key}={value}");
        if let Some(existing) = self.compose.iter_mut().find(|l| l.starts_with(&prefix)) {
            *existing = line;
        } else {
            self.compose.push(line);
        }
        self.write_compose();
    }

    pub fn unset(&mut self, key: &str) {
        let prefix = format!("{key}=");
        self.compose.retain(|line| !line.starts_with(&prefix));
        self.write_compose();
    }

    pub fn write_compose(&self) {
        write(
            self.path("compose.env"),
            format!("{}\n", self.compose.join("\n")),
        );
    }

    pub fn prestart<I, S>(&self, prelude: &str, args: I) -> Output
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.h.bash(
            &Cmd::new(format!("{PRESTART_PRELUDE}{prelude}{PRESTART_EXEC}"))
                .args(args)
                .env("HOLOLIVE_QUADLET_TEST_ROOT", &self.root)
                .bin(self.path("bin")),
        )
    }

    pub fn start(&self, service: &str) -> Output {
        self.prestart("", [service])
    }

    pub fn env_file(&self, service: &str) -> PathBuf {
        self.path(&format!("run/quadlet-env/{service}.env"))
    }

    pub fn apps(&self) -> Vec<String> {
        vec![
            API_UNIT.to_owned(),
            ALARM_UNIT.to_owned(),
            self.slot.unit.clone(),
        ]
    }

    pub fn rejects_before_secrets(&self, expect: &Rejection<'_>, service: &str, prelude: &str) {
        let env = self.env_file(service);
        match fs::remove_file(&env) {
            Err(e) if e.kind() != ErrorKind::NotFound => panic!("remove {}: {e}", env.display()),
            _ => {}
        }
        let r = self.prestart(prelude, [service]);
        fails(expect.label, &r);
        assert!(
            expect.want.is_empty() || r.combined().contains(expect.want),
            "{}: output missing {:?}:\n{r}",
            expect.label,
            expect.want
        );
        assert!(
            fs::metadata(&env).is_err(),
            "{}: secrets were written before the rejection",
            expect.label
        );
    }
}
