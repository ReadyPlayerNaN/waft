pub mod app;
pub mod command_index;
pub mod fuzzy;
pub mod normalize;
pub mod ranking;
pub mod search_index;
pub mod usage;
pub mod window;

#[cfg(test)]
#[path = "../../../spec/trace.rs"]
mod trace;
