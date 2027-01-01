//! `wireroom-intel-worker` library: scheduled jobs and the internal admin API, used by the
//! binary and by end-to-end tests.
//!
//! * [`retention`]: the data-retention job (ADR-0017).
//! * [`admin`]: the loopback-only admin API behind the dashboard's `/admin` page.

pub mod admin;
pub mod retention;
