-- Imports started on Administration -> Import documents (BI spec §1.2, §3.9;
-- D-125). A batch holds the CSV and the files added to it until the worker
-- has imported them; the row stays as the record of what was imported.
CREATE TABLE import_batches (
    id              uuid PRIMARY KEY,
    created_by      uuid NOT NULL REFERENCES users (id),
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now(),
    state           text NOT NULL DEFAULT 'preparing'
        CHECK (state IN ('preparing', 'importing', 'stopped', 'imported',
                         'finished_with_problems', 'cancelled')),
    csv_name        text NOT NULL CHECK (length(csv_name) BETWEEN 1 AND 255),
    csv_text        text NOT NULL,
    csv_sha256      bytea NOT NULL,
    -- Values for rows that leave type, department or owner empty.
    default_type       text,
    default_department text,
    default_owner      text,
    -- Progress: rows planned, the next planned row to import, and results.
    total_rows      integer NOT NULL DEFAULT 0,
    next_row        integer NOT NULL DEFAULT 0,
    created_count   integer NOT NULL DEFAULT 0,
    skipped_count   integer NOT NULL DEFAULT 0,
    -- [{"row": 12, "message": "..."}] for rows that failed on their own.
    failed          jsonb NOT NULL DEFAULT '[]',
    started_by      uuid REFERENCES users (id),
    started_at      timestamptz,
    finished_at     timestamptz,
    last_error      text,
    stop_requested  boolean NOT NULL DEFAULT false
);
CREATE INDEX import_batches_created ON import_batches (created_at DESC);
-- One import runs at a time.
CREATE UNIQUE INDEX import_batches_one_importing
    ON import_batches ((true)) WHERE state = 'importing';

-- Files added to a batch, stored under import_path/<batch>/<sha256>.
-- Matched to the CSV's file column by name, ignoring case.
CREATE TABLE import_batch_files (
    batch_id    uuid NOT NULL REFERENCES import_batches (id) ON DELETE CASCADE,
    name        text NOT NULL CHECK (length(name) BETWEEN 1 AND 255),
    name_key    text NOT NULL,
    sha256      bytea NOT NULL,
    size_bytes  bigint NOT NULL CHECK (size_bytes > 0),
    media_type  text NOT NULL,
    added_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (batch_id, name_key)
);

GRANT SELECT, INSERT, UPDATE ON import_batches TO pdms_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON import_batch_files TO pdms_app;
