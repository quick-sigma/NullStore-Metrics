# Plan de tests · NullStore Metrics

Suite completa del backend de métricas, escrita **antes** de implementarlo
(TDD, fase roja): cada test fija una decisión del contrato y hoy falla
porque las rutas `/v1/*` aún no existen. Al implementar F1–F4 (issues
#2–#8) la suite debe pasar sin tocar los tests; si un test está mal, se
corrige el test *y* este documento en el mismo cambio, nunca en silencio.

> **Actualización: la suite está en verde (72/72)** con la implementación
> de F1–F4 + sync de productos. La corrida roja original queda como
> registro histórico en `docs/test-red-report.md` (con su adenda verde).
> Dos ajustes de contrato surgieron al implementar, ambos documentados:
> el rango de consultas es semiabierto `[from, to)` (un `to` en medianoche
> no incluye el día siguiente) y `GET /v1/collect` es 405 (la ruta existe
> para POST).

## Cómo correrla

```bash
./scripts/test.sh            # rqlite de test :4004 efímero + esquema + cargo test
./scripts/test.sh collect    # un solo binario (filtro por nombre de archivo)
```

- `scripts/test-db.sh` levanta `nullstore-rqlite-metrics-test` en tmpfs
  (:4004); jamás toca la base real (:4003) ni la del catálogo (:4001).
- `scripts/test.sh` exporta el entorno explícito (manda sobre `.env`),
  aplica `migrations/*.sql` al test y corre serializado
  (`--test-threads=1`): los casos comparten una base y se limpian entre sí
  (`tests/common/mod.rs`, con guarda: se niega a limpiar si no es :4004).
- `--no-fail-fast`: una corrida reporta *todas* las suites, no la primera
  que falla. Imprescindible para probar el rojo completo.

## Estructura

| Archivo | Tests | Qué fija |
|---|---:|---|
| `tests/collect_contract.rs` | 30 | Ingesta: lotes, beacon, consentimiento, duplicados, límites, CORS, bots, validación por evento |
| `tests/queries_contract.rs` | 9 | Auth admin y lectura: overview, top, serie por producto, funnel, fuentes, realtime, rangos |
| `tests/rollups_golden.rs` | 8 | Golden sets (`tests/golden/*.json`) + sesiones distintas vs eventos, idempotencia del rollup, impresiones/clics |
| `tests/identity_privacy.rs` | 7 | `/v1/identify` server-side, sin token 401/403, re-vínculo 409, borrado de identidad idempotente |
| `tests/retention.rs` | 4 | Purga a 30 días sin tocar agregados; un evento viejo sin procesar no se pierde |
| `tests/concurrency.rs` | 3 | Mismo `event_id` x20 en paralelo = 1 fila; 50 distintos = 50; identify en carrera = 1 ganador |
| `tests/health_contract.rs` | 2 | Fase inicial ya implementada (debe seguir verde) |
| unitarios en `src/` | 8 | Salud, límite in-flight (ya verdes) |

Total nuevo en rojo: **61 tests**. Detalle de la corrida:
`docs/test-red-report.md`.

## Contrato fijado por la suite

- **Ingesta** `POST /v1/collect` y `/v1/collect/beacon` (`text/plain`):
  lote ≤100 eventos / ≤256 KiB (413), respuesta `202
  `{accepted, duplicates, rejected}`. La invalidación es *por evento*
  (cuenta en `rejected`, no tumba el lote); el JSON malformado es 400 con
  el sobre común. `X-Site-Key` ausente → 401, desconocida → 403.
- **Consentimiento**: sin `consent: "granted"` no se almacena nada (cuenta
  como `rejected`). Ausente ≡ denegado.
- **Ventana temporal**: `occurred_at` entre `now-30d` y `now+10min`
  (tolerancia de skew). Lo tardío válido se agrega en *su* día; lo de
  hace 40 días se rechaza (ya caducó por retención).
- **Deduplicación doble**: `event_id UNIQUE` (reintentos, doble emisión,
  `sendBeacon` en unload repetido) y `purchase` por `props.order_id` con el
  índice único parcial de `migrations/002_purchase_dedup.sql` (mismo
  criterio que `transaction_id` en GA4).
- **Rollup/retención manuales**: `POST /v1/admin/rollup` y
  `POST /v1/admin/retention` (Bearer admin, 202). Son los mismos jobs que
  corren solos cada 1–5 min / cada hora; los endpoints existen para
  operación y para que los tests no duerman esperando al cron.
- **Identity server-side**: `POST /v1/identify` exige token de
  servicio/admin y recibe `{anonymous_id, user_id}` desde el backend (que
  ya validó la sesión de Usuarios). El navegador, con solo la site key,
  recibe 401/403. Un `user_id` colado en un evento de ingesta se ignora
  (nunca se persiste).
- **Consultas** (Bearer admin, 401 sin token): `overview` (KPIs del rango),
  `products/top?metric=views|clicks|add_to_cart|purchases` (desempate por
  `product_id`), `products/{id}/metrics` (404 si no existe), `funnel`
  (pasos landing → list_view → product_view → add_to_cart → checkout →
  purchase, sesiones distintas por paso), `sources` (UTM), `realtime`
  (últimos 30 min). Rango `from > to` o métrica desconocida → 422.
- **Día local**: los agregados se cortan por día `America/Santiago` aunque
  el evento venga en UTC (golden 05: 23:00 local de ayer ≠ 01:00 de hoy).

## Catálogo de casos borde investigados

Fuentes: documentación de eventos recomendados y deduplicación por
`transaction_id` de GA4, deduplicación pixel + Conversions API de Meta,
guías de tracking server-side (consentimiento y dedup con `event_id`
único), MDN (`sendBeacon` en unload) y especificación de ecommerce de
PostHog/Shopify (embudo por sesión).

| Riesgo | Comportamiento esperado | Test |
|---|---|---|
| Reintento del cliente / doble emisión cliente+servidor | `event_id` único: la copia cuenta como duplicada | collect dup mismo lote y posterior; concurrencia x20 |
| Compra reportada dos veces con ids distintos | `order_id` único por sitio (índice parcial 002) | `duplicate_purchase_order_id…`, golden 03 |
| `sendBeacon` disparado dos veces en unload (SPA) | Igual que arriba: dedup, no doble conteo | concurrencia + duplicados |
| Sin consentimiento o sin campo `consent` | No se almacena; cuenta `rejected` | `consent_denied/missing`, golden 03, identity |
| PII colada en `props` (email, claves de más) | Evento `rejected`, nada llega a disco | `props_with_pii_key…`, `props_with_too_many_keys…` |
| Reloj del cliente corrido (±) | Futuro >10 min `rejected`; +5 min aceptado; pasado ≤30 d aceptado en su día | skew/late/too_old, golden 03 |
| Bots/crawlers contando como visitantes | UA de bot → `rejected` | `bot_user_agent…` |
| SPA / doble render de `page_view` | Sesión distinta vs eventos: el funnel cuenta sesiones, el overview eventos | `funnel_counts_distinct_sessions…` |
| Anónimo que inicia sesión | Los agregados lo cuentan 1 vez como usuario (`metric_identity`), `identified_visitors` | golden 02, identity |
| Re-vincular un anónimo a otro usuario (cuenta compartida) | 409, gana el primero; en carrera, un solo ganador | identity relink, concurrencia identify |
| Usuario forja su `user_id` en el payload | Se ignora; solo `/v1/identify` server-side vincula | `user_id_in_payload…`, identity sin token |
| Día boundary Santiago / DST | Corte por día local, no UTC | golden 05 (día de ayer, ya cerrado) |
| Evento tardío para un día ya rolado | El rollup lo incluye en su día; reprocesar no duplica | late + `rollup_repeated_runs…` |
| Retención vs evento viejo sin procesar | Nunca se pierde: se procesa antes de purgar o se salta | `unprocessed_old_event_is_not_lost` |
| Retención toca agregados | Nunca: solo crudo (`metric_event`/`metric_session`) | `old_raw_event_purged…` |
| Borrado de identidad (derecho al olvido) | Crudo borrado y, al reprocesar, agregados en 0; idempotente | identity delete x2 + inexistente |
| Lote gigante / body bomba | 413 sin escribir nada | `batch_over_100…`, `body_over_256_kib…` |
| Origen CORS fuera de allowlist | Preflight responde sin `allow-origin` (el navegador bloquea) | `cors_disallowed…` |
| Campos nuevos del cliente | Tolerados (compat hacia adelante) | `unknown_top_level_fields…` |
| Empate en el ranking top | Desempate determinista por `product_id` | `top_products_ordering…` |
| Rango/métrica inválidos | 422 con sobre común | `invalid_range…`, `top_with_unknown_metric…` |

## Golden sets (`tests/golden/`)

JSON con `events` (timestamps plantilla: `{{now-2h}}`, `{{santiago-yesterday-midnight-1h}}`…),
`identify` opcional, y expectativas en subconjunto: `expected_overview`,
`expected_funnel`, `expected_sources`, `expected_products` y `day_checks`.
El corredor (`run_golden`) ingiere, identifica, rola y compara.

| Fixture | Cubre |
|---|---|
| 01 happy path | Landing → lista (3 productos) → clic → ficha → carrito → checkout → compra; impresiones y funnel completos |
| 02 sessions/user | 2 visitantes, 3 sesiones; uno se identifica y no se cuenta doble |
| 03 edge dedup | Duplicados por `event_id` y `order_id`, sin consentimiento, tardío, futuro, viejo |
| 04 attribution | UTM google/summer con compra vs instagram sin compra |
| 05 day boundary | Corte de día America/Santiago (día de ayer, ya cerrado) |

Las plantillas son relativas al momento de la corrida a propósito: un
fixture con fechas fijas caducaría solo (la ventana de aceptación es de
30 días) y el golden 05 fallaría por eventos “futuros” si corriera lejos
de la medianoche.

## De rojo a verde (mapa a issues)

| Issue | Suites que deben pasar |
|---|---|
| #2 esquema | (previo) la suite ya corre contra el esquema aplicado por `scripts/test.sh` |
| #3 ingesta | collect_contract (30) |
| #4 rollups + retención | rollups_golden (8), retention (4) |
| #6 identify/borrado | identity_privacy (7) |
| #7/#8 consulta + dimensión | queries_contract (9) |
| #11 tests/carga | concurrency (3) ya cuenta acá; k6 en `bench/ingest.js` (`./scripts/test.sh` no lo incluye) |

## Fuera de esta suite

- Carga sostenida (k6, `bench/ingest.js`, issue #11) y soak del rqlite real.
- El dashboard (#13) se prueba cuando exista frontend.
- La migración del backend (#9) se valida con su propia suite en
  `Backend-NullStore` (`product_metric` fuera de sus expectativas golden).
