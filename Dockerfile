# syntax=docker/dockerfile:1

FROM rust:1.92-slim-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY assets ./assets
COPY crates ./crates
RUN cargo build --release --locked --bin arxiv2pb

FROM builder AS pdf-builder
RUN cargo build --release --locked --bin arxiv2pb-pdf

FROM gcr.io/distroless/cc-debian12:nonroot AS pdf
COPY --from=builder /src/target/release/arxiv2pb /usr/local/bin/arxiv2pb
COPY --from=pdf-builder /src/target/release/arxiv2pb-pdf /usr/local/bin/arxiv2pb-pdf
WORKDIR /out
ENTRYPOINT ["arxiv2pb"]

FROM gcr.io/distroless/cc-debian12:nonroot AS runtime
COPY --from=builder /src/target/release/arxiv2pb /usr/local/bin/arxiv2pb
WORKDIR /out
ENTRYPOINT ["arxiv2pb"]
