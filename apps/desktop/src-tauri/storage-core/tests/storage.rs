use std::{fs, path::PathBuf};

use rusqlite::Connection;
use serde_json::json;
use shotbeam_storage_core::{
    CaptureBatchAction, CaptureMetadata, Error, Language, LibraryActionKind, NewCapture, Settings,
    Storage,
};
use tempfile::tempdir;

const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0,
    0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 96, 96, 96, 0, 0, 0, 4, 0,
    1, 246, 23, 56, 85, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];
const ONE_PIXEL: NewCapture = NewCapture {
    width: 1,
    height: 1,
};
const ORPHAN_ID: &str = "53dd6574-6678-4e6a-bc17-c56bc948fe88";
const EMPTY_PROJECT: &str = r#"{"version":1,"source":{"width":1,"height":1},"operations":[]}"#;

fn drop_start_in_tray(db: &Connection) {
    db.execute_batch("ALTER TABLE settings DROP COLUMN start_in_tray;")
        .unwrap();
}

// Older-schema fixtures are built by rolling back newer columns.
fn drop_game_and_replay_hotkeys(db: &Connection) {
    drop_start_in_tray(db);
    db.execute_batch(
        "ALTER TABLE settings DROP COLUMN quick_game_screenshot_hotkey;
         ALTER TABLE settings DROP COLUMN toggle_game_mode_hotkey;
         ALTER TABLE settings DROP COLUMN start_replay_buffer_hotkey;
         ALTER TABLE settings DROP COLUMN save_last_replay_hotkey;",
    )
    .unwrap();
}

#[test]
fn upgrades_v7_to_an_empty_history_and_preserves_the_library() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let capture = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let metadata = CaptureMetadata {
        name: Some("Existing capture".into()),
        favorite: true,
        tags: vec!["existing".into()],
    };
    storage
        .set_capture_metadata(&capture.id, &metadata)
        .unwrap();
    storage.save_project(&capture.id, EMPTY_PROJECT).unwrap();
    drop(storage);

    let db = Connection::open(root.path().join("shotbeam-storage/library.sqlite3")).unwrap();
    drop_game_and_replay_hotkeys(&db);
    db.execute_batch(
        "DROP TABLE library_actions; ALTER TABLE settings DROP COLUMN open_editor_hotkey;
         ALTER TABLE settings DROP COLUMN open_recent_captures_hotkey;
         ALTER TABLE settings DROP COLUMN open_editor_after_capture; PRAGMA user_version = 7;",
    )
    .unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let version: i64 = db
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 12);
    assert!(storage.list_recent_library_actions().unwrap().is_empty());
    assert_eq!(storage.list_library().unwrap()[0].metadata, metadata);
    assert_eq!(storage.read_image(&capture.id).unwrap(), PNG);
    assert_eq!(
        storage.read_project(&capture.id).unwrap().as_deref(),
        Some(EMPTY_PROJECT)
    );

    storage.remove_capture(&capture.id).unwrap();
    drop(storage);
    let reopened = Storage::open(root.path()).unwrap();
    let actions = reopened.list_recent_library_actions().unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].kind, LibraryActionKind::CaptureDeleted);
}

#[test]
fn recent_library_actions_record_only_changes_and_store_no_capture_data() {
    use LibraryActionKind::*;

    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let first = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let second = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let metadata = CaptureMetadata {
        name: Some("Private name.png".into()),
        tags: vec!["private".into()],
        ..CaptureMetadata::default()
    };
    for _ in 0..2 {
        storage.set_capture_metadata(&first.id, &metadata).unwrap();
        storage.save_project(&first.id, EMPTY_PROJECT).unwrap();
    }
    let collection = storage.create_collection("Private collection").unwrap();
    let ids = vec![first.id.clone(), second.id, first.id.clone()];
    for _ in 0..2 {
        storage
            .apply_capture_batch(&CaptureBatchAction::SetFavorite {
                capture_ids: ids.clone(),
                favorite: true,
            })
            .unwrap();
        storage
            .apply_capture_batch(&CaptureBatchAction::AddToCollection {
                collection_id: collection.id.clone(),
                capture_ids: ids.clone(),
            })
            .unwrap();
    }
    storage
        .apply_capture_batch(&CaptureBatchAction::RemoveFromCollection {
            collection_id: collection.id.clone(),
            capture_ids: vec![first.id.clone()],
        })
        .unwrap();
    storage.delete_collection(&collection.id).unwrap();
    storage
        .apply_capture_batch(&CaptureBatchAction::Delete { capture_ids: ids })
        .unwrap();
    drop(storage);

    let reopened = Storage::open(root.path()).unwrap();
    let actions = reopened.list_recent_library_actions().unwrap();
    assert_eq!(
        actions
            .iter()
            .map(|action| (action.kind, action.affected_count))
            .collect::<Vec<_>>(),
        [
            (BulkDeleted, 2),
            (CollectionDeleted, 1),
            (RemovedFromCollection, 1),
            (AddedToCollection, 2),
            (FavoritesChanged, 2),
            (CollectionCreated, 1),
            (ProjectSaved, 1),
            (MetadataChanged, 1),
            (CaptureAdded, 1),
            (CaptureAdded, 1)
        ],
    );
    assert!(
        actions
            .windows(2)
            .all(|pair| pair[0].sequence > pair[1].sequence)
    );
    assert_eq!(
        serde_json::to_value(&actions[0]).unwrap(),
        json!({
            "sequence": actions[0].sequence, "occurredAtMs": actions[0].occurred_at_ms,
            "kind": "bulkDeleted", "affectedCount": 2,
        })
    );
    let db = Connection::open(root.path().join("shotbeam-storage/library.sqlite3")).unwrap();
    let mut columns = db
        .prepare("SELECT name FROM pragma_table_info('library_actions') ORDER BY cid")
        .unwrap();
    assert_eq!(
        columns
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap(),
        ["sequence", "occurred_at_ms", "kind", "affected_count"]
    );
    assert!(reopened.list_library().unwrap().is_empty());
}

#[test]
fn recent_library_actions_are_pruned_and_history_failure_rolls_back_changes() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let capture = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let db = Connection::open(root.path().join("shotbeam-storage/library.sqlite3")).unwrap();
    for index in 0..55 {
        storage
            .set_capture_metadata(
                &capture.id,
                &CaptureMetadata {
                    favorite: index % 2 == 0,
                    ..CaptureMetadata::default()
                },
            )
            .unwrap();
    }
    let actions = storage.list_recent_library_actions().unwrap();
    let count: i64 = db
        .query_row("SELECT count(*) FROM library_actions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 50);
    assert_eq!(actions.len(), 50);
    assert_eq!(actions[0].sequence, 56);
    assert_eq!(actions[49].sequence, 7);

    db.execute_batch(
        "CREATE TRIGGER block_pruning BEFORE DELETE ON library_actions
         BEGIN SELECT RAISE(ABORT, 'blocked'); END;",
    )
    .unwrap();
    assert!(matches!(
        storage.set_capture_metadata(&capture.id, &CaptureMetadata::default()),
        Err(Error::Sqlite(_))
    ));
    assert!(storage.list_library().unwrap()[0].metadata.favorite);
    assert!(matches!(
        storage.save_project(&capture.id, EMPTY_PROJECT),
        Err(Error::Sqlite(_))
    ));
    assert_eq!(storage.read_project(&capture.id).unwrap(), None);
    assert!(matches!(
        storage.remove_capture(&capture.id),
        Err(Error::Sqlite(_))
    ));
    assert_eq!(storage.read_image(&capture.id).unwrap(), PNG);
    assert!(matches!(
        storage.save_capture(ONE_PIXEL, PNG),
        Err(Error::Sqlite(_))
    ));
    assert_eq!(storage.list_captures().unwrap(), [capture]);
    assert_eq!(storage.list_recent_library_actions().unwrap(), actions);

    drop(storage);
    let reopened = Storage::open(root.path()).unwrap();
    assert_eq!(reopened.list_recent_library_actions().unwrap(), actions);
    assert_eq!(
        fs::read_dir(root.path().join("shotbeam-storage/images"))
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn projects_can_be_replaced_and_reopened_without_changing_the_capture() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let capture = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let other = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    assert_eq!(storage.read_project(&capture.id).unwrap(), None);
    storage.save_project(&capture.id, EMPTY_PROJECT).unwrap();
    let project = json!({
        "version": 1,
        "source": {"width": 1, "height": 1},
        "operations": [
            {"kind": "resize", "width": 5, "height": 10},
            {"kind": "rotate", "direction": "clockwise"},
            {"kind": "crop", "rect": {"x": 8, "y": 2, "width": 2, "height": 3}},
            {"kind": "flip", "axis": "vertical"},
            {"kind": "text", "at": {"x": 1.5, "y": 2}, "size": 16, "color": "#012aEF", "text": "Правки"},
            {"kind": "line", "color": "#112233", "size": 2, "from": {"x": 0, "y": 1}, "to": {"x": 2, "y": 1}},
            {"kind": "roundedRectangle", "color": "#112233", "size": 2, "from": {"x": 2, "y": 3}, "to": {"x": 0, "y": 0}},
            {"kind": "marker", "color": "#112233", "size": 16, "points": [{"x": 1, "y": 1}]},
            {"kind": "highlighter", "color": "#ffe44d", "size": 20, "opacity": 0.35, "points": [{"x": 1, "y": 1}, {"x": 2, "y": 1}]},
            {"kind": "sticker", "at": {"x": 1.5, "y": 2}, "symbol": "thumbsUp", "size": 32},
            {"kind": "magnifier", "rect": {"x": 1, "y": 0, "width": 1, "height": 3}, "zoom": 2}
        ]
    }).to_string();
    storage.save_project(&capture.id, &project).unwrap();
    drop(storage);

    let reopened = Storage::open(root.path()).unwrap();
    assert_eq!(reopened.read_project(&capture.id).unwrap(), Some(project));
    assert_eq!(reopened.read_project(&other.id).unwrap(), None);
    assert_eq!(reopened.read_image(&capture.id).unwrap(), PNG);
    assert_eq!(reopened.list_captures().unwrap(), vec![other, capture]);
}

#[test]
fn rejects_invalid_projects_without_overwriting_previous_edits() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let capture = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    storage.save_project(&capture.id, EMPTY_PROJECT).unwrap();
    for invalid in [
        "null".into(),
        "{".into(),
        EMPTY_PROJECT.replace("\"version\":1", "\"version\":2"),
        EMPTY_PROJECT.replace("\"width\":1", "\"width\":2"),
        EMPTY_PROJECT.replace("\"operations\":[]", "\"operations\":{}"),
        EMPTY_PROJECT.replace("[]", r#"[{"kind":"unknown"}]"#),
        EMPTY_PROJECT.replace("[]", r#"[{"kind":"resize","width":16384,"height":16384}]"#),
        EMPTY_PROJECT.replace(
            "[]",
            r##"[{"kind":"freehand","color":"#333333","size":1,"points":[]}]"##,
        ),
        EMPTY_PROJECT.replace(
            "[]",
            r#"[{"kind":"crop","rect":{"x":1,"y":0,"width":1,"height":1}}]"#,
        ),
        format!("{}{}", EMPTY_PROJECT, " ".repeat(4 * 1024 * 1024)),
    ] {
        assert!(matches!(
            storage.save_project(&capture.id, &invalid),
            Err(Error::InvalidProject)
        ));
    }
    assert_eq!(
        storage.read_project(&capture.id).unwrap().as_deref(),
        Some(EMPTY_PROJECT)
    );
}

#[test]
fn rejects_positional_arrays_in_place_of_editor_objects() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let capture = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    for document in [
        r#"[1,{"width":1,"height":1},[]]"#,
        r#"{"version":1,"source":[1,1],"operations":[]}"#,
        r#"{"version":1,"source":{"width":1,"height":1},"operations":[{"kind":"crop","rect":[0,0,1,1]}]}"#,
        r##"{"version":1,"source":{"width":1,"height":1},"operations":[{"kind":"freehand","color":"#333333","size":1,"points":[[0,0]]}]}"##,
    ] {
        assert!(
            matches!(
                storage.save_project(&capture.id, document),
                Err(Error::InvalidProject)
            ),
            "accepted {document}"
        );
    }
}

#[test]
fn read_project_rejects_invalid_utf8_and_oversized_database_rows() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let capture = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    storage.save_project(&capture.id, EMPTY_PROJECT).unwrap();
    let db = Connection::open(root.path().join("shotbeam-storage/library.sqlite3")).unwrap();
    db.pragma_update(None, "ignore_check_constraints", true)
        .unwrap();
    for corrupted in [vec![0xff_u8], vec![b' '; 4 * 1024 * 1024 + 1]] {
        db.execute("UPDATE capture_projects SET document = ?1", [corrupted])
            .unwrap();
        assert!(matches!(
            storage.read_project(&capture.id),
            Err(Error::InvalidProject)
        ));
    }
}

#[test]
fn project_and_library_operations_require_existing_canonical_ids() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    for (id, malformed) in [("../escape.png", true), (ORPHAN_ID, false)] {
        for result in [
            storage.read_project(id).map(|_| ()),
            storage.save_project(id, EMPTY_PROJECT),
            storage
                .set_capture_metadata(id, &CaptureMetadata::default())
                .map(|_| ()),
            storage.remove_capture(id),
        ] {
            assert!(if malformed {
                matches!(result, Err(Error::InvalidCaptureId))
            } else {
                matches!(result, Err(Error::CaptureNotFound))
            });
        }
    }
}

#[test]
fn library_metadata_is_normalized_persisted_and_serialized_flat() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let capture = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    assert_eq!(
        storage.list_library().unwrap()[0].metadata,
        CaptureMetadata::default()
    );
    let updated = storage
        .set_capture_metadata(
            &capture.id,
            &CaptureMetadata {
                favorite: true,
                name: Some("  Макет  ".into()),
                tags: vec![" example ".into(), "urgent".into(), "example".into()],
            },
        )
        .unwrap();
    assert_eq!(updated.name.as_deref(), Some("Макет"));
    assert_eq!(updated.tags, ["example", "urgent"]);
    for invalid in [
        CaptureMetadata {
            name: Some("я".repeat(129)),
            ..CaptureMetadata::default()
        },
        CaptureMetadata {
            tags: vec!["  ".into()],
            ..CaptureMetadata::default()
        },
        CaptureMetadata {
            tags: vec!["tag".into(); 33],
            ..CaptureMetadata::default()
        },
        CaptureMetadata {
            tags: vec!["bad\nlabel".into()],
            ..CaptureMetadata::default()
        },
        CaptureMetadata {
            tags: vec!["я".repeat(33)],
            ..CaptureMetadata::default()
        },
    ] {
        assert!(matches!(
            storage.set_capture_metadata(&capture.id, &invalid),
            Err(Error::InvalidCaptureMetadata)
        ));
    }
    drop(storage);

    let reopened = Storage::open(root.path()).unwrap();
    let entries = reopened.list_library().unwrap();
    assert_eq!(entries[0].metadata, updated);
    assert_eq!(reopened.list_captures().unwrap(), vec![capture.clone()]);
    assert_eq!(
        serde_json::to_value(&entries[0]).unwrap(),
        json!({
            "id": capture.id,
            "createdAtMs": capture.created_at_ms,
            "width": 1,
            "height": 1,
            "byteLen": 69,
            "favorite": true,
            "name": "Макет",
            "tags": ["example", "urgent"]
        })
    );
    let cleared = reopened
        .set_capture_metadata(
            &capture.id,
            &CaptureMetadata {
                name: Some("  ".into()),
                ..CaptureMetadata::default()
            },
        )
        .unwrap();
    assert_eq!(cleared, CaptureMetadata::default());
    assert_eq!(reopened.list_library().unwrap()[0].metadata, cleared);
}

#[test]
fn game_label_is_returned_and_persisted_independently_of_editable_metadata() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let capture = storage
        .save_capture_with_game_name(ONE_PIXEL, PNG, Some("  Игра: Глава II  "))
        .unwrap();
    storage
        .set_capture_metadata(
            &capture.id,
            &CaptureMetadata {
                name: Some("Boss fight".into()),
                favorite: true,
                tags: vec!["boss".into()],
            },
        )
        .unwrap();
    let plain = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    drop(storage);

    let storage = Storage::open(root.path()).unwrap();
    let captures = storage.list_captures().unwrap();
    let library = storage.list_library().unwrap();
    assert_eq!(captures, [plain, capture.clone()]);
    assert_eq!(library[1].metadata.name.as_deref(), Some("Boss fight"));
    let mut expected = json!({
        "id": capture.id,
        "createdAtMs": capture.created_at_ms,
        "width": 1,
        "height": 1,
        "byteLen": 69,
        "gameName": "Игра: Глава II"
    });
    assert_eq!(serde_json::to_value(&capture).unwrap(), expected);
    expected["name"] = json!("Boss fight");
    expected["favorite"] = json!(true);
    expected["tags"] = json!(["boss"]);
    assert_eq!(serde_json::to_value(&library[1]).unwrap(), expected);
    assert!(serde_json::to_value(&library[0]).unwrap()["gameName"].is_null());
}

#[test]
fn invalid_attribution_does_not_store_process_paths_or_prevent_saving() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    for invalid in [
        " ",
        "Game\nName",
        r"C:\Games\Private\game.exe",
        "/games/private/game.exe",
        "C:/Games/Private/game.exe",
        &"a".repeat(121),
    ] {
        let capture = storage
            .save_capture_with_game_name(ONE_PIXEL, PNG, Some(invalid))
            .unwrap();
        assert!(serde_json::to_value(&capture).unwrap()["gameName"].is_null());
        assert_eq!(storage.read_image(&capture.id).unwrap(), PNG);
    }
    for entry in storage.list_library().unwrap() {
        assert!(serde_json::to_value(entry).unwrap()["gameName"].is_null());
    }
}

#[test]
fn opens_a_version_one_library_without_losing_captures_or_settings() {
    let root = tempdir().unwrap();
    let namespace = root.path().join("shotbeam-storage");
    let images = namespace.join("images");
    fs::create_dir_all(&images).unwrap();
    fs::write(images.join(format!("capture-{ORPHAN_ID}.png")), PNG).unwrap();
    let db = Connection::open(namespace.join("library.sqlite3")).unwrap();
    db.execute_batch(
        "PRAGMA application_id = 0x53424541;
        PRAGMA user_version = 1;
        CREATE TABLE captures (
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
        ) STRICT;
        INSERT INTO settings VALUES (1, 'ru', 'Ctrl+Alt+F8');",
    )
    .unwrap();
    db.execute(
        "INSERT INTO captures VALUES (1, ?1, 1234, 1, 1, 69)",
        [ORPHAN_ID],
    )
    .unwrap();
    drop(db);

    let storage = Storage::open(root.path()).unwrap();
    let entry = &storage.list_library().unwrap()[0];
    assert_eq!(entry.capture.id, ORPHAN_ID);
    assert_eq!(entry.capture.created_at_ms, 1234);
    assert_eq!(entry.metadata, CaptureMetadata::default());
    assert_eq!(entry.capture.game_name, None);
    assert_eq!(storage.read_image(ORPHAN_ID).unwrap(), PNG);
    assert_eq!(
        storage.get_settings().unwrap(),
        Settings {
            language: Language::Ru,
            hotkey: "Ctrl+Alt+F8".into(),
            ..Settings::default()
        }
    );
    assert_eq!(storage.read_project(ORPHAN_ID).unwrap(), None);
    storage.save_project(ORPHAN_ID, EMPTY_PROJECT).unwrap();
    drop(storage);

    let reopened = Storage::open(root.path()).unwrap();
    assert_eq!(
        reopened.read_project(ORPHAN_ID).unwrap().as_deref(),
        Some(EMPTY_PROJECT)
    );
    assert_eq!(reopened.read_image(ORPHAN_ID).unwrap(), PNG);
}

#[test]
fn upgrades_v2_and_preserves_capture_metadata_projects_and_images() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let capture = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let metadata = CaptureMetadata {
        favorite: true,
        name: Some("Original".into()),
        tags: vec!["work".into()],
    };
    storage
        .set_capture_metadata(&capture.id, &metadata)
        .unwrap();
    storage.save_project(&capture.id, EMPTY_PROJECT).unwrap();
    drop(storage);

    let db = Connection::open(root.path().join("shotbeam-storage/library.sqlite3")).unwrap();
    drop_game_and_replay_hotkeys(&db);
    db.execute_batch(
        "DROP TABLE library_actions;
         ALTER TABLE settings DROP COLUMN open_editor_hotkey;
         ALTER TABLE settings DROP COLUMN open_recent_captures_hotkey;
         ALTER TABLE settings DROP COLUMN open_editor_after_capture;
         DROP TABLE IF EXISTS capture_ocr_text;
         DROP TABLE IF EXISTS collection_captures;
         DROP TABLE IF EXISTS collections;
         ALTER TABLE settings DROP COLUMN quick_shelf_enabled;
         ALTER TABLE settings DROP COLUMN quick_shelf_duration_ms;
         ALTER TABLE settings DROP COLUMN quick_shelf_corner;
         ALTER TABLE captures DROP COLUMN game_name;
         ALTER TABLE settings DROP COLUMN active_window_hotkey;
         ALTER TABLE settings DROP COLUMN active_monitor_hotkey;
         ALTER TABLE settings DROP COLUMN region_hotkey;
         PRAGMA user_version = 2;",
    )
    .unwrap();

    let storage = Storage::open(root.path()).unwrap();
    let version: i64 = db
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 12);
    assert!(storage.list_collections().unwrap().is_empty());
    assert_eq!(storage.list_library().unwrap()[0].metadata, metadata);
    assert_eq!(
        storage.read_project(&capture.id).unwrap().as_deref(),
        Some(EMPTY_PROJECT)
    );
    assert_eq!(storage.read_image(&capture.id).unwrap(), PNG);
}

#[test]
fn upgrades_v3_with_an_empty_ocr_index_and_preserves_existing_data() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let capture = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let metadata = CaptureMetadata {
        favorite: true,
        name: Some("Existing capture".into()),
        tags: vec!["existing".into()],
    };
    let settings = Settings {
        language: Language::Ru,
        hotkey: "Ctrl+Alt+F8".into(),
        ..Settings::default()
    };
    storage.set_settings(&settings).unwrap();
    storage
        .set_capture_metadata(&capture.id, &metadata)
        .unwrap();
    storage.save_project(&capture.id, EMPTY_PROJECT).unwrap();
    let collection = storage.create_collection("Existing collection").unwrap();
    storage
        .apply_capture_batch(&CaptureBatchAction::AddToCollection {
            collection_id: collection.id.clone(),
            capture_ids: vec![capture.id.clone()],
        })
        .unwrap();
    drop(storage);

    let db = Connection::open(root.path().join("shotbeam-storage/library.sqlite3")).unwrap();
    drop_game_and_replay_hotkeys(&db);
    db.execute_batch(
        "DROP TABLE library_actions;
         ALTER TABLE settings DROP COLUMN open_editor_hotkey;
         ALTER TABLE settings DROP COLUMN open_recent_captures_hotkey;
         ALTER TABLE settings DROP COLUMN open_editor_after_capture;
         DROP TABLE IF EXISTS capture_ocr_text;
         ALTER TABLE settings DROP COLUMN quick_shelf_enabled;
         ALTER TABLE settings DROP COLUMN quick_shelf_duration_ms;
         ALTER TABLE settings DROP COLUMN quick_shelf_corner;
         ALTER TABLE captures DROP COLUMN game_name;
         ALTER TABLE settings DROP COLUMN active_window_hotkey;
         ALTER TABLE settings DROP COLUMN active_monitor_hotkey;
         ALTER TABLE settings DROP COLUMN region_hotkey;
         PRAGMA user_version = 3;",
    )
    .unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let version: i64 = db
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 12);
    assert_eq!(storage.list_library().unwrap()[0].metadata, metadata);
    assert_eq!(storage.get_settings().unwrap(), settings);
    assert_eq!(
        storage.list_collections().unwrap()[0].capture_ids,
        std::slice::from_ref(&capture.id)
    );
    assert_eq!(
        storage.read_project(&capture.id).unwrap().as_deref(),
        Some(EMPTY_PROJECT)
    );
    assert_eq!(storage.read_image(&capture.id).unwrap(), PNG);
    assert!(storage.search_ocr("existing").unwrap().is_empty());
}

#[test]
fn upgrades_v5_leaving_existing_captures_unlabeled() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let capture = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    storage.save_ocr_text(&capture.id, "Find me", true).unwrap();
    drop(storage);

    let db = Connection::open(root.path().join("shotbeam-storage/library.sqlite3")).unwrap();
    drop_game_and_replay_hotkeys(&db);
    db.execute_batch(
        "DROP TABLE library_actions;
         ALTER TABLE settings DROP COLUMN open_editor_hotkey;
         ALTER TABLE settings DROP COLUMN open_recent_captures_hotkey;
         ALTER TABLE settings DROP COLUMN open_editor_after_capture;
         ALTER TABLE captures DROP COLUMN game_name;
         ALTER TABLE settings DROP COLUMN active_window_hotkey;
         ALTER TABLE settings DROP COLUMN active_monitor_hotkey;
         ALTER TABLE settings DROP COLUMN region_hotkey;
         PRAGMA user_version = 5;",
    )
    .unwrap();
    drop(db);

    let storage = Storage::open(root.path()).unwrap();
    assert_eq!(
        storage.list_captures().unwrap(),
        std::slice::from_ref(&capture)
    );
    assert_eq!(storage.list_library().unwrap()[0].capture.game_name, None);
    assert_eq!(storage.read_image(&capture.id).unwrap(), PNG);
    assert_eq!(storage.search_ocr("find me").unwrap()[0].id, capture.id);
}

#[test]
fn ocr_index_requires_consent_and_persists_only_the_latest_text() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let capture = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    assert!(matches!(
        storage.save_ocr_text(&capture.id, "private text", false),
        Err(Error::OcrConsentRequired)
    ));
    assert!(storage.search_ocr("private").unwrap().is_empty());
    storage
        .save_ocr_text(&capture.id, "Previous", true)
        .unwrap();
    storage
        .save_ocr_text(&capture.id, "ОШИБКА\r\nCode 100% _done_", true)
        .unwrap();
    drop(storage);

    let reopened = Storage::open(root.path()).unwrap();
    assert!(reopened.search_ocr("previous").unwrap().is_empty());
    assert!(reopened.search_ocr("% missing").unwrap().is_empty());
    assert!(reopened.search_ocr("_ode").unwrap().is_empty());
    assert!(reopened.search_ocr("' OR 1=1 --").unwrap().is_empty());
    for query in ["  ошибка code  ", "100%", "_done_"] {
        let results = reopened.search_ocr(query).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(
            serde_json::to_value(&results[0]).unwrap(),
            json!({
                "id": capture.id, "createdAtMs": capture.created_at_ms, "name": null
            })
        );
    }
}

#[test]
fn ocr_index_validates_ids_and_bounds_requests_and_results() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let capture = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    for id in ["../outside", ORPHAN_ID] {
        for result in [
            storage.save_ocr_text(id, "text", true),
            storage.clear_ocr_text(Some(id)),
        ] {
            assert!(match id {
                ORPHAN_ID => matches!(result, Err(Error::CaptureNotFound)),
                _ => matches!(result, Err(Error::InvalidCaptureId)),
            });
        }
    }
    for text in [
        " \r\n\t",
        "embedded\0nul",
        "bell\u{7}",
        &"я".repeat(512 * 1024 + 1),
    ] {
        assert!(matches!(
            storage.save_ocr_text(&capture.id, text, true),
            Err(Error::InvalidOcrText)
        ));
    }
    for query in [" \t", "embedded\0nul", &"я".repeat(129)] {
        assert!(matches!(
            storage.search_ocr(query),
            Err(Error::InvalidOcrQuery)
        ));
    }
    let mut ids = Vec::new();
    for _ in 0..52 {
        let capture = storage.save_capture(ONE_PIXEL, PNG).unwrap();
        storage.save_ocr_text(&capture.id, "needle", true).unwrap();
        ids.push(capture.id);
    }
    let hits = storage.search_ocr("needle").unwrap();
    assert_eq!(
        hits.iter().map(|hit| &hit.id).collect::<Vec<_>>(),
        ids.iter().rev().take(50).collect::<Vec<_>>()
    );
}

#[test]
fn clearing_ocr_text_preserves_captures_and_their_projects() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let first = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let second = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    storage.save_project(&first.id, EMPTY_PROJECT).unwrap();
    for capture in [&first, &second] {
        storage.save_ocr_text(&capture.id, "forget", true).unwrap();
    }
    storage.clear_ocr_text(Some(&first.id)).unwrap();
    storage.clear_ocr_text(Some(&first.id)).unwrap();
    let remaining = storage.search_ocr("forget").unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, second.id);
    storage.clear_ocr_text(None).unwrap();
    drop(storage);

    let reopened = Storage::open(root.path()).unwrap();
    assert!(reopened.search_ocr("forget").unwrap().is_empty());
    assert_eq!(
        reopened.read_project(&first.id).unwrap().as_deref(),
        Some(EMPTY_PROJECT)
    );
    assert_eq!(reopened.read_image(&first.id).unwrap(), PNG);
    assert_eq!(reopened.read_image(&second.id).unwrap(), PNG);
}

#[test]
fn deleting_captures_cascades_to_ocr_text_for_single_and_batch_actions() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let first = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let second = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    for capture in [&first, &second] {
        storage.save_ocr_text(&capture.id, "remove", true).unwrap();
    }
    storage.remove_capture(&first.id).unwrap();
    let remaining = storage.search_ocr("remove").unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, second.id);
    assert!(matches!(
        storage.apply_capture_batch(&CaptureBatchAction::Delete {
            capture_ids: vec![second.id.clone(), ORPHAN_ID.into()],
        }),
        Err(Error::CaptureNotFound)
    ));
    assert_eq!(storage.search_ocr("remove").unwrap()[0].id, second.id);
    storage
        .apply_capture_batch(&CaptureBatchAction::Delete {
            capture_ids: vec![second.id],
        })
        .unwrap();
    assert!(storage.search_ocr("remove").unwrap().is_empty());

    let db = Connection::open(root.path().join("shotbeam-storage/library.sqlite3")).unwrap();
    let stored_rows: u32 = db
        .query_row("SELECT COUNT(*) FROM capture_ocr_text", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(stored_rows, 0);
}

#[test]
fn collection_membership_persists_and_removing_links_keeps_captures() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    for name in [" ", "Bad\nname", &"я".repeat(129)] {
        assert!(matches!(
            storage.create_collection(name),
            Err(Error::InvalidCollectionName)
        ));
    }
    let first = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let second = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let collection = storage.create_collection("  Макеты  ").unwrap();
    let other = storage.create_collection("Archive").unwrap();
    let action = CaptureBatchAction::AddToCollection {
        collection_id: collection.id.clone(),
        capture_ids: vec![first.id.clone(), second.id.clone(), first.id.clone()],
    };
    storage.apply_capture_batch(&action).unwrap();
    storage.apply_capture_batch(&action).unwrap();
    drop(storage);

    let storage = Storage::open(root.path()).unwrap();
    let collections = storage.list_collections().unwrap();
    assert_eq!(
        collections,
        vec![
            other.clone(),
            shotbeam_storage_core::CaptureCollection {
                capture_ids: vec![second.id.clone(), first.id.clone()],
                ..collection.clone()
            }
        ]
    );
    assert_eq!(
        serde_json::to_value(&collections[1]).unwrap(),
        json!({
            "id": collection.id,
            "name": "Макеты",
            "captureIds": [second.id, first.id],
        })
    );
    storage
        .apply_capture_batch(&CaptureBatchAction::RemoveFromCollection {
            collection_id: collection.id.clone(),
            capture_ids: vec![first.id.clone()],
        })
        .unwrap();
    assert_eq!(
        storage.list_collections().unwrap()[1].capture_ids,
        std::slice::from_ref(&second.id)
    );
    storage.delete_collection(&collection.id).unwrap();
    assert_eq!(storage.list_collections().unwrap(), [other]);
    assert_eq!(storage.list_captures().unwrap(), [second, first]);
}

#[test]
fn favorite_batch_is_atomic_and_keeps_names_and_tags() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let first = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let second = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let metadata = CaptureMetadata {
        favorite: false,
        name: Some("Capture one".into()),
        tags: vec!["tag".into()],
    };
    storage.set_capture_metadata(&first.id, &metadata).unwrap();
    let action = |capture_ids, favorite| CaptureBatchAction::SetFavorite {
        capture_ids,
        favorite,
    };
    assert!(matches!(
        storage.apply_capture_batch(&action(vec![first.id.clone(), ORPHAN_ID.into()], true)),
        Err(Error::CaptureNotFound)
    ));
    assert!(matches!(
        storage.apply_capture_batch(&action(vec![first.id.clone(), "../invalid".into()], true)),
        Err(Error::InvalidCaptureId)
    ));
    assert!(matches!(
        storage.apply_capture_batch(&action(vec![], true)),
        Err(Error::EmptyCaptureBatch)
    ));
    assert_eq!(storage.list_library().unwrap()[1].metadata, metadata);
    let ids = vec![first.id.clone(), second.id.clone()];
    storage
        .apply_capture_batch(&action(ids.clone(), true))
        .unwrap();
    let entries = storage.list_library().unwrap();
    assert!(entries[0].metadata.favorite);
    assert_eq!(
        entries[1].metadata,
        CaptureMetadata {
            favorite: true,
            ..metadata.clone()
        }
    );
    storage.apply_capture_batch(&action(ids, false)).unwrap();
    assert_eq!(storage.list_library().unwrap()[1].metadata, metadata);
}

#[test]
fn batch_deletion_rolls_back_on_failure_and_cascades_after_commit() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let first = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let second = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let kept = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let collection = storage.create_collection("Work").unwrap();
    let capture_ids = vec![first.id.clone(), second.id.clone(), kept.id.clone()];
    storage
        .apply_capture_batch(&CaptureBatchAction::AddToCollection {
            collection_id: collection.id.clone(),
            capture_ids,
        })
        .unwrap();
    for id in [&first.id, &second.id, &kept.id] {
        storage.save_project(id, EMPTY_PROJECT).unwrap();
    }
    let namespace = root.path().join("shotbeam-storage");
    let db = Connection::open(namespace.join("library.sqlite3")).unwrap();
    db.execute_batch(&format!(
        "CREATE TRIGGER block_second BEFORE DELETE ON captures
        WHEN OLD.id = '{}' BEGIN SELECT RAISE(ABORT, 'blocked'); END;",
        second.id
    ))
    .unwrap();
    let history_before = storage.list_recent_library_actions().unwrap();
    let action: CaptureBatchAction = serde_json::from_value(json!({
        "kind": "delete", "captureIds": [first.id, second.id, first.id]
    }))
    .unwrap();
    assert!(matches!(
        storage.apply_capture_batch(&action),
        Err(Error::Sqlite(_))
    ));
    assert_eq!(storage.list_collections().unwrap()[0].capture_ids.len(), 3);
    assert_eq!(storage.read_image(&first.id).unwrap(), PNG);
    assert_eq!(
        storage.read_project(&first.id).unwrap().as_deref(),
        Some(EMPTY_PROJECT)
    );

    assert_eq!(
        storage.list_recent_library_actions().unwrap(),
        history_before
    );
    db.execute_batch("DROP TRIGGER block_second;").unwrap();
    storage.apply_capture_batch(&action).unwrap();
    let history_after = storage.list_recent_library_actions().unwrap();
    assert_eq!(history_after[0].kind, LibraryActionKind::BulkDeleted);
    assert_eq!(history_after[0].affected_count, 2);
    assert_eq!(history_after[1..], history_before);
    for id in [&first.id, &second.id] {
        assert!(!namespace.join(format!("images/capture-{id}.png")).exists());
        assert!(matches!(
            storage.read_project(id),
            Err(Error::CaptureNotFound)
        ));
    }
    let projects: i64 = db
        .query_row("SELECT count(*) FROM capture_projects", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(projects, 1);
    assert_eq!(
        storage.list_collections().unwrap()[0].capture_ids,
        std::slice::from_ref(&kept.id)
    );
    assert_eq!(storage.list_captures().unwrap(), [kept]);
}

#[test]
fn removes_only_the_selected_capture_and_its_project() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let capture = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let other = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let namespace = root.path().join("shotbeam-storage");
    let image = namespace
        .join("images")
        .join(format!("capture-{}.png", capture.id));
    storage.save_project(&capture.id, EMPTY_PROJECT).unwrap();
    storage.save_project(&other.id, EMPTY_PROJECT).unwrap();
    let peer = Storage::open(root.path()).unwrap();
    storage.remove_capture(&capture.id).unwrap();

    assert!(!image.exists());
    assert!(matches!(
        peer.read_project(&capture.id),
        Err(Error::CaptureNotFound)
    ));
    assert_eq!(peer.list_captures().unwrap(), vec![other.clone()]);
    assert_eq!(peer.read_image(&other.id).unwrap(), PNG);
    assert_eq!(
        peer.read_project(&other.id).unwrap().as_deref(),
        Some(EMPTY_PROJECT)
    );
    let count: i64 = Connection::open(namespace.join("library.sqlite3"))
        .unwrap()
        .query_row(
            "SELECT count(*) FROM capture_projects WHERE capture_id = ?1",
            [&capture.id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn removal_preserves_image_and_project_if_the_database_write_fails() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let capture = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    storage.save_project(&capture.id, EMPTY_PROJECT).unwrap();
    let db = Connection::open(root.path().join("shotbeam-storage/library.sqlite3")).unwrap();
    db.execute_batch("CREATE TRIGGER prevent_delete BEFORE DELETE ON captures BEGIN SELECT RAISE(ABORT, 'blocked'); END;").unwrap();

    assert!(matches!(
        storage.remove_capture(&capture.id),
        Err(Error::Sqlite(_))
    ));
    assert_eq!(storage.read_image(&capture.id).unwrap(), PNG);
    assert_eq!(
        storage.read_project(&capture.id).unwrap().as_deref(),
        Some(EMPTY_PROJECT)
    );
}

#[test]
fn removal_rejects_non_regular_images_without_touching_their_contents() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let capture = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let path = root
        .path()
        .join("shotbeam-storage/images")
        .join(format!("capture-{}.png", capture.id));
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("keep"), b"outside storage management").unwrap();

    assert!(matches!(
        storage.remove_capture(&capture.id),
        Err(Error::UnsafePath)
    ));
    assert_eq!(
        fs::read(path.join("keep")).unwrap(),
        b"outside storage management"
    );
    assert_eq!(storage.list_captures().unwrap(), vec![capture]);
}

#[test]
fn captures_round_trip_across_reopen_without_exposing_paths() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    assert!(storage.list_captures().unwrap().is_empty());
    let first = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let second = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    assert_ne!(first.id, second.id);
    assert!(first.created_at_ms > 0);
    assert_eq!(
        serde_json::to_value(&first).unwrap(),
        json!({
            "id": first.id,
            "createdAtMs": first.created_at_ms,
            "width": 1,
            "height": 1,
            "byteLen": 69
        })
    );
    drop(storage);

    let reopened = Storage::open(root.path()).unwrap();
    assert_eq!(reopened.read_image(&first.id).unwrap(), PNG);
    assert_eq!(reopened.list_captures().unwrap(), vec![second, first]);
}

#[test]
fn upgrades_v6_without_changing_preferences_or_the_main_shortcut() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let preferences = Settings {
        language: Language::Ru,
        hotkey: "Ctrl+Alt+F8".into(),
        quick_shelf_enabled: false,
        quick_shelf_duration_ms: 0,
        quick_shelf_corner: shotbeam_storage_core::ShelfCorner::TopLeft,
        ..Settings::default()
    };
    storage.set_settings(&preferences).unwrap();
    drop(storage);

    let db = Connection::open(root.path().join("shotbeam-storage/library.sqlite3")).unwrap();
    drop_game_and_replay_hotkeys(&db);
    db.execute_batch(
        "DROP TABLE library_actions;
         ALTER TABLE settings DROP COLUMN open_editor_hotkey;
         ALTER TABLE settings DROP COLUMN open_recent_captures_hotkey;
         ALTER TABLE settings DROP COLUMN open_editor_after_capture;
         ALTER TABLE settings DROP COLUMN active_window_hotkey;
         ALTER TABLE settings DROP COLUMN active_monitor_hotkey;
         ALTER TABLE settings DROP COLUMN region_hotkey;
         PRAGMA user_version = 6;",
    )
    .unwrap();
    drop(db);

    let storage = Storage::open(root.path()).unwrap();
    let migrated = storage.get_settings().unwrap();
    assert_eq!(migrated, preferences);
    assert_eq!(migrated.active_window_hotkey, "Ctrl+Shift+W");
    assert_eq!(migrated.active_monitor_hotkey, "Ctrl+Shift+M");
    assert_eq!(migrated.region_hotkey, None);
}

#[test]
fn upgrades_v9_with_navigation_shortcuts_unassigned_and_preserves_existing_bindings() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let preferences = Settings {
        language: Language::Ru,
        hotkey: "Ctrl+Alt+F8".into(),
        active_window_hotkey: "Ctrl+Alt+F9".into(),
        active_monitor_hotkey: "Ctrl+Alt+F10".into(),
        region_hotkey: Some("Ctrl+Alt+F11".into()),
        open_editor_after_capture: true,
        ..Settings::default()
    };
    storage.set_settings(&preferences).unwrap();
    drop(storage);

    let db = Connection::open(root.path().join("shotbeam-storage/library.sqlite3")).unwrap();
    drop_game_and_replay_hotkeys(&db);
    db.execute_batch(
        "ALTER TABLE settings DROP COLUMN open_editor_hotkey;
         ALTER TABLE settings DROP COLUMN open_recent_captures_hotkey;",
    )
    .unwrap();
    db.pragma_update(None, "user_version", 9).unwrap();
    drop(db);

    let reopened = Storage::open(root.path()).unwrap();
    let settings = reopened.get_settings().unwrap();
    assert_eq!(settings, preferences);
    let settings = serde_json::to_value(settings).unwrap();
    assert_eq!(settings.get("openEditorHotkey"), Some(&json!(null)));
    assert_eq!(settings.get("openRecentCapturesHotkey"), Some(&json!(null)));
}

#[test]
fn upgrades_v10_with_game_and_replay_shortcuts_unassigned() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let preferences = Settings {
        language: Language::Ru,
        open_editor_hotkey: Some("Ctrl+Alt+F3".into()),
        open_recent_captures_hotkey: Some("Ctrl+Alt+F4".into()),
        open_editor_after_capture: true,
        ..Settings::default()
    };
    storage.set_settings(&preferences).unwrap();
    let capture = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    drop(storage);

    let db = Connection::open(root.path().join("shotbeam-storage/library.sqlite3")).unwrap();
    drop_game_and_replay_hotkeys(&db);
    db.pragma_update(None, "user_version", 10).unwrap();
    let reopened = Storage::open(root.path()).unwrap();
    let version: i64 = db
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 12);
    let settings = reopened.get_settings().unwrap();
    assert_eq!(settings, preferences);
    let settings = serde_json::to_value(settings).unwrap();
    for key in [
        "quickGameScreenshotHotkey",
        "toggleGameModeHotkey",
        "startReplayBufferHotkey",
        "saveLastReplayHotkey",
    ] {
        assert_eq!(settings.get(key), Some(&json!(null)));
    }
    assert_eq!(reopened.read_image(&capture.id).unwrap(), PNG);
}

#[test]
fn upgrades_v11_with_start_in_tray_off_and_preserves_preferences() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let preferences = Settings {
        language: Language::Ru,
        quick_shelf_enabled: false,
        save_last_replay_hotkey: Some("Ctrl+Alt+F4".into()),
        ..Settings::default()
    };
    storage.set_settings(&preferences).unwrap();
    drop(storage);

    let db = Connection::open(root.path().join("shotbeam-storage/library.sqlite3")).unwrap();
    drop_start_in_tray(&db);
    db.pragma_update(None, "user_version", 11).unwrap();

    let reopened = Storage::open(root.path()).unwrap();
    let version: i64 = db
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 12);
    let settings = reopened.get_settings().unwrap();
    assert!(!settings.start_in_tray);
    assert_eq!(settings, preferences);
}

#[test]
fn settings_survive_reopen_and_invalid_updates_are_atomic() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let defaults = storage.get_settings().unwrap();
    assert_eq!(defaults.language, Language::En);
    assert!(!defaults.hotkey.is_empty());
    let defaults = serde_json::to_value(defaults).unwrap();
    assert_eq!(defaults["quickShelfEnabled"], true);
    assert_eq!(defaults["quickShelfDurationMs"], 8000);
    assert_eq!(defaults["quickShelfCorner"], "bottomRight");
    assert_eq!(defaults["openEditorAfterCapture"], false);
    assert_eq!(defaults["startInTray"], false);
    let changed: Settings = serde_json::from_value(json!({
        "language": "ru",
        "hotkey": "Ctrl+Alt+F8",
        "quickShelfEnabled": false,
        "quickShelfDurationMs": 0,
        "quickShelfCorner": "topLeft",
        "startInTray": true
    }))
    .unwrap();
    assert_eq!(changed.active_window_hotkey, "Ctrl+Shift+W");
    assert_eq!(changed.active_monitor_hotkey, "Ctrl+Shift+M");
    assert_eq!(changed.region_hotkey, None);
    let changed = Settings {
        active_window_hotkey: "Ctrl+Alt+F9".into(),
        active_monitor_hotkey: "Ctrl+Alt+F10".into(),
        region_hotkey: Some("Ctrl+Alt+F11".into()),
        open_editor_hotkey: Some("Ctrl+Alt+F12".into()),
        open_recent_captures_hotkey: Some("Ctrl+Alt+F7".into()),
        quick_game_screenshot_hotkey: Some("Ctrl+Alt+F1".into()),
        toggle_game_mode_hotkey: Some("Ctrl+Alt+F2".into()),
        start_replay_buffer_hotkey: Some("Ctrl+Alt+F3".into()),
        save_last_replay_hotkey: Some("Ctrl+Alt+F4".into()),
        open_editor_after_capture: true,
        ..changed
    };
    storage.set_settings(&changed).unwrap();
    assert!(matches!(
        storage.set_settings(&Settings {
            region_hotkey: Some(" ".into()),
            ..changed.clone()
        }),
        Err(Error::InvalidHotkey)
    ));
    assert!(matches!(
        storage.set_settings(&Settings {
            language: Language::En,
            hotkey: "\n".into(),
            ..Settings::default()
        }),
        Err(Error::InvalidHotkey)
    ));
    for duration in [999, 60_001] {
        assert!(matches!(
            storage.set_settings(&Settings {
                quick_shelf_duration_ms: duration,
                ..Settings::default()
            }),
            Err(Error::InvalidShelfDuration)
        ));
    }
    drop(storage);

    let reopened = Storage::open(root.path()).unwrap();
    assert_eq!(
        serde_json::to_value(reopened.get_settings().unwrap()).unwrap(),
        json!({
            "language": "ru",
            "hotkey": "Ctrl+Alt+F8",
            "activeWindowHotkey": "Ctrl+Alt+F9",
            "activeMonitorHotkey": "Ctrl+Alt+F10",
            "regionHotkey": "Ctrl+Alt+F11",
            "openEditorHotkey": "Ctrl+Alt+F12",
            "openRecentCapturesHotkey": "Ctrl+Alt+F7",
            "quickGameScreenshotHotkey": "Ctrl+Alt+F1",
            "toggleGameModeHotkey": "Ctrl+Alt+F2",
            "startReplayBufferHotkey": "Ctrl+Alt+F3",
            "saveLastReplayHotkey": "Ctrl+Alt+F4",
            "openEditorAfterCapture": true,
            "quickShelfEnabled": false,
            "quickShelfDurationMs": 0,
            "quickShelfCorner": "topLeft",
            "startInTray": true
        })
    );
}

#[test]
fn reopening_cleans_only_interrupted_managed_artifacts() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let committed = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let missing = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    drop(storage);

    let images = root.path().join("shotbeam-storage").join("images");
    let dangling_tmp = images.join(format!("capture-{ORPHAN_ID}.tmp"));
    let dangling_final = images.join(format!("capture-{ORPHAN_ID}.png"));
    let same_name_outside = root.path().join(format!("capture-{ORPHAN_ID}.tmp"));
    let foreign = images.join("capture-not-an-id.tmp");
    let directory = images.join("capture-ff60cad3-fa56-4a51-b794-b83c22364a20.tmp");
    fs::write(&dangling_tmp, b"interrupted bytes").unwrap();
    fs::write(&dangling_final, PNG).unwrap();
    fs::write(&same_name_outside, b"outside").unwrap();
    fs::write(&foreign, b"unrelated").unwrap();
    fs::create_dir(&directory).unwrap();
    fs::write(directory.join("keep"), b"nested").unwrap();
    fs::remove_file(images.join(format!("capture-{}.png", missing.id))).unwrap();

    for _ in 0..2 {
        let reopened = Storage::open(root.path()).unwrap();
        assert_eq!(reopened.list_captures().unwrap(), vec![committed.clone()]);
        assert_eq!(reopened.read_image(&committed.id).unwrap(), PNG);
        assert!(matches!(
            reopened.read_image(&missing.id),
            Err(Error::CaptureNotFound)
        ));
        assert!(!dangling_tmp.exists());
        assert!(!dangling_final.exists());
        assert_eq!(fs::read(&same_name_outside).unwrap(), b"outside");
        assert_eq!(fs::read(&foreign).unwrap(), b"unrelated");
        assert_eq!(fs::read(directory.join("keep")).unwrap(), b"nested");
    }
}

#[test]
fn metadata_failure_cannot_publish_a_capture() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let namespace = root.path().join("shotbeam-storage");
    let db = Connection::open(namespace.join("library.sqlite3")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_insert BEFORE INSERT ON captures BEGIN
             SELECT RAISE(ABORT, 'forced metadata failure');
         END;",
    )
    .unwrap();
    assert!(matches!(
        storage.save_capture(ONE_PIXEL, PNG),
        Err(Error::Sqlite(_))
    ));
    assert!(storage.list_captures().unwrap().is_empty());
    drop(db);
    drop(storage);

    let reopened = Storage::open(root.path()).unwrap();
    assert!(reopened.list_captures().unwrap().is_empty());
    assert_eq!(fs::read_dir(namespace.join("images")).unwrap().count(), 0);
}

#[test]
fn reopen_recovers_an_exited_process_with_an_uncommitted_capture() {
    const CHILD_ROOT: &str = "SHOTBEAM_STORAGE_CRASH_TEST_ROOT";
    const EXIT_DURING_WRITE: i32 = 29;

    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        // Reproduce the on-disk state after the PNG rename and before the
        // metadata commit, without adding a failpoint to the production API.
        let namespace = PathBuf::from(root).join("shotbeam-storage");
        let db = Connection::open(namespace.join("library.sqlite3")).unwrap();
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        let final_image = namespace
            .join("images")
            .join(format!("capture-{ORPHAN_ID}.png"));
        let temp_image = final_image.with_extension("tmp");
        fs::write(&temp_image, PNG).unwrap();
        fs::rename(temp_image, final_image).unwrap();
        db.execute(
            "INSERT INTO captures (id, created_at_ms, width, height, byte_len)
             VALUES (?1, 1, 1, 1, 69)",
            [ORPHAN_ID],
        )
        .unwrap();
        // Spill dirty data to disk, forcing SQLite to exercise its rollback journal.
        db.cache_flush().unwrap();
        std::process::exit(EXIT_DURING_WRITE);
    }

    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let committed = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    drop(storage);
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "reopen_recovers_an_exited_process_with_an_uncommitted_capture",
        ])
        .env(CHILD_ROOT, root.path())
        .output()
        .unwrap();
    assert_eq!(child.status.code(), Some(EXIT_DURING_WRITE), "{child:?}");

    let reopened = Storage::open(root.path()).unwrap();
    assert_eq!(reopened.list_captures().unwrap(), vec![committed.clone()]);
    assert_eq!(reopened.read_image(&committed.id).unwrap(), PNG);
    assert!(matches!(
        reopened.read_image(ORPHAN_ID),
        Err(Error::CaptureNotFound)
    ));
    assert_eq!(
        fs::read_dir(root.path().join("shotbeam-storage/images"))
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn images_can_only_be_read_by_a_stored_canonical_id() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let path = root.path().join("secret.png");
    fs::write(&path, b"private").unwrap();
    for invalid in ["../secret.png", "..\\secret.png", path.to_str().unwrap()] {
        assert!(matches!(
            storage.read_image(invalid),
            Err(Error::InvalidCaptureId)
        ));
    }
    let image = root
        .path()
        .join("shotbeam-storage/images")
        .join(format!("capture-{ORPHAN_ID}.png"));
    fs::write(image, PNG).unwrap();
    assert!(matches!(
        storage.read_image(ORPHAN_ID),
        Err(Error::CaptureNotFound)
    ));
}

#[test]
fn refuses_mismatched_image_dimensions() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    assert!(matches!(
        storage.save_capture(
            NewCapture {
                width: 2,
                height: 1
            },
            PNG
        ),
        Err(Error::InvalidImage)
    ));
    assert!(storage.list_captures().unwrap().is_empty());
}

#[test]
fn length_mismatch_is_reported_without_reading_a_replacement_as_a_capture() {
    let root = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let capture = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let path = root
        .path()
        .join("shotbeam-storage/images")
        .join(format!("capture-{}.png", capture.id));
    fs::write(&path, b"truncated").unwrap();
    assert!(matches!(
        storage.read_image(&capture.id),
        Err(Error::ImageUnavailable)
    ));
}

#[test]
fn rejects_newer_schema_before_recovery_can_touch_images() {
    let root = tempdir().unwrap();
    drop(Storage::open(root.path()).unwrap());
    let namespace = root.path().join("shotbeam-storage");
    let path = namespace
        .join("images")
        .join(format!("capture-{ORPHAN_ID}.tmp"));
    fs::write(&path, b"newer version artifact").unwrap();
    let db = Connection::open(namespace.join("library.sqlite3")).unwrap();
    db.pragma_update(None, "user_version", 13).unwrap();
    drop(db);
    assert!(matches!(
        Storage::open(root.path()),
        Err(Error::UnsupportedSchema(13))
    ));
    assert_eq!(fs::read(path).unwrap(), b"newer version artifact");
}

#[test]
fn rejects_an_existing_unversioned_database_without_claiming_it() {
    let root = tempdir().unwrap();
    let namespace = root.path().join("shotbeam-storage");
    fs::create_dir(&namespace).unwrap();
    let db = Connection::open(namespace.join("library.sqlite3")).unwrap();
    db.execute_batch("CREATE TABLE existing (label TEXT); INSERT INTO existing VALUES ('keep');")
        .unwrap();

    assert!(matches!(
        Storage::open(root.path()),
        Err(Error::ForeignDatabase)
    ));
    let label: String = db
        .query_row("SELECT label FROM existing", [], |row| row.get(0))
        .unwrap();
    assert_eq!(label, "keep");
    assert!(!namespace.join("images").exists());
}

#[cfg(unix)]
#[test]
fn recovery_and_reads_do_not_follow_managed_symlinks() {
    let root = tempdir().unwrap();
    let outside = tempdir().unwrap();
    let storage = Storage::open(root.path()).unwrap();
    let capture = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let images = root.path().join("shotbeam-storage/images");
    let final_path = images.join(format!("capture-{}.png", capture.id));
    let temp_path = images.join(format!("capture-{ORPHAN_ID}.tmp"));
    let target = outside.path().join("keep.png");
    fs::write(&target, PNG).unwrap();
    fs::remove_file(&final_path).unwrap();
    std::os::unix::fs::symlink(&target, &final_path).unwrap();
    std::os::unix::fs::symlink(&target, &temp_path).unwrap();
    drop(storage);

    let reopened = Storage::open(root.path()).unwrap();
    assert!(matches!(
        reopened.read_image(&capture.id),
        Err(Error::ImageUnavailable)
    ));
    assert_eq!(fs::read(&target).unwrap(), PNG);
    assert!(fs::symlink_metadata(&temp_path).unwrap().is_symlink());
}

#[test]
fn concurrent_connections_share_a_consistent_library() {
    let root = tempdir().unwrap();
    let root_path = PathBuf::from(root.path());
    let worker_root = root_path.clone();
    let notify = std::sync::Arc::new(std::sync::Barrier::new(2));
    let worker_notify = notify.clone();
    let worker = std::thread::spawn(move || {
        worker_notify.wait();
        let storage = Storage::open(worker_root).unwrap();
        storage.save_capture(ONE_PIXEL, PNG).unwrap()
    });
    notify.wait();
    let storage = Storage::open(root_path).unwrap();
    let first = storage.save_capture(ONE_PIXEL, PNG).unwrap();
    let second = worker.join().unwrap();
    let listed = storage.list_captures().unwrap();
    assert_eq!(listed.len(), 2);
    assert!(listed.contains(&first) && listed.contains(&second));
    assert_eq!(storage.read_image(&first.id).unwrap(), PNG);
    assert_eq!(storage.read_image(&second.id).unwrap(), PNG);
}
