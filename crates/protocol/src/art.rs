//! Cover art requests and lazy cover-art payloads.

use serde::{Deserialize, Serialize};

/// Request method that returns the stored cover art for one track.
pub const TRACK_ART_METHOD: &str = "track_art";

/// Parameters of a [`TRACK_ART_METHOD`] request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackArtRequest {
    pub track_id: usize,
}

/// A decoded cover image as raw row-major RGBA bytes, base64 encoded for JSON transport.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverArt {
    pub width: u32,
    pub height: u32,
    pub rgba_base64: String,
}

/// Payload of a successful [`TRACK_ART_METHOD`] response; `art: None` means no cover exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackArtResponse {
    pub track_id: usize,
    pub art: Option<CoverArt>,
}
