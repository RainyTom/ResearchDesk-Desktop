-- Scope is an opaque namespace chosen by the domain, not a prefix of the key.
CREATE TABLE workspace     (scope TEXT, key TEXT, json TEXT NOT NULL CHECK(json_valid(json)), PRIMARY KEY(scope, key)) STRICT, WITHOUT ROWID;
CREATE TABLE project       (scope TEXT, key TEXT, json TEXT NOT NULL CHECK(json_valid(json)), PRIMARY KEY(scope, key)) STRICT, WITHOUT ROWID;
CREATE TABLE root          (scope TEXT, key TEXT, json TEXT NOT NULL CHECK(json_valid(json)), PRIMARY KEY(scope, key)) STRICT, WITHOUT ROWID;
CREATE TABLE document      (scope TEXT, key TEXT, json TEXT NOT NULL CHECK(json_valid(json)), PRIMARY KEY(scope, key)) STRICT, WITHOUT ROWID;
CREATE TABLE paper         (scope TEXT, key TEXT, json TEXT NOT NULL CHECK(json_valid(json)), PRIMARY KEY(scope, key)) STRICT, WITHOUT ROWID;
CREATE TABLE paper_version (scope TEXT, key TEXT, json TEXT NOT NULL CHECK(json_valid(json)), PRIMARY KEY(scope, key)) STRICT, WITHOUT ROWID;
CREATE TABLE project_paper (scope TEXT, key TEXT, json TEXT NOT NULL CHECK(json_valid(json)), PRIMARY KEY(scope, key)) STRICT, WITHOUT ROWID;
CREATE TABLE evidence      (scope TEXT, key TEXT, json TEXT NOT NULL CHECK(json_valid(json)), PRIMARY KEY(scope, key)) STRICT, WITHOUT ROWID;
CREATE TABLE annotation    (scope TEXT, key TEXT, json TEXT NOT NULL CHECK(json_valid(json)), PRIMARY KEY(scope, key)) STRICT, WITHOUT ROWID;
CREATE TABLE translation   (scope TEXT, key TEXT, json TEXT NOT NULL CHECK(json_valid(json)), PRIMARY KEY(scope, key)) STRICT, WITHOUT ROWID;
CREATE TABLE provider      (scope TEXT, key TEXT, json TEXT NOT NULL CHECK(json_valid(json)), PRIMARY KEY(scope, key)) STRICT, WITHOUT ROWID;
CREATE TABLE model_route   (scope TEXT, key TEXT, json TEXT NOT NULL CHECK(json_valid(json)), PRIMARY KEY(scope, key)) STRICT, WITHOUT ROWID;
CREATE TABLE task          (scope TEXT, key TEXT, json TEXT NOT NULL CHECK(json_valid(json)), PRIMARY KEY(scope, key)) STRICT, WITHOUT ROWID;
CREATE TABLE experiment    (scope TEXT, key TEXT, json TEXT NOT NULL CHECK(json_valid(json)), PRIMARY KEY(scope, key)) STRICT, WITHOUT ROWID;
CREATE TABLE run           (scope TEXT, key TEXT, json TEXT NOT NULL CHECK(json_valid(json)), PRIMARY KEY(scope, key)) STRICT, WITHOUT ROWID;
CREATE TABLE metric        (scope TEXT, key TEXT, json TEXT NOT NULL CHECK(json_valid(json)), PRIMARY KEY(scope, key)) STRICT, WITHOUT ROWID;
CREATE TABLE manuscript    (scope TEXT, key TEXT, json TEXT NOT NULL CHECK(json_valid(json)), PRIMARY KEY(scope, key)) STRICT, WITHOUT ROWID;
CREATE TABLE session       (scope TEXT, key TEXT, json TEXT NOT NULL CHECK(json_valid(json)), PRIMARY KEY(scope, key)) STRICT, WITHOUT ROWID;
CREATE TABLE draft         (scope TEXT, key TEXT, json TEXT NOT NULL CHECK(json_valid(json)), PRIMARY KEY(scope, key)) STRICT, WITHOUT ROWID;
CREATE TABLE journal       (scope TEXT, key TEXT, json TEXT NOT NULL CHECK(json_valid(json)), PRIMARY KEY(scope, key)) STRICT, WITHOUT ROWID;

-- Search is an independent projection. Its only copy of the original text is
-- also the source for literal scans below the trigram tokenizer's minimum.
CREATE TABLE search_document (
    id INTEGER PRIMARY KEY,
    scope TEXT NOT NULL,
    key TEXT NOT NULL,
    body TEXT NOT NULL,
    UNIQUE(scope, key)
) STRICT;
CREATE VIRTUAL TABLE search_fts USING fts5(
    body, content='search_document', content_rowid='id', tokenize='trigram'
);

CREATE TRIGGER search_insert AFTER INSERT ON search_document BEGIN
    INSERT INTO search_fts(rowid, body) VALUES (new.id, new.body);
END;
CREATE TRIGGER search_delete AFTER DELETE ON search_document BEGIN
    INSERT INTO search_fts(search_fts, rowid, body) VALUES ('delete', old.id, old.body);
END;
CREATE TRIGGER search_update AFTER UPDATE OF body ON search_document BEGIN
    INSERT INTO search_fts(search_fts, rowid, body) VALUES ('delete', old.id, old.body);
    INSERT INTO search_fts(rowid, body) VALUES (new.id, new.body);
END;
