#!/usr/bin/env bash
set -euo pipefail

backend=${1:-}
mode=${2:-store}
layout=${3:-weekly}
case "$backend:$mode:$layout" in
    sqlite:store:weekly) exec cargo test --locked -p fastllm-store --lib ;;
    postgres:store:weekly|mysql:store:weekly|pgbouncer:store:weekly) ;;
    postgres:request-log-cutover:weekly|mysql:request-log-cutover:weekly|pgbouncer:request-log-cutover:weekly) ;;
    postgres:request-log-cutover:single|mysql:request-log-cutover:single|pgbouncer:request-log-cutover:single) ;;
    postgres:request-log-cutover:clickhouse|mysql:request-log-cutover:clickhouse) ;;
    *) echo "Usage: $0 {sqlite|postgres|mysql|pgbouncer} [request-log-cutover [weekly|single|clickhouse]]" >&2; exit 2 ;;
esac

network="fastllm-store-$$-$RANDOM"
containers=()
log_database=
cleanup() {
    if [[ -n $log_database ]]; then
        docker unpause "$log_database" >/dev/null 2>&1 || true
    fi
    if (( ${#containers[@]} )); then
        docker rm -f "${containers[@]}" >/dev/null 2>&1 || true
    fi
    docker network rm "$network" >/dev/null 2>&1 || true
}
docker network create "$network" >/dev/null
trap cleanup EXIT

password=fastllm-test
database="$network-db"
wait_for() {
    local service=$1
    shift
    for ((attempt = 0; attempt < 60; attempt++)); do
        if "$@" >/dev/null 2>&1; then
            return 0
        fi
        sleep 1
    done
    echo "Database service did not become ready: $backend" >&2
    docker logs "$service" >&2
    return 1
}

start_mysql() {
    local service=$1
    docker run -d --rm --name "$service" --network "$network" --label "fastllm.test=$mode" \
        -p 127.0.0.1::3306 -e MYSQL_ROOT_PASSWORD="$password" -e MYSQL_ROOT_HOST=% mysql:8.0 >/dev/null
    containers+=("$service")
    wait_for "$service" docker exec -e MYSQL_PWD="$password" "$service" mysql -h 127.0.0.1 -uroot -e 'SELECT 1'
}

start_postgres() {
    local service=$1
    docker run -d --rm --name "$service" --network "$network" --label "fastllm.test=$mode" \
        -p 127.0.0.1::5432 -e POSTGRES_PASSWORD="$password" \
        -e POSTGRES_HOST_AUTH_METHOD=md5 postgres:17-alpine >/dev/null
    containers+=("$service")
    wait_for "$service" docker exec "$service" pg_isready -h 127.0.0.1 -U postgres
}

start_transaction_pool() {
    local service=$1
    local pool=$2
    # PgBouncer authenticates to this disposable PostgreSQL instance with MD5.
    docker exec "$service" psql -v ON_ERROR_STOP=1 -U postgres -c \
        "SET password_encryption='md5'; ALTER ROLE postgres PASSWORD '$password';" >/dev/null
    docker run -d --rm --name "$pool" --network "$network" \
        -p 127.0.0.1::5432 -e DB_HOST="$service" -e DB_USER=postgres -e DB_PASSWORD="$password" \
        -e 'DB_NAME=*' -e POOL_MODE=transaction -e DEFAULT_POOL_SIZE=2 \
        -e MAX_PREPARED_STATEMENTS=100 -e IGNORE_STARTUP_PARAMETERS=extra_float_digits \
        edoburu/pgbouncer@sha256:4c1ca296ef525f108f5d3552cc337c0c09587cf8dae7f0067fd93349e47dc1cd >/dev/null
    containers+=("$pool")
    wait_for "$pool" docker exec "$service" pg_isready -h "$pool" -U postgres
}

if [[ $backend == mysql ]]; then
    start_mysql "$database"
    direct="mysql://root:$password@$(docker port "$database" 3306/tcp)"
else
    start_postgres "$database"
    direct="postgres://postgres:$password@$(docker port "$database" 5432/tcp)"
    if [[ $backend == pgbouncer ]]; then
        pool="$network-pool"
        start_transaction_pool "$database" "$pool"
        runtime="postgres://postgres:$password@$(docker port "$pool" 5432/tcp)"
    fi
fi

select_database() {
    local name=$1
    if [[ $backend == mysql ]]; then
        docker exec -e MYSQL_PWD="$password" "$database" mysql -uroot -e "CREATE DATABASE $name"
        export FASTLLM_TEST_MYSQL_URL="$direct/$name"
    else
        docker exec "$database" createdb -U postgres "$name"
        if [[ $backend == pgbouncer ]]; then
            export FASTLLM_TEST_PGBOUNCER_MIGRATION_URL="$direct/$name"
            export FASTLLM_TEST_PGBOUNCER_URL="$runtime/$name"
        else
            export FASTLLM_TEST_POSTGRES_URL="$direct/$name"
        fi
    fi
}

if [[ $mode == request-log-cutover ]]; then
    select_database request_log_business
    log_database="$network-log-db"
    if [[ $layout == clickhouse ]]; then
        docker run -d --rm --name "$log_database" --network "$network" --label "fastllm.test=$mode" \
            -p 127.0.0.1::8123 -e CLICKHOUSE_DB=request_log_target -e CLICKHOUSE_USER=fastllm \
            -e CLICKHOUSE_PASSWORD="$password" clickhouse/clickhouse-server:25.8 >/dev/null
        containers+=("$log_database")
        wait_for "$log_database" docker exec "$log_database" clickhouse-client \
            --user fastllm --password "$password" --database request_log_target --query 'SELECT 1'
        target_direct="clickhouse://fastllm:$password@$(docker port "$log_database" 8123/tcp)"
        layout=weekly
    elif [[ $backend == mysql ]]; then
        start_mysql "$log_database"
        docker exec -e MYSQL_PWD="$password" "$log_database" mysql -uroot -e 'CREATE DATABASE request_log_target'
        target_direct="mysql://root:$password@$(docker port "$log_database" 3306/tcp)"
    else
        start_postgres "$log_database"
        docker exec "$log_database" createdb -U postgres request_log_target
        target_direct="postgres://postgres:$password@$(docker port "$log_database" 5432/tcp)"
        if [[ $backend == pgbouncer ]]; then
            log_pool="$network-log-pool"
            start_transaction_pool "$log_database" "$log_pool"
            target_runtime="postgres://postgres:$password@$(docker port "$log_pool" 5432/tcp)"
        fi
    fi
    FASTLLM_TEST_CUTOVER_SOURCE_DIRECT="$direct/request_log_business" \
    FASTLLM_TEST_CUTOVER_SOURCE_RUNTIME="${runtime:-$direct}/request_log_business" \
    FASTLLM_TEST_CUTOVER_TARGET_DIRECT="$target_direct/request_log_target" \
    FASTLLM_TEST_CUTOVER_TARGET_RUNTIME="${target_runtime:-$target_direct}/request_log_target" \
    FASTLLM_TEST_CUTOVER_LOG_CONTAINER="$log_database" \
    FASTLLM_TEST_CUTOVER_LAYOUT="$layout" \
        cargo test --locked -p fastllm --test network_serve \
        request_log_cutover::rehearse_request_log_cutover -- --ignored --exact
    exit
fi

status=0
select_database store_checks
skip=()
if [[ $backend == postgres ]]; then
    skip+=(--skip pgbouncer)
fi
cargo test --locked -p fastllm-store --lib "$backend" \
    -- --ignored --test-threads=1 --skip native_storage_tests "${skip[@]}" || status=1

# A failed scenario may leave rows behind, so each starts with its own database.
for scenario in routing_and_access billing logs_and_retention; do
    select_database "store_$scenario"
    cargo test --locked -p fastllm-store --lib "network::native_storage_tests::$backend::$scenario" \
        -- --ignored --exact || status=1
done
exit "$status"
