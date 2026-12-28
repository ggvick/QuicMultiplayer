# syntax=docker/dockerfile:1
FROM rust:1.100.1-alpine3.25@sha256:1906bb6dd3d6de828a5b0707f06fb35c1f1de4e79c3bceb0193df54e7caa6d32 AS builder
ARG TARGETARCH
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,id=qm-musl-${TARGETARCH},target=/build/target \
    cargo build --release --locked --bin qm && cp target/release/qm /qm

FROM gcr.io/distroless/static-debian13:nonroot@sha256:8ce6dd87e9823c5b48dcfb2c8604714ccb351ce59607327bcc4957448da279b5 AS runner
COPY --from=builder /qm /qm
COPY LICENSE /usr/share/doc/quicmultiplayer/LICENSE
USER 65532:65532
EXPOSE 8443/tcp 8443/udp
HEALTHCHECK --interval=15s --timeout=3s --start-period=5s --retries=3 CMD ["/qm","healthcheck"]
ENTRYPOINT ["/qm"]
