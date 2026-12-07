# syntax=docker/dockerfile:1.7
# NullStore Metrics — imagen mínima y sin privilegios.
#   podman build --format docker --target runtime -t localhost/nullstore-metrics:latest .
#   podman build --format docker --target test    -t localhost/nullstore-metrics-test:latest .
#
# Runtime: scratch + binario estático musl. Sin shell, sin gestor de paquetes,
# sin libc dinámica: no hay nada que ejecutar dentro salvo el propio servicio.

ARG RUST_VERSION=1.99
FROM docker.io/library/rust:${RUST_VERSION}-alpine AS build
# musl-dev: enlazado estático; curl + CA: utoipa-swagger-ui descarga la UI en build.
RUN apk add --no-cache musl-dev curl ca-certificates
WORKDIR /src

# Cache de dependencias: se compilan con un src vacío y luego se reemplaza.
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src \
 && printf 'fn main() {}\n' > src/main.rs \
 && : > src/lib.rs \
 && cargo build --release --locked \
 && rm -rf src

COPY src ./src
# El build de dependencias dejó artefactos del src vacío; se limpia solo el
# paquete para que Cargo no reutilice el binario señuelo por mtime.
RUN cargo clean -p nullstore-metrics --release \
 && cargo build --release --locked

# Etapa de tests: mismo toolchain y dependencias, ejecutable con cargo test.
FROM build AS test
COPY tests ./tests
RUN cargo test --no-run --locked
CMD ["cargo", "test", "--locked"]

# Runtime mínimo.
FROM scratch AS runtime
LABEL org.opencontainers.image.title="nullstore-metrics" \
      org.opencontainers.image.description="Servicio de métricas de NullStore sobre rqlite" \
      org.opencontainers.image.licenses="proprietary" \
      org.opencontainers.image.base.name="scratch"

COPY --from=build /src/target/release/nullstore-metrics /metrics

ENV PORT=3200 \
    RUST_LOG=nullstore_metrics=info

# Usuario sin privilegios (nobody/nogroup en la convención distroless).
USER 65532:65532
EXPOSE 3200

# Healthcheck sin shell: el propio binario consulta GET /health.
HEALTHCHECK --interval=15s --timeout=5s --start-period=10s --retries=3 \
    CMD ["/metrics", "--healthcheck"]

ENTRYPOINT ["/metrics"]
