#!/usr/bin/env python3
import json
import os
import re
import select
import subprocess
import sys
import time
from pathlib import Path


GATE = Path(__file__).resolve().parents[3] / 'hololive/hololive-api/src/db_migrate/queries/bootstrap_writer_admission.sql'
SERVER = ('podman', 'exec', '-i', 'holo-postgres', 'env', '-u', 'PGSERVICE', '-u', 'PGSERVICEFILE', '-u', 'PGHOSTADDR',
          'PGCONNECT_TIMEOUT=5', 'PGSSLMODE=disable')
PSQL = (*SERVER, 'PGOPTIONS=-c default_transaction_read_only=on -c statement_timeout=30s -c lock_timeout=3s '
        '-c idle_in_transaction_session_timeout=18min')
CLIENT = ('psql', '-XqAtw', '-v', 'ON_ERROR_STOP=1', '-h', '/var/run/postgresql', '-p', '5432', '-U', 'postgres_admin', '-d', 'hololive')
SETTINGS = """current_database()='hololive' AND current_user='postgres_admin' AND session_user=current_user
AND inet_server_addr() IS NULL AND current_setting('default_transaction_read_only')='on'
AND current_setting('transaction_read_only')='on' AND current_setting('statement_timeout')='30s'
AND current_setting('lock_timeout')='3s'"""


def confirm(session, sql):
    session.stdin.write(sql + '\n')
    session.stdin.flush()
    if not select.select([session.stdout], [], [], 38)[0] or session.stdout.readline() != 't\n':
        raise ValueError('관리 소켓의 동일 세션 차단을 확인하지 못함')


WRITERS = """ARRAY['hololive_runtime','hololive_alarm_worker','hololive_collector_a',
                  'hololive_collector_b','hololive_collector_c','hololive_collector_d']::name[]"""


GATE_INSTALLED = """EXISTS (
 SELECT FROM pg_catalog.pg_event_trigger e JOIN pg_catalog.pg_proc p ON p.oid = e.evtfoid
 WHERE e.evtname = 'hololive_writer_admission' AND e.evtevent = 'login' AND e.evtenabled = 'A'
   AND p.oid = pg_catalog.to_regprocedure('hololive_writer_admission.reject_during_writer_drain()') AND p.prosecdef)"""


def verify_writers_closed(gate=GATE_INSTALLED):
    sql = f"""BEGIN READ ONLY;
SELECT ({SETTINGS}) AND {gate}
AND NOT EXISTS (
 SELECT FROM pg_catalog.pg_stat_activity a
 WHERE a.usename = ANY({WRITERS}) AND a.backend_type = 'client backend');
ROLLBACK;
"""
    probe = subprocess.run((*PSQL, 'PGAPPNAME=hololive-writers-check', *CLIENT), input=sql,
                           capture_output=True, text=True, timeout=38, check=True)
    if probe.stdout != 't\n':
        raise ValueError('업무 역할의 신규 로그인 차단 또는 기존 연결 0건을 확인하지 못함')


def install_writer_admission():
    subprocess.run((*SERVER, 'PGOPTIONS=-c statement_timeout=30s -c lock_timeout=3s', 'PGAPPNAME=hololive-writers-gate', *CLIENT),
                   input=GATE.read_text(encoding='utf-8'), capture_output=True, text=True, timeout=38, check=True)


MIGRATOR = 'hololive-db-migrate.service'
STARTING = '7d4958e842da4a758f6c1cdc7b36dcc5'
STARTED = '39f53479d3a045ac8e11786248231fbf'


def idle_migrator():
    state = subprocess.run(('systemctl', 'show', MIGRATOR, '--all', '--property=Type,ActiveState,Job,InvocationID'),
                           check=True, capture_output=True, text=True, timeout=10)
    fields = dict(line.split('=', 1) for line in state.stdout.splitlines())
    if (fields.get('Type') != 'oneshot' or fields.get('ActiveState') not in ('inactive', 'failed')
            or fields.get('Job') != '' or 'InvocationID' not in fields):
        raise ValueError('기존 migrator의 작업 종료 미확인')
    return fields['InvocationID']


def start_migration():
    previous = idle_migrator()
    seconds, micros = divmod(time.time_ns() // 1000, 1_000_000)
    client = subprocess.run(
        ('systemctl', '--job-mode=fail', '--show-transaction', 'start', MIGRATOR),
        env=dict(os.environ, LC_ALL='C', SYSTEMD_LOG_COLOR='0', SYSTEMD_LOG_LEVEL='info', SYSTEMD_LOG_TARGET='console'),
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, check=True, timeout=1020,
    )
    jobs = re.findall(r'^Enqueued anchor job ([1-9][0-9]*) hololive-db-migrate\.service/start\.$',
                      client.stdout, re.MULTILINE)
    if len(jobs) != 1:
        raise ValueError('migrator 시작 작업 ID 미확인')
    return jobs[0], f'@{seconds}.{micros:06d}', previous


def verify_migration(job, since, previous):
    subprocess.run(('journalctl', '--sync'), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                   check=True, timeout=10)
    result = subprocess.run(
        ('journalctl', '--boot', '--quiet', '--no-pager', '-o', 'json',
         '--output-fields=INVOCATION_ID,MESSAGE_ID,JOB_RESULT', '--since=' + since,
         '_PID=1', 'UNIT=' + MIGRATOR, 'JOB_ID=' + job, 'JOB_TYPE=start',
         'MESSAGE_ID=' + STARTING, 'MESSAGE_ID=' + STARTED),
        capture_output=True, text=True, check=True, timeout=10,
    )
    events = [json.loads(line) for line in result.stdout.splitlines()]
    if len(events) != 2 or not all(isinstance(event, dict) for event in events):
        raise ValueError('이번 migrator 작업의 시작·완료 기록 미확인')
    start, done = events
    invocation = done.get('INVOCATION_ID')
    if (start.get('MESSAGE_ID') != STARTING or done.get('MESSAGE_ID') != STARTED or done.get('JOB_RESULT') != 'done'
            or not isinstance(invocation, str) or not re.fullmatch('[0-9a-f]{32}', invocation)
            or invocation in (previous, '0' * 32) or start.get('INVOCATION_ID') != invocation):
        raise ValueError('새 migrator 실행의 성공 미확인')


def main():
    install_writer_admission()
    with subprocess.Popen((*PSQL, 'PGAPPNAME=hololive-writers-draining', *CLIENT), stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, bufsize=1) as session:
        try:
            confirm(session, f"BEGIN READ ONLY; SELECT CASE WHEN {SETTINGS} THEN pg_try_advisory_xact_lock(0x484f4c4f,6432) ELSE false END;")
            verify_writers_closed()
            confirm(session, "SELECT set_config('application_name','hololive-writers-drained',false)='hololive-writers-drained';")
            request = start_migration()
        finally:
            session.stdin.close()
            try:
                session.wait(timeout=8)
            except subprocess.TimeoutExpired:
                session.kill()
                session.wait()
                raise ValueError('관리 세션 종료 미확정') from None
    if session.returncode:
        raise ValueError('업무 창 관리 세션이 비정상 종료됨')
    verify_migration(*request)


if __name__ == '__main__':
    try:
        if sys.argv[1:] == ['--precheck']:
            idle_migrator()
            verify_writers_closed(gate='true')
        elif sys.argv[1:] == ['--single']:
            verify_migration(*start_migration())
        elif sys.argv[1:]:
            raise ValueError('사용법: writer-drain-guard.py [--precheck|--single]')
        else:
            main()
    except (ValueError, OSError, subprocess.SubprocessError) as exc:
        reason = str(exc) if isinstance(exc, ValueError) else type(exc).__name__
        print(f'[writer-drain] {reason}; 기존 hold를 보존하십시오', file=sys.stderr)
        sys.exit(1)
