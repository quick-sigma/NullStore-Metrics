#!/usr/bin/env bash
# Arranca la base de test de métricas, aplica el esquema y ejecuta la suite.
# - La base de test es efímera (tmpfs) en :4004 y se recrea si no existe.
# - Los tests comparten UNA base y se limpian entre casos: van serializados
#   (--test-threads=1), igual que el arnés del backend se recrea por caso.
# - El entorno explícito manda sobre .env: la suite JAMÁS toca :4003.
set -euo pipefail

cd "$(dirname "$0")/.."
./scripts/test-db.sh

export RQLITE_TEST_URL="${RQLITE_TEST_URL:-http://127.0.0.1:4004}"
export RQLITE_TEST_USER="${RQLITE_TEST_USER:-SQlite}"
export RQLITE_TEST_PASSWORD="${RQLITE_TEST_PASSWORD:-test}"
export RQLITE_URL="$RQLITE_TEST_URL"
export RQLITE_USER="$RQLITE_TEST_USER"
export RQLITE_PASSWORD="$RQLITE_TEST_PASSWORD"
export METRICS_ADMIN_TOKEN="${METRICS_ADMIN_TOKEN:-test-admin-token}"

./scripts/apply-metrics-schema.sh

# --no-fail-fast: la corrida completa reporta TODAS las suites, no solo la
# primera que falla (clave en la fase roja TDD para probar el rojo entero).
cargo test --no-fail-fast -- --test-threads=1 "$@"
