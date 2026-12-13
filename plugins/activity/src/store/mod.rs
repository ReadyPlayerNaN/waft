//! Activity tracking storage: state machine + SQLite persistence.

pub mod persist;
pub mod state;

pub use state::{apply, ActiveSession, Event, Interval, IntervalKind, Phase, State, WindowRef};
