# syntax=docker/dockerfile:1

FROM rust:1.89-slim-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY assets ./assets
COPY crates ./crates
RUN cargo build --release --locked --bin arxiv2pb

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=builder /src/target/release/arxiv2pb /usr/local/bin/arxiv2pb
WORKDIR /out
ENTRYPOINT ["arxiv2pb"]
