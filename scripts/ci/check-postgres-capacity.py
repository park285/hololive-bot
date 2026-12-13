import re
import shlex
import sys
from pathlib import Path

unit_dir = Path(sys.argv[1])


def read_unit(unit: Path) -> dict:
    sections: dict[str | None, list[str]] = {}
    current = None
    pending = ""
    for raw in unit.read_text().splitlines():
        line = pending + raw.strip()
        if line.endswith("\\"):
            pending = line[:-1] + " "
            continue
        pending = ""
        if not line or line.startswith(("#", ";")):
            continue
        if line.startswith("[") and line.endswith("]"):
            current = line[1:-1]
            continue
        sections.setdefault(current, []).append(line)

    def assignments(section: str, key: str) -> list[str]:
        return [line.split("=", 1)[1] for line in sections.get(section, []) if line.split("=", 1)[0] == key]

    def env_pairs(section: str) -> dict[str, str]:
        pairs = {}
        for value in assignments(section, "Environment"):
            for item in shlex.split(value):
                name, _, val = item.partition("=")
                pairs[name] = val
        return pairs

    defaults = env_pairs("Service")
    environment = {}
    for name, value in env_pairs("Container").items():
        match = re.fullmatch(r"\$\{([A-Za-z_][A-Za-z0-9_]*)\}", value)
        if match and match.group(1) in defaults:
            value = f"${{{match.group(1)}:-{defaults[match.group(1)]}}}"
        environment[name] = value
    command = []
    for value in assignments("Container", "Exec"):
        command.extend(shlex.split(value))
    return {"command": command, "environment": environment}


services = {unit.stem: read_unit(unit) for unit in sorted(unit_dir.glob("*.container"))}
policy = [line.strip() for line in Path(sys.argv[2]).read_text().splitlines()]

role_limits = {
    role: int(limit)
    for line in policy if line.startswith("@role-limit|")
    for _, role, limit in [line.split("|")]
}
sql_limits = {
    role: int(limit)
    for role, limit in re.findall(
        r"^ALTER ROLE ([a-z_][a-z0-9_]*) CONNECTION LIMIT ([0-9]+);$",
        Path(sys.argv[3]).read_text(),
        re.MULTILINE,
    )
}
if sql_limits != role_limits:
    raise SystemExit("[pg-capacity] PostgreSQL role limits differ from the capacity policy")

def pinned(name: str) -> int:
    rows = [line.split("|", 1)[1] for line in policy if line.startswith(f"@{name}|")]
    if len(rows) != 1:
        raise SystemExit(f"[pg-capacity] policy must pin exactly one @{name}")
    return int(rows[0])


server_limit = pinned("server-limit")
superuser_reserved = pinned("superuser-reserved")
postgres_default_superuser_reserved = 3
command = [str(value) for value in services.get("holo-postgres", {}).get("command", [])]
matches = [re.fullmatch(r"max_connections=(\d+)", value) for value in command]
limits = [int(match.group(1)) for match in matches if match]
if limits != [server_limit]:
    raise SystemExit(f"[pg-capacity] holo-postgres max_connections={limits}, want [{server_limit}]")
matches = [re.fullmatch(r"superuser_reserved_connections=(\d+)", value) for value in command]
reserved = [int(match.group(1)) for match in matches if match] or [postgres_default_superuser_reserved]
if reserved != [superuser_reserved]:
    raise SystemExit(
        f"[pg-capacity] holo-postgres superuser_reserved_connections={reserved}, want [{superuser_reserved}]"
    )

for line in policy:
    if not line or line.startswith(("#", "@")):
        continue
    _owner, service_name, env_key, source_key, _instances, default_text, _role = line.split("|")
    if not service_name:
        continue
    service = services.get(service_name)
    if service is None:
        raise SystemExit(f"[pg-capacity] missing Quadlet unit: {service_name}")
    if not env_key:
        continue
    actual = service["environment"].get(env_key, "")
    match = re.fullmatch(r"\$\{([^}:]+):-([0-9]+)\}", actual)
    if not match or match.group(1) != source_key or int(match.group(2)) != int(default_text):
        raise SystemExit(
            f"[pg-capacity] {service_name}.{env_key}={actual!r}, "
            f"want ${{{source_key}:-{default_text}}}"
        )
print(f"[pg-capacity] Quadlet units match the policy pins and pool defaults: {unit_dir}")
