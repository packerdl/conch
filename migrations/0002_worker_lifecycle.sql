ALTER TABLE dispatches ADD COLUMN keep_open INTEGER NOT NULL DEFAULT 0;
ALTER TABLE dispatches ADD COLUMN closed_at INTEGER;
ALTER TABLE dispatches ADD COLUMN summary TEXT;
ALTER TABLE dispatches ADD COLUMN report_path TEXT;
ALTER TABLE dispatches ADD COLUMN started_at INTEGER;
