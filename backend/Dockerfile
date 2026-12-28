# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4-flash (opencode-go)
# Co-authored-by: glm-5.3-flash (opencode-go)
# Co-authored-by: gpt-5.6-luna (opencode-go)
# Co-authored-by: deepseek-v4.1-flash (opencode-go)

# Multi-stage build for the Breakdown RS API binary.
# Used by docker-compose.prod.yml (ADR-016). Builds the `api` crate from the
# backend workspace and ships a minimal runtime image.

# syntax=docker/dockerfile:1.7

# Build stage: official rust-lang/docker-rust Debian 13 (trixie) recipe at
# commit 79d8ef656bee (Rust 1.101.0). Docker Hub still serves the previous
# release because docker-library/official-images#23122 is not merged yet, so the
# recipe is inlined here as a bridge; follow-up issue #1169 switches back to
# the official rust:1.101-trixie image once published.
# Source: https://github.com/rust-lang/docker-rust/blob/79d8ef656bee/stable/debian/13/Dockerfile
FROM buildpack-deps:trixie AS builder

ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH \
    RUST_VERSION=1.101.0

RUN set -eux; \
    \
    arch="$(dpkg --print-architecture)"; \
    case "$arch" in \
        'amd64') \
            rustArch='x86_64-unknown-linux-gnu'; \
            rustupSha256='dd881cd289f588cae10e098b675fe77e2dc66cba7246a2ef2381f33a0f363c13'; \
            ;; \
        'armhf') \
            rustArch='armv7-unknown-linux-gnueabihf'; \
            rustupSha256='b36e6cef201ba6415b5297efa92ad8eac704a9ce20a3e976ee233bb03b88018b'; \
            ;; \
        'arm64') \
            rustArch='aarch64-unknown-linux-gnu'; \
            rustupSha256='62688ed6e38d7331725d3d7d6029811188350be85d74f07f6edf22929a8a9125'; \
            ;; \
        'i386') \
            rustArch='i686-unknown-linux-gnu'; \
            rustupSha256='09a2d27c8ff885f355a83bf66cd1a40954db00515a6951dc47fae9512a3f9f78'; \
            ;; \
        'ppc64el') \
            rustArch='powerpc64le-unknown-linux-gnu'; \
            rustupSha256='63d4cd9ce9ed3378f2860aa1b2a1a2dad0670af1351666c6b504cd5d60c3bd23'; \
            ;; \
        's390x') \
            rustArch='s390x-unknown-linux-gnu'; \
            rustupSha256='83f31340b5beb1ad56fd256b0137f5342e50ca093fb41f2eddd4c90d46b72f6e'; \
            ;; \
        'riscv64') \
            rustArch='riscv64gc-unknown-linux-gnu'; \
            rustupSha256='a9a62c079b69cfe52bbd7cf24f0632235bdf05ea9137f4e50b475c453be85be2'; \
            ;; \
        *) \
            echo >&2 "unsupported architecture: $arch"; \
            exit 1; \
            ;; \
    esac; \
    \
    url="https://static.rust-lang.org/rustup/archive/1.29.4/${rustArch}/rustup-init"; \
    wget --progress=dot:giga "$url"; \
    echo "${rustupSha256} *rustup-init" | sha256sum -c -; \
    \
    chmod +x rustup-init; \
    ./rustup-init -y --no-modify-path --profile minimal --default-toolchain $RUST_VERSION --default-host ${rustArch}; \
    rm rustup-init; \
    chmod -R a+w $RUSTUP_HOME $CARGO_HOME; \
    \
    rustup --version; \
    cargo --version; \
    rustc --version;

WORKDIR /build

# Pre-copy manifests for better layer caching.
COPY Cargo.toml Cargo.lock ./
COPY config ./config
COPY crates/core/Cargo.toml crates/core/Cargo.toml
COPY crates/infra/Cargo.toml crates/infra/Cargo.toml
COPY crates/api/Cargo.toml crates/api/Cargo.toml
COPY crates/integration-tests/Cargo.toml crates/integration-tests/Cargo.toml

# Copy the full source tree (workspace build).
COPY crates ./crates
COPY scripts ./scripts

# Build the release binary.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/build/target \
    cargo build --release -p api && \
    cp target/release/api /usr/local/bin/breakdown-api

FROM debian:trixie-slim AS runtime

# Minimal runtime deps + tini for proper signal handling.
# No document tooling: the AI import's PDF engine is pure Rust and links into the
# binary (ADR-041 `D1`, issue #1024), so `poppler-utils` and the `pdftotext` /
# `pdftocairo` subprocesses it provided are gone.
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates tini && \
    rm -rf /var/lib/apt/lists/*

COPY --from=builder /usr/local/bin/breakdown-api /usr/local/bin/breakdown-api

# Non-root user.
RUN useradd -r -u 1000 -U -m -s /bin/false breakdown
USER breakdown

EXPOSE 3000

ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/breakdown-api"]
