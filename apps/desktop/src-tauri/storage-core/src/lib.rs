//! Local Shotbeam library. Pass an app-data directory chosen by the Rust host
//! to [`Storage::open`]. Only opaque IDs and metadata are needed at the IPC boundary.

mod files;
#[cfg(test)]
mod tests;

use std::{
    collections::HashSet,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Row, Transaction, TransactionBehavior, params,
    types::ValueRef,
};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{MapAccess, Visitor, value::MapAccessDeserializer},
};
use uuid::{Uuid, Variant, Version};

const SCHEMA_VERSION: i64 = 12;
const MAX_RECENT_LIBRARY_ACTIONS: u32 = 50;
const MAX_GAME_NAME_CHARS: usize = 120;
const MIN_SHELF_DURATION_MS: u32 = 1_000;
const MAX_SHELF_DURATION_MS: u32 = 60_000;
const APPLICATION_ID: i64 = 0x5342_4541;
const MAX_IMAGE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_HOTKEY_BYTES: usize = 128;
const MAX_PROJECT_BYTES: usize = 4 * 1024 * 1024;
const MAX_PROJECT_OPERATIONS: usize = 4096;
const MAX_CAPTURE_NAME_BYTES: usize = 256;
const MAX_COLLECTION_NAME_BYTES: usize = 256;
const MAX_TAGS: usize = 32;
const MAX_TAG_BYTES: usize = 64;
const MAX_OCR_TEXT_BYTES: usize = 1024 * 1024;
const MAX_OCR_QUERY_BYTES: usize = 256;
const MAX_OCR_SEARCH_HITS: u32 = 50;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("storage I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("SQLite operation failed: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("unsupported library schema version {0}")]
    UnsupportedSchema(i64),
    #[error("database does not belong to Shotbeam")]
    ForeignDatabase,
    #[error("managed path has an unexpected file type")]
    UnsafePath,
    #[error("capture ID must be a canonical lowercase version 4 UUID")]
    InvalidCaptureId,
    #[error("capture not found")]
    CaptureNotFound,
    #[error("collection ID must be a canonical lowercase version 4 UUID")]
    InvalidCollectionId,
    #[error(
        "collection name must be nonblank, contain no control characters, and fit in 256 bytes"
    )]
    InvalidCollectionName,
    #[error("collection not found")]
    CollectionNotFound,
    #[error("select at least one capture for a batch action")]
    EmptyCaptureBatch,
    #[error("capture image is missing or does not match its metadata")]
    ImageUnavailable,
    #[error("expected a PNG with the declared nonzero dimensions and at most 128 MiB of data")]
    InvalidImage,
    #[error("expected a valid version 1 editor project for this capture, at most 4 MiB")]
    InvalidProject,
    #[error("consent is required to save recognized text")]
    OcrConsentRequired,
    #[error(
        "OCR text must be nonblank, contain no controls except tabs and line breaks, and fit in 1 MiB"
    )]
    InvalidOcrText,
    #[error(
        "OCR query must be nonblank, contain no controls except tabs and line breaks, and fit in 256 bytes"
    )]
    InvalidOcrQuery,
    #[error("invalid capture name or tags")]
    InvalidCaptureMetadata,
    #[error("hotkey must be nonblank, contain no control characters, and fit in 128 bytes")]
    InvalidHotkey,
    #[error("Quick Shelf duration must be zero or between 1000 and 60000 milliseconds")]
    InvalidShelfDuration,
    #[error("system time cannot be represented as Unix milliseconds")]
    InvalidClock,
    #[error("storage lock was poisoned")]
    LockPoisoned,
}

/// Metadata passed by the Rust capture pipeline. Dimensions are in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewCapture {
    pub width: u32,
    pub height: u32,
}

/// The stored capture metadata. `created_at_ms` is UTC Unix time in milliseconds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capture {
    pub id: String,
    pub created_at_ms: i64,
    pub width: u32,
    pub height: u32,
    pub byte_len: u64,
    /// The configured display label of the game in the foreground at capture time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub game_name: Option<String>,
}

/// User-editable capture metadata. The default is an unnamed, untagged capture.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureMetadata {
    pub favorite: bool,
    pub name: Option<String>,
    pub tags: Vec<String>,
}

/// A library entry with the original capture and its editable metadata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryCapture {
    #[serde(flatten)]
    pub capture: Capture,
    #[serde(flatten)]
    pub metadata: CaptureMetadata,
}

/// A local history entry. It never stores capture or collection identifiers or contents.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryAction {
    pub sequence: i64,
    pub occurred_at_ms: i64,
    pub kind: LibraryActionKind,
    pub affected_count: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LibraryActionKind {
    CaptureAdded,
    MetadataChanged,
    ProjectSaved,
    CaptureDeleted,
    BulkDeleted,
    FavoritesChanged,
    CollectionCreated,
    CollectionDeleted,
    AddedToCollection,
    RemovedFromCollection,
}

impl LibraryActionKind {
    fn as_str(self) -> &'static str {
        use LibraryActionKind::*;
        match self {
            CaptureAdded => "captureAdded",
            MetadataChanged => "metadataChanged",
            ProjectSaved => "projectSaved",
            CaptureDeleted => "captureDeleted",
            BulkDeleted => "bulkDeleted",
            FavoritesChanged => "favoritesChanged",
            CollectionCreated => "collectionCreated",
            CollectionDeleted => "collectionDeleted",
            AddedToCollection => "addedToCollection",
            RemovedFromCollection => "removedFromCollection",
        }
    }

    fn from_column(row: &Row<'_>, index: usize) -> rusqlite::Result<Self> {
        use LibraryActionKind::*;
        let kind: String = row.get(index)?;
        match kind.as_str() {
            "captureAdded" => Ok(CaptureAdded),
            "metadataChanged" => Ok(MetadataChanged),
            "projectSaved" => Ok(ProjectSaved),
            "captureDeleted" => Ok(CaptureDeleted),
            "bulkDeleted" => Ok(BulkDeleted),
            "favoritesChanged" => Ok(FavoritesChanged),
            "collectionCreated" => Ok(CollectionCreated),
            "collectionDeleted" => Ok(CollectionDeleted),
            "addedToCollection" => Ok(AddedToCollection),
            "removedFromCollection" => Ok(RemovedFromCollection),
            _ => Err(rusqlite::Error::InvalidColumnType(
                index,
                kind,
                rusqlite::types::Type::Text,
            )),
        }
    }
}

/// A matching capture. OCR text stays in local storage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrSearchHit {
    pub id: String,
    pub created_at_ms: i64,
    pub name: Option<String>,
}

/// A local collection of captures. A capture can belong to multiple collections.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureCollection {
    pub id: String,
    pub name: String,
    pub capture_ids: Vec<String>,
}

/// Apply one operation to a selection of captures.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CaptureBatchAction {
    AddToCollection {
        collection_id: String,
        capture_ids: Vec<String>,
    },
    RemoveFromCollection {
        collection_id: String,
        capture_ids: Vec<String>,
    },
    SetFavorite {
        capture_ids: Vec<String>,
        favorite: bool,
    },
    Delete {
        capture_ids: Vec<String>,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    En,
    Ru,
}

impl Language {
    fn as_str(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Ru => "ru",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShelfCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    #[default]
    BottomRight,
}

impl ShelfCorner {
    fn as_str(self) -> &'static str {
        match self {
            Self::TopLeft => "topLeft",
            Self::TopRight => "topRight",
            Self::BottomLeft => "bottomLeft",
            Self::BottomRight => "bottomRight",
        }
    }
}

const fn default_shelf_enabled() -> bool {
    true
}

const fn default_shelf_duration_ms() -> u32 {
    8_000
}

pub const DEFAULT_CAPTURE_HOTKEY: &str = "CommandOrControl+Shift+S";
pub const DEFAULT_ACTIVE_WINDOW_HOTKEY: &str = "Ctrl+Shift+W";
pub const DEFAULT_ACTIVE_MONITOR_HOTKEY: &str = "Ctrl+Shift+M";

fn default_active_window_hotkey() -> String {
    DEFAULT_ACTIVE_WINDOW_HOTKEY.into()
}

fn default_active_monitor_hotkey() -> String {
    DEFAULT_ACTIVE_MONITOR_HOTKEY.into()
}

/// Shortcut registration and conflict detection are handled by the host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub language: Language,
    pub hotkey: String,
    #[serde(default = "default_active_window_hotkey")]
    pub active_window_hotkey: String,
    #[serde(default = "default_active_monitor_hotkey")]
    pub active_monitor_hotkey: String,
    /// Region capture has no assigned shortcut by default.
    #[serde(default)]
    pub region_hotkey: Option<String>,
    #[serde(default)]
    pub open_editor_hotkey: Option<String>,
    #[serde(default)]
    pub open_recent_captures_hotkey: Option<String>,
    #[serde(default)]
    pub quick_game_screenshot_hotkey: Option<String>,
    #[serde(default)]
    pub toggle_game_mode_hotkey: Option<String>,
    #[serde(default)]
    pub start_replay_buffer_hotkey: Option<String>,
    #[serde(default)]
    pub save_last_replay_hotkey: Option<String>,
    #[serde(default = "default_shelf_enabled")]
    pub quick_shelf_enabled: bool,
    /// Zero disables automatic dismissal.
    #[serde(default = "default_shelf_duration_ms")]
    pub quick_shelf_duration_ms: u32,
    #[serde(default)]
    pub quick_shelf_corner: ShelfCorner,
    #[serde(default)]
    pub open_editor_after_capture: bool,
    #[serde(default)]
    pub start_in_tray: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::En,
            hotkey: DEFAULT_CAPTURE_HOTKEY.into(),
            active_window_hotkey: default_active_window_hotkey(),
            active_monitor_hotkey: default_active_monitor_hotkey(),
            region_hotkey: None,
            open_editor_hotkey: None,
            open_recent_captures_hotkey: None,
            quick_game_screenshot_hotkey: None,
            toggle_game_mode_hotkey: None,
            start_replay_buffer_hotkey: None,
            save_last_replay_hotkey: None,
            quick_shelf_enabled: default_shelf_enabled(),
            quick_shelf_duration_ms: default_shelf_duration_ms(),
            quick_shelf_corner: ShelfCorner::default(),
            open_editor_after_capture: false,
            start_in_tray: false,
        }
    }
}

/// Blocking local storage. Independent instances using the same root coordinate
/// writes and recovery through SQLite. Call from a worker when using async IPC.
pub struct Storage {
    conn: Mutex<Connection>,
    images: PathBuf,
}

impl Storage {
    /// Open or create the library under the host's trusted app-data `root`.
    /// Use an app-private directory on a local filesystem. The host must keep it
    /// protected from concurrent modification by code outside this library.
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref();
        fs::create_dir_all(root)?;
        let root = root.canonicalize()?;
        let namespace = root.join("shotbeam-storage");
        managed_directory(&namespace)?;
        // Also flush the new root's directory entry when the host created it here.
        if let Some(parent) = root.parent() {
            files::sync_directory(parent)?;
        }
        files::sync_directory(&root)?;

        let db = namespace.join("library.sqlite3");
        for path in [
            &db,
            &namespace.join("library.sqlite3-journal"),
            &namespace.join("library.sqlite3-wal"),
            &namespace.join("library.sqlite3-shm"),
        ] {
            if files::metadata(path)?.is_some_and(|metadata| !files::regular_file(&metadata)) {
                return Err(Error::UnsafePath);
            }
        }
        let mut conn = Connection::open_with_flags(
            db,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        conn.busy_timeout(Duration::from_secs(5))?;
        // Use SQLite's default rollback journal with an additional directory sync
        // for commits that remove the journal. No WAL configuration is needed.
        conn.pragma_update(None, "synchronous", "EXTRA")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        // Overwrite deleted database content, including OCR text removed by cascades.
        conn.pragma_update(None, "secure_delete", true)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        migrate(&tx)?;
        let images = namespace.join("images");
        managed_directory(&images)?;
        files::sync_directory(&namespace)?;
        recover(&tx, &images)?;
        tx.commit()?;
        Ok(Self {
            conn: Mutex::new(conn),
            images,
        })
    }

    /// Save a PNG encoded by the Rust capture pipeline. The header and dimensions
    /// are checked here. Decoding and PNG integrity checks belong to the pipeline.
    pub fn save_capture(&self, capture: NewCapture, png_bytes: &[u8]) -> Result<Capture> {
        self.save_capture_with_game_name(capture, png_bytes, None)
    }

    /// Save a capture with a display label supplied by the opted-in game tracker.
    /// A blank, invalid, or path-like label is dropped so the capture can still be saved.
    pub fn save_capture_with_game_name(
        &self,
        capture: NewCapture,
        png_bytes: &[u8],
        game_name: Option<&str>,
    ) -> Result<Capture> {
        let game_name = game_name.and_then(normalize_game_name);
        if png_bytes.len() as u64 > MAX_IMAGE_BYTES || !matches_png_header(png_bytes, capture) {
            return Err(Error::InvalidImage);
        }
        let mut conn = self.connection()?;
        check_images_directory(&self.images)?;
        // Keep this lock from before the first file write through commit, so a
        // second instance can never clean up an in-flight capture.
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id = Uuid::new_v4().to_string();
        let created_at_ms = now_ms()?;
        let byte_len = png_bytes.len() as u64;
        let temp = image_path(&self.images, &id, "tmp");
        let final_path = image_path(&self.images, &id, "png");
        if files::metadata(&final_path)?.is_some() {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(png_bytes)?;
        file.sync_all()?;
        drop(file);
        files::publish(&temp, &final_path, &self.images)?;
        tx.execute(
            "INSERT INTO captures (id, created_at_ms, width, height, byte_len, game_name)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id,
                created_at_ms,
                capture.width,
                capture.height,
                byte_len as i64,
                game_name
            ],
        )?;
        record_library_action(&tx, LibraryActionKind::CaptureAdded, 1)?;
        // Leave any failed write's file for recovery. In particular, deleting a
        // final file after a commit error could destroy an already committed image.
        tx.commit()?;
        Ok(Capture {
            id,
            created_at_ms,
            width: capture.width,
            height: capture.height,
            byte_len,
            game_name: game_name.map(str::to_owned),
        })
    }

    /// List committed captures newest first, with commit order breaking timestamp ties.
    pub fn list_captures(&self) -> Result<Vec<Capture>> {
        let conn = self.connection()?;
        let mut query = conn.prepare(
            "SELECT id, created_at_ms, width, height, byte_len, game_name FROM captures
             ORDER BY created_at_ms DESC, sequence DESC",
        )?;
        let items = query.query_map([], capture_from_row)?;
        Ok(items.collect::<rusqlite::Result<_>>()?)
    }

    /// List captures with their editable metadata in the same order as `list_captures`.
    pub fn list_library(&self) -> Result<Vec<LibraryCapture>> {
        let conn = self.connection()?;
        let mut query = conn.prepare(
            "SELECT id, created_at_ms, width, height, byte_len, game_name, favorite, name, tags
             FROM captures ORDER BY created_at_ms DESC, sequence DESC",
        )?;
        let mut rows = query.query([])?;
        let mut captures = Vec::new();
        while let Some(row) = rows.next()? {
            let tags: String = row.get(8)?;
            captures.push(LibraryCapture {
                capture: capture_from_row(row)?,
                metadata: CaptureMetadata {
                    favorite: row.get(6)?,
                    name: row.get(7)?,
                    tags: serde_json::from_str(&tags).map_err(|_| Error::InvalidCaptureMetadata)?,
                },
            });
        }
        Ok(captures)
    }

    /// List the bounded history, newest committed operation first.
    pub fn list_recent_library_actions(&self) -> Result<Vec<LibraryAction>> {
        let conn = self.connection()?;
        let mut query = conn.prepare(
            "SELECT sequence, occurred_at_ms, kind, affected_count FROM library_actions
             ORDER BY sequence DESC LIMIT ?1",
        )?;
        let actions = query.query_map([MAX_RECENT_LIBRARY_ACTIONS], |row| {
            Ok(LibraryAction {
                sequence: row.get(0)?,
                occurred_at_ms: row.get(1)?,
                kind: LibraryActionKind::from_column(row, 2)?,
                affected_count: row.get(3)?,
            })
        })?;
        Ok(actions.collect::<rusqlite::Result<_>>()?)
    }

    /// Replace a capture's metadata and return the normalized values. Names and tags
    /// are trimmed, blank names are cleared, and duplicate tags keep their first position.
    /// Names are limited to 256 UTF-8 bytes and at most 32 tags of 64 UTF-8 bytes each.
    pub fn set_capture_metadata(
        &self,
        id: &str,
        metadata: &CaptureMetadata,
    ) -> Result<CaptureMetadata> {
        check_id(id)?;
        let normalized = normalize_metadata(metadata)?;
        let tags =
            serde_json::to_string(&normalized.tags).map_err(|_| Error::InvalidCaptureMetadata)?;
        let mut conn = self.connection()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE captures SET favorite = ?2, name = ?3, tags = ?4
             WHERE id = ?1 AND (favorite IS NOT ?2 OR name IS NOT ?3 OR tags IS NOT ?4)",
            params![id, normalized.favorite, normalized.name, tags],
        )?;
        if changed > 0 {
            record_library_action(&tx, LibraryActionKind::MetadataChanged, changed)?;
        } else if !tx
            .prepare("SELECT 1 FROM captures WHERE id = ?1")?
            .exists([id])?
        {
            return Err(Error::CaptureNotFound);
        }
        tx.commit()?;
        Ok(normalized)
    }

    /// List collections by name, with each collection's captures in library order.
    pub fn list_collections(&self) -> Result<Vec<CaptureCollection>> {
        let conn = self.connection()?;
        let mut query = conn.prepare(
            "SELECT collections.id, collections.name, captures.id
             FROM collections
             LEFT JOIN collection_captures ON collection_captures.collection_id = collections.id
             LEFT JOIN captures ON captures.id = collection_captures.capture_id
             ORDER BY collections.name COLLATE NOCASE, collections.id,
                      captures.created_at_ms DESC, captures.sequence DESC",
        )?;
        let mut rows = query.query([])?;
        let mut collections: Vec<CaptureCollection> = Vec::new();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            if collections
                .last()
                .is_none_or(|collection| collection.id != id)
            {
                collections.push(CaptureCollection {
                    id,
                    name: row.get(1)?,
                    capture_ids: Vec::new(),
                });
            }
            if let Some(capture_id) = row.get(2)? {
                collections.last_mut().unwrap().capture_ids.push(capture_id);
            }
        }
        Ok(collections)
    }

    /// Create an empty collection with a trimmed, nonblank name.
    pub fn create_collection(&self, name: &str) -> Result<CaptureCollection> {
        let trimmed = name.trim();
        if trimmed.is_empty()
            || name.len() > MAX_COLLECTION_NAME_BYTES
            || name.chars().any(char::is_control)
        {
            return Err(Error::InvalidCollectionName);
        }
        let id = Uuid::new_v4().to_string();
        let mut conn = self.connection()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO collections (id, name) VALUES (?1, ?2)",
            params![id, trimmed],
        )?;
        record_library_action(&tx, LibraryActionKind::CollectionCreated, 1)?;
        tx.commit()?;
        Ok(CaptureCollection {
            id,
            name: trimmed.into(),
            capture_ids: Vec::new(),
        })
    }

    /// Delete a collection and its membership links, keeping the captures.
    pub fn delete_collection(&self, collection_id: &str) -> Result<()> {
        check_collection_id(collection_id)?;
        let mut conn = self.connection()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.execute("DELETE FROM collections WHERE id = ?1", [collection_id])? == 0 {
            return Err(Error::CollectionNotFound);
        }
        record_library_action(&tx, LibraryActionKind::CollectionDeleted, 1)?;
        tx.commit()?;
        Ok(())
    }

    /// Apply a batch atomically. Duplicate capture IDs are ignored, and every
    /// distinct ID must refer to an existing capture. Membership changes are idempotent.
    pub fn apply_capture_batch(&self, action: &CaptureBatchAction) -> Result<()> {
        use CaptureBatchAction::*;

        let (capture_ids, collection_id) = match action {
            AddToCollection {
                capture_ids,
                collection_id,
            }
            | RemoveFromCollection {
                capture_ids,
                collection_id,
            } => {
                check_collection_id(collection_id)?;
                (capture_ids, Some(collection_id))
            }
            SetFavorite { capture_ids, .. } | Delete { capture_ids } => (capture_ids, None),
        };
        if capture_ids.is_empty() {
            return Err(Error::EmptyCaptureBatch);
        }
        let mut seen = HashSet::new();
        let mut ids = Vec::new();
        for id in capture_ids.iter().map(String::as_str) {
            if seen.insert(id) {
                check_id(id)?;
                ids.push(id);
            }
        }
        if matches!(action, Delete { .. }) {
            return self.remove_captures(&ids, LibraryActionKind::BulkDeleted);
        }

        let mut conn = self.connection()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (kind, changed) = {
            if let Some(id) = collection_id
                && !tx
                    .prepare("SELECT 1 FROM collections WHERE id = ?1")?
                    .exists([id])?
            {
                return Err(Error::CollectionNotFound);
            }
            let mut capture_exists = tx.prepare("SELECT 1 FROM captures WHERE id = ?1")?;
            let (kind, sql, extra) = match action {
                AddToCollection { collection_id, .. } => (
                    LibraryActionKind::AddedToCollection,
                    "INSERT INTO collection_captures (capture_id, collection_id) VALUES (?1, ?2)
                     ON CONFLICT (collection_id, capture_id) DO NOTHING",
                    collection_id as &dyn rusqlite::ToSql,
                ),
                RemoveFromCollection { collection_id, .. } => (
                    LibraryActionKind::RemovedFromCollection,
                    "DELETE FROM collection_captures WHERE capture_id = ?1 AND collection_id = ?2",
                    collection_id as &dyn rusqlite::ToSql,
                ),
                SetFavorite { favorite, .. } => (
                    LibraryActionKind::FavoritesChanged,
                    "UPDATE captures SET favorite = ?2 WHERE id = ?1 AND favorite IS NOT ?2",
                    favorite as &dyn rusqlite::ToSql,
                ),
                Delete { .. } => unreachable!(),
            };
            let mut apply = tx.prepare(sql)?;
            let mut changed = 0;
            for id in ids {
                if !capture_exists.exists([id])? {
                    return Err(Error::CaptureNotFound);
                }
                changed += apply.execute(params![id, extra])?;
            }
            (kind, changed)
        };
        if changed > 0 {
            record_library_action(&tx, kind, changed)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Read the saved editor JSON, or `None` for an existing capture without edits.
    pub fn read_project(&self, id: &str) -> Result<Option<String>> {
        check_id(id)?;
        let conn = self.connection()?;
        let mut query = conn.prepare(
            "SELECT c.width, c.height, p.document FROM captures c
             LEFT JOIN capture_projects p ON p.capture_id = c.id WHERE c.id = ?1",
        )?;
        let mut rows = query.query([id])?;
        let row = rows.next()?.ok_or(Error::CaptureNotFound)?;
        let source = NewCapture {
            width: row.get(0)?,
            height: row.get(1)?,
        };
        match row.get_ref(2)? {
            ValueRef::Null => Ok(None),
            ValueRef::Blob(bytes) if bytes.len() <= MAX_PROJECT_BYTES => {
                let document = std::str::from_utf8(bytes).map_err(|_| Error::InvalidProject)?;
                validate_project(document, source)?;
                Ok(Some(document.to_owned()))
            }
            _ => Err(Error::InvalidProject),
        }
    }

    /// Store up to 4 MiB of UTF-8 editor JSON separately from the original image.
    /// The version 1 document must match the capture's dimensions and contain at most 4,096 operations.
    pub fn save_project(&self, id: &str, document: &str) -> Result<()> {
        check_id(id)?;
        let project = parse_project(document)?;
        let mut conn = self.connection()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let source = tx
            .query_row(
                "SELECT width, height FROM captures WHERE id = ?1",
                [id],
                |row| {
                    Ok(NewCapture {
                        width: row.get(0)?,
                        height: row.get(1)?,
                    })
                },
            )
            .optional()?
            .ok_or(Error::CaptureNotFound)?;
        if !project.valid_for(source) {
            return Err(Error::InvalidProject);
        }
        let changed = tx.execute(
            "INSERT INTO capture_projects (capture_id, document) VALUES (?1, ?2)
             ON CONFLICT(capture_id) DO UPDATE SET document = excluded.document
             WHERE capture_projects.document IS NOT excluded.document",
            params![id, document.as_bytes()],
        )?;
        if changed > 0 {
            record_library_action(&tx, LibraryActionKind::ProjectSaved, changed)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Replace the locally searchable text for an existing capture with explicit consent.
    /// Only the normalized search text is stored, and no recognition is performed here.
    pub fn save_ocr_text(&self, id: &str, text: &str, consent: bool) -> Result<()> {
        if !consent {
            return Err(Error::OcrConsentRequired);
        }
        check_id(id)?;
        let text = normalize_ocr_text(text, MAX_OCR_TEXT_BYTES).ok_or(Error::InvalidOcrText)?;
        if self.connection()?.execute(
            "INSERT INTO capture_ocr_text (capture_id, search_text)
             SELECT id, ?2 FROM captures WHERE id = ?1
             ON CONFLICT(capture_id) DO UPDATE SET search_text = excluded.search_text",
            params![id, text],
        )? == 0
        {
            return Err(Error::CaptureNotFound);
        }
        Ok(())
    }

    /// Find up to 50 captures by literal substring in saved OCR text, newest first.
    /// Text and queries are Unicode-lowercased with whitespace collapsed.
    pub fn search_ocr(&self, query: &str) -> Result<Vec<OcrSearchHit>> {
        let query = normalize_ocr_text(query, MAX_OCR_QUERY_BYTES).ok_or(Error::InvalidOcrQuery)?;
        let conn = self.connection()?;
        let mut statement = conn.prepare(
            "SELECT c.id, c.created_at_ms, c.name FROM capture_ocr_text o
             JOIN captures c ON c.id = o.capture_id
             WHERE instr(o.search_text, ?1) > 0
             ORDER BY c.created_at_ms DESC, c.sequence DESC LIMIT ?2",
        )?;
        let rows = statement.query_map(params![query, MAX_OCR_SEARCH_HITS], |row| {
            Ok(OcrSearchHit {
                id: row.get(0)?,
                created_at_ms: row.get(1)?,
                name: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Clear OCR text for one existing capture, or the entire index with `None`.
    pub fn clear_ocr_text(&self, id: Option<&str>) -> Result<()> {
        if let Some(id) = id {
            check_id(id)?;
            let mut conn = self.connection()?;
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if !tx
                .prepare("SELECT 1 FROM captures WHERE id = ?1")?
                .exists([id])?
            {
                return Err(Error::CaptureNotFound);
            }
            tx.execute("DELETE FROM capture_ocr_text WHERE capture_id = ?1", [id])?;
            tx.commit()?;
        } else {
            self.connection()?
                .execute("DELETE FROM capture_ocr_text", [])?;
        }
        Ok(())
    }

    /// Remove the capture and associated project and OCR text. Interrupted image cleanup
    /// is retried on the next open, after SQLite confirms the row was deleted.
    pub fn remove_capture(&self, id: &str) -> Result<()> {
        check_id(id)?;
        self.remove_captures(&[id], LibraryActionKind::CaptureDeleted)
    }

    fn remove_captures(&self, ids: &[&str], kind: LibraryActionKind) -> Result<()> {
        let mut conn = self.connection()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut delete = tx.prepare("DELETE FROM captures WHERE id = ?1")?;
            for id in ids {
                if delete.execute([id])? == 0 {
                    return Err(Error::CaptureNotFound);
                }
            }
        }
        check_images_directory(&self.images)?;
        for id in ids {
            let path = image_path(&self.images, id, "png");
            if files::metadata(&path)?.is_some_and(|m| !files::regular_file(&m)) {
                return Err(Error::UnsafePath);
            }
        }
        record_library_action(&tx, kind, ids.len())?;
        tx.commit()?;

        // The committed row deletion defines success. Leave orphans for recovery
        // if cleanup cannot run now (for instance, an image is in use).
        let _ = cleanup_removed_images(&mut conn, &self.images, ids);
        Ok(())
    }

    /// Read up to 128 MiB of PNG data for a committed, canonical capture ID.
    pub fn read_image(&self, id: &str) -> Result<Vec<u8>> {
        if !valid_id(id) {
            return Err(Error::InvalidCaptureId);
        }
        let conn = self.connection()?;
        let (byte_len, capture): (u64, NewCapture) = conn
            .query_row(
                "SELECT byte_len, width, height FROM captures WHERE id = ?1",
                [id],
                |row| {
                    Ok((
                        u64::from(row.get::<_, u32>(0)?),
                        NewCapture {
                            width: row.get(1)?,
                            height: row.get(2)?,
                        },
                    ))
                },
            )
            .optional()?
            .ok_or(Error::CaptureNotFound)?;
        check_images_directory(&self.images)?;
        let path = image_path(&self.images, id, "png");
        if byte_len > MAX_IMAGE_BYTES
            || !files::metadata(&path)?.is_some_and(|m| files::regular_file(&m))
        {
            return Err(Error::ImageUnavailable);
        }
        let file = files::open_image(&path).map_err(|err| match err.kind() {
            io::ErrorKind::NotFound => Error::ImageUnavailable,
            _ => Error::Io(err),
        })?;
        let metadata = file.metadata()?;
        if !files::regular_file(&metadata) || metadata.len() != byte_len {
            return Err(Error::ImageUnavailable);
        }
        let mut bytes = Vec::with_capacity(byte_len as usize);
        file.take(byte_len + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != byte_len || !matches_png_header(&bytes, capture) {
            return Err(Error::ImageUnavailable);
        }
        Ok(bytes)
    }

    /// Read the saved desktop settings.
    pub fn get_settings(&self) -> Result<Settings> {
        let conn = self.connection()?;
        Ok(conn.query_row(
            "SELECT language, hotkey, quick_shelf_enabled, quick_shelf_duration_ms, quick_shelf_corner,
                    active_window_hotkey, active_monitor_hotkey, region_hotkey, open_editor_after_capture,
                    open_editor_hotkey, open_recent_captures_hotkey, quick_game_screenshot_hotkey,
                    toggle_game_mode_hotkey, start_replay_buffer_hotkey, save_last_replay_hotkey,
                    start_in_tray
             FROM settings WHERE singleton = 1",
            [],
            |row| {
                let language = match row.get_ref(0)?.as_str()? {
                    "en" => Language::En,
                    "ru" => Language::Ru,
                    _ => return Err(rusqlite::Error::InvalidQuery),
                };
                let quick_shelf_corner = match row.get_ref(4)?.as_str()? {
                    "topLeft" => ShelfCorner::TopLeft,
                    "topRight" => ShelfCorner::TopRight,
                    "bottomLeft" => ShelfCorner::BottomLeft,
                    "bottomRight" => ShelfCorner::BottomRight,
                    _ => return Err(rusqlite::Error::InvalidQuery),
                };
                Ok(Settings {
                    language,
                    hotkey: row.get(1)?,
                    quick_shelf_enabled: row.get(2)?,
                    quick_shelf_duration_ms: row.get(3)?,
                    quick_shelf_corner,
                    active_window_hotkey: row.get(5)?,
                    active_monitor_hotkey: row.get(6)?,
                    region_hotkey: row.get(7)?,
                    open_editor_after_capture: row.get(8)?,
                    open_editor_hotkey: row.get(9)?,
                    open_recent_captures_hotkey: row.get(10)?,
                    quick_game_screenshot_hotkey: row.get(11)?,
                    toggle_game_mode_hotkey: row.get(12)?,
                    start_replay_buffer_hotkey: row.get(13)?,
                    save_last_replay_hotkey: row.get(14)?,
                    start_in_tray: row.get(15)?,
                })
            },
        )?)
    }

    /// Update all settings atomically. Shortcut strings are stored verbatim.
    pub fn set_settings(&self, settings: &Settings) -> Result<()> {
        if [
            settings.hotkey.as_str(),
            &settings.active_window_hotkey,
            &settings.active_monitor_hotkey,
        ]
        .into_iter()
        .chain(settings.region_hotkey.as_deref())
        .chain(settings.open_editor_hotkey.as_deref())
        .chain(settings.open_recent_captures_hotkey.as_deref())
        .chain(settings.quick_game_screenshot_hotkey.as_deref())
        .chain(settings.toggle_game_mode_hotkey.as_deref())
        .chain(settings.start_replay_buffer_hotkey.as_deref())
        .chain(settings.save_last_replay_hotkey.as_deref())
        .any(|key| {
            key.len() > MAX_HOTKEY_BYTES
                || key.trim().is_empty()
                || key.chars().any(char::is_control)
        }) {
            return Err(Error::InvalidHotkey);
        }
        let duration = settings.quick_shelf_duration_ms;
        if duration != 0 && !(MIN_SHELF_DURATION_MS..=MAX_SHELF_DURATION_MS).contains(&duration) {
            return Err(Error::InvalidShelfDuration);
        }
        self.connection()?.execute(
            "UPDATE settings SET language = ?1, hotkey = ?2, quick_shelf_enabled = ?3,
                quick_shelf_duration_ms = ?4, quick_shelf_corner = ?5, active_window_hotkey = ?6,
                active_monitor_hotkey = ?7, region_hotkey = ?8, open_editor_after_capture = ?9,
                open_editor_hotkey = ?10, open_recent_captures_hotkey = ?11,
                quick_game_screenshot_hotkey = ?12, toggle_game_mode_hotkey = ?13,
                start_replay_buffer_hotkey = ?14, save_last_replay_hotkey = ?15, start_in_tray = ?16
             WHERE singleton = 1",
            params![
                settings.language.as_str(),
                settings.hotkey,
                settings.quick_shelf_enabled,
                duration,
                settings.quick_shelf_corner.as_str(),
                settings.active_window_hotkey,
                settings.active_monitor_hotkey,
                settings.region_hotkey,
                settings.open_editor_after_capture,
                settings.open_editor_hotkey,
                settings.open_recent_captures_hotkey,
                settings.quick_game_screenshot_hotkey,
                settings.toggle_game_mode_hotkey,
                settings.start_replay_buffer_hotkey,
                settings.save_last_replay_hotkey,
                settings.start_in_tray,
            ],
        )?;
        Ok(())
    }

    fn connection(&self) -> Result<MutexGuard<'_, Connection>> {
        self.conn.lock().map_err(|_| Error::LockPoisoned)
    }
}

fn migrate(tx: &Transaction<'_>) -> Result<()> {
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if !(0..=SCHEMA_VERSION).contains(&version) {
        return Err(Error::UnsupportedSchema(version));
    }
    let application: i64 = tx.pragma_query_value(None, "application_id", |row| row.get(0))?;
    if version == 0 {
        if application != 0
            || tx.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_schema)", [], |row| {
                row.get::<_, bool>(0)
            })?
        {
            return Err(Error::ForeignDatabase);
        }
        create_initial_schema(tx)?;
    } else if application != APPLICATION_ID {
        return Err(Error::ForeignDatabase);
    }
    if version < 2 {
        tx.execute_batch(
            "ALTER TABLE captures ADD COLUMN favorite INTEGER NOT NULL DEFAULT 0 CHECK (favorite IN (0, 1));
             ALTER TABLE captures ADD COLUMN name TEXT;
             ALTER TABLE captures ADD COLUMN tags TEXT NOT NULL DEFAULT '[]';
             CREATE TABLE capture_projects (
                 capture_id TEXT PRIMARY KEY REFERENCES captures(id) ON DELETE CASCADE,
                 document BLOB NOT NULL CHECK (length(document) BETWEEN 1 AND 4194304)
             ) STRICT;",
        )?;
    }
    if version < 3 {
        tx.execute_batch(
            "CREATE TABLE collections (
                 id TEXT PRIMARY KEY,
                 name TEXT NOT NULL CHECK (length(CAST(name AS BLOB)) BETWEEN 1 AND 256)
             ) STRICT;
             CREATE TABLE collection_captures (
                 collection_id TEXT NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
                 capture_id TEXT NOT NULL REFERENCES captures(id) ON DELETE CASCADE,
                 PRIMARY KEY (collection_id, capture_id)
             ) STRICT, WITHOUT ROWID;
             CREATE INDEX collection_captures_by_capture ON collection_captures (capture_id);",
        )?;
    }
    if version < 4 {
        tx.execute_batch(&format!(
            "CREATE TABLE capture_ocr_text (
                 capture_id TEXT PRIMARY KEY REFERENCES captures(id) ON DELETE CASCADE,
                 search_text TEXT NOT NULL CHECK (length(CAST(search_text AS BLOB)) BETWEEN 1 AND {MAX_OCR_TEXT_BYTES})
             ) STRICT, WITHOUT ROWID;"
        ))?;
    }
    if version < 5 {
        let defaults = Settings::default();
        let enabled = u8::from(defaults.quick_shelf_enabled);
        let duration = defaults.quick_shelf_duration_ms;
        let corner = defaults.quick_shelf_corner.as_str();
        tx.execute_batch(&format!(
            "ALTER TABLE settings ADD COLUMN quick_shelf_enabled INTEGER NOT NULL DEFAULT {enabled}
                 CHECK (quick_shelf_enabled IN (0, 1));
             ALTER TABLE settings ADD COLUMN quick_shelf_duration_ms INTEGER NOT NULL DEFAULT {duration}
                 CHECK (quick_shelf_duration_ms = 0 OR quick_shelf_duration_ms BETWEEN {MIN_SHELF_DURATION_MS} AND {MAX_SHELF_DURATION_MS});
             ALTER TABLE settings ADD COLUMN quick_shelf_corner TEXT NOT NULL DEFAULT '{corner}'
                 CHECK (quick_shelf_corner IN ('topLeft', 'topRight', 'bottomLeft', 'bottomRight'));"
        ))?;
    }
    if version < 6 {
        tx.execute_batch(&format!(
            "ALTER TABLE captures ADD COLUMN game_name TEXT
             CHECK (game_name IS NULL OR length(game_name) BETWEEN 1 AND {MAX_GAME_NAME_CHARS});"
        ))?;
    }
    if version < 7 {
        tx.execute_batch(&format!(
            "ALTER TABLE settings ADD COLUMN active_window_hotkey TEXT NOT NULL DEFAULT '{DEFAULT_ACTIVE_WINDOW_HOTKEY}';
             ALTER TABLE settings ADD COLUMN active_monitor_hotkey TEXT NOT NULL DEFAULT '{DEFAULT_ACTIVE_MONITOR_HOTKEY}';
             ALTER TABLE settings ADD COLUMN region_hotkey TEXT;"
        ))?;
    }
    if version < 8 {
        tx.execute_batch(
            "CREATE TABLE library_actions (
                 sequence INTEGER PRIMARY KEY,
                 occurred_at_ms INTEGER NOT NULL CHECK (occurred_at_ms >= 0),
                 kind TEXT NOT NULL CHECK (kind IN (
                     'captureAdded', 'metadataChanged', 'projectSaved', 'captureDeleted', 'bulkDeleted',
                     'favoritesChanged', 'collectionCreated', 'collectionDeleted',
                     'addedToCollection', 'removedFromCollection'
                 )),
                 affected_count INTEGER NOT NULL CHECK (affected_count > 0)
             ) STRICT;",
        )?;
    }
    if version < 9 {
        tx.execute_batch(
            "ALTER TABLE settings ADD COLUMN open_editor_after_capture INTEGER NOT NULL DEFAULT 0
                 CHECK (open_editor_after_capture IN (0, 1));",
        )?;
    }
    if version < 10 {
        tx.execute_batch(
            "ALTER TABLE settings ADD COLUMN open_editor_hotkey TEXT;
             ALTER TABLE settings ADD COLUMN open_recent_captures_hotkey TEXT;",
        )?;
    }
    if version < 11 {
        tx.execute_batch(
            "ALTER TABLE settings ADD COLUMN quick_game_screenshot_hotkey TEXT;
             ALTER TABLE settings ADD COLUMN toggle_game_mode_hotkey TEXT;
             ALTER TABLE settings ADD COLUMN start_replay_buffer_hotkey TEXT;
             ALTER TABLE settings ADD COLUMN save_last_replay_hotkey TEXT;",
        )?;
    }
    if version < 12 {
        tx.execute_batch(
            "ALTER TABLE settings ADD COLUMN start_in_tray INTEGER NOT NULL DEFAULT 0
                 CHECK (start_in_tray IN (0, 1));",
        )?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    Ok(())
}

fn now_ms() -> Result<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|age| i64::try_from(age.as_millis()).ok())
        .ok_or(Error::InvalidClock)
}

fn record_library_action(
    tx: &Transaction<'_>,
    kind: LibraryActionKind,
    affected_count: usize,
) -> Result<()> {
    tx.execute(
        "INSERT INTO library_actions (occurred_at_ms, kind, affected_count) VALUES (?1, ?2, ?3)",
        params![now_ms()?, kind.as_str(), affected_count as i64],
    )?;
    tx.execute(
        "DELETE FROM library_actions WHERE sequence <= (
             SELECT sequence FROM library_actions ORDER BY sequence DESC LIMIT 1 OFFSET ?1
         )",
        [MAX_RECENT_LIBRARY_ACTIONS],
    )?;
    Ok(())
}

fn create_initial_schema(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE captures (
            sequence INTEGER PRIMARY KEY,
            id TEXT NOT NULL UNIQUE,
            created_at_ms INTEGER NOT NULL CHECK (created_at_ms >= 0),
            width INTEGER NOT NULL CHECK (width BETWEEN 1 AND 2147483647),
            height INTEGER NOT NULL CHECK (height BETWEEN 1 AND 2147483647),
            byte_len INTEGER NOT NULL CHECK (byte_len BETWEEN 33 AND 134217728)
        ) STRICT;
        CREATE INDEX captures_recent ON captures (created_at_ms DESC, sequence DESC);
        CREATE TABLE settings (
            singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
            language TEXT NOT NULL CHECK (language IN ('en', 'ru')),
            hotkey TEXT NOT NULL
        ) STRICT;",
    )?;
    let defaults = Settings::default();
    tx.execute(
        "INSERT INTO settings (singleton, language, hotkey) VALUES (1, ?1, ?2)",
        params![defaults.language.as_str(), defaults.hotkey],
    )?;
    tx.pragma_update(None, "application_id", APPLICATION_ID)?;
    Ok(())
}

fn capture_from_row(row: &Row<'_>) -> rusqlite::Result<Capture> {
    Ok(Capture {
        id: row.get(0)?,
        created_at_ms: row.get(1)?,
        width: row.get(2)?,
        height: row.get(3)?,
        byte_len: u64::from(row.get::<_, u32>(4)?),
        game_name: row.get(5)?,
    })
}

fn normalize_game_name(name: &str) -> Option<&str> {
    let label = name.trim();
    let bytes = label.as_bytes();
    let looks_like_path = label.starts_with(['/', '\\'])
        || (bytes.first().is_some_and(u8::is_ascii_alphabetic)
            && bytes.get(1) == Some(&b':')
            && bytes
                .get(2)
                .is_some_and(|byte| matches!(byte, b'/' | b'\\')));
    if label.is_empty()
        || label.chars().take(MAX_GAME_NAME_CHARS + 1).count() > MAX_GAME_NAME_CHARS
        || name.chars().any(char::is_control)
        || looks_like_path
    {
        return None;
    }
    Some(label)
}

fn normalize_ocr_text(text: &str, max_bytes: usize) -> Option<String> {
    if text.len() > max_bytes
        || text
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\r' | '\n'))
    {
        return None;
    }
    let mut normalized = String::new();
    for word in text.split_whitespace() {
        if !normalized.is_empty() {
            normalized.push(' ');
        }
        // Map characters individually so casing does not depend on word boundaries.
        normalized.extend(word.chars().flat_map(char::to_lowercase));
        if normalized.len() > max_bytes {
            return None;
        }
    }
    (!normalized.is_empty()).then_some(normalized)
}

fn normalize_metadata(metadata: &CaptureMetadata) -> Result<CaptureMetadata> {
    let name = match &metadata.name {
        Some(name) if name.len() > MAX_CAPTURE_NAME_BYTES || name.chars().any(char::is_control) => {
            return Err(Error::InvalidCaptureMetadata);
        }
        Some(name) if !name.trim().is_empty() => Some(name.trim().to_owned()),
        _ => None,
    };
    if metadata.tags.len() > MAX_TAGS {
        return Err(Error::InvalidCaptureMetadata);
    }
    let mut tags = Vec::with_capacity(metadata.tags.len());
    for tag in &metadata.tags {
        if tag.len() > MAX_TAG_BYTES || tag.chars().any(char::is_control) || tag.trim().is_empty() {
            return Err(Error::InvalidCaptureMetadata);
        }
        let tag = tag.trim();
        if !tags.iter().any(|existing| existing == tag) {
            tags.push(tag.to_owned());
        }
    }
    Ok(CaptureMetadata {
        favorite: metadata.favorite,
        name,
        tags,
    })
}

fn cleanup_removed_images(conn: &mut Connection, images: &Path, ids: &[&str]) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    check_images_directory(images)?;
    let mut lookup = tx.prepare("SELECT 1 FROM captures WHERE id = ?1")?;
    let mut removed = false;
    for id in ids {
        let path = image_path(images, id, "png");
        if !lookup.exists([id])?
            && files::metadata(&path)?.is_some_and(|m| files::regular_file(&m))
            && fs::remove_file(path).is_ok()
        {
            removed = true;
        }
    }
    if removed {
        files::sync_directory(images)?;
    }
    drop(lookup);
    tx.commit()?;
    Ok(())
}

fn recover(tx: &Transaction<'_>, images: &Path) -> Result<()> {
    // SQLite recovers its journal before the transaction begins. A temp file or
    // an unreferenced final file marks an interrupted write. Missing final files
    // invalidate rows. Preserve unexpected entries, including directories and links.
    let mut lookup = tx.prepare("SELECT 1 FROM captures WHERE id = ?1")?;
    let mut removed_file = false;
    for entry in fs::read_dir(images)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some((id, extension)) = name
            .to_str()
            .and_then(|s| s.strip_prefix("capture-"))
            .and_then(|s| s.rsplit_once('.'))
        else {
            continue;
        };
        if !matches!(extension, "tmp" | "png") || !valid_id(id) {
            continue;
        }
        let path = entry.path();
        if files::metadata(&path)?.is_some_and(|m| files::regular_file(&m))
            && (extension == "tmp" || !lookup.exists([id])?)
        {
            fs::remove_file(path)?;
            removed_file = true;
        }
    }
    if removed_file {
        files::sync_directory(images)?;
    }

    let mut rows = tx.prepare("SELECT id FROM captures")?;
    let ids = rows
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut delete = tx.prepare("DELETE FROM captures WHERE id = ?1")?;
    for id in ids {
        if !valid_id(&id) || files::metadata(&image_path(images, &id, "png"))?.is_none() {
            delete.execute([id])?;
        }
    }
    Ok(())
}

fn managed_directory(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => check_images_directory(path),
        Err(err) => Err(err.into()),
    }
}

fn check_images_directory(path: &Path) -> Result<()> {
    if files::metadata(path)?.is_some_and(|m| m.is_dir() && !files::is_indirect(&m)) {
        Ok(())
    } else {
        Err(Error::UnsafePath)
    }
}

// The editor's version 1 format is defined in src/editor/model.ts. The current
// dimensions are checked after each transform because subsequent operations
// use the transformed coordinate space.
#[derive(Deserialize)]
struct Project {
    version: u32,
    #[serde(deserialize_with = "deserialize_object")]
    source: NewCapture,
    operations: Vec<Object<Operation>>,
    #[serde(default, deserialize_with = "deserialize_framing")]
    framing: Option<Framing>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Framing {
    padding: u32,
    border_width: u32,
    border_color: String,
    background: String,
    shadow: u32,
}

fn deserialize_framing<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<Framing>, D::Error> {
    deserialize_object(deserializer).map(Some)
}

impl Framing {
    fn fits(&self, canvas: NewCapture) -> bool {
        if self.padding > 256
            || self.border_width > 64
            || self.shadow > 64
            || !valid_color(&self.border_color)
            || !(self.background == "transparent" || valid_color(&self.background))
        {
            return false;
        }
        let extra = 2 * (self.padding + self.border_width + 2 * self.shadow);
        let Some(width) = canvas.width.checked_add(extra) else {
            return false;
        };
        let Some(height) = canvas.height.checked_add(extra) else {
            return false;
        };
        valid_output_size(NewCapture { width, height })
    }
}

// Derived struct deserializers accept positional sequences. The editor uses
// named properties, so constrain these values to JSON objects.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        deserialize_object(deserializer).map(Self)
    }
}

fn deserialize_object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> std::result::Result<T, D::Error> {
    struct ObjectVisitor<T>(std::marker::PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
        type Value = T;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a JSON object")
        }

        fn visit_map<M: MapAccess<'de>>(self, map: M) -> std::result::Result<T, M::Error> {
            T::deserialize(MapAccessDeserializer::new(map))
        }
    }

    deserializer.deserialize_map(ObjectVisitor(std::marker::PhantomData))
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Operation {
    Arrow(Shape),
    Line(Shape),
    Rectangle(Shape),
    #[serde(rename = "roundedRectangle")]
    RoundedRectangle(Shape),
    Ellipse(Shape),
    Freehand(Stroke),
    Marker(Stroke),
    Highlighter {
        color: String,
        size: f64,
        points: Vec<Object<Point>>,
        opacity: f64,
    },
    Sticker {
        #[serde(deserialize_with = "deserialize_object")]
        at: Point,
        #[serde(rename = "symbol")]
        _symbol: StickerSymbol,
        size: f64,
    },
    Magnifier {
        #[serde(deserialize_with = "deserialize_object")]
        rect: Rect,
        zoom: f64,
    },
    Text {
        color: String,
        size: f64,
        #[serde(deserialize_with = "deserialize_object")]
        at: Point,
        text: String,
        font: Option<String>,
    },
    Step {
        color: String,
        size: f64,
        #[serde(deserialize_with = "deserialize_object")]
        at: Point,
        number: u64,
    },
    Blur(Effect),
    Pixelate(Effect),
    Crop {
        #[serde(deserialize_with = "deserialize_object")]
        rect: Rect,
    },
    Rotate {
        direction: Rotation,
    },
    Flip {
        axis: Axis,
    },
    Resize(NewCapture),
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Rotation {
    Clockwise,
    Counterclockwise,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Axis {
    Horizontal,
    Vertical,
}

#[derive(Deserialize)]
struct Shape {
    color: String,
    size: f64,
    #[serde(deserialize_with = "deserialize_object")]
    from: Point,
    #[serde(deserialize_with = "deserialize_object")]
    to: Point,
}

#[derive(Deserialize)]
struct Stroke {
    color: String,
    size: f64,
    points: Vec<Object<Point>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum StickerSymbol {
    ThumbsUp,
    Check,
    Cross,
    Star,
    Warning,
}

#[derive(Deserialize)]
struct Effect {
    #[serde(deserialize_with = "deserialize_object")]
    rect: Rect,
    strength: f64,
}

#[derive(Deserialize)]
struct Point {
    x: f64,
    y: f64,
}

impl Point {
    fn fits(&self, canvas: NewCapture) -> bool {
        (0.0..=f64::from(canvas.width)).contains(&self.x)
            && (0.0..=f64::from(canvas.height)).contains(&self.y)
    }
}

#[derive(Deserialize)]
struct Rect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl Rect {
    fn fits(&self, canvas: NewCapture) -> bool {
        self.width > 0
            && self.height > 0
            && self
                .x
                .checked_add(self.width)
                .is_some_and(|end| end <= canvas.width)
            && self
                .y
                .checked_add(self.height)
                .is_some_and(|end| end <= canvas.height)
    }
}

impl Project {
    fn valid_for(&self, source: NewCapture) -> bool {
        if self.version != 1
            || self.source != source
            || self.operations.len() > MAX_PROJECT_OPERATIONS
        {
            return false;
        }
        let mut canvas = source;
        self.operations
            .iter()
            .all(|Object(operation)| operation.apply(&mut canvas))
            && self
                .framing
                .as_ref()
                .is_none_or(|framing| framing.fits(canvas))
    }
}

impl Operation {
    fn apply(&self, canvas: &mut NewCapture) -> bool {
        match self {
            Self::Arrow(shape)
            | Self::Line(shape)
            | Self::Rectangle(shape)
            | Self::RoundedRectangle(shape)
            | Self::Ellipse(shape) => {
                valid_ink(&shape.color, shape.size)
                    && shape.from.fits(*canvas)
                    && shape.to.fits(*canvas)
            }
            Self::Freehand(stroke) | Self::Marker(stroke) => {
                valid_ink(&stroke.color, stroke.size) && valid_points(&stroke.points, *canvas)
            }
            Self::Highlighter {
                color,
                size,
                points,
                opacity,
            } => {
                valid_ink(color, *size)
                    && valid_points(points, *canvas)
                    && (0.1..=0.8).contains(opacity)
            }
            Self::Sticker { at, size, .. } => at.fits(*canvas) && (1.0..=256.0).contains(size),
            Self::Magnifier { rect, zoom } => rect.fits(*canvas) && (1.5..=4.0).contains(zoom),
            Self::Text {
                color,
                size,
                at,
                text,
                font,
            } => {
                valid_ink(color, *size)
                    && at.fits(*canvas)
                    && !text.trim().is_empty()
                    && text.encode_utf16().take(501).count() <= 500
                    && font
                        .as_deref()
                        .is_none_or(|value| matches!(value, "sans" | "serif" | "monospace"))
            }
            Self::Step {
                color,
                size,
                at,
                number,
            } => {
                valid_ink(color, *size)
                    && at.fits(*canvas)
                    && (1..=9_007_199_254_740_991).contains(number)
            }
            Self::Blur(effect) | Self::Pixelate(effect) => {
                effect.rect.fits(*canvas) && (1.0..=64.0).contains(&effect.strength)
            }
            Self::Crop { rect } if rect.fits(*canvas) => {
                *canvas = NewCapture {
                    width: rect.width,
                    height: rect.height,
                };
                true
            }
            Self::Rotate {
                direction: Rotation::Clockwise | Rotation::Counterclockwise,
            } => {
                std::mem::swap(&mut canvas.width, &mut canvas.height);
                true
            }
            Self::Flip {
                axis: Axis::Horizontal | Axis::Vertical,
            } => true,
            Self::Resize(size) if valid_output_size(*size) => {
                *canvas = *size;
                true
            }
            Self::Crop { .. } | Self::Resize(_) => false,
        }
    }
}

fn valid_points(points: &[Object<Point>], canvas: NewCapture) -> bool {
    !points.is_empty() && points.iter().all(|Object(point)| point.fits(canvas))
}

fn valid_output_size(size: NewCapture) -> bool {
    (1..=16_384).contains(&size.width)
        && (1..=16_384).contains(&size.height)
        && size.width * size.height <= 67_108_864
}

fn valid_color(color: &str) -> bool {
    color
        .strip_prefix('#')
        .is_some_and(|hex| hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn valid_ink(color: &str, size: f64) -> bool {
    valid_color(color) && (1.0..=256.0).contains(&size)
}

fn parse_project(document: &str) -> Result<Project> {
    if document.len() > MAX_PROJECT_BYTES {
        return Err(Error::InvalidProject);
    }
    serde_json::from_str::<Object<Project>>(document)
        .map(|Object(project)| project)
        .map_err(|_| Error::InvalidProject)
}

fn validate_project(document: &str, source: NewCapture) -> Result<()> {
    if parse_project(document)?.valid_for(source) {
        Ok(())
    } else {
        Err(Error::InvalidProject)
    }
}

fn check_id(id: &str) -> Result<()> {
    if valid_id(id) {
        Ok(())
    } else {
        Err(Error::InvalidCaptureId)
    }
}

fn check_collection_id(id: &str) -> Result<()> {
    if valid_id(id) {
        Ok(())
    } else {
        Err(Error::InvalidCollectionId)
    }
}

fn valid_id(id: &str) -> bool {
    Uuid::try_parse(id).is_ok_and(|uuid| {
        uuid.get_version() == Some(Version::Random)
            && uuid.get_variant() == Variant::RFC4122
            && id == uuid.hyphenated().encode_lower(&mut Uuid::encode_buffer())
    })
}

fn image_path(directory: &Path, id: &str, extension: &str) -> PathBuf {
    directory.join(format!("capture-{id}.{extension}"))
}

fn matches_png_header(bytes: &[u8], capture: NewCapture) -> bool {
    (1..=i32::MAX as u32).contains(&capture.width)
        && (1..=i32::MAX as u32).contains(&capture.height)
        && bytes.len() >= 33
        && bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR")
        && bytes[16..20] == capture.width.to_be_bytes()
        && bytes[20..24] == capture.height.to_be_bytes()
}
