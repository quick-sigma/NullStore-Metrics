-- Métricas NullStore: esquema del servicio nullstore-metrics sobre SU PROPIA
-- instancia rqlite (nullstore-rqlite-metrics, 127.0.0.1:4003).
--
-- No toca ni referencia por FK a la base del catálogo (4001): producto y
-- usuario viven en otra base. Aquí van product_id / user_id como enteros
-- desnormalizados y metric_product_dim como dimensión local sincronizada.
--
-- Retención: metric_event y metric_session se conservan 30 días;
-- todas las tablas metric_daily_* y metric_product_total son permanentes.
-- Ejecutar en una transacción POST /db/execute?transaction.

CREATE TABLE IF NOT EXISTS metric_site (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,
  name            TEXT NOT NULL,
  public_key      TEXT NOT NULL UNIQUE,
  allowed_origins TEXT NOT NULL DEFAULT '[]',
  active          INTEGER NOT NULL DEFAULT 1,
  created_at      TEXT NOT NULL
);

-- Eventos crudos append-only. Fuente de verdad; todo lo demás deriva de aquí.
CREATE TABLE IF NOT EXISTS metric_event (
  id             INTEGER PRIMARY KEY AUTOINCREMENT,
  event_id       TEXT NOT NULL UNIQUE,
  site_id        INTEGER NOT NULL REFERENCES metric_site(id),
  name           TEXT NOT NULL,
  occurred_at    TEXT NOT NULL,
  received_at    TEXT NOT NULL,
  session_id     TEXT NOT NULL,
  anonymous_id   TEXT NOT NULL,
  user_id        INTEGER,
  page_type      TEXT,
  path           TEXT,
  product_id     INTEGER,
  variant_id     INTEGER,
  list_id        TEXT,
  position       INTEGER,
  source         TEXT NOT NULL DEFAULT 'web',
  consent        TEXT NOT NULL DEFAULT 'granted',
  props          TEXT NOT NULL DEFAULT '{}',
  device         TEXT,
  browser        TEXT,
  os             TEXT,
  referrer_host  TEXT,
  utm_source     TEXT,
  utm_medium     TEXT,
  utm_campaign   TEXT,
  ip_hash        TEXT
);
CREATE INDEX IF NOT EXISTS idx_metric_event_occurred ON metric_event(occurred_at);
CREATE INDEX IF NOT EXISTS idx_metric_event_name_time ON metric_event(name, occurred_at);
CREATE INDEX IF NOT EXISTS idx_metric_event_product_time ON metric_event(product_id, occurred_at);
CREATE INDEX IF NOT EXISTS idx_metric_event_session ON metric_event(session_id, occurred_at);
CREATE INDEX IF NOT EXISTS idx_metric_event_anonymous ON metric_event(anonymous_id, occurred_at);

-- Sesiones derivadas (30 min de inactividad). Atribución guardada una vez.
CREATE TABLE IF NOT EXISTS metric_session (
  session_id     TEXT PRIMARY KEY,
  site_id        INTEGER NOT NULL,
  anonymous_id   TEXT NOT NULL,
  user_id        INTEGER,
  started_at     TEXT NOT NULL,
  last_seen_at   TEXT NOT NULL,
  landing_path   TEXT,
  referrer_host  TEXT,
  utm_source     TEXT,
  utm_medium     TEXT,
  utm_campaign   TEXT,
  device         TEXT,
  browser        TEXT,
  os             TEXT,
  event_count    INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_metric_session_started ON metric_session(started_at);
CREATE INDEX IF NOT EXISTS idx_metric_session_anonymous ON metric_session(anonymous_id);

-- Vínculo visitante anónimo -> usuario (al iniciar sesión). Permite atribuir
-- la actividad previa sin reescribir eventos.
CREATE TABLE IF NOT EXISTS metric_identity (
  anonymous_id TEXT PRIMARY KEY,
  user_id      INTEGER NOT NULL,
  linked_at    TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_metric_identity_user ON metric_identity(user_id);

-- Dimensión local de producto, sincronizada desde la API del catálogo.
CREATE TABLE IF NOT EXISTS metric_product_dim (
  product_id INTEGER PRIMARY KEY,
  sku        TEXT,
  name       TEXT,
  category_id INTEGER,
  status     TEXT,
  synced_at  TEXT NOT NULL
);

-- Totales permanentes por producto. Reemplaza al product_metric del backend:
-- es derivado de los eventos, nunca escrito por el catálogo.
CREATE TABLE IF NOT EXISTS metric_product_total (
  product_id   INTEGER PRIMARY KEY,
  views        INTEGER NOT NULL DEFAULT 0,
  add_to_cart  INTEGER NOT NULL DEFAULT 0,
  purchases    INTEGER NOT NULL DEFAULT 0,
  rating_avg   REAL NOT NULL DEFAULT 0,
  rating_count INTEGER NOT NULL DEFAULT 0,
  updated_at   TEXT NOT NULL DEFAULT ''
);

-- Agregados diarios permanentes (día local America/Santiago).
CREATE TABLE IF NOT EXISTS metric_daily_product (
  day              TEXT NOT NULL,
  product_id       INTEGER NOT NULL,
  list_impressions INTEGER NOT NULL DEFAULT 0,
  clicks           INTEGER NOT NULL DEFAULT 0,
  views            INTEGER NOT NULL DEFAULT 0,
  add_to_cart      INTEGER NOT NULL DEFAULT 0,
  purchases        INTEGER NOT NULL DEFAULT 0,
  revenue_clp      INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (day, product_id)
);

CREATE TABLE IF NOT EXISTS metric_daily_overview (
  day            TEXT PRIMARY KEY,
  sessions       INTEGER NOT NULL DEFAULT 0,
  visitors       INTEGER NOT NULL DEFAULT 0,
  page_views     INTEGER NOT NULL DEFAULT 0,
  landing_views  INTEGER NOT NULL DEFAULT 0,
  list_views     INTEGER NOT NULL DEFAULT 0,
  product_views  INTEGER NOT NULL DEFAULT 0,
  add_to_cart    INTEGER NOT NULL DEFAULT 0,
  checkouts      INTEGER NOT NULL DEFAULT 0,
  purchases      INTEGER NOT NULL DEFAULT 0,
  revenue_clp    INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS metric_daily_source (
  day          TEXT NOT NULL,
  source       TEXT NOT NULL DEFAULT '',
  medium       TEXT NOT NULL DEFAULT '',
  campaign     TEXT NOT NULL DEFAULT '',
  sessions     INTEGER NOT NULL DEFAULT 0,
  purchases    INTEGER NOT NULL DEFAULT 0,
  revenue_clp  INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (day, source, medium, campaign)
);

-- Funnel por sesión: landing -> lista -> ficha -> carrito -> checkout -> compra.
CREATE TABLE IF NOT EXISTS metric_funnel_daily (
  day      TEXT NOT NULL,
  step     TEXT NOT NULL,
  sessions INTEGER NOT NULL DEFAULT 0,
  events   INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (day, step)
);

-- Estado del rollup: hasta qué evento ya se procesó (idempotencia).
CREATE TABLE IF NOT EXISTS metric_rollup_state (
  name          TEXT PRIMARY KEY,
  last_event_id INTEGER NOT NULL DEFAULT 0,
  updated_at    TEXT NOT NULL DEFAULT ''
);

-- Lease entre réplicas: solo una procesa rollups/retención a la vez.
CREATE TABLE IF NOT EXISTS metric_rollup_lease (
  id         INTEGER PRIMARY KEY CHECK (id = 1),
  owner      TEXT NOT NULL DEFAULT '',
  expires_at TEXT NOT NULL DEFAULT ''
);
INSERT OR IGNORE INTO metric_rollup_lease (id, owner, expires_at) VALUES (1, '', '');

CREATE TABLE IF NOT EXISTS schema_migration (
  version    INTEGER PRIMARY KEY,
  name       TEXT NOT NULL,
  applied_at TEXT NOT NULL
);
INSERT OR IGNORE INTO schema_migration (version, name, applied_at)
VALUES (1, '001_metrics', strftime('%Y-%m-%dT%H:%M:%SZ', 'now'));
