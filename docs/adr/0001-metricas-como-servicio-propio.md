# ADR 0001 · Métricas como servicio propio sobre rqlite dedicado

- Estado: aceptado (2026-12-07)
- Alcance: toda la analítica de la tienda (landing, listas, clics, fichas, carrito, checkout, compra)

## Contexto

El backend del catálogo (`Backend-NullStore`) ya tenía una tabla
`product_metric` con contadores (`views`, `add_to_cart`, `purchases`,
`rating_*`), pero:

- Ningún endpoint los incrementaba ni los exponía. `ProductView` no los incluye.
- Los valores en la base eran sintéticos del benchmark (9 990 000 views),
  no tráfico real.
- `cart_event` y `purchase` existían en el esquema pero el backend no los usaba.
- No había tracking de landing, clics en productos, sesiones ni funnel.

Se necesita registrar, como mínimo: cuando un usuario entra a la landing,
cuando ve un listado, qué productos clickea, qué fichas ve, qué agrega al
carrito y qué compra — también para visitantes anónimos.

## Decisiones

1. **Servicio propio `nullstore-metrics`** (Rust/Axum, puerto 3200), en este
   repo, con el mismo stack y estilo del backend y de Usuarios.
2. **Instancia rqlite dedicada en Podman** (`nullstore-rqlite-metrics`,
   `127.0.0.1:4003`, volumen propio), separada de la del catálogo (4001).
   rqlite tiene un solo líder de escritura: los eventos de tracking no deben
   competir con catálogo, carrito ni compras, y viceversa.
3. **Eventos crudos append-only como fuente de verdad.** Todo contador es
   derivado y reconstruible reprocesando eventos (`metric_rollup_state`
   guarda el cursor; reprocesar un día es idempotente).
4. **Retención: 30 días de crudo, agregados permanentes.** `metric_event` y
   `metric_session` caducan a los 30 días; `metric_daily_*` y
   `metric_product_total` no caducan nunca.
5. **Sin navegación entre bases.** Esta base no tiene FK a `product` ni a
   `app_user` (viven en 4001): guardamos `product_id` / `user_id` y una
   dimensión local `metric_product_dim` sincronizada desde la API del catálogo.
   Un producto borrado no puede romper el histórico de eventos.
6. **Tracking anónimo con consentimiento.** Sin `consent='granted'` no se
   almacena nada. Al iniciar sesión, el servidor resuelve el `user_id`
   (nunca lo envía el cliente) y `metric_identity` vincula
   `anonymous_id -> user_id` para atribuir la actividad previa.
7. **Taxonomía alineada a GA4/PostHog:** `page_view`, `view_item_list`,
   `select_item`, `view_item`, `add_to_cart`, `remove_from_cart`,
   `begin_checkout`, `purchase`. IDs de producto como SKU en los eventos
   de cliente cuando el frontend solo conoce el SKU.
8. **`product_metric` se migra fuera del backend.** El total permanente pasa
   a ser `metric_product_total`, calculado por el rollup de este servicio.
   La migración en el backend va en pasos M1–M5 (issue de migración):
   primero este servicio recibe todo, luego se quitan los INSERT/DELETE del
   backend, se valida contra los eventos y recién ahí se elimina la tabla.

## Consecuencias

- Un pico de tracking no degrada el catálogo; una caída de métricas tampoco
  tumba la tienda (la ingesta es de mejor esfuerzo para el cliente).
- Hay que desplegar y respaldar una segunda instancia rqlite.
- El `GET /products/{id}` del catálogo NO incrementa vistas: las vistas las
  emite el frontend como evento (así no se cuenta tráfico de API ni bots
  como visitas humanas, y el catálogo no paga una escritura por lectura).
- Los eventos de negocio (`add_to_cart`, `purchase`) deben emitirse
  server-side desde el backend de comercio cuando exista, con `order_id`
  como `event_id` para deduplicar.

## Alternativas descartadas

- **Compartir el rqlite del catálogo (4001):** una sola cola de escritura
  Raft para tienda + tracking; el volumen del crudo crece rápido
  (~0,5 KB/evento con índices; 1 M eventos/día ≈ 15 GB a 30 días) y
  castigaría al catálogo. El modelo de escalado del proyecto ya anticipa
  "analítica aparte" al crecer.
- **GA4 / PostHog / servicio externo:** fuga datos a terceros, costos por
  evento y dependencia de red para una decisión local. La taxonomía sí se
  adopta; el proveedor no.
- **Solo contadores (incrementar en cada GET):** no permite funnel por
  sesión, atribución UTM, reproceso ni borrado por identidad.

## Referencias

- Esquema: `migrations/001_metrics.sql`
- Hogar anterior de los contadores: `Backend-NullStore: src/domain/product.rs`
  (`INSERT INTO product_metric ... SELECT id FROM product WHERE sku = ?`)
- Plan por fases F0–F7 e issues: README del repo y GitHub Issues.
