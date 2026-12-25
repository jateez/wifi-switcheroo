//! Rules, settings and switching decisions. Nothing here talks to the OS.

pub mod config;
pub mod engine;

pub use config::{Config, Rule};
pub use engine::{Engine, Event, Network, Reason};
