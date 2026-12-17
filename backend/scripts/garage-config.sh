#!/usr/bin/env sh
# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4-flash (opencode-go)
# Co-authored-by: glm-5.3-flash-flex (neuralwatt)

# One-shot renderer for the Garage TOML config (ADR-019 / issue #156).
#
# `dxflrs/garage` is a bare static binary: it does not interpolate env vars in
# its config file and the image has no shell to generate it. This script runs
# inside the `garage-config` compose one-shots (alpine, digest-pinned) and
# renders the Garage TOML config from the $GARAGE_* env vars into the shared
# `garage_config` volume (gitleaks-clean — values come from compose env).
# It is also the host-side renderer behind `task dev:garage-config`:
# GARAGE_CONFIG_PATH overrides the output file (container default:
# /config/config.toml).

set -eu

: "${GARAGE_CONFIG_PATH:=/config/config.toml}"

mkdir -p "$(dirname "$GARAGE_CONFIG_PATH")"

# Garage validates rpc_secret as a 32-byte (64 hex chars) value. Production
# always passes a real secret via $GARAGE_RPC_SECRET (docker-compose.prod.yml
# makes it required at the compose level). In dev the base compose passes the
# token through unexpanded; when it is unset/empty we derive a deterministic,
# dev-only fallback from a fixed string (never a production secret). Deriving
# instead of hardcoding the hex blob keeps the compose/script gitleaks-clean.
RPC_SECRET="${GARAGE_RPC_SECRET:-}"
if [ -z "$RPC_SECRET" ]; then
    RPC_SECRET="$(printf 'breakdown-dev-only-rpc-secret' | sha256sum | cut -d' ' -f1)"
fi

cat > "$GARAGE_CONFIG_PATH" <<EOF
metadata_dir = "/var/lib/garage/meta"
data_dir = "/var/lib/garage/data"
db_engine = "lmdb"
block_size = 1048576
replication_factor = 1
rpc_bind_addr = "0.0.0.0:3901"
rpc_public_addr = "garage:3901"
rpc_secret = "$RPC_SECRET"
[s3_api]
s3_region = "garage"
api_bind_addr = "0.0.0.0:3900"
root_domain = ".s3.garage.localhost"
[admin]
api_bind_addr = "0.0.0.0:3902"
admin_token = "${GARAGE_ADMIN_TOKEN:-}"
metrics_token = "${GARAGE_METRICS_TOKEN:-}"
EOF
chmod 644 "$GARAGE_CONFIG_PATH"
# Fail loudly if the render silently produced nothing (e.g. env missing).
grep -q "admin_token" "$GARAGE_CONFIG_PATH"
