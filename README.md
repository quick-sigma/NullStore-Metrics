# NullStore Metrics

Servicio de métricas de la tienda: registra qué hace la gente —entra a la
landing, ve listados, clickea productos, abre fichas, agrega al carrito,
inicia checkout y compra— y lo convierte en agregados permanentes para un
dashboard.

Rust/Axum sobre **su propia instancia rqlite** (SQLite sobre HTTP) en Podman.
Es un servicio separado del backend del catálogo y de Usuarios, a propósito:
rqlite tiene un solo líder de escritura y el tracking no debe competir con
la tienda. La decisión completa está en
[`docs/adr/0001-metricas-como-servicio-propio.md`](docs/adr/0001-metricas-como-servicio-propio.md).

> **Estado: backend implementado (F1–F4 + dimensión de producto).**
> Ingesta, rollups, retención, identify y API de consulta están
> implementados contra la suite completa (**72/72 en verde**,
> `./scripts/test.sh`). El esquema está aplicado en
> `nullstore-rqlite-metrics` (:4003). Quedan la migración del backend
> (`product_metric`, F5), el despliegue de producción (F6), los eventos
> server-side de comercio y el dashboard (F7). Todavía no hay frontend:
> los endpoints ya están listos para cuando exista. Ver `docs/testing.md`.

## Arquitectura

```text
Frontend (futuro) ── POST /v1/collect ──┐
backend (carrito/compra, server-side) ─┤
                                        ▼
                          nullstore-metrics :3200  (este repo, Axum)
                                        │
                                        ▼
                          nullstore-rqlite-metrics :4003  (Podman, volumen propio)
                          eventos crudos 30 días + agregados permanentes
```

- El catálogo sigue en su rqlite (`127.0.0.1:4001`); auth en el mismo.
  Aquí **no** hay FK a `product` ni a `app_user`: se guardan los ids y una
  dimensión local de producto (`metric_product_dim`).
- Los eventos son append-only y son la fuente de verdad. Todos los
  contadores (`metric_daily_*`, `metric_product_total`) derivan de ellos
  y se pueden reconstruir reprocesando.

## Taxonomía de eventos

Alineada a GA4/PostHog. El frontend emite los de navegación; el backend de
comercio emite `add_to_cart`/`purchase` server-side (no se pueden perder).

| Evento | Cuándo | Campos clave |
|---|---|---|
| `page_view` | Entra a una página (landing incluida) | `page_type`, `path`, referrer, UTM |
| `view_item_list` | Ve un listado de productos | `list_id`, ids y posición |
| `select_item` | **Clickea un producto** de una lista | `product_id`, `list_id`, `position` |
| `view_item` | **Abre la ficha** del producto | `product_id`, `variant_id`, `price_clp` |
| `add_to_cart` | Agrega al carrito | `product_id`, `variant_id`, `qty`, `price_clp` |
| `remove_from_cart` | Quita del carrito | `product_id`, `qty` |
| `begin_checkout` | Inicia el checkout | valor del carrito |
| `purchase` | Compra completada | `order_id` (= `event_id`), items, `revenue_clp` |

Cada evento viaja con `event_id` UUID (idempotencia), `occurred_at`,
`session_id`, `anonymous_id`, `source` y `consent`.

## Endpoints

| Método | Ruta | Estado |
|---|---|---|
| GET | `/health` | ✅ implementado |
| GET | `/swagger-ui`, `/api-docs/openapi.json` | ✅ implementado |
| POST | `/v1/collect`, `/v1/collect/beacon` | ✅ F1 ingesta (validación, dedup, CORS, bots, consentimiento) |
| POST | `/v1/identify` | ✅ F4 vinculación server-side |
| GET | `/v1/overview`, `/v1/products/top`, `/v1/products/{id}/metrics`, `/v1/funnel`, `/v1/sources`, `/v1/realtime` | ✅ F3 consulta (admin) |
| POST | `/v1/admin/rollup`, `/v1/admin/retention`, `/v1/admin/delete-identity`, `/v1/admin/sync-products` | ✅ operaciones (background cada 60 s / retención horaria) |

## Datos

Esquema en [`migrations/001_metrics.sql`](migrations/001_metrics.sql):

- **Crudo (30 días):** `metric_event`, `metric_session`.
- **Agregados (permanentes):** `metric_daily_overview`,
  `metric_daily_product`, `metric_daily_source`, `metric_funnel_daily`,
  `metric_product_total`.
- **Identidad:** `metric_identity` (anónimo → usuario), `metric_site`.
- **Operación:** `metric_rollup_state`, `metric_rollup_lease`,
  `metric_product_dim`.

## Privacidad

- Tracking anónimo con consentimiento: sin `consent='granted'` no se guarda nada.
- Si hay sesión iniciada, el **servidor** resuelve el `user_id` (nunca lo
  envía el cliente) y se vincula vía `metric_identity`.
- Sin PII, sin IP cruda (solo `ip_hash` con sal), `props` acotado.
- Borrado por identidad (`--delete-identity`) en F4.

## Desarrollo

```bash
cp .env.example .env   # credenciales reales; .env está ignorado por git
cargo test             # solo unitarios + health (sin base)
cargo run              # http://0.0.0.0:3200 (+ Swagger UI)
```

O con Podman (rqlite-metrics propio en `:4003` + API en `:3200`):

```bash
podman compose up -d --build
```

Variables: `RQLITE_URL` (def. `http://127.0.0.1:4003`), `RQLITE_USER`,
`RQLITE_PASSWORD` o `RQLITE_PASSWORD_FILE`, `RQLITE_TIMEOUT_MS`,
`MAX_IN_FLIGHT` (def. 2000, resto `503`), `METRICS_ADMIN_TOKEN`
(sin token, la API de consulta responde `401`), `PORT` (def. 3200),
`BIND_ADDR`, `RUST_LOG`.

## Despliegue

Producción corre con Quadlet (rqlite-metrics propio en :4003, 2 réplicas
de la API detrás de HAProxy en :3200, secretos de Podman): procedimiento,
backup y restore ensayado en [deploy/README.md](deploy/README.md).

## Migración desde el backend

El catálogo tenía `product_metric` (contadores sin endpoint; valores del
benchmark). Se migra a este servicio en los pasos M1–M5 del issue de
migración: primero este servicio recibe y agrega todo, después el backend
deja de escribir la tabla, se valida y recién ahí se elimina. Hasta
entonces, `metric_product_total` es el reemplazo derivado de los eventos.

## Roadmap

| Fase | Entregable |
|---|---|
| F0 | ADR y plan (este repo, fase inicial) ✅ |
| F1 | rqlite-metrics + esquema + `POST /v1/collect` validado e idempotente |
| F2 | Sesionización, rollups con lease, retención 30 días |
| F3 | API de consulta (overview, top, funnel, sources, realtime) + OpenAPI |
| F4 | `identify` y vinculación `user_id`, borrado por identidad |
| F5 | Migración `product_metric` fuera del backend (M1–M5) |
| F6 | Despliegue Quadlet/HAProxy, backup, prueba de carga |
| F7 | Dashboard mínimo consumiendo `/v1/*` |

El detalle accionable vive en GitHub Issues de este repo.

## Tests

```bash
./scripts/test.sh   # rqlite de test efímero en :4004 + esquema + suite completa
```

La suite (contrato de ingesta, golden sets, identidad/privacidad,
retención, concurrencia y consultas) está en `tests/` y hoy está **en
rojo a propósito**: fija el contrato de F1–F4 antes de implementar el
backend. Plan, catálogo de casos borde y corrida de referencia en
[`docs/testing.md`](docs/testing.md) y
[`docs/test-red-report.md`](docs/test-red-report.md).
