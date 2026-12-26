#!/usr/bin/env bash
# Run on a build worker with PostgreSQL utilities on PATH. Never use a
# developer's live database or an inherited network connection.
set -euo pipefail
umask 077
unset PGHOST PGPORT PGSERVICE PGDATABASE PGUSER PGPASSWORD PGOPTIONS PGHOSTADDR
sandbox=$(mktemp -d)
export PGHOST="$sandbox" PGUSER=postgres APP_TEST_POSTGRES_SOCKET="$sandbox"
function release_fixture() {
  if [[ -e "$sandbox/cluster/postmaster.pid" ]]; then
    pg_ctl -D "$sandbox/cluster" -m fast -w stop >/dev/null || return 1
  fi
  rm -r -- "$sandbox"
}
trap release_fixture EXIT
initdb -D "$sandbox/cluster" -U postgres --auth-host=reject --auth-local=trust --no-locale -E UTF8 >/dev/null
pg_ctl -D "$sandbox/cluster" -o "-c listen_addresses='' -k '$sandbox'" -l "$sandbox/log" -w start
createdb lease_test
# Exercise an older queue with an inactive, host-bound row across migration.
schema=crates/task-store/src/postgres/schema.sql
sed '/^-- A v1 task/,$d' "$schema" | psql -X -v ON_ERROR_STOP=1 -d lease_test
psql -X -v ON_ERROR_STOP=1 -d lease_test -c "INSERT INTO agent_queue.jobs(id,origin,payload,state) VALUES ('old','legacy','{}','waiting')"
pg_dump -Fc lease_test > "$sandbox/before"
cargo test --locked -p task-store --features postgres --test postgres | tee "$sandbox/test.log"
grep -q 'postgres_exclusion_takeover_receipts_and_placement ... ok' "$sandbox/test.log"
pg_dump -Fc lease_test > "$sandbox/after"
for version in before after; do
  createdb "restore_$version"
  pg_restore -e -d "restore_$version" "$sandbox/$version"
  test "$(psql -XAt -d "restore_$version" -c "SELECT count(*) FROM agent_queue.jobs WHERE id='old' AND NOT portable AND state='waiting'")" = 1
done
test "$(psql -XAt -d restore_before -c "SELECT version FROM agent_queue.schema_version")" = 1
test "$(psql -XAt -d restore_after -c "SELECT version FROM agent_queue.schema_version")" = 2
test "$(psql -XAt -d restore_after -c "SELECT count(*) FROM agent_queue.effects WHERE job='shared' AND phase='recorded' AND receipt_hash IS NOT NULL")" = 3
test "$(psql -XAt -d restore_after -c "SELECT state FROM agent_queue.jobs WHERE id='shared'")" = complete
echo "PG migration, isolated rollback and verified receipt restore OK"
