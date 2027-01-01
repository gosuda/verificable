//! Simulated I/O for tests built with the `tokio` feature.
//!
//! [`hosts`] owns a Tokio runtime per host. The standalone shims below
//! use separate state. A socket from one network cannot reach the other.

#[cfg(unix)]
pub mod disk;
pub mod network;
mod world;
pub use world::World;

/// Multi-host Tokio simulator, including its own `hosts::net` sockets.
pub use ::turmoil as hosts;
/// Standalone in-memory filesystem for simulated hosts.
#[cfg(unix)]
pub use ::turmoil_fs as fs;
/// Simulated queue completions backed by the standalone filesystem.
#[cfg(unix)]
pub use ::turmoil_io_uring as io_uring;
/// Standalone socket stack for explicit packet delivery.
pub use ::turmoil_net as net;
