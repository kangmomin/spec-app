//! spec-app의 핵심 로직. Tauri에 의존하지 않는다.

pub mod access;
pub mod author;
pub mod collab;
pub mod docs;
pub mod error;
pub mod fsio;
pub mod project;
pub mod relpath;
pub mod tree_rules;
pub mod vcs;

#[cfg(test)]
mod testutil;

pub use error::{AppError, ErrorCode, Result};
