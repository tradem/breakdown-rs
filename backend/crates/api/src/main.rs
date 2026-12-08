// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! # Breakdown RS – API-Server
//!
//! The binary. The **composition root** itself lives in [`api::composition`]
//! (issue #1045, stack step 3a): it used to be this file's `main`, which made the
//! real backend composition unreachable from a test. What is left here is the
//! process shell — initialise tracing, compose, bind, serve.

use std::env;

use anyhow::Result;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::WithExportConfig;
use tracing::{info, warn};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

fn init_otel_tracer() -> Option<opentelemetry_sdk::trace::SdkTracer> {
    let endpoint = env::var("OTEL_EXPORTER_OTLP_ENDPOINT").unwrap_or_default();
    if endpoint.is_empty() {
        info!("OTEL_EXPORTER_OTLP_ENDPOINT not set; OTLP tracing disabled");
        return None;
    }

    let service_name = env::var("OTEL_SERVICE_NAME").unwrap_or_else(|_| "breakdown-rs".to_string());

    let protocol = env::var("OTEL_EXPORTER_OTLP_PROTOCOL").unwrap_or_else(|_| "grpc".to_string());

    // Build the exporter based on the configured protocol.
    let exporter = match protocol.as_str() {
        "http/protobuf" => match opentelemetry_otlp::SpanExporter::builder()
            .with_http()
            .with_endpoint(&endpoint)
            .build()
        {
            Ok(e) => e,
            Err(e) => {
                warn!(error = %e, "failed to build OTLP HTTP exporter; tracing disabled");
                return None;
            }
        },
        _ => {
            // Default to gRPC (tonic) when protocol is unset or "grpc".
            match opentelemetry_otlp::SpanExporter::builder()
                .with_tonic()
                .with_endpoint(&endpoint)
                .build()
            {
                Ok(e) => e,
                Err(e) => {
                    warn!(error = %e, "failed to build OTLP gRPC exporter; tracing disabled");
                    return None;
                }
            }
        }
    };

    let tracer_provider = opentelemetry_sdk::trace::SdkTracerProvider::builder()
        .with_batch_exporter(exporter)
        .with_resource(
            opentelemetry_sdk::Resource::builder()
                .with_attribute(opentelemetry::KeyValue::new("service.name", service_name))
                .build(),
        )
        .build();

    // NOTE: The SDK logs batch export errors internally via `otel_error!` / `tracing::error!`
    // under the "BatchSpanProcessor" target when the collector is unreachable.
    // No custom error handler wiring is required for v1.

    let tracer = tracer_provider.tracer("breakdown-rs");
    opentelemetry::global::set_tracer_provider(tracer_provider);

    Some(tracer)
}

#[tokio::main]
async fn main() -> Result<()> {
    // Initialise the tracing subscriber with a composable registry:
    // the `fmt` layer is always active, and the OTLP layer is added
    // conditionally when an OTLP endpoint is configured.
    let fmt_layer = tracing_subscriber::fmt::layer();
    let subscriber = tracing_subscriber::registry().with(fmt_layer);

    if let Some(tracer) = init_otel_tracer() {
        let otel_layer = tracing_opentelemetry::OpenTelemetryLayer::new(tracer);
        subscriber.with(otel_layer).init();
        info!("OTLP tracing enabled");
    } else {
        subscriber.init();
    }

    // Issue #1045 (stack step 3a): the whole composition is a library seam now,
    // so the acceptance harness composes exactly this and nothing else.
    let booted = api::composition::build_app().await?;

    let bind_addr = env::var("BIND_ADDR").unwrap_or_else(|_| "0.0.0.0:3000".into());
    let listener = tokio::net::TcpListener::bind(&bind_addr).await?;

    booted.serve(listener).await
}
