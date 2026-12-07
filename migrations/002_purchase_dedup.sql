-- Deduplicación de compras por order_id (además del event_id único).
--
-- Un mismo pedido puede intentar reportarse dos veces (reintento del
-- cliente, doble emisión cliente+servidor, recarga de la página de
-- confirmación). GA4 resuelve lo mismo con transaction_id: la segunda
-- compra con el mismo id de transacción se descarta.
--
-- purchase lleva su order_id en props.order_id; el índice único parcial
-- garantiza una sola fila por (site_id, order_id) dejando fuera al resto
-- de los eventos. La ingesta usa INSERT OR IGNORE: el duplicado cuenta
-- como duplicate, no como error.

CREATE UNIQUE INDEX IF NOT EXISTS idx_metric_event_purchase_order
  ON metric_event (site_id, json_extract(props, '$.order_id'))
  WHERE name = 'purchase'
    AND json_extract(props, '$.order_id') IS NOT NULL;

INSERT OR IGNORE INTO schema_migration (version, name, applied_at)
VALUES (2, '002_purchase_dedup', strftime('%Y-%m-%dT%H:%M:%SZ', 'now'));
