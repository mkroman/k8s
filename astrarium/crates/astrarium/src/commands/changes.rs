//! `astrarium changes`.
//!
//! The command orchestration lives in `command`; output rendering lives in
//! `render`.

mod command;
mod render;

pub(crate) use command::run;
