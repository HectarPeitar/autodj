use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use autodj_protocol::TrackFeatures;
use rusqlite::{Connection, OptionalExtension, params};

/// Stored cover art for one track, as decoded RGBA pixels.
pub struct StoredArt {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Stores complete feature records next to openDJ's Library tables in the Engine's SQLite database.
pub struct FeatureStore {
    db: Connection,
}

impl FeatureStore {
    pub fn open(path: &Path) -> Result<Self, String> {
        let db = Connection::open(path).map_err(|error| {
            format!(
                "failed to open feature store at {}: {error}",
                path.display()
            )
        })?;
        db.busy_timeout(Duration::from_secs(5))
            .map_err(|error| format!("failed to configure feature store: {error}"))?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS autodj_track_features (
                track_id INTEGER PRIMARY KEY,
                features TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS autodj_track_failures (
                track_id INTEGER PRIMARY KEY,
                message TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS autodj_track_art (
                track_id INTEGER PRIMARY KEY,
                width INTEGER NOT NULL,
                height INTEGER NOT NULL,
                rgba BLOB NOT NULL
            );
            DROP TABLE IF EXISTS autodj_track_waveforms;
            CREATE TABLE IF NOT EXISTS autodj_track_waveform_bins (
                track_id INTEGER PRIMARY KEY,
                slices BLOB NOT NULL
            )",
        )
        .map_err(|error| format!("failed to create feature store table: {error}"))?;
        Ok(Self { db })
    }

    pub fn save(&self, features: &TrackFeatures) -> Result<(), String> {
        let json = serde_json::to_string(features)
            .map_err(|error| format!("failed to encode feature record: {error}"))?;
        self.db
            .execute(
                "INSERT INTO autodj_track_features (track_id, features) VALUES (?1, ?2)
                 ON CONFLICT(track_id) DO UPDATE SET features = excluded.features",
                params![features.track_id as i64, json],
            )
            .map_err(|error| format!("failed to save feature record: {error}"))?;
        Ok(())
    }

    pub fn save_art(&self, track_id: usize, art: &StoredArt) -> Result<(), String> {
        self.db
            .execute(
                "INSERT INTO autodj_track_art (track_id, width, height, rgba) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(track_id) DO UPDATE SET
                    width = excluded.width,
                    height = excluded.height,
                    rgba = excluded.rgba",
                params![
                    track_id as i64,
                    i64::from(art.width),
                    i64::from(art.height),
                    art.rgba.as_slice()
                ],
            )
            .map_err(|error| format!("failed to save cover art: {error}"))?;
        Ok(())
    }

    pub fn clear_art(&self, track_id: usize) -> Result<(), String> {
        self.db
            .execute(
                "DELETE FROM autodj_track_art WHERE track_id = ?1",
                [track_id as i64],
            )
            .map_err(|error| format!("failed to clear cover art: {error}"))?;
        Ok(())
    }

    pub fn load_art(&self, track_id: usize) -> Result<Option<StoredArt>, String> {
        let row = self
            .db
            .query_row(
                "SELECT width, height, rgba FROM autodj_track_art WHERE track_id = ?1",
                [track_id as i64],
                |row| {
                    Ok(StoredArt {
                        width: row.get::<_, i64>(0)? as u32,
                        height: row.get::<_, i64>(1)? as u32,
                        rgba: row.get::<_, Vec<u8>>(2)?,
                    })
                },
            )
            .optional()
            .map_err(|error| format!("failed to read cover art: {error}"))?;
        Ok(row)
    }

    pub fn save_failure(&self, track_id: usize, message: &str) -> Result<(), String> {
        self.db
            .execute(
                "INSERT INTO autodj_track_failures (track_id, message) VALUES (?1, ?2)
                 ON CONFLICT(track_id) DO UPDATE SET message = excluded.message",
                params![track_id as i64, message],
            )
            .map_err(|error| format!("failed to save analysis failure: {error}"))?;
        Ok(())
    }

    pub fn clear_failure(&self, track_id: usize) -> Result<(), String> {
        self.db
            .execute(
                "DELETE FROM autodj_track_failures WHERE track_id = ?1",
                [track_id as i64],
            )
            .map_err(|error| format!("failed to clear analysis failure: {error}"))?;
        Ok(())
    }

    pub fn load_failures(&self) -> Result<HashMap<usize, String>, String> {
        let mut statement = self
            .db
            .prepare("SELECT track_id, message FROM autodj_track_failures")
            .map_err(|error| format!("failed to read analysis failures: {error}"))?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, i64>(0)? as usize, row.get::<_, String>(1)?))
            })
            .map_err(|error| format!("failed to read analysis failures: {error}"))?;
        let mut failures = HashMap::new();
        for row in rows {
            let (track_id, message) =
                row.map_err(|error| format!("failed to read analysis failures: {error}"))?;
            failures.insert(track_id, message);
        }
        Ok(failures)
    }

    pub fn save_waveform(&self, track_id: usize, slices: &[[u8; 8]]) -> Result<(), String> {
        let blob: Vec<u8> = slices
            .iter()
            .flat_map(|slice| slice.iter().copied())
            .collect();
        self.db
            .execute(
                "INSERT INTO autodj_track_waveform_bins (track_id, slices) VALUES (?1, ?2)
                 ON CONFLICT(track_id) DO UPDATE SET slices = excluded.slices",
                params![track_id as i64, blob],
            )
            .map_err(|error| format!("failed to save waveform summary: {error}"))?;
        Ok(())
    }

    pub fn load_waveform(&self, track_id: usize) -> Result<Option<Vec<[u8; 8]>>, String> {
        let blob: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT slices FROM autodj_track_waveform_bins WHERE track_id = ?1",
                [track_id as i64],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| format!("failed to read waveform summary: {error}"))?;
        match blob {
            Some(blob) => {
                if blob.len() % 8 != 0 {
                    return Err(format!(
                        "stored waveform summary for track {track_id} is malformed"
                    ));
                }
                let slices = blob
                    .chunks_exact(8)
                    .map(|chunk| [
                        chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6],
                        chunk[7],
                    ])
                    .collect();
                Ok(Some(slices))
            }
            None => Ok(None),
        }
    }

    pub fn load(&self, track_id: usize) -> Result<Option<TrackFeatures>, String> {
        let json: Option<String> = self
            .db
            .query_row(
                "SELECT features FROM autodj_track_features WHERE track_id = ?1",
                [track_id as i64],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| format!("failed to read feature record: {error}"))?;
        match json {
            Some(json) => serde_json::from_str(&json).map(Some).map_err(|error| {
                format!("stored feature record for track {track_id} is malformed: {error}")
            }),
            None => Ok(None),
        }
    }
}
