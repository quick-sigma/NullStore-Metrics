#!/usr/bin/env bash
# Levanta la instancia rqlite de TEST de métricas (efímera, en tmpfs) en
# 127.0.0.1:4004. Nunca toca la real (4003) ni la del catálogo (4001).
set -euo pipefail

NAME="nullstore-rqlite-metrics-test"
IMAGE="${RQLITE_TEST_IMAGE:-localhost/nullstore-rqlite:latest}"
PORT="${RQLITE_TEST_PORT:-4004}"

if podman container exists "$NAME" 2>/dev/null; then
  podman start "$NAME" >/dev/null 2>&1 || true
else
  podman run -d --name "$NAME" \
    -p "127.0.0.1:${PORT}:4001" \
    -e RQLITE_USER=SQlite \
    -e RQLITE_PASSWORD=test \
    --tmpfs /rqlite/file:rw,size=256m \
    --memory 256m \
    --pids-limit 256 \
    --label io.nullstore.role=test-db \
    "$IMAGE" >/dev/null
fi

for _ in $(seq 1 60); do
  if curl -fsS -u SQlite:test -XPOST "http://127.0.0.1:${PORT}/db/query" \
      -H 'Content-Type: application/json' -d '[["SELECT 1"]]' >/dev/null; then
    echo "rqlite de test (métricas) listo en http://127.0.0.1:${PORT}"
    exit 0
  fi
  sleep 0.5
done

echo "rqlite de test de métricas no respondió en el puerto ${PORT}" >&2
exit 1
