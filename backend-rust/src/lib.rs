//! Library root of the Rust backend.
//!
//! Splitting into lib + thin bin (`src/main.rs`) lets integration tests under
//! `tests/` import everything here — the same reason Spring apps keep logic out
//! of the application class.

pub mod archive;
pub mod auth;
pub mod clone;
pub mod config;
pub mod db;
pub mod error;
pub mod export;
pub mod inpainting;
pub mod jobs;
pub mod jwt;
pub mod layer_ops;
pub mod layer_tree;
pub mod logging;
pub mod minio;
pub mod model_sync;
pub mod models;
pub mod overlap_shrink;
pub mod page_freshness;
pub mod page_scene;
pub mod page_scene_builder;
pub mod password;
pub mod providers;
pub mod redis_service;
pub mod region_merge;
pub mod render_now;
pub mod resolve;
pub mod routes;
pub mod settings;
pub mod sse;
pub mod state;
pub mod storage_cleanup;
pub mod thumbnails;
