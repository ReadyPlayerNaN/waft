//! IPC utilities for the overview single-instance protocol.
//!
//! This crate provides:
//! - **Command parsing** (`command`) - CLI commands like `toggle`/`show`/`hide`
//! - **Async networking** (`net`) - Unix socket client/server helpers

pub mod command;
pub mod net;
