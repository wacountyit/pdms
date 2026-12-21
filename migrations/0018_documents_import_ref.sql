-- Bulk import of existing documents (BI spec §3.5; D-125).
-- import_ref recognizes an imported row if the import is run again: its
-- earlier reference, or "file:" and the file's path. One live document per key.
-- earlier_reference is the document's number or name in the earlier system,
-- shown on the document page and searchable.
ALTER TABLE documents
    ADD COLUMN import_ref text
        CHECK (import_ref IS NULL OR length(import_ref) BETWEEN 1 AND 1000),
    ADD COLUMN earlier_reference text
        CHECK (earlier_reference IS NULL OR length(earlier_reference) BETWEEN 1 AND 500);
CREATE UNIQUE INDEX documents_import_ref_live
    ON documents (import_ref)
    WHERE import_ref IS NOT NULL AND deleted_at IS NULL;

-- The earlier reference is searchable like the document ID.
CREATE OR REPLACE FUNCTION refresh_document_search(doc uuid) RETURNS void
LANGUAGE sql AS $$
    UPDATE documents d SET search =
        setweight(to_tsvector('english', d.title), 'A') ||
        setweight(to_tsvector('simple', d.external_id), 'A') ||
        setweight(to_tsvector('simple', coalesce(d.earlier_reference, '')), 'A') ||
        setweight(to_tsvector('english', d.description), 'B') ||
        setweight(to_tsvector('english', coalesce((
            SELECT string_agg(t.name, ' ') FROM document_tags dt JOIN tags t ON t.id = dt.tag_id
             WHERE dt.document_id = d.id), '')), 'B') ||
        setweight(to_tsvector('english', d.search_extra), 'C') ||
        setweight(to_tsvector('simple', coalesce((
            SELECT string_agg(DISTINCT v.file_name, ' ') FROM document_versions v
             WHERE v.document_id = d.id AND v.file_changed), '')), 'D') ||
        setweight(to_tsvector('english', coalesce((
            SELECT left(x.text, 400000) FROM document_texts x
             WHERE x.document_id = d.id AND x.status = 'done'
             ORDER BY x.version_no DESC LIMIT 1), '')), 'D')
     WHERE d.id = doc
$$;
