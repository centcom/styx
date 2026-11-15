CREATE TABLE fork (
    id   INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE
);

-- data itself is on disk, see blob.rs
CREATE TABLE content (
    id          INTEGER PRIMARY KEY,
    hash        BLOB    NOT NULL UNIQUE,
    size        INTEGER NOT NULL,
    compression INTEGER NOT NULL,
    stored_size INTEGER NOT NULL
);

CREATE TABLE content_version (
    id                   INTEGER PRIMARY KEY,
    fork_id              INTEGER NOT NULL REFERENCES fork (id) ON DELETE CASCADE,
    version              TEXT    NOT NULL,
    time_added           INTEGER NOT NULL,
    manifest_hash        BLOB    NOT NULL,
    manifest_data        BLOB    NOT NULL,
    count_distinct_blobs INTEGER NOT NULL,
    UNIQUE (fork_id, version)
);

CREATE TABLE content_manifest_entry (
    version_id   INTEGER NOT NULL REFERENCES content_version (id) ON DELETE CASCADE,
    manifest_idx INTEGER NOT NULL,
    content_id   INTEGER NOT NULL REFERENCES content (id) ON DELETE RESTRICT,
    PRIMARY KEY (version_id, manifest_idx)
) WITHOUT ROWID;

CREATE INDEX content_manifest_entry_content_id ON content_manifest_entry (content_id);

CREATE TABLE fork_version (
    id               INTEGER PRIMARY KEY,
    fork_id          INTEGER NOT NULL REFERENCES fork (id) ON DELETE CASCADE,
    name             TEXT    NOT NULL,
    published_time   INTEGER NOT NULL,
    client_file_name TEXT    NOT NULL,
    client_sha256    BLOB    NOT NULL,
    engine_version   TEXT,
    available        INTEGER NOT NULL DEFAULT 0,
    UNIQUE (fork_id, name)
);

CREATE INDEX fork_version_published ON fork_version (fork_id, published_time);

CREATE TABLE fork_version_server_build (
    id              INTEGER PRIMARY KEY,
    fork_version_id INTEGER NOT NULL REFERENCES fork_version (id) ON DELETE CASCADE,
    platform        TEXT    NOT NULL,
    file_name       TEXT    NOT NULL,
    sha256          BLOB    NOT NULL,
    file_size       INTEGER,
    UNIQUE (fork_version_id, platform),
    UNIQUE (fork_version_id, file_name)
);

CREATE TABLE publish_in_progress (
    id                        INTEGER PRIMARY KEY,
    fork_id                   INTEGER NOT NULL REFERENCES fork (id) ON DELETE CASCADE,
    version                   TEXT    NOT NULL,
    start_time                INTEGER NOT NULL,
    engine_version            TEXT,
    source_url                TEXT,
    source_commit_id          TEXT,
    source_branch_name        TEXT,
    engine_source_url         TEXT,
    engine_source_commit_id   TEXT,
    engine_source_branch_name TEXT,
    UNIQUE (fork_id, version)
);
