//! Publishing change sets as branches and pull requests through the Git Data
//! API. No local git repository or `gh` binary is involved.
//!
//! The root re-exports [`PublishOutcome`]; the publish pipeline lives in
//! `pipeline`, Git Data API wire types, tree shaping and branch helpers live
//! in `git`, and pull request response handling and matching live in `pull`.

mod git;
mod pipeline;
mod pull;

pub use pipeline::PublishOutcome;
