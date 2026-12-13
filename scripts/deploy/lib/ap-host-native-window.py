import json
import os
import re
import stat
import sys
import tempfile
import time
from pathlib import Path


def sync_dir(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def dropin(action, filename):
    target = Path(filename)
    directory = target.parent
    body = sys.stdin.buffer.read()
    if not body:
        sys.exit("empty permanent drop-in body")
    uid, gid = os.geteuid(), os.getegid()
    if action == "verify" or (action == "install" and os.path.lexists(target)):
        info = target.lstat()
        if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or
                (info.st_uid, info.st_gid) != (uid, gid) or stat.S_IMODE(info.st_mode) != 0o644):
            sys.exit(f"permanent drop-in metadata mismatch: {target}")
        matches = target.read_bytes() == body
        if action == "verify" and not matches:
            sys.exit(f"permanent drop-in content mismatch: {target}")
        if action == "install" and matches:
            return

    if action == "install":
        with tempfile.NamedTemporaryFile(dir=directory, prefix=".90-native-window-permanent.", delete=False) as tmp:
            try:
                tmp.write(body)
                tmp.flush()
                os.fchown(tmp.fileno(), uid, gid)
                os.fchmod(tmp.fileno(), 0o644)
                os.fsync(tmp.fileno())
                os.replace(tmp.name, target)
                sync_dir(directory)
            finally:
                if os.path.lexists(tmp.name):
                    os.unlink(tmp.name)
        return

    if action not in ("verify", "prune"):
        sys.exit(2)
    for entry in sorted(directory.iterdir()):
        if entry == target or not (entry.name.startswith("90-native-window-") and entry.name.endswith(".conf")):
            continue
        if action == "verify":
            sys.exit(f"unexpected window drop-in remains: {entry}")
        if not stat.S_ISLNK(entry.lstat().st_mode):
            sys.exit(f"unexpected non-symlink window drop-in: {entry}")
        if entry.read_bytes() != body:
            sys.exit(f"refusing to remove non-permanent window drop-in: {entry}")
        entry.unlink()
    if action == "prune":
        sync_dir(directory)


def identity(current, root, guard, family, action, expected_id, expected_rev):
    current, root, guard = map(Path, (current, root, guard))

    def owned(path, kind):
        s = path.lstat()
        writable = s.st_mode & stat.S_IWOTH or (s.st_mode & stat.S_IWGRP and s.st_gid != os.getegid())
        if not kind(s.st_mode) or s.st_uid != os.geteuid() or (not stat.S_ISLNK(s.st_mode) and writable):
            sys.exit(f'수용 경로의 소유권·형식 불일치: {path}')
        return s

    owned(root.parent, stat.S_ISDIR)
    owned(root, stat.S_ISDIR)
    owned(current, stat.S_ISLNK)
    release = current.resolve(strict=True)
    assert release.parent == root and re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9._-]{0,127}', release.name)
    assert Path(os.path.abspath(current.parent / os.readlink(current))) == release
    s = owned(release, stat.S_ISDIR)
    assert not expected_id or release.name == expected_id
    assert not os.path.lexists(release/'native-window')
    owned(release/'po-sandbox', stat.S_ISDIR)
    rev = release/'po-sandbox/revision'
    owned(rev, stat.S_ISREG)
    revision = rev.read_bytes().removesuffix(b'\n').decode('ascii')
    assert re.fullmatch('[0-9a-f]{40}', revision) and (not expected_rev or expected_rev == revision)
    marker = release/'accepted-window'

    def marker_bytes(w, record):
        return f'{w}\n{release.name}\n{revision}\n{s.st_dev}:{s.st_ino}:{record.st_ino}\n'.encode('ascii')

    if action == 'stage':
        assert family == 'W3' and expected_id and expected_rev and not os.path.lexists(marker)
        owned(guard, stat.S_ISDIR)
        with os.fdopen(os.open(guard/'accepted-window', os.O_WRONLY|os.O_CREAT|os.O_EXCL, 0o600), 'wb') as f:
            f.write(marker_bytes(family, os.fstat(f.fileno())))
            f.flush()
            os.fsync(f.fileno())
    else:
        assert action == 'apply' and family == 'W3'
        record = owned(marker, stat.S_ISREG)
        assert stat.S_IMODE(record.st_mode) == 0o600
        data = marker.read_bytes()
        assert data == marker_bytes(family, record), '현재 릴리스는 요청한 창에서 수용되지 않았습니다'
        print(' '.join(data.decode('ascii').splitlines()[1:]))


def process_endpoint(pid, port):
    entries = (Path('/proc') / pid / 'environ').read_bytes().split(b'\0')
    for key, expected in [(b'POSTGRES_HOST', b'100.100.1.8'), (b'POSTGRES_PORT', port.encode()),
                          (b'POSTGRES_USER', b'hololive_collector_a'), (b'POSTGRES_SSLMODE', b'verify-full')]:
        if [v.partition(b'=')[2] for v in entries if v.startswith(key+b'=')] != [expected]:
            sys.exit('collector 프로세스의 DB endpoint 불일치')
    if any(v.startswith(b'POSTGRES_SOCKET_PATH=') and v != b'POSTGRES_SOCKET_PATH=' for v in entries):
        sys.exit('collector 프로세스가 TCP endpoint를 사용하지 않음')


def accept(guard, dest, nonce, owner, release, step, current, permit, expires):
    guard, dest = Path(guard), Path(dest)
    assert Path(current).resolve(strict=True) == Path(release)
    assert not os.path.lexists(dest) and not guard.is_symlink()
    files = {'owner-pid','worker-pid','claim','release','step','terminal','accepted-window'}
    if step == 'accept':
        files.add('accepting')
        assert (guard/'accepting').is_dir()
    assert {p.name for p in guard.iterdir()} == files and all(not p.is_symlink() for p in guard.iterdir())
    for name, value in zip(('claim','owner-pid','release','step','terminal'), (nonce,owner,release,step,'0')):
        assert (guard/name).read_text() == value+'\n'
    os.link(guard/'accepted-window', Path(release)/'accepted-window')
    sync_dir(release)
    if not Path(permit).is_dir() or time.monotonic_ns()//1000 >= int(expires):
        sys.exit(75)
    os.rename(guard, dest)
    for path in (dest.parent, guard.parent):
        sync_dir(path)


def recover(guard, nonce, release):
    guard = Path(guard)
    assert guard.is_dir() and not guard.is_symlink(), 'recovery guard is missing'
    entries = list(guard.iterdir())
    assert {p.name for p in entries} == {'owner-pid', 'worker-pid', 'claim', 'release', 'step', 'terminal', 'outcome'}, \
        'recovery guard does not hold a finished outcome_unknown attempt'
    assert all(p.is_file() and not p.is_symlink() for p in entries)

    def value(name):
        return (guard / name).read_text()

    expected = [nonce + '\n', release + '\n', 'collector-restart\n', '0\n', 'outcome_unknown\n']
    assert [value(n) for n in ('claim', 'release', 'step', 'terminal', 'outcome')] == expected, \
        'recovery guard is not the failed window of the current release after collector restart'
    for name in ('owner-pid', 'worker-pid'):
        pid = value(name).strip()
        assert pid.isdecimal() and int(pid) > 0 and not os.path.exists('/proc/' + pid), f'{name} {pid} may still run'


def issuer_chain(boot, unit, first_job, first, current, lease):
    start, clean = "39f53479d3a045ac8e11786248231fbf", "7ad2d189f7e94e70a38c781354912448"
    jobs, ids = set(), set()
    state, last = "initial", None
    for line in sys.stdin:
        r = json.loads(line)
        assert r["_BOOT_ID"] == boot and r["_PID"] == "1" and r["UNIT"] == unit
        mid, inv, job = r.get("MESSAGE_ID"), r.get("INVOCATION_ID"), r.get("JOB_ID")
        if mid == start:
            assert r["JOB_TYPE"] == "start" and r["JOB_RESULT"] == "done"
            assert state in ("initial","clean") and re.fullmatch("[1-9][0-9]*", job) and job not in jobs
            assert re.fullmatch("[0-9a-f]{32}", inv) and int(inv,16) and inv not in ids
            if state == "initial":
                assert (job,inv) == (first_job,first)
            else:
                receipt = Path(lease) / inv
                s = receipt.lstat()
                assert (s.st_uid,s.st_gid) == (os.geteuid(),os.getegid()) and stat.S_ISREG(s.st_mode) and stat.S_IMODE(s.st_mode) == 0o600
                assert receipt.read_text() == f"{job} {last}\n"
            jobs.add(job)
            ids.add(inv)
            state, last = "live", inv
        elif mid == clean:
            assert state == "live" and inv == last
            state = "clean"
        elif mid == "98e322203f7a4ed290d09fe03c09fe15":
            assert r["EXIT_CODE"] == "exited" and r["EXIT_STATUS"] == "0"
        else:
            assert mid not in ("5eb03494b6584870a536b337290809b3","be02cf6855d2428ba40df7e9d022f03d","d9b373ed55a64feb8242e02dbe79a49c","de5b426a63be47a7b6ac3eaac82e2f6f") and not r.get("JOB_RESULT")
    assert last == current
    assert state == "live"


def conditions(permit, *paths):
    data = json.load(sys.stdin)
    rows = [row[:4] for row in data["data"]]
    assert data["type"] == "a(sbbsi)"
    assert all(["ConditionPathExists", False, True, path] in rows for path in paths)
    assert not permit or ["ConditionPathExists", False, False, permit] in rows


def exec_conditions(current, accepting, gate, unit, *drops):
    row = json.load(sys.stdin)
    tests = [["/usr/bin/test", ["/usr/bin/test", "!", "-e", path], ["privileged"]] for path in (current, accepting)]
    instance = unit.removesuffix(".service").replace("@", "-")
    command = f"/usr/bin/systemctl start --no-ask-password iris-vault-gate@{instance}.service || exit 255"
    start = ["/bin/sh", ["/bin/sh", "-c", command], ["privileged"]]
    expected = [r for path in drops for r in ([start] if path == gate else tests)]
    assert row["type"] == "a(sasasttttuii)" and [r[:3] for r in row["data"]] == expected


def rotation(window, permit, unit):
    rows = [json.loads(line) for line in sys.stdin]
    assert len(rows) == 2
    for row, action in zip(rows, ("consume", "grant")):
        argv = ["/usr/bin/bash", window + "/issuer-rotation.sh", action, permit, unit, window + "/blocked"]
        assert row["type"] == "a(sasasttttuii)" and len(row["data"]) == 1
        assert row["data"][0][:3] == [argv[0], argv, ["privileged"]]


def stop_receipt(invocation):
    record = json.load(sys.stdin)
    job = record["JOB_ID"]
    assert record["INVOCATION_ID"] == invocation and record["JOB_RESULT"] == "done"
    assert job.isdecimal() and int(job) > 0


def start_receipt(boot, job):
    record = json.load(sys.stdin)
    invocation, actual = record["INVOCATION_ID"], record["JOB_ID"]
    assert record["_BOOT_ID"] == boot and (not job or actual == job)
    assert re.fullmatch("[0-9a-f]{32}", invocation) and int(invocation, 16)
    assert re.fullmatch("[1-9][0-9]*", actual)
    print(boot, actual, invocation)


def socket_trip(invocation):
    record = json.loads(sys.stdin.readline())
    assert record["INVOCATION_ID"] == invocation and record["UNIT_RESULT"] == "trigger-limit-hit"


def stopped(invocation):
    assert json.load(sys.stdin)["_SYSTEMD_INVOCATION_ID"] == invocation


def lease_deadline(started):
    expires = int(started) + 900_000_000
    assert time.monotonic_ns() // 1000 < expires
    print(expires)


def issuer_starting(started):
    assert 0 <= time.monotonic_ns() // 1000 - int(started) < 90_000_000


commands = {
    "lease_deadline": lease_deadline,
    "issuer_starting": issuer_starting,
    "identity": identity,
    "accept": accept,
    "recover": recover,
    "dropin": dropin,
    "process_endpoint": process_endpoint,
    "issuer_chain": issuer_chain,
    "conditions": conditions,
    "exec_conditions": exec_conditions,
    "rotation": rotation,
    "stop_receipt": stop_receipt,
    "start_receipt": start_receipt,
    "socket_trip": socket_trip,
    "stopped": stopped,
}
commands[sys.argv[1]](*sys.argv[2:])
