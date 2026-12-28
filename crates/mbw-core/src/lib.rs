//! Pure logic. No Windows types, no clock, no I/O.
#![forbid(unsafe_code)]
pub mod cmd;
pub mod config;
pub mod context;
pub mod driver;
pub mod engine;
pub mod geom;
pub mod key;
pub mod mouse;
pub mod names;
pub mod optkeys;
pub mod proto;
pub mod rules;
