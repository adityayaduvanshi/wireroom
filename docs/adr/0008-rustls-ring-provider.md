# ADR-0008: rustls with the `ring` crypto provider

- Status: accepted
- Date: 2026-12-13

## Context

`reqwest` 0.13 defaults to rustls with `aws-lc-rs`, which needs a C toolchain, CMake and (on
Windows) NASM to build. sqlx and async-nats already use `ring`.

## Decision

Build reqwest with `rustls-no-provider` and install `rustls::crypto::ring::default_provider()` once
per process (`FetchContext::new`). One crypto backend for the whole workspace, and builds that need
no native assembler.

## Consequences

- The `ring` provider does not offer post-quantum key exchange; rustls marks the constructor
  deprecated for that reason. That is acceptable for fetching public feeds; revisit if aws-lc-rs
  builds become trivial on all developer platforms.
- Certificates are verified with the platform verifier (`rustls-platform-verifier`); the
  distroless runtime image ships CA certificates.
