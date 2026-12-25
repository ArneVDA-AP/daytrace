//! Databases and settings of older builds keep working after an upgrade. All data here is
//! synthetic, except in `copy_of_a_real_database_upgrades`, which is ignored by default.

use daytrace_lib::config::Settings;
use daytrace_lib::db::Db;
use daytrace_lib::features::agent_bridge::queries;
use rusqlite::types::Value;
use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Every table and index that version 0.3.0 (commit 04b2baa) created, in the order `Db::open`
/// ran them: the core tables of db.rs, then those of the feature modules. The build after it, commit
/// 238880f (never released), created exactly the same schema, as does fe9a5fb on main, so one
/// constant and one test cover both.
/// Never update this text: it stands for databases that already exist.
const SCHEMA_0_3_0: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS screenshots (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    captured_at INTEGER NOT NULL,
    file_path TEXT NOT NULL,
    file_size INTEGER,
    idle_seconds_at_capture INTEGER,
    app_name TEXT,
    window_title TEXT,
    hidden_app TEXT,
    skip_reason TEXT,
    is_deleted INTEGER NOT NULL DEFAULT 0,
    created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
    app_path TEXT
);
CREATE INDEX IF NOT EXISTS idx_screenshots_captured ON screenshots(captured_at);

CREATE TABLE IF NOT EXISTS analysis_batches (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    batch_start_ts INTEGER NOT NULL,
    batch_end_ts INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    reason TEXT,
    attempts INTEGER NOT NULL DEFAULT 0,
    created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX IF NOT EXISTS idx_batches_status ON analysis_batches(status, batch_start_ts);

CREATE TABLE IF NOT EXISTS batch_screenshots (
    batch_id INTEGER NOT NULL REFERENCES analysis_batches(id) ON DELETE CASCADE,
    screenshot_id INTEGER NOT NULL REFERENCES screenshots(id) ON DELETE RESTRICT,
    PRIMARY KEY (batch_id, screenshot_id)
);
CREATE INDEX IF NOT EXISTS idx_batch_screenshots_shot ON batch_screenshots(screenshot_id);

CREATE TABLE IF NOT EXISTS observations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    batch_id INTEGER NOT NULL REFERENCES analysis_batches(id) ON DELETE CASCADE,
    start_ts INTEGER NOT NULL,
    end_ts INTEGER NOT NULL,
    observation TEXT NOT NULL,
    llm_model TEXT,
    created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX IF NOT EXISTS idx_observations_range ON observations(start_ts, end_ts);

CREATE TABLE IF NOT EXISTS timeline_cards (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    batch_id INTEGER REFERENCES analysis_batches(id) ON DELETE CASCADE,
    start TEXT NOT NULL,
    end TEXT NOT NULL,
    start_ts INTEGER NOT NULL,
    end_ts INTEGER NOT NULL,
    day DATE NOT NULL,
    title TEXT NOT NULL,
    summary TEXT,
    category TEXT NOT NULL,
    subcategory TEXT,
    detailed_summary TEXT,
    metadata TEXT,
    is_deleted INTEGER NOT NULL DEFAULT 0,
    created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX IF NOT EXISTS idx_cards_live_range ON timeline_cards(start_ts, end_ts) WHERE is_deleted = 0;
CREATE INDEX IF NOT EXISTS idx_cards_day ON timeline_cards(day) WHERE is_deleted = 0;

CREATE TABLE IF NOT EXISTS llm_calls (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    batch_id INTEGER,
    operation TEXT NOT NULL,
    model TEXT,
    latency_ms INTEGER,
    request TEXT,
    response TEXT,
    error TEXT,
    input_tokens INTEGER,
    output_tokens INTEGER,
    created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX IF NOT EXISTS idx_llm_calls_created ON llm_calls(created_at, input_tokens, output_tokens);

CREATE TABLE IF NOT EXISTS daily_recaps (
    target_day TEXT PRIMARY KEY,
    source_day TEXT NOT NULL,
    highlights TEXT NOT NULL DEFAULT '[]',
    tasks TEXT NOT NULL DEFAULT '[]',
    blockers TEXT NOT NULL DEFAULT '[]',
    provider TEXT,
    model TEXT,
    edited INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_daily_recaps_source ON daily_recaps(source_day);
CREATE TABLE IF NOT EXISTS insights_state (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS chat_conversations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    title TEXT NOT NULL,
    provider TEXT,
    model TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_chat_conversations_updated ON chat_conversations(updated_at);

CREATE TABLE IF NOT EXISTS chat_messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    conversation_id INTEGER NOT NULL REFERENCES chat_conversations(id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    content TEXT NOT NULL,
    detail TEXT,
    tools TEXT,
    citations TEXT,
    suggestions TEXT,
    provider TEXT,
    model TEXT,
    input_tokens INTEGER,
    output_tokens INTEGER,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_chat_messages_conversation ON chat_messages(conversation_id, id);

CREATE TABLE IF NOT EXISTS chat_memory (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    content TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS day_goals (
    day TEXT PRIMARY KEY,
    focus_target_minutes INTEGER NOT NULL,
    distraction_limit_minutes INTEGER NOT NULL,
    is_skipped INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS day_goal_items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    day TEXT NOT NULL,
    text TEXT NOT NULL,
    done INTEGER NOT NULL DEFAULT 0,
    sort_order INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_day_goal_items_day ON day_goal_items(day, sort_order);
CREATE TABLE IF NOT EXISTS journal_state (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS platform_state (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS card_feedback (
    card_id INTEGER PRIMARY KEY,
    direction TEXT NOT NULL,
    note TEXT NOT NULL DEFAULT '',
    card_title TEXT NOT NULL DEFAULT '',
    card_start_ts INTEGER NOT NULL DEFAULT 0,
    card_end_ts INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS timeline_review_ratings (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    start_ts INTEGER NOT NULL,
    end_ts INTEGER NOT NULL,
    rating TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_review_ratings_time ON timeline_review_ratings(start_ts, end_ts);
"#;

/// Invented rows for every table of `SCHEMA_0_3_0`, with the cases an upgrade step could mishandle:
/// NULLs, soft-deleted rows, a hidden app, an idle row without an image, and a failed batch.
const ROWS: &str = r#"
INSERT INTO screenshots (id, captured_at, file_path, file_size, idle_seconds_at_capture, app_name, window_title, hidden_app, skip_reason, is_deleted, created_at, app_path) VALUES
    (1, 1760000000, 'synthetic/1.jpg', 1001, 0, 'Synthetic App', 'Synthetic window é', NULL, NULL, 0, '2025-10-09 08:53:20', 'C:\Synthetic\app.exe'),
    (2, 1760000010, 'synthetic/2.jpg', 1002, 3, NULL, NULL, 'Synthetic Private App', NULL, 0, '2025-10-09 08:53:30', NULL),
    (3, 1760000020, '', NULL, 400, NULL, NULL, NULL, 'idle', 0, '2025-10-09 08:53:40', NULL),
    (7, 1760000030, 'synthetic/7.jpg', 1007, NULL, 'Synthetic App', '', NULL, NULL, 1, NULL, NULL);
INSERT INTO analysis_batches (id, batch_start_ts, batch_end_ts, status, reason, attempts, created_at) VALUES
    (1, 1760000000, 1760000900, 'completed', NULL, 1, '2025-10-09 09:10:00'),
    (2, 1760000900, 1760001800, 'failed', 'Synthetic reason', 3, '2025-10-09 09:25:00');
INSERT INTO batch_screenshots (batch_id, screenshot_id) VALUES (1, 1), (1, 2), (2, 7);
INSERT INTO observations (id, batch_id, start_ts, end_ts, observation, llm_model, created_at) VALUES
    (1, 1, 1760000000, 1760000400, 'Synthetic observation 1', 'synthetic-model', '2025-10-09 09:10:01'),
    (2, 1, 1760000400, 1760000900, 'Synthetic observation 2', NULL, '2025-10-09 09:10:02');
INSERT INTO timeline_cards (id, batch_id, start, end, start_ts, end_ts, day, title, summary, category, subcategory, detailed_summary, metadata, is_deleted, created_at) VALUES
    (1, 1, '8:53 AM', '9:08 AM', 1760000000, 1760000900, '2025-10-09', 'Synthetic card 1', 'Synthetic summary 1', 'Work', 'Synthetic subcategory', 'Synthetic details 1', '{"synthetic":true}', 0, '2025-10-09 09:10:03'),
    (2, NULL, '9:08 AM', '9:23 AM', 1760000900, 1760001800, '2025-10-09', 'Synthetic card 2', NULL, 'Idle', NULL, NULL, NULL, 0, '2025-10-09 09:25:03'),
    (3, 2, '9:08 AM', '9:23 AM', 1760000900, 1760001800, '2025-10-09', 'Synthetic card 3', '', 'System', NULL, NULL, NULL, 1, '2025-10-09 09:25:04');
INSERT INTO llm_calls (id, batch_id, operation, model, latency_ms, request, response, error, input_tokens, output_tokens, created_at) VALUES
    (1, 1, 'synthetic_operation', 'synthetic-model', 1200, '{}', '{}', NULL, 500, 60, '2025-10-09 09:10:00'),
    (2, NULL, 'synthetic_operation', NULL, NULL, NULL, NULL, 'Synthetic error', NULL, NULL, '2025-10-09 09:25:00');
INSERT INTO daily_recaps (target_day, source_day, highlights, tasks, blockers, provider, model, edited, created_at, updated_at) VALUES
    ('2025-10-10', '2025-10-09', '["Synthetic highlight"]', '["Synthetic task"]', '[]', 'synthetic', 'synthetic-model', 1, 1760080000, 1760080100);
INSERT INTO insights_state (key, value) VALUES ('synthetic_insight', '1');
INSERT INTO chat_conversations (id, title, provider, model, created_at, updated_at) VALUES
    (1, 'Synthetic conversation', NULL, 'synthetic-model', 1760002000, 1760002100);
INSERT INTO chat_messages (id, conversation_id, role, content, detail, tools, citations, suggestions, provider, model, input_tokens, output_tokens, created_at) VALUES
    (1, 1, 'user', 'Synthetic question', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, 1760002000),
    (2, 1, 'assistant', 'Synthetic answer', 'Synthetic detail', '[]', '[]', '["Synthetic suggestion"]', 'synthetic', 'synthetic-model', 700, 80, 1760002100);
INSERT INTO chat_memory (id, content, updated_at) VALUES (1, 'Synthetic memory', 1760002200);
INSERT INTO day_goals (day, focus_target_minutes, distraction_limit_minutes, is_skipped, created_at, updated_at) VALUES
    ('2025-10-09', 240, 45, 0, 1760000000, 1760000100), ('2025-10-10', 0, 0, 1, 1760080000, 1760080000);
INSERT INTO day_goal_items (id, day, text, done, sort_order, created_at, updated_at) VALUES
    (1, '2025-10-09', 'Synthetic goal 1', 1, 0, 1760000000, 1760000500), (2, '2025-10-09', 'Synthetic goal 2', 0, 1, 1760000000, 1760000000);
INSERT INTO journal_state (key, value) VALUES ('synthetic_journal', '2025-10-09');
INSERT INTO platform_state (key, value) VALUES ('synthetic_platform', 'done');
INSERT INTO card_feedback (card_id, direction, note, card_title, card_start_ts, card_end_ts, created_at, updated_at) VALUES
    (1, 'up', 'Synthetic note', 'Synthetic card 1', 1760000000, 1760000900, 1760003000, 1760003000);
INSERT INTO timeline_review_ratings (id, start_ts, end_ts, rating) VALUES (1, 1760000000, 1760000900, 'focus');
"#;

#[derive(PartialEq)]
struct Table {
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
}

type Tables = BTreeMap<String, Table>;

fn table_names(c: &Connection) -> Vec<String> {
    let mut st = c.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name").unwrap();
    st.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
}

fn column_names(c: &Connection, table: &str) -> Vec<String> {
    let mut st = c.prepare("SELECT name FROM pragma_table_info(?1) ORDER BY cid").unwrap();
    st.query_map([table], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
}

/// All rows of `table`, only the given columns, in row order.
fn read_rows(c: &Connection, table: &str, columns: &[String]) -> Vec<Vec<Value>> {
    let list = columns.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", ");
    let mut st = c.prepare(&format!("SELECT {list} FROM \"{table}\" ORDER BY rowid")).unwrap();
    st.query_map([], |r| (0..columns.len()).map(|i| r.get(i)).collect()).unwrap().collect::<Result<_, _>>().unwrap()
}

fn read_tables(path: &Path) -> Tables {
    let c = Connection::open(path).unwrap();
    table_names(&c)
        .into_iter()
        .map(|t| {
            let columns = column_names(&c, &t);
            let rows = read_rows(&c, &t, &columns);
            (t, Table { columns, rows })
        })
        .collect()
}

/// (table, column) pairs of a database that the current build creates from nothing. The app's own
/// tests run on such a database, so this is what the current code may read and write.
fn columns_of_a_new_database() -> BTreeSet<(String, String)> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("new.sqlite");
    drop(Db::open(&path).unwrap());
    let c = Connection::open(&path).unwrap();
    table_names(&c).into_iter().flat_map(|t| column_names(&c, &t).into_iter().map(move |n| (t.clone(), n))).collect()
}

/// The upgraded file still holds every old table with the same rows and the same values in the old
/// columns, and has every column the current code uses. The messages name tables, columns and row
/// numbers but never a value, because the ignored test runs this on private data.
fn assert_upgraded(path: &Path, before: &Tables) {
    let c = Connection::open(path).unwrap();
    let tables = table_names(&c);
    for (table, old) in before {
        assert!(tables.contains(table), "table {table} is gone after the upgrade");
        let columns = column_names(&c, table);
        for column in &old.columns {
            assert!(columns.contains(column), "column {table}.{column} is gone after the upgrade");
        }
        let rows = read_rows(&c, table, &old.columns);
        assert_eq!(rows.len(), old.rows.len(), "row count of {table} changed in the upgrade");
        for (i, (was, is)) in old.rows.iter().zip(&rows).enumerate() {
            for (j, column) in old.columns.iter().enumerate() {
                assert!(was[j] == is[j], "{table}.{column} of row {} changed in the upgrade", i + 1);
            }
        }
    }
    let missing: Vec<String> = columns_of_a_new_database()
        .into_iter()
        .filter(|(t, n)| !column_names(&c, t).contains(n))
        .map(|(t, n)| format!("{t}.{n}"))
        .collect();
    assert!(missing.is_empty(), "the upgraded database lacks columns that a new one has: {missing:?}");
}

/// Schema and rows, for a comparison of two states of the same file.
fn dump(path: &Path) -> (Vec<(String, String, Option<String>)>, Tables) {
    let c = Connection::open(path).unwrap();
    let mut st = c.prepare("SELECT type, name, sql FROM sqlite_master ORDER BY type, name").unwrap();
    let schema = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().collect::<Result<_, _>>().unwrap();
    (schema, read_tables(path))
}

/// A database as version 0.3.0 left it, with rows in every table.
fn create_old_database(path: &Path) {
    let c = Connection::open(path).unwrap();
    c.execute_batch(SCHEMA_0_3_0).unwrap();
    c.execute_batch(ROWS).unwrap();
    for t in table_names(&c) {
        let n: i64 = c.query_row(&format!("SELECT COUNT(*) FROM \"{t}\""), [], |r| r.get(0)).unwrap();
        assert!(n > 0, "the test has no rows for table {t}");
    }
}

/// Catches a schema change that fails on, or drops data from, an installed database: a column added
/// to a CREATE TABLE without an upgrade step for tables that exist already, a renamed or dropped
/// column, a rebuilt table that loses rows. Covers 0.3.0 and the build after it (238880f): see
/// `SCHEMA_0_3_0`.
#[test]
fn database_of_the_installed_build_opens_and_keeps_its_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("daytrace.sqlite");
    create_old_database(&path);
    let before = read_tables(&path);

    drop(Db::open(&path).expect("the current build opens a 0.3.0 database"));

    assert_upgraded(&path, &before);
}

/// Catches an upgrade step that is not safe to repeat: an ALTER TABLE ADD COLUMN whose error on the
/// second start is not ignored, or a data step that runs again. The database here also lacks the two
/// columns that MIGRATIONS (db.rs) adds, as the first builds left it, so the first open has steps to
/// run and the test fails when one of them is missing.
#[test]
fn opening_an_upgraded_database_twice_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("daytrace.sqlite");
    create_old_database(&path);
    Connection::open(&path)
        .unwrap()
        .execute_batch("ALTER TABLE screenshots DROP COLUMN app_path; ALTER TABLE screenshots DROP COLUMN skip_reason;")
        .unwrap();
    let before = read_tables(&path);

    drop(Db::open(&path).expect("first open"));
    assert_upgraded(&path, &before);
    let (schema, tables) = dump(&path);

    drop(Db::open(&path).expect("second open"));
    let (schema_again, tables_again) = dump(&path);
    assert_eq!(schema, schema_again, "the second open changed the schema");
    for (name, table) in &tables {
        assert!(tables_again.get(name) == Some(table), "the second open changed the rows of {name}");
    }
    assert_eq!(tables.len(), tables_again.len(), "the second open added a table");
}

/// Whether `new` still has everything that `old` holds. Fields that only `new` has are fine.
fn keeps(old: &serde_json::Value, new: &serde_json::Value) -> bool {
    use serde_json::Value::{Array, Object};
    match (old, new) {
        (Object(a), Object(b)) => a.iter().all(|(k, v)| b.get(k).is_some_and(|w| keeps(v, w))),
        (Array(a), Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(v, w)| keeps(v, w)),
        _ => old == new,
    }
}

/// Catches a renamed or newly required settings field, or a renamed choice: `Settings::load` falls
/// back to the defaults when the file does not parse, so either one silently resets a user's
/// settings. The file has every field that commit 238880f wrote (the same as fe9a5fb on main), none
/// of them at its default.
#[test]
fn settings_of_an_older_build_load_with_their_values() {
    // A relative folder is cleared on load, and what counts as absolute depends on the system.
    let recap_dir = if cfg!(windows) { r"C:\Synthetic\Recaps" } else { "/synthetic/recaps" };
    let written = serde_json::json!({
        "recordingEnabled": false,
        "captureIntervalSecs": 20,
        "captureHeight": 1080,
        "jpegQuality": 55,
        "retentionDays": 30,
        "provider": "openai_compatible",
        "baseUrl": "https://llm.example.com/v1",
        "model": "synthetic-model",
        "pipeline": "local",
        "categories": [
            { "name": "Synthetic work", "color": "#112233", "description": "Synthetic description", "isIdle": false, "countsAs": "focus" },
            { "name": "Synthetic games", "color": "#445566", "description": "", "isIdle": false, "countsAs": "distraction" },
            { "name": "Away", "color": "#778899", "description": "", "isIdle": true, "countsAs": "neither" }
        ],
        "blockedApps": ["Synthetic Private App"],
        "outputLanguage": "Esperanto",
        "launchAtLogin": true,
        "idlePauseSecs": 300,
        "useBatchApi": true,
        "reasoning": "off",
        "recapExportDir": recap_dir,
        "recapAuto": true,
        "recapTime": "07:15",
        "chatModel": "synthetic-chat-model",
        "fallbackProvider": "lm_studio",
        "fallbackBaseUrl": "http://localhost:4321",
        "fallbackModel": "synthetic-fallback-model",
        "promptOverrides": {
            "detailedTitle": "Synthetic instruction 1",
            "detailedSummary": "Synthetic instruction 2",
            "lightweightTitle": "Synthetic instruction 3",
            "lightweightSummary": "Synthetic instruction 4"
        },
        "onboardingCompleted": true,
        "pauseUntil": 1760000000,
        "pausePresets": [5, 25, 90],
        "appearance": "dark",
        "notifications": {
            "recapReady": false,
            "firstCards": false,
            "recordingProblems": false,
            "analysisProblems": false,
            "missingApiKey": false,
            "updates": false
        },
        "checkUpdates": false,
        "storageLimitGb": 12,
        "autoInstallUpdates": false,
        "recapModel": "synthetic-recap-model",
        "showGoalPrompt": false,
        "allowAgentEdits": true,
        "showIcons": false,
        "lookupSiteIcons": true,
        "showSessionCards": true,
        "sessionCardsDir": "synthetic-cards"
    });
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(&path, serde_json::to_string_pretty(&written).unwrap()).unwrap();

    let loaded = serde_json::to_value(Settings::load(&path)).unwrap();
    let defaults = serde_json::to_value(Settings::default()).unwrap();

    for (field, value) in written.as_object().unwrap() {
        assert_ne!(Some(value), defaults.get(field), "{field} is at its default here, so a reset would not show");
        assert!(loaded.get(field).is_some_and(|v| keeps(value, v)), "{field} was {value} and loads as {:?}", loaded.get(field));
    }
}

/// Rows of `PRAGMA integrity_check`: exactly "ok" for a sound file.
fn integrity_is_ok(c: &Connection) -> bool {
    let mut st = c.prepare("PRAGMA integrity_check").unwrap();
    let lines: Vec<String> = st.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    lines == ["ok"]
}

/// Catches an upgrade fault that only real, long-lived data shows. It changes the file it is given,
/// so give it a copy, never the database of a running Daytrace. It prints table names and numbers
/// only.
///
///   DAYTRACE_UPGRADE_DB=copy.sqlite cargo test --test upgrade -- --ignored --nocapture
#[test]
#[ignore = "needs DAYTRACE_UPGRADE_DB, the path of a database copy"]
fn copy_of_a_real_database_upgrades() {
    let path = std::path::PathBuf::from(std::env::var_os("DAYTRACE_UPGRADE_DB").expect("DAYTRACE_UPGRADE_DB is not set"));
    assert!(path.is_file(), "DAYTRACE_UPGRADE_DB names no file");
    let before = read_tables(&path);
    println!("integrity before: {}", if integrity_is_ok(&Connection::open(&path).unwrap()) { "ok" } else { "problems" });

    let db = Db::open(&path).expect("the current build opens the copy");

    println!("{:<26}{:>10}{:>10}", "table", "before", "after");
    let after: BTreeMap<String, i64> = {
        let c = db.conn();
        table_names(&c)
            .into_iter()
            .map(|t| {
                let n = c.query_row(&format!("SELECT COUNT(*) FROM \"{t}\""), [], |r| r.get(0)).unwrap();
                (t, n)
            })
            .collect()
    };
    for (table, n) in &after {
        let was = before.get(table).map_or("new".to_string(), |t| t.rows.len().to_string());
        println!("{table:<26}{was:>10}{n:>10}");
    }
    let days = queries::list_days(&db.conn(), usize::MAX, "Idle").unwrap();
    let most = days.iter().map(|d| d.tracked_minutes).max().unwrap_or(0);
    println!("days: {}, most tracked minutes in a day: {most}", days.len());
    let sound = integrity_is_ok(&db.conn());
    println!("integrity after: {}", if sound { "ok" } else { "problems" });
    drop(db);

    // Opening backfills no rows today, so the counts must be equal, not only at least as high.
    assert_upgraded(&path, &before);
    for (table, n) in after.iter().filter(|(t, _)| !before.contains_key(*t)) {
        assert_eq!(*n, 0, "the new table {table} has rows after the upgrade");
    }
    assert!(sound, "integrity_check reports problems after the upgrade");
    assert!(most <= 1440, "a day has {most} tracked minutes, more than 24 hours");
}
