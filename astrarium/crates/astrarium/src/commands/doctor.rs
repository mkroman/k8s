//! `astrarium doctor`.
//!
//! The doctor command orchestration lives in `command`; tool and service checks
//! live in `checks` and the report model and rendering live in `report`.

mod checks;
mod command;
mod report;

pub(crate) use command::run;
