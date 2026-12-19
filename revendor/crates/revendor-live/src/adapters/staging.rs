//! Atomic edit staging and post-edit verification shared by live adapters.

use crate::edit::{EditSet, SpanEdit};
use crate::error::LiveError;
use crate::oci::{ImageUpdate, OciReference};

pub(crate) fn stage_edits(
    file: &str,
    locator: &str,
    source: &str,
    edits: Vec<SpanEdit>,
) -> Result<EditSet, LiveError> {
    EditSet::try_new(source, edits).map_err(|error| {
        LiveError::new(
            file,
            locator,
            "non-overlapping in-bounds span edits",
            error.to_string(),
        )
    })
}

pub(crate) fn apply_verified(
    file: &str,
    locator: &str,
    edits: &EditSet,
) -> Result<String, LiveError> {
    edits.apply_verified().map_err(|error| {
        LiveError::new(
            file,
            locator,
            "edits changing only the intended spans",
            error.to_string(),
        )
    })
}

pub(crate) fn updated_image(
    file: &str,
    locator: &str,
    current: &OciReference,
    update: &ImageUpdate,
) -> Result<OciReference, LiveError> {
    current.apply_update(update).map_err(|error| {
        LiveError::new(
            file,
            locator,
            format!("{} image shape", update.shape_name()),
            error.to_string(),
        )
    })
}
