use std::ffi::OsStr;
use std::path::Path;

use hololive_scripttest::{Cmd, Harness, Output, fails, path, read, succeeds, write};

use super::fixture::{copy_into, spawn};

const BIND_LIBS: &str = r#". "$SCRIPTTEST_ROOT/scripts/deploy/lib/admin-bind.sh"
. "$SCRIPTTEST_ROOT/scripts/deploy/lib/postgres-capacity.sh"
tailscale() {
  [[ "${TAILSCALE_DOWN:-}" != 1 && "$1" == ip && "$2" == --assert && ( "$3" == 100.100.1.8 || "$3" == fd7a:115c:a1e0::8 ) ]]
}
"#;

const FIREWALL_CHECK: &str = r#"systemctl() { [[ "${INACTIVE:-}" != 1 ]]; }
nft() { cat "$RULESET"; }
admin_network_assert_firewall "$SCRIPTTEST_ROOT/scripts/systemd/admin-dashboard-ingress.nft" "$INSTALLED"
"#;

const FIREWALL_MUTATIONS: &[&str] = &[
    r".nftables[0].set.elem = []",
    r#".nftables[0].set.elem += ["0.0.0.0/0"]"#,
    r"del(.nftables[1])",
    r"del(.nftables[2])",
    r"del(.nftables[4])",
    r".nftables[4].rule.expr[1].match.right = 6433",
    r"del(.nftables[4].rule.expr[4])",
    r"del(.nftables[5])",
    r".nftables[6].chain.prio = -10",
    r"del(.nftables[7])",
    r".nftables[7].rule.expr[-1].mangle.value = 0",
    r"del(.nftables[7].rule.expr[4])",
    r#"del(.nftables[] | select(.chain.name == "input"))"#,
    r#"del(.nftables[] | select(.rule.chain == "input" and .rule.expr[-1].reject.type == "tcp reset" and .rule.expr[0].match.right == 5433))"#,
    r#"(.nftables[] | select(.rule.chain == "input" and .rule.expr[0].match.right == "tailscale0" and .rule.expr[-2].match.right == 5433) | .rule.expr) |= .[1:]"#,
    r#".nftables |= (.[0:9] + [{"rule":{"chain":"input","expr":[{"accept":null}]}}] + .[9:])"#,
    r#"(.nftables[] | select(.rule.chain == "input") | .rule.expr[] | select(.match.right == 5433) | .match.right) |= {"set":[5433,6433]}"#,
    r#"(.nftables | map(.rule.chain == "input") | index(true)) as $i | .nftables |= (.[0:$i] + [{"rule":{"chain":"input","expr":[{"match":{"op":"==","left":{"payload":{"protocol":"tcp","field":"dport"}},"right":{"range":[5000,6500]}}},{"accept":null}]}}] + .[$i:])"#,
    r#"(.nftables | map(.rule.chain == "input") | index(true)) as $i | .nftables |= (.[0:$i] + [{"rule":{"chain":"input","expr":[{"match":{"op":"==","left":{"payload":{"protocol":"tcp","field":"dport"}},"right":"@wide_ports"}},{"accept":null}]}}] + .[$i:])"#,
    r#"(.nftables | map(.rule.chain == "input") | index(true)) as $i | .nftables |= (.[0:$i] + [{"rule":{"chain":"input","expr":[{"match":{"op":"!=","left":{"payload":{"protocol":"tcp","field":"dport"}},"right":22}},{"accept":null}]}}] + .[$i:])"#,
];

fn bind_check(h: &Harness, call: &str, bind_ip: &str, env: &[&str]) -> Output {
    h.bash(
        &Cmd::new(format!("{BIND_LIBS}{call}"))
            .arg(bind_ip)
            .envs(env.iter().copied()),
    )
}

#[test]
fn admin_bind_accepts_only_the_tailnet_identity() {
    let h = Harness::new();
    let call = r#"admin_bind_assert_host "$1""#;
    for ip in ["100.100.1.8", "fd7a:115c:a1e0::8"] {
        succeeds(ip, &bind_check(&h, call, ip, &[]));
    }
    for ip in [
        "",
        "0.0.0.0",
        "::",
        "127.0.0.1",
        "224.0.0.1",
        "ff02::1",
        "example.invalid",
        "100.100.1.9",
        "100.100.1.8.example.invalid",
        "100.100.1.256",
        "fd7a:115c:a1e0::9",
        "fd7a:115c:a1e0::8%eth0",
    ] {
        fails(&format!("admin bind {ip}"), &bind_check(&h, call, ip, &[]));
    }
    fails(
        "unknown host identity",
        &bind_check(&h, call, "100.100.1.8", &["TAILSCALE_DOWN=1"]),
    );
}

#[test]
fn postgres_bind_requires_the_primary() {
    let h = Harness::new();
    let call = r#"admin_postgres_bind_assert "$SCRIPTTEST_ROOT" "$1""#;
    succeeds("primary", &bind_check(&h, call, "100.100.1.8", &[]));
    for ip in ["", "100.100.1.3", "0.0.0.0"] {
        fails(
            &format!("postgres bind {ip}"),
            &bind_check(&h, call, ip, &[]),
        );
    }
    fails(
        "no host identity",
        &bind_check(&h, call, "100.100.1.8", &["TAILSCALE_DOWN=1"]),
    );
}

fn firewall_check(h: &Harness, ruleset: &Path, installed: &Path, env: &[&str]) -> Output {
    h.bash(
        &Cmd::new(format!("{BIND_LIBS}{FIREWALL_CHECK}"))
            .env("RULESET", ruleset)
            .env("INSTALLED", installed)
            .envs(env.iter().copied()),
    )
}

#[test]
fn admin_firewall_preflight_rejects_incomplete_rulesets() {
    let h = Harness::new();
    let dir = h.temp_dir();
    let installed = dir.join("installed.nft");
    copy_into("scripts/systemd/admin-dashboard-ingress.nft", &installed);

    let valid = path("scripts/deploy/testdata/ingress-firewall.json");
    succeeds(
        "valid firewall",
        &firewall_check(&h, &valid, &installed, &[]),
    );
    fails(
        "inactive firewall",
        &firewall_check(&h, &valid, &installed, &["INACTIVE=1"]),
    );

    for (i, filter) in FIREWALL_MUTATIONS.iter().enumerate() {
        let out = spawn(&h, "jq", [OsStr::new(filter), valid.as_os_str()]);
        assert!(out.ok(), "jq {filter:?}: {out}");
        let mutated = dir.join("firewall.json");
        write(&mutated, &out.stdout);
        fails(
            &format!("mutation {i}: {filter}"),
            &firewall_check(&h, &mutated, &installed, &[]),
        );
    }

    write(&installed, read(&installed) + "# drift\n");
    fails(
        "unreviewed installed firewall",
        &firewall_check(&h, &valid, &installed, &[]),
    );
}
