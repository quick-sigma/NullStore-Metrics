## Carga de ingesta (k6) — resultados

Script: `bench/ingest.js` (arrival-rate constante: 60 lotes/s × 10 eventos
= **600 eventos/s durante 90 s** contra `POST /v1/collect`). No corre en
`scripts/test.sh`; se ejecuta con el servicio levantado contra una base
rqlite de test (::4004, 512 MB) o la real, con `METRICS_RATE_LIMIT_PER_MINUTE`
alto para medir la base y no el limiter (en producción el default es
6000/min por IP).

### Corrida 2026-12-07 (servicio debug local + rqlite de test)

| Métrica | Resultado |
|---|---|
| Iteraciones (lotes) | 5 400 a 60,0/s exactos |
| Checks (`status 202`, `accepted == 10`) | **10 800/10 800 (100 %)** |
| Fallos HTTP | 0 (exit 0, thresholds OK) |
| Eventos en la base al final | **54 000** (sin pérdida) |
| Duración POST | avg 19 ms · p50 13,5 ms · **p95 37 ms** · max 473 ms |

Objetivo cumplido: 600 ev/s sostenidos sin pérdida, muy por debajo del
p95 de 500 ms del threshold.

### Primer intento (fallo útil, ya corregido)

El primer bench (VUs en loop sin think-time, rate-limit 600/min/IP y base
de test de 256 MB) murió a los ~11 s: el limiter cortaba cada VU a
10 req/s y el contenedor de test fue OOM-killed (137). Correcciones:
arrival-rate en vez de loop abierto, base de test a 512 MB (como la real)
y límite por IP configurable por entorno (`METRICS_RATE_LIMIT_PER_MINUTE`).

Esto también deja una lección de capacidad: el cuello al crecer será el
líder único de rqlite (escrituras), no el proceso Axum (el techo HTTP
medido en el backend del catálogo es de ~13 000 rps sin base).
