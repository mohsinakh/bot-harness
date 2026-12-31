//! The bot harness without a window. `app` puts it into a desktop window, `examples/serve.rs` into a browser tab.
//!
//! A small decision model picks what a message needs, fixed scripts act, and the LLM only writes text and builds bots.
//! Everything outside this process goes through one door, `net::Net`, so the tests can stand in for all of it.

pub mod agent;
pub mod api;
pub mod app;
pub mod args;
pub mod budget;
pub mod builder;
pub mod catalogue;
pub mod certainty;
pub mod check;
pub mod codes;
pub mod connections;
pub mod connectors;
pub mod copies;
pub mod decide;
pub mod doctor;
pub mod engine;
pub mod home;
pub mod letters;
pub mod llm;
pub mod mcp;
pub mod models;
pub mod net;
pub mod phone;
pub mod plan;
pub mod prompts;
pub mod reader;
pub mod reference;
pub mod results;
pub mod router;
pub mod sandbox;
pub mod scheduler;
pub mod schema;
pub mod search;
pub mod settings;
pub mod text;
pub mod web;
pub mod wire;
pub mod workers;
