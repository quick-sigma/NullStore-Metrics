# Despliegue de producción · NullStore Metrics

Topología (mismo patrón Podman/Quadlet que el catálogo):

```text
127.0.0.1:3200  nullstore-metrics-proxy (HAProxy, round-robin + health check)
                 ├── 127.0.0.1:3201  nullstore-metrics-3201 (1 vCPU / 512 MB)
                 └── 127.0.0.1:3202  nullstore-metrics-3202 (1 vCPU / 512 MB)
                          │
                          ▼
                 nullstore-rqlite-metrics :4003 (volumen rqlite-metrics-data)
```

El rqlite de métricas es una instancia **separada** de la del catálogo
(:4001): el tracking no compite por el líder Raft con la tienda.

## 1. Construir las imágenes

```bash
# rqlite (desde el repo hermano nullstore-database)
podman build -f ../Database/Dockerfile -t localhost/nullstore-rqlite:latest ../Database

# API de métricas (este repo)
podman build --format docker --target runtime -t localhost/nullstore-metrics:latest .
```

## 2. Secretos (nunca en el repo)

La contraseña de rqlite la genera el entrypoint en el primer arranque y
queda en el volumen (`/rqlite/file/.rqlite-password`, solo el usuario
sqlite). Se expone a las réplicas como secreto de Podman:

```bash
podman secret create nullstore-rqlite-metrics-password \
  <(podman exec nullstore-rqlite-metrics cat /rqlite/file/.rqlite-password)
openssl rand -hex 32 > /tmp/metrics-admin-token.txt
podman secret create nullstore-metrics-admin-token /tmp/metrics-admin-token.txt
# Si ya existen, bórralos antes (podman secret rm <nombre>) y créalos de nuevo.
```

## 3. Instalar las unidades Quadlet

```bash
mkdir -p ~/.config/containers/systemd
cp deploy/quadlet/*.container deploy/quadlet/*.volume ~/.config/containers/systemd/
# Ajusta la ruta absoluta del cfg de HAProxy si el repo vive en otra ruta:
# deploy/quadlet/nullstore-metrics-proxy.container (clave Volume=)
systemctl --user daemon-reload
systemctl --user enable --now rqlite-metrics-data-volume.service \
  nullstore-rqlite-metrics.service \
  nullstore-metrics-3201.service nullstore-metrics-3202.service \
  nullstore-metrics-proxy.service
```

Verificar:

```bash
curl -s http://127.0.0.1:3200/health     # vía proxy
systemctl --user status nullstore-metrics-proxy nullstore-metrics-3201
```

Failover: detener una réplica (`systemctl --user stop nullstore-metrics-3202`)
no debe tumbar el servicio; HAProxy reintenta en la otra (health check
cada 5 s, fall 3).

## 4. Migraciones

El esquema vive en `migrations/*.sql` y el script omite lo ya aplicado
(versión en `schema_migration`):

```bash
podman exec nullstore-rqlite-metrics cat /rqlite/file/.rqlite-password > /tmp/pass.txt
chmod 600 /tmp/pass.txt
RQLITE_URL=http://127.0.0.1:4003 RQLITE_PASSWORD_FILE=/tmp/pass.txt ./scripts/apply-metrics-schema.sh
```

## 5. Backup

HTTP (consistente, en caliente):

```bash
PASS=$(podman exec nullstore-rqlite-metrics cat /rqlite/file/.rqlite-password)
curl -s -u "SQlite:$PASS" http://127.0.0.1:4003/db/backup -o backup-$(date +%F).sqlite
```

Volumen completo (incluye el WAL de Raft; preferir con la unidad detenida):

```bash
systemctl --user stop nullstore-rqlite-metrics.service
podman run --rm --entrypoint=/bin/sh -v rqlite-metrics-data:/data:ro \
  localhost/nullstore-rqlite:latest -c 'tar czf - -C /data .' > backup-volumen.tar.gz
systemctl --user start nullstore-rqlite-metrics.service
```

## 6. Restore (ensayado)

Método verificado en esta máquina: backup HTTP (`/db/backup`) → dump SQL →
`POST /db/load` en una instancia fresca, comparando conteos (schema_migration,
metric_event, metric_site) antes de borrar la temporal.

```bash
podman volume create rqlite-metrics-restore-test
podman run -d --name nullstore-rqlite-restore-test -p "127.0.0.1:4005:4001"   -e RQLITE_USER=SQlite -e RQLITE_PASSWORD=test-restore   -v rqlite-metrics-restore-test:/rqlite/file localhost/nullstore-rqlite:latest
python3 - <<'PYEOF'
import base64, sqlite3, urllib.request
src = sqlite3.connect("backup-2026-12-07.sqlite")
dump = chr(10).join(src.iterdump())
req = urllib.request.Request(
    "http://127.0.0.1:4005/db/load", data=dump.encode(), method="POST",
    headers={"Content-Type": "text/plain",
             "Authorization": "Basic " + base64.b64encode(b"SQlite:test-restore").decode()})
print(urllib.request.urlopen(req).status)
PYEOF
# Verificar conteos contra el origen y limpiar la temporal:
podman rm -f nullstore-rqlite-restore-test
podman volume rm rqlite-metrics-restore-test
```

Alternativa de volumen completo: parar la unidad, `tar` del volumen
(`rqlite-metrics-data`) y al restaurar desempacar con
`chown -R 10001:10001 /data` antes de arrancar. **Ojo en esta máquina:**
el storage va sobre fuseblk/NTFS (permisos emulados 777) y el restore de
snapshot de Raft puede fallar con `chmod ... operation not permitted` al
crear su archivo temporal; en ese caso manda el método HTTP de arriba, o
un volumen sobre ext4.

## Notas

- `compose.yaml` de la raíz de este repo es solo para **desarrollo local**
  (password por entorno): en producción manda Quadlet + secretos.
- Logs: `journalctl --user -u nullstore-metrics-3201 -f` (y el proxy).
- El token admin vive solo como secreto; `METRICS_ADMIN_TOKEN_FILE` lo lee
  de `/run/secrets/nullstore-metrics-admin-token` en cada réplica.
