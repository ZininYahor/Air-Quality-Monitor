//! Shared vocabulary of the backend: the D1 schema mirrored as Rust types and
//! the JSON shapes of the API. No behaviour lives here.
//!
//! What the fields mean is defined in `docs/backend-design.html`; the tables are
//! in `backend/migrations/0001_init.sql`. All times are Unix seconds, UTC.

mod alerts;
mod api;
mod enums;
mod metrics;

pub use alerts::*;
pub use api::*;
pub use enums::*;
pub use metrics::*;
