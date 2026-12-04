//! TeamCraft server: REST API, authentication and the realtime gateway.
//!
//! The binary in `main.rs` only wires configuration, logging and the listener together.

pub mod auth;
pub mod brand;
pub mod config;
pub mod dav;
pub mod dependencies;
pub mod drain;
pub mod error;
pub mod extract;
pub mod gateway;
pub mod handlers;
pub mod health;
pub mod holidays;
pub mod listener;
pub mod logging;
pub mod meetings;
pub mod metrics;
pub mod openapi;
pub mod outage_gate;
pub mod outbound;
pub mod push;
pub mod rendezvous;
pub mod router;
pub mod runtime;
pub mod security;
pub mod services;
pub mod state;
pub mod storage;
#[cfg(feature = "integration")]
pub mod testing;
pub mod time_zone;
pub mod web;
pub mod webhooks;
