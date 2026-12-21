-- First administrator without an email address (FA spec, 2026-12-21; D-124).
-- An account may have no email (NULL) as long as it has a username to sign in
-- with. The unique index on lower(email) and the format CHECK already allow NULL.
ALTER TABLE users ALTER COLUMN email DROP NOT NULL;
ALTER TABLE users ADD CONSTRAINT users_sign_in_name
    CHECK (email IS NOT NULL OR username IS NOT NULL);
