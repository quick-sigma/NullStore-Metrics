# Reporte de fase roja · suite de métricas

Fecha: 2026-12-07 · Comando: `./scripts/test.sh` (rqlite de test en :4004,
esquema aplicado, `cargo test --no-fail-fast -- --test-threads=1`)

## Resultado

| Binario | Resultado |
|---|---|
| unitarios `src/lib.rs` | ✅ 8 passed (fase inicial, sin cambios) |
| `health_contract` | ✅ 2 passed (fase inicial, sin cambios) |
| `collect_contract` | ❌ 30 failed / 30 |
| `queries_contract` | ❌ 9 failed / 9 |
| `rollups_golden` | ❌ 8 failed / 8 |
| `identity_privacy` | ❌ 7 failed / 7 |
| `retention` | ❌ 4 failed / 4 |
| `concurrency` | ❌ 3 failed / 3 |

**Tests nuevos: 61, en rojo 61, en verde 0.** Código de salida 101.

## Motivo (verificado, no es el arnés)

Las 59 aserciones de estado fallan con `left: 404` — la ruta `/v1/*` aún
no existe — más 1 conteo en 0 en concurrencia (ninguna copia aceptada sin
ingesta). Ningún panic viene del harness: la limpieza entre casos, la
semilla de sitio/productos y la base :4004 funcionaron (0 errores de
conexión), y la guarda anti-producción (`RQLITE_URL` debe ser :4004) está
activa.

## Qué prueba esto

- El contrato completo de F1–F4 quedó fijado por tests ejecutables antes
  de escribir el backend (ver `docs/testing.md` y su catálogo de casos
  borde, issue #11 de `tests`).
- Al implementar cada issue, su suite debe pasar a verde *sin editar los
  tests*. Si un test resulta estar mal planteado, el cambio lo corrige a
  él y a `docs/testing.md` en el mismo commit.

## Estado de la base real

La migración se aplicó en `nullstore-rqlite-metrics` (:4003, volumen
`rqlite-metrics-data`): tablas `metric_*`, índice único parcial de compras
(002) y filas `schema_migration` v1–v2. La reaplicación es idempotente
(`scripts/apply-metrics-schema.sh`, 25 sentencias).

## Adenda: verde tras la implementación (2026-12-07)

Con el backend implementado (ingesta, rollups/retención, identify,
consulta y sync de productos), la misma suite corre **72/72 en verde**
(`./scripts/test.sh`, exit 0): collect 30, concurrency 3, health 3
(suma el nuevo caso 405), identity 7, queries 9, retention 4, golden 8
y unitarios 8. Los tests no se tocaron para llegar al verde, salvo dos
ajustes de contrato documentados en `docs/testing.md`: rango semiabierto
`[from, to)` en las consultas, y `GET /v1/collect` = 405 porque la ruta
ya existe (POST).
