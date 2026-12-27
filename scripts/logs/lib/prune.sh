# shellcheck shell=bash

cmd_prune() {
  local log_root="${REPO_ROOT}/logs"
  local backfill_dir="${log_root}/backfill"
  local archive_dir="${log_root}/archive"
  local backfill_retention_days="${BACKFILL_RETENTION_DAYS:-7}"
  local archive_retention_days="${ARCHIVE_RETENTION_DAYS:-${LOG_MAX_AGE_DAYS:-30}}"

  if [[ -d "${backfill_dir}" ]]; then
    find "${backfill_dir}" -type f -name '*.log' -mtime +"${backfill_retention_days}" -delete >/dev/null 2>&1 || true
  fi
  if [[ -d "${archive_dir}" ]]; then
    find "${archive_dir}" -type f -name '*.gz' -mtime +"${archive_retention_days}" -delete >/dev/null 2>&1 || true
  fi

  echo "prune complete: backfill>${backfill_retention_days}d archive>${archive_retention_days}d"
}
