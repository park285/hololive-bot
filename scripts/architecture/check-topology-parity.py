import re
from pathlib import Path
from string import Template

ROOT = Path(__file__).resolve().parents[2]
ROLES = {"central", "workstation", "seoul", "osaka", "osaka2"}
CONSUMERS = (
    "scripts/deploy/ap-hosts/*.conf",
    "deploy/quadlet/*/*.container",
    "deploy/podman/*/*.container",
    "deploy/postgres/pg_hba.conf",
    "deploy/nginx/*.conf",
    "deploy/nginx/*.template",
    "scripts/systemd/*.nft",
)
FIREWALL = Template("""table inet admin_dashboard_ingress {
set postgres_sources {
type ipv4_addr
elements = { $postgres_sources }
}
chain input {
type filter hook input priority -20; policy accept;
iifname "lo" tcp dport 30192 accept
iifname "tailscale0" ip saddr $osaka2 tcp dport 30192 accept
tcp dport { 30191, 30192 } reject with tcp reset
iifname "lo" udp dport 30006 accept
iifname "tailscale0" ip saddr $seoul udp dport 30006 accept
udp dport 30006 reject
iifname "lo" tcp dport 5433 accept
iifname "tailscale0" ip saddr @postgres_sources tcp dport 5433 accept
tcp dport 5433 reject with tcp reset
}
chain forward {
type filter hook forward priority -20; policy accept;
ct status dnat ct original proto-dst 30006 udp dport 30006 iifname "tailscale0" ip saddr $seoul accept
ct status dnat ct original proto-dst 30006 udp dport 30006 reject
ct status dnat ct original proto-dst 5433 tcp dport 5432 iifname "tailscale0" ip saddr @postgres_sources accept
ct status dnat ct original proto-dst 5433 tcp dport 5432 reject with tcp reset
}
chain forward_preserve_postgres_source {
type filter hook forward priority 10; policy accept;
ct status dnat ct original proto-dst 5433 tcp dport 5432 iifname "tailscale0" ip saddr @postgres_sources meta mark set meta mark and 0xff00ffff
}
}""")


def require(ok: bool, label: str) -> None:
    if not ok:
        raise SystemExit(f"[FAIL] topology consumer parity mismatch: {label}")


def rows(path: Path) -> list[str]:
    return [line for line in path.read_text().splitlines() if line.strip() and not line.lstrip().startswith("#")]


def load_addresses() -> dict[str, str]:
    addresses = {}
    for line in rows(ROOT / "deploy/topology/hosts.conf"):
        role, _, value = line.partition("=")
        require(role in ROLES and role not in addresses, "owner role cardinality")
        require(bool(re.fullmatch(r"[0-9]{1,3}(?:\.[0-9]{1,3}){3}", value)), "owner address format")
        require(all(int(part) <= 255 for part in value.split(".")), "owner address range")
        addresses[role] = value
    require(addresses.keys() == ROLES, "owner key set")
    require(len(set(addresses.values())) == len(ROLES), "owner roles must have distinct addresses")
    return addresses


def governed(value: str, owners: set[str]) -> bool:
    if value in owners:
        return True
    if value == "100.100.100.100":
        return False
    parts = value.split(".")
    if len(parts) != 4 or not all(parts):
        return False
    a, b, c, d = map(int, parts)
    return a == 100 and 64 <= b <= 127 and c <= 255 and d <= 255


def check_consumers(addresses: dict[str, str]) -> dict[str, str]:
    owners = set(addresses.values())
    observed = {}
    contents = {}
    for pattern in CONSUMERS:
        for path in ROOT.glob(pattern):
            name = path.relative_to(ROOT).as_posix()
            text = "\n".join(re.sub(r"\s+#.*", "", line) for line in rows(path))
            contents[name] = text
            values = {token for token in re.findall(r"[0-9.]+", text) if governed(token, owners)}
            if values:
                observed[name] = values

    manifest = (ROOT / "deploy/topology/consumers.tsv").read_bytes()
    lines = manifest.decode().splitlines()
    require(manifest == "".join(line + "\n" for line in sorted(set(lines))).encode(),
            "consumer manifest must be sorted and duplicate-free")
    registered = set()
    for line in lines:
        name, _, roles = line.partition("\t")
        require(bool(name and roles) and not name.startswith("/") and ".." not in name, "consumer manifest row")
        allowed = set(roles.split(","))
        require(allowed <= ROLES, "consumer manifest role")
        registered.add(name)
        require(observed.get(name) == {addresses[role] for role in allowed}, "registered consumer role assignment")
    require(registered == observed.keys(), "literal consumer registration")
    return contents


def check_bindings(addresses: dict[str, str], contents: dict[str, str]) -> None:
    osaka = rows(ROOT / "scripts/deploy/ap-hosts/osaka.conf")
    for key in ("AP_SSH_HOST", "AP_SSH_HOST_KEY_ALIAS"):
        values = [line.partition("=")[2] for line in osaka if line.startswith(key + "=")]
        require(values == [addresses["osaka"]], key)

    collector = contents["deploy/podman/iris-seoul/hololive-collector-b.container"]
    require(collector.count(f"PublishPort={addresses['seoul']}:30096:30096/tcp") == 1, "seoul collector b metrics bind")
    ingress = contents["deploy/nginx/admin-dashboard-ingress.conf.template"]
    sources = [addresses["osaka2"], "127.0.0.1", "@BIND_IP@"]
    for source in sources:
        require(ingress.count(f"allow {source};") == 1, "central ingress source")
    require(sum(bool(re.match(r"\s*allow\s+", line)) for line in ingress.splitlines()) == len(sources),
            "central ingress allow directive set")
    postgres = ", ".join(sorted(addresses[role] for role in ("central", "workstation", "seoul", "osaka")))
    expected = FIREWALL.substitute(addresses, postgres_sources=postgres)
    actual = "\n".join(" ".join(line.split()) for line in rows(ROOT / "scripts/systemd/admin-dashboard-ingress.nft"))
    require(actual == expected, "central firewall full grammar and ordering")
    upstream = contents["deploy/nginx/holoshi-public-shortlink.conf"]
    require(upstream.count(f"server {addresses['central']}:30192;") == 1, "public shortlink upstream")


addresses = load_addresses()
check_bindings(addresses, check_consumers(addresses))
print("[PASS] non-secret topology owner and explicit consumers are exact")
