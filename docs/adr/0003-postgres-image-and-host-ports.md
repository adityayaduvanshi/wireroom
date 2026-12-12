# ADR-0003: Postgres image and local host ports

- Status: accepted
- Date: 2026-12-13

## Context

The spec needs PostgreSQL with both TimescaleDB and PostGIS in one image.

## Options

1. `postgis/postgis` + installing TimescaleDB: a custom image to build and maintain.
2. `timescale/timescaledb` (Alpine): no PostGIS.
3. `timescale/timescaledb-ha`: Timescale's maintained image that ships TimescaleDB, PostGIS and the
   toolkit, and preloads `timescaledb`.

## Decision

Use `timescale/timescaledb-ha:pg18.7-ts2.32.3` (PostgreSQL 18, TimescaleDB 2.32, PostGIS 3.7) in
`docker-compose.yml`, CI and `wireroom-testkit`. The tag is pinned and must be changed in all three
places together.

In compose, Postgres is published on host port **55432** (`WIREROOM_POSTGRES_PORT`), not 5432, so it
does not collide with a locally installed PostgreSQL. The gateway's host port is configurable with
`WIREROOM_GATEWAY_PORT` (default 8080).

## Consequences

- The image is large (~1 GB), so the first pull is slow; later pulls are cached.
- Data lives in `/home/postgres/pgdata` inside the container (the image's `PGDATA` layout).
