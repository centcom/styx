-- 0 = imported/unknown, treated as final
ALTER TABLE content ADD COLUMN level INTEGER NOT NULL DEFAULT 0;
ALTER TABLE content ADD COLUMN variant INTEGER NOT NULL DEFAULT 0;
CREATE INDEX content_level ON content (level);

CREATE TABLE stream_pack (
    version_id INTEGER PRIMARY KEY REFERENCES content_version (id) ON DELETE CASCADE,
    file       TEXT    NOT NULL,
    level      INTEGER NOT NULL,
    created    INTEGER NOT NULL,
    chunks     BLOB    NOT NULL
);
