CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER NOT NULL);
CREATE TABLE migration_history(source TEXT PRIMARY KEY, status TEXT NOT NULL, digest TEXT NOT NULL DEFAULT '', last_value TEXT NOT NULL DEFAULT '');
CREATE TABLE devices(identity_id TEXT PRIMARY KEY, alias TEXT NOT NULL DEFAULT '', favorite INTEGER NOT NULL DEFAULT 0, group_name TEXT NOT NULL DEFAULT '');
CREATE VIEW window_states AS SELECT * FROM settings WHERE key IN ('main-window.json','viewer-window.json','viewer.json');
CREATE VIEW audio_settings AS SELECT * FROM settings WHERE key='audio.json';
PRAGMA user_version=1;
