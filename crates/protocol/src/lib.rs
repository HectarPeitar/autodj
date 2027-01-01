//! Versioned JSON-lines wire protocol shared by the UI, Brain and Engine links.

use std::fmt;
use std::io::{self, Write};

use serde::{Deserialize, Serialize};
use serde_json::Value;

mod analysis;
pub use analysis::*;
mod art;
pub use art::*;
mod library;
pub use library::*;
mod mix_plan;
pub use mix_plan::*;
mod transition;
pub use transition::*;
mod ui_brain;
pub use ui_brain::*;
mod waveform;
pub use waveform::*;

/// Protocol version carried by every handshake.
pub const PROTOCOL_VERSION: u32 = 1;

pub type RequestId = u64;

/// Request method that imports folders, playlist files and audio files into the Engine Library.
pub const IMPORT_METHOD: &str = "import";
/// Request methods that control playback.
pub const PLAY_METHOD: &str = "play";
pub const PAUSE_METHOD: &str = "pause";
pub const RESUME_METHOD: &str = "resume";
pub const SEEK_METHOD: &str = "seek";
pub const PRELOAD_METHOD: &str = "preload";
pub const NEXT_METHOD: &str = "next";
pub const STOP_METHOD: &str = "stop";
pub const SET_MASTER_GAIN_METHOD: &str = "set_master_gain";

/// Event names emitted by the Engine.
pub const PLAYBACK_STATE_EVENT: &str = "playback_state";
pub const PLAYBACK_POSITION_EVENT: &str = "playback_position";
pub const TRACK_FINISHED_EVENT: &str = "track_finished";
pub const TRANSITION_PROGRESS_EVENT: &str = "transition_progress";
pub const TRANSITION_FINISHED_EVENT: &str = "transition_finished";
pub const AUDIO_ERROR_EVENT: &str = "audio_error";
pub const MASTER_LEVELS_EVENT: &str = "master_levels";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sender {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handshake {
    pub protocol_version: u32,
    pub sender: Sender,
}

impl Handshake {
    pub fn local(sender_name: impl Into<String>, sender_version: impl Into<String>) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            sender: Sender {
                name: sender_name.into(),
                version: sender_version.into(),
            },
        }
    }

    pub fn check_compatible(&self) -> Result<(), String> {
        if self.protocol_version == PROTOCOL_VERSION {
            Ok(())
        } else {
            Err(format!(
                "protocol version mismatch: {} {} speaks protocol {}, expected {PROTOCOL_VERSION}",
                self.sender.name, self.sender.version, self.protocol_version
            ))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub id: RequestId,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub id: RequestId,
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub ok: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ResponseError>,
}

fn deserialize_present<'de, D>(deserializer: D) -> Result<Option<Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    // Keep a present `null` payload distinct from an absent field.
    Value::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponseError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub event: String,
    #[serde(default)]
    pub data: Value,
}

/// Parameters of an [`IMPORT_METHOD`] request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportRequest {
    pub paths: Vec<String>,
}

/// One Library track returned by an import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedTrack {
    pub track_id: usize,
}

/// One input path an import could not import, while other paths still did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportError {
    pub path: String,
    pub code: String,
    pub message: String,
}

/// Payload of a successful [`IMPORT_METHOD`] response.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ImportResponse {
    #[serde(default)]
    pub tracks: Vec<ImportedTrack>,
    #[serde(default)]
    pub errors: Vec<ImportError>,
}

/// Parameters of a [`PLAY_METHOD`] or [`PRELOAD_METHOD`] request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayRequest {
    pub track_id: usize,
}

/// Payload of a successful [`PLAY_METHOD`] response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayResponse {
    pub deck: usize,
    pub track_id: usize,
}

/// Payload of a successful [`PRELOAD_METHOD`] response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreloadResponse {
    pub deck: usize,
    pub track_id: usize,
}

/// Parameters of a [`SEEK_METHOD`] request, in track seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeekRequest {
    pub position: f64,
}

/// Payload of a successful [`SEEK_METHOD`] response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeekResponse {
    pub deck: usize,
    pub track_id: usize,
    pub position: f64,
}

/// Transport state reported by playback events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportState {
    Stopped,
    Playing,
    Paused,
}

/// Payload of a [`PLAYBACK_STATE_EVENT`] event and of pause/resume/stop responses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaybackStateEvent {
    pub state: TransportState,
    pub deck: Option<usize>,
    pub track_id: Option<usize>,
    pub position: f64,
    pub duration: f64,
    pub preloaded_track_id: Option<usize>,
}

/// Payload of a [`PLAYBACK_POSITION_EVENT`] event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaybackPositionEvent {
    pub deck: usize,
    pub track_id: usize,
    pub position: f64,
    pub duration: f64,
}

/// Payload of a [`TRACK_FINISHED_EVENT`] event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackFinishedEvent {
    pub deck: usize,
    pub track_id: usize,
    pub position: f64,
    pub duration: f64,
}

/// Payload of a [`TRANSITION_PROGRESS_EVENT`] event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransitionProgressEvent {
    pub from_track_id: Option<usize>,
    pub to_track_id: usize,
    pub progress: f64,
}

/// Payload of a [`TRANSITION_FINISHED_EVENT`] event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransitionFinishedEvent {
    pub from_track_id: Option<usize>,
    pub to_track_id: usize,
}

/// Payload of an [`AUDIO_ERROR_EVENT`] event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioErrorEvent {
    pub message: String,
}

/// Parameters of a [`SET_MASTER_GAIN_METHOD`] request; linear 0.0 to 1.0.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MasterGainRequest {
    pub gain: f64,
}

/// Payload of a successful [`SET_MASTER_GAIN_METHOD`] response.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MasterGainResponse {
    pub gain: f64,
}

/// Payload of a [`MASTER_LEVELS_EVENT`] event: master L/R meter levels (0.0 to 1.0).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MasterLevelsEvent {
    pub left: f64,
    pub right: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    Handshake(Handshake),
    Request(Request),
    Response(Response),
    Event(Event),
}

#[derive(Debug)]
pub enum ProtocolError {
    Json(serde_json::Error),
    Invalid(String),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(error) => write!(f, "invalid JSON message: {error}"),
            Self::Invalid(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ProtocolError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Json(error) => Some(error),
            Self::Invalid(_) => None,
        }
    }
}

impl Message {
    pub fn handshake(sender_name: impl Into<String>, sender_version: impl Into<String>) -> Self {
        Self::Handshake(Handshake::local(sender_name, sender_version))
    }

    pub fn request(id: RequestId, method: impl Into<String>, params: Value) -> Self {
        Self::Request(Request {
            id,
            method: method.into(),
            params,
        })
    }

    pub fn response_ok(id: RequestId, payload: Value) -> Self {
        Self::Response(Response {
            id,
            ok: Some(payload),
            error: None,
        })
    }

    pub fn response_error(
        id: RequestId,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self::Response(Response {
            id,
            ok: None,
            error: Some(ResponseError {
                code: code.into(),
                message: message.into(),
            }),
        })
    }

    pub fn event(event: impl Into<String>, data: Value) -> Self {
        Self::Event(Event {
            event: event.into(),
            data,
        })
    }

    pub fn validate(&self) -> Result<(), ProtocolError> {
        if let Self::Response(Response { ok, error, .. }) = self {
            match (ok, error) {
                (Some(_), None) | (None, Some(_)) => {}
                (Some(_), Some(_)) => {
                    return Err(ProtocolError::Invalid(
                        "response carries both ok and error".into(),
                    ));
                }
                (None, None) => {
                    return Err(ProtocolError::Invalid(
                        "response carries neither ok nor error".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn from_json_line(line: &str) -> Result<Self, ProtocolError> {
        let message: Self = serde_json::from_str(line).map_err(ProtocolError::Json)?;
        message.validate()?;
        Ok(message)
    }

    pub fn to_json_line(&self) -> String {
        let mut line = serde_json::to_string(self).expect("protocol messages serialize to JSON");
        line.push('\n');
        line
    }

    pub fn write_to(&self, writer: &mut impl Write) -> io::Result<()> {
        writer.write_all(self.to_json_line().as_bytes())?;
        writer.flush()
    }
}
