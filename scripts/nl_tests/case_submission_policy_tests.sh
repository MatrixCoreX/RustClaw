#!/usr/bin/env bash
# Offline request capture. Nothing in this test may reach a server.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
USER_KEY=fixture
source scripts/lib.sh

curl() {
  local mode_count=0 auth_count=0 arg
  for arg in "$@"; do
    case "$arg" in
      'X-Agent-Key: fixture') auth_count=$((auth_count+1)) ;;
      'X-Agent-Execution-Mode: safe') mode_count=$((mode_count+1)) ;;
      'X-Agent-Execution-Mode:'*) return 1 ;;
    esac
  done
  [[ "$auth_count" == 1 && "$mode_count" == "$expected" ]]
}

check_submission_modes() {
  local expected="$1" tags="$2"
  submit_task 'dry_run' "$tags"
  submit_client_like_task 'dry_run' '' '' 'fixture' 'fixture' ui "$tags"
}

check_submission_modes 1 'dry_run'
check_submission_modes 1 'group:test; dry_run,no_external_side_effect'
check_submission_modes 1 'covers:read,DRY_RUN ;requires_tool_call=true'
check_submission_modes 0 ''
check_submission_modes 0 'not_dry_run,dry_run=false,mode:yolo'
check_submission_modes 0 'covers:dry_run_extra'
expected=0
submit_task 'dry_run'
submit_client_like_task 'dry_run'
echo 'CASE_SUBMISSION_POLICY ok'
