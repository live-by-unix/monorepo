//! Shared types, error handling, path validation, and content hashing.

pub mod api;
pub mod diff;
pub mod error;
pub mod hash;
pub mod merge;
pub mod pathutil;
pub mod storage;
pub mod tree;

pub use error::{CoreError, Result};
