#!/usr/bin/env bash
# Aplica migrations/*.sql (ordenadas) a RQLITE_URL en una sola transacción.
# No destructivo: todas las sentencias son CREATE ... IF NOT EXISTS /
# INSERT OR IGNORE, así que reaplicar es seguro e idempotente.
#   ./scripts/apply-metrics-schema.sh          (aplica lo que falte)
# Respeta el entorno ya exportado por encima de .env (p. ej. scripts/test.sh
# fuerza la base de test: un .env local nunca debe redirigirla a producción).
set -euo pipefail

cd "$(dirname "$0")/.."

# Guarda el entorno explícito (si viene exportado) antes de cargar .env.
_PRE_URL="${RQLITE_URL:-}"
_PRE_USER="${RQLITE_USER:-}"
_PRE_PASS="${RQLITE_PASSWORD:-}"
_PRE_PASS_FILE="${RQLITE_PASSWORD_FILE:-}"
if [ -f .env ]; then
  set -a
  # shellcheck disable=SC1091
  . ./.env
  set +a
fi
[ -n "$_PRE_URL" ] && RQLITE_URL="$_PRE_URL"
[ -n "$_PRE_USER" ] && RQLITE_USER="$_PRE_USER"
[ -n "$_PRE_PASS" ] && RQLITE_PASSWORD="$_PRE_PASS"
[ -n "$_PRE_PASS_FILE" ] && RQLITE_PASSWORD_FILE="$_PRE_PASS_FILE"
export RQLITE_URL RQLITE_USER RQLITE_PASSWORD RQLITE_PASSWORD_FILE

# Sin -verify: a veces la base de test apunta a un puerto efímero y el .env
# local (producción 4003) no debe filtrarse; el entorno explícito manda.
python3 - "$PWD"/migrations/*.sql <<'PY'
import base64, json, os, sys, urllib.request

url = os.environ.get("RQLITE_URL", "http://127.0.0.1:4003")
user = os.environ.get("RQLITE_USER", "SQlite")
password = os.environ.get("RQLITE_PASSWORD", "")
if not password and os.environ.get("RQLITE_PASSWORD_FILE"):
    password = open(os.environ["RQLITE_PASSWORD_FILE"], encoding="utf-8").read().strip()
if not password:
    raise SystemExit("falta RQLITE_PASSWORD o RQLITE_PASSWORD_FILE (revisa .env)")

def post(path, payload):
    body = json.dumps(payload).encode()
    request = urllib.request.Request(
        url.rstrip("/") + path,
        data=body,
        headers={
            "Content-Type": "application/json",
            "Authorization": "Basic " + base64.b64encode(f"{user}:{password}".encode()).decode(),
        },
    )
    with urllib.request.urlopen(request) as response:
        return json.load(response)

# Migraciones ya aplicadas (por el prefijo numérico del archivo): se omiten.
# Así una migración con ALTER TABLE es segura de reaplicar por script.
applied = set()
try:
    probe = post("/db/query", [["SELECT version FROM schema_migration"]])
    for row in probe.get("results", [{}])[0].get("values", []):
        applied.add(int(row[0]))
except Exception:
    applied = set()

pending = []
for path in sys.argv[1:]:
    version = int(os.path.basename(path).split("_", 1)[0])
    if version in applied:
        print(f"omitida {os.path.basename(path)} (ya aplicada)")
    else:
        pending.append(path)

if not pending:
    print(f"sin migraciones pendientes en {url} (aplicadas: {sorted(applied)})")
    raise SystemExit(0)

statements = []
for path in pending:
    sql = open(path, encoding="utf-8").read()
    clean = "\n".join(line.split("--", 1)[0] for line in sql.splitlines())
    statements.extend(part.strip() for part in clean.split(";") if part.strip())

payload = post("/db/execute?transaction", [[statement] for statement in statements])
errors = [item["error"] for item in payload.get("results", []) if "error" in item]
if errors:
    raise SystemExit("rqlite rechazó la migración: " + "; ".join(errors))
if "error" in payload:
    raise SystemExit("rqlite rechazó la migración: " + str(payload["error"]))
print(f"aplicadas {len(statements)} sentencias de {[os.path.basename(p) for p in pending]} en {url}")
PY
