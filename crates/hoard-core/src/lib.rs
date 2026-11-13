//! Host-independent Hoard logic.
//!
//! Rule: no I/O, and this crate must build for `wasm32-unknown-unknown`.

// cf-adapt(CF1): core stays I/O-free and wasm-buildable so the v1.1 Worker can reuse it. Remove: drop the wasm build step from check.sh.

pub mod api;
pub mod eval;
pub mod mcp;
pub mod model;
pub mod notes;
pub mod ports;
pub mod query;
pub mod rank;
pub mod secrets;
pub mod sync;
pub mod web;
