//! RoHand: an agent harness for Roblox development, in Rust, built on Freehand's design.
//!
//! The model gets a short descriptive prompt, one `bash` tool, a transcript file it edits itself, and a meter after
//! every turn. Roblox is reached from that one tool: `rohand studio` (Luau in a live Studio), `rohand rbx` (place and
//! model files) and `rohand luau` (syntax checks) are subcommands of this binary, never tools of the model.

pub mod agent;
pub mod auth;
pub mod cli;
pub mod commands;
pub mod compaction;
pub mod config;
pub mod export;
pub mod hooks;
pub mod inputs;
pub mod mcp;
pub mod pricing;
pub mod progress;
pub mod providers;
pub mod roblox;
pub mod session;
pub mod shellenv;
pub mod snapshots;
pub mod stats;
pub mod trace;
pub mod ui;
pub mod usercommands;
pub mod util;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
