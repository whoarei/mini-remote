CREATE TABLE history (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK(kind IN ('chat','transfer','connection')),
    stamp INTEGER NOT NULL,
    sealed BLOB NOT NULL,
    media INTEGER NOT NULL CHECK(media IN (0,1))
);
CREATE INDEX history_by_type ON history(kind,stamp DESC);
CREATE INDEX history_expiry ON history(stamp);
PRAGMA user_version=2;
