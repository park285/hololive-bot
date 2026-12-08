use hololive_scripttest::path;

use super::central::{
    CHANGE, COLLECTOR_MANIFEST, NEW_ID, NEW_REVISION, OLD_ID, OLD_REVISION, ROOTFS_MANIFEST,
};
use super::matrix::{
    MatrixCase, SC_ROLLBACK_CROSS, SC_UNIT_NOT_STAGED, ST_FALSE, ST_NEW, ST_OLD, ST_TRUE,
    manifest_json, mkdir, now_unix, rd, touch, wr,
};
use super::transfer::{sha256_hex, sums};

const POOL_UNIT_SUFFIX: &str = r"Environment=POSTGRES_POOL_MAX_CONNS=${COLLECTOR_POSTGRES_POOL_MAX_CONNS}
[Service]
Environment=COLLECTOR_POSTGRES_POOL_MAX_CONNS=6
EnvironmentFile=/etc/stack-secrets/hololive-bot/compose.env
";

const TRANSPORT_INPUTS: [&str; 7] = [
    "source-files.sha256",
    ROOTFS_MANIFEST,
    COLLECTOR_MANIFEST,
    "image-id",
    "collector-image-id",
    "image.tar.sha256",
    "collector-image.tar.sha256",
];

const CANDIDATE_INPUTS: [&str; 7] = [
    "image-id",
    "collector-image-id",
    ROOTFS_MANIFEST,
    COLLECTOR_MANIFEST,
    "image.tar.sha256",
    "collector-image.tar.sha256",
    "source-files.sha256",
];

fn base_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, base)| base)
}

fn parent_dir(path: &str) -> &str {
    path.rsplit_once('/').map_or(".", |(dir, _)| dir)
}

impl MatrixCase<'_> {
    fn initial(&self) -> &'static str {
        if self.is_check() || self.is_rollback() {
            ST_NEW
        } else {
            ST_OLD
        }
    }

    pub fn setup(&mut self) {
        if self.staged_pair() {
            self.backup = self.p(&format!("staged-po-b-{CHANGE}"));
            touch(self.p("staged-pair"));
        }
        for dir in [
            self.current.clone(),
            self.staging.clone(),
            self.p("images"),
            self.p("units"),
            self.p(&format!("po-current-{}", self.slot)),
        ] {
            mkdir(dir);
        }
        if self.slot == "b" {
            (self.host, self.db_port) = ("100.100.1.8", 5433);
        }
        self.setup_units();
        self.setup_sources();
        if self.name == "capacity_exhausted" || self.name == "rollback_capacity_exhausted" {
            wr(
                self.p("compose.env"),
                "COLLECTOR_POSTGRES_POOL_MAX_CONNS=8\n",
            );
        }
        self.setup_runtime();
        self.setup_origin();
        if self.is_check() || self.is_rollback() {
            self.setup_candidate_backup();
        }
        self.setup_body();
    }

    fn setup_units(&mut self) {
        let (host, port) = (self.host, self.db_port.to_string());
        self.installed = if self.slot == "c" {
            format!(
                "[Container]\nEnvironment=POSTGRES_HOST={host}\nEnvironment=POSTGRES_PORT={port}\n{POOL_UNIT_SUFFIX}"
            )
        } else {
            rd(path(&self.b_unit_source)).replace(
                "Environment=POSTGRES_PORT=5433",
                &format!("Environment=POSTGRES_PORT={port}"),
            )
        };
        if self.name == SC_UNIT_NOT_STAGED {
            self.installed.push_str(
                "Environment=HEALTHCHECK_CA_CERT_FILE=/run/hololive-bot/certs/hololive-h3.crt\n",
            );
        }
        let (previous_host, previous_port) = if self.name == SC_ROLLBACK_CROSS {
            self.foreign_endpoint()
        } else {
            (host, port.as_str())
        };
        self.previous = self
            .installed
            .replace(
                &format!("POSTGRES_HOST={host}"),
                &format!("POSTGRES_HOST={previous_host}"),
            )
            .replace(
                &format!("POSTGRES_PORT={port}"),
                &format!("POSTGRES_PORT={previous_port}"),
            )
            + "# previous revision\n";
        wr(self.unit_file(), &self.installed);
        wr(self.p("compose.env"), "APP_ENV=production\n");
    }

    fn setup_sources(&self) {
        for unit in ["hololive-api", "hololive-alarm-worker"] {
            wr(
                self.p(&format!("units/{unit}.container")),
                rd(path(&format!(
                    "deploy/quadlet/hololive-bot/{unit}.container"
                ))),
            );
        }
        let listing = rd(path("scripts/deploy/po-central-files.txt"));
        let sources: Vec<&str> = listing.trim_end_matches('\n').split('\n').collect();
        for name in &sources {
            wr(format!("{}/{name}", self.staging), rd(path(name)));
        }
        wr(
            format!("{}/source-files.sha256", self.staging),
            sums(&self.staging, &sources),
        );
    }

    fn setup_runtime(&self) {
        let initial = self.initial();
        wr(
            self.image_file(&format!("{}:prod", self.collector_image())),
            initial,
        );
        wr(self.image_file(OLD_ID), ST_OLD);
        if !self.issuer_absent() {
            wr(
                self.image_file(&format!("{}:prod", self.issuer_image())),
                initial,
            );
        }
        let cid = if self.staged_pair() { 3 } else { 1 };
        wr(
            self.p("collector.generation"),
            format!("{{\"container_id\":\"{cid:064}\",\"pid\":42}}\n"),
        );
        wr(self.p("issuer.started"), "1");
        wr(self.p("collector.started"), "1");
        wr(self.p("loaded.profile"), "retained profile\n");
        self.setup_processes(initial);
        let dropin = if self.is_check() || self.is_rollback() {
            "candidate"
        } else {
            "initial"
        };
        wr(self.p("dropin"), dropin);
        self.setup_staged_archives();
    }

    fn setup_processes(&self, initial: &str) {
        for kind in ["collector", "issuer"] {
            let absent = kind == "issuer" && self.issuer_absent();
            wr(
                self.p(&format!("{kind}.invocation")),
                format!("{:032}\n", 1),
            );
            let runtime = if absent { "absent" } else { initial };
            let stopped = absent || (kind == "collector" && self.name == "collector_stopped");
            let running = if stopped { ST_FALSE } else { ST_TRUE };
            wr(self.p(&format!("{kind}.runtime")), runtime);
            wr(self.p(&format!("{kind}.running")), running);
        }
    }

    fn setup_staged_archives(&self) {
        for (prefix, manifest) in [("", ROOTFS_MANIFEST), ("collector-", COLLECTOR_MANIFEST)] {
            let tar = format!("{}/{prefix}image.tar", self.staging);
            wr(&tar, "reviewed fixture image");
            wr(
                format!("{}/{prefix}image.tar.sha256", self.staging),
                format!("{}  {}\n", sha256_hex(&rd(&tar)), base_name(&tar)),
            );
            wr(format!("{}/{prefix}image-id", self.staging), NEW_ID);
            wr(
                format!("{}/{manifest}", self.staging),
                manifest_json(NEW_REVISION, NEW_ID),
            );
        }
    }

    fn setup_origin(&mut self) {
        self.active = self.p(&format!("po-{}.card-active", self.slot));
        self.prior_backup = format!(
            "{}/card-po-{}-20261002T000000Z",
            parent_dir(&self.backup),
            self.slot
        );
        mkdir(&self.prior_backup);
        self.origin_pair = Self::dir_pair(&self.prior_backup, OLD_REVISION, OLD_ID);
        if self.staged_pair() {
            self.setup_approved_origin();
        }
        let maintenance = self.name.starts_with("maintenance_")
            && !self.name.starts_with("maintenance_rollback_");
        if self.staged_pair() || maintenance {
            self.seal_transport();
        } else if !self.is_check() && !self.is_rollback() && self.name != "unadmitted_deploy" {
            let pair = if self.name == "foreign_card_pair" {
                self.origin_pair.replace(OLD_ID, NEW_ID)
            } else {
                self.origin_pair.clone()
            };
            wr(&self.active, pair);
        }
        self.live_po = self.p(&format!("po-current-{}", self.slot));
        self.setup_live_receipt();
    }

    fn setup_approved_origin(&self) {
        wr(&self.active, &self.origin_pair);
        wr(
            format!("{}/card-candidate", self.prior_backup),
            &self.origin_pair,
        );
        let generation = [("collector", 3), ("issuer", 4)]
            .iter()
            .map(|(kind, cid)| format!("{kind} {:032} {cid:064} {} 1 43 42\n", 1, "a".repeat(64)))
            .collect::<Vec<_>>()
            .concat();
        wr(
            self.p("approved-origin"),
            format!(
                "{} {OLD_REVISION} {OLD_ID} {OLD_ID} {} {} {:040}\n",
                "1".repeat(32),
                sha256_hex(&format!("{}{generation}", self.origin_pair)),
                now_unix() + 3600,
                1
            ),
        );
    }

    fn seal_transport(&self) {
        if self.name == "maintenance_previous_candidate" {
            wr(format!("{}/collector-image-id", self.staging), OLD_ID);
        }
        let transport = format!("{}/transport-files.sha256", self.staging);
        wr(&transport, sums(&self.staging, &TRANSPORT_INPUTS));
        wr(self.p("trusted-seal"), sha256_hex(&rd(&transport)));
    }

    fn setup_live_receipt(&self) {
        if self.name == "missing_receipt" || self.issuer_absent() {
            return;
        }
        let (revision, id) = if self.initial() == ST_NEW {
            (NEW_REVISION, NEW_ID)
        } else {
            (OLD_REVISION, OLD_ID)
        };
        wr(
            format!("{}/{ROOTFS_MANIFEST}", self.live_po),
            manifest_json(revision, id),
        );
        wr(format!("{}/image-id", self.live_po), id);
    }

    pub fn release_dir(&self) -> String {
        format!(
            "{}/artifacts/worker-profile/releases/{}/{}",
            self.current,
            base_name(&self.backup),
            self.service
        )
    }

    fn setup_candidate_backup(&mut self) {
        wr(
            self.image_file(&format!("{}:rollback-{CHANGE}", self.collector_image())),
            ST_OLD,
        );
        wr(
            self.image_file(&format!("{}:rollback-{CHANGE}", self.issuer_image())),
            ST_OLD,
        );
        mkdir(&self.backup);
        let candidate_pair = Self::dir_pair(&self.backup, NEW_REVISION, NEW_ID);
        let backup = |name: &str| format!("{}/{name}", self.backup);
        wr(
            backup("candidate-inputs.sha256"),
            sums(&self.staging, &CANDIDATE_INPUTS),
        );
        wr(backup("card-origin"), &self.origin_pair);
        wr(backup("card-candidate"), &candidate_pair);
        if self.name == "rollback_stale" {
            wr(
                &self.active,
                candidate_pair.replace(&self.backup, &self.prior_backup),
            );
        } else {
            wr(&self.active, &candidate_pair);
        }
        touch(backup("snapshot-complete"));
        self.previous_pair = format!("{}/previous", self.release_dir());
        wr(
            format!("{}/profile.json", self.previous_pair),
            "retained profile\n",
        );
        self.write_candidate_receipts();
    }

    fn write_candidate_receipts(&self) {
        let backup = |name: &str| format!("{}/{name}", self.backup);
        if self.name != "rollback_missing_endpoint" {
            let (host, port) =
                if self.name == SC_ROLLBACK_CROSS || self.name == "rollback_masked_endpoint" {
                    let (host, port) = self.foreign_endpoint();
                    (host, port.to_owned())
                } else {
                    (self.host, self.db_port.to_string())
                };
            wr(backup("collector.endpoint"), format!("{host}|{port}\n"));
        }
        if self.is_check() {
            wr(
                format!("{}/candidate/profile.json", self.release_dir()),
                "candidate profile\n",
            );
            if self.name != "check_wrong_profile" {
                wr(self.p("loaded.profile"), "candidate profile\n");
            }
        }
        wr(
            format!("{}/unit.container", self.previous_pair),
            &self.previous,
        );
        for (name, content) in [
            ("issuer.state", "present".to_owned()),
            ("collector.revision", OLD_REVISION.to_owned()),
            (
                "collector-prechange-manifest.json",
                manifest_json(OLD_REVISION, OLD_ID),
            ),
            ("collector-prechange.image-id", OLD_ID.to_owned()),
            (
                "po-prechange-manifest.json",
                manifest_json(OLD_REVISION, OLD_ID),
            ),
            ("po-prechange.image-id", OLD_ID.to_owned()),
            ("change-started-at", "2026-10-03T00:00:00Z".to_owned()),
        ] {
            wr(backup(name), content);
        }
    }

    fn setup_body(&mut self) {
        self.manager = format!(
            "{}slot={} service=\"$slot_service\" port=\"$slot_port\" host_label=\"$slot_host\"\n{}{}\nsystem_unit_dir=\"$fixture_root/system-units\"\n",
            self.env.preamble(self.slot),
            self.slot,
            self.env.setup,
            self.env.config
        );
        self.body = format!(
            "{}{}\n{}\n{}",
            self.manager, self.env.functions, self.env.source_gate, self.env.main
        );
        mkdir(self.p("system-units"));
    }
}
