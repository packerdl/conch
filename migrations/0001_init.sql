CREATE TABLE runs (
    id TEXT PRIMARY KEY,
    objective TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active',
    created_at INTEGER NOT NULL,
    closed_at INTEGER
);

CREATE TABLE tasks (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES runs(id),
    parent_id TEXT REFERENCES tasks(id),
    title TEXT NOT NULL,
    spec TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    note TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX tasks_run ON tasks(run_id, status);

CREATE TABLE task_deps (
    task_id TEXT NOT NULL REFERENCES tasks(id),
    dep_id TEXT NOT NULL REFERENCES tasks(id),
    PRIMARY KEY (task_id, dep_id)
);

CREATE TABLE dispatches (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES runs(id),
    task_id TEXT NOT NULL REFERENCES tasks(id),
    agent TEXT NOT NULL,
    driver TEXT NOT NULL,
    handle TEXT,
    worktree TEXT,
    prompt_file TEXT,
    status TEXT NOT NULL DEFAULT 'running',
    last_status TEXT,
    retry_of TEXT REFERENCES dispatches(id),
    created_at INTEGER NOT NULL,
    settled_at INTEGER
);
CREATE INDEX dispatches_run ON dispatches(run_id, status);

CREATE TABLE messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id TEXT NOT NULL REFERENCES runs(id),
    from_addr TEXT NOT NULL,
    to_addr TEXT NOT NULL,
    type TEXT NOT NULL,
    subject TEXT,
    body TEXT NOT NULL,
    reply_to INTEGER REFERENCES messages(id),
    created_at INTEGER NOT NULL,
    read_at INTEGER
);
CREATE INDEX messages_inbox ON messages(to_addr, read_at);

CREATE TABLE gates (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES runs(id),
    task_id TEXT NOT NULL REFERENCES tasks(id),
    question TEXT NOT NULL,
    options TEXT NOT NULL DEFAULT '[]',
    status TEXT NOT NULL DEFAULT 'pending',
    choice TEXT,
    created_at INTEGER NOT NULL,
    resolved_at INTEGER
);
