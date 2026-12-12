# ADR-0005: Separate ops listener, lazy database pools and readiness

- Status: accepted
- Date: 2026-12-13

## Decision

- Each service binds an **ops listener** (`services.<name>.ops_listen`, ports 9101-9104) serving
  `/healthz`, `/readyz` and `/metrics`. Only the gateway also serves `/healthz` and `/readyz` on its
  public listener; `/metrics` is never public (spec §9).
- `/healthz` is pure liveness: 200 while the process runs.
- `/readyz` runs every registered `ReadinessCheck` concurrently with a per-check timeout
  (`telemetry.readiness_timeout`), returns 503 with per-check details if any fails, and reports
  `draining` after a shutdown signal so load balancers stop routing before connections close.
- Database pools are created with `connect_lazy`: a service starts and reports *not ready* while a
  dependency is down, instead of crash-looping.
- Container health checks use `wireroom-admin probe <url>`, because the distroless runtime image has no
  shell or curl.

## Consequences

Readiness checks for NATS, Meilisearch and Redis are added by the crates that own those clients
(M1/M2) by implementing `ReadinessCheck`.
