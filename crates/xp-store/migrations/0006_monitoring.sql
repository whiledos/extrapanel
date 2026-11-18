-- Metric history (one row a minute, pruned after two weeks) and threshold alerts.
CREATE TABLE metric_samples (
    ts   INTEGER PRIMARY KEY NOT NULL,   -- unix seconds
    cpu  REAL NOT NULL,                  -- percent
    mem  REAL NOT NULL,                  -- percent
    disk REAL NOT NULL,                  -- percent, fullest disk
    load1 REAL NOT NULL,
    rx   REAL NOT NULL,                  -- bytes per second
    tx   REAL NOT NULL
) STRICT;

CREATE TABLE alerts (
    id          TEXT PRIMARY KEY NOT NULL,
    kind        TEXT NOT NULL,           -- cpu | mem | disk
    message     TEXT NOT NULL,
    opened_at   INTEGER NOT NULL,
    resolved_at INTEGER
) STRICT;
CREATE INDEX alerts_open ON alerts(kind) WHERE resolved_at IS NULL;
CREATE INDEX alerts_time ON alerts(opened_at DESC);
