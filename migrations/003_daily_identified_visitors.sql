-- Visitantes identificados por día (permanente, como el resto de agregados).
--
-- El overview expone identified_visitors (distintos con user_id resuelto vía
-- metric_identity). Guardarlo en la tabla diaria evita recalcular desde el
-- crudo, que caduca a los 30 días: el histórico debe sobrevivir a la purga.
-- El script de migraciones omite archivos ya registrados en schema_migration,
-- así que este ALTER no se repite.

ALTER TABLE metric_daily_overview
  ADD COLUMN identified_visitors INTEGER NOT NULL DEFAULT 0;

INSERT OR IGNORE INTO schema_migration (version, name, applied_at)
VALUES (3, '003_daily_identified_visitors', strftime('%Y-%m-%dT%H:%M:%SZ', 'now'));
