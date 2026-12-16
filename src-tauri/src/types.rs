//! Shared types. JSON is camelCase on both sides (see docs/architecture.md).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const PROJECT_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub version: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub brief: String,
    /// Raised by every save; lets the app notice changes made by another process.
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub videos: Vec<Video>,
    #[serde(default)]
    pub clips: Vec<Clip>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Video {
    pub id: String,
    pub path: String,
    pub file_name: String,
    /// Seconds, measured from the start of the media.
    pub duration: f64,
    /// Display size, after rotation.
    pub width: u32,
    pub height: u32,
    /// Average frame rate.
    pub fps: f64,
    pub variable_frame_rate: bool,
    pub hdr: bool,
    pub has_audio: bool,
    pub codec: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Clip {
    pub id: String,
    pub video_id: String,
    pub start: f64,
    pub end: f64,
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub must_use: bool,
    pub keep_audio: bool,
    #[serde(default)]
    pub status: ClipStatus,
    #[serde(default)]
    pub created_by: Creator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ClipStatus {
    #[default]
    Accepted,
    Suggested,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Creator {
    #[default]
    Person,
    Agent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum VideoStatus {
    Queued,
    Building { progress: f64 },
    Ready { preview_path: String },
    Missing,
    Error { message: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenProject {
    pub dir: String,
    pub project: Project,
    pub statuses: HashMap<String, VideoStatus>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailedImport {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub added: Vec<Video>,
    pub failed: Vec<FailedImport>,
}

/// Payload of the `video-status` event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusEvent {
    pub project_id: String,
    pub video_id: String,
    pub status: VideoStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportResult {
    pub dir: String,
    pub clip_count: usize,
    /// Suggested clips that were not exported.
    pub suggestions_left_out: usize,
}

/// Payload of the `project-changed` event: the project as now on disk, from another writer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectChangedEvent {
    pub project_id: String,
    pub project: Project,
}

/// Payload of the `export-progress` event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportProgress {
    pub project_id: String,
    pub done: usize,
    pub total: usize,
    pub description: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_json_shape() {
        let s = serde_json::to_value(VideoStatus::Ready {
            preview_path: "/a.mp4".into(),
        })
        .unwrap();
        assert_eq!(s, serde_json::json!({"state":"ready","previewPath":"/a.mp4"}));
        let s = serde_json::to_value(VideoStatus::Building { progress: 0.5 }).unwrap();
        assert_eq!(s, serde_json::json!({"state":"building","progress":0.5}));
        let s = serde_json::to_value(VideoStatus::Queued).unwrap();
        assert_eq!(s, serde_json::json!({"state":"queued"}));
        let s = serde_json::to_value(VideoStatus::Error { message: "x".into() }).unwrap();
        assert_eq!(s, serde_json::json!({"state":"error","message":"x"}));
    }
}
