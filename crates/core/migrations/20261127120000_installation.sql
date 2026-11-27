-- This instance's identity for the usage reports, while its usage statistics are on: a
-- random id (v4: it says nothing, not even when it was made) the collector knows it by.
-- At most one row. Turning the statistics off deletes it, and the collector is asked once
-- to forget it; turning them on again makes a new one, unrelated to the old.
CREATE TABLE installation (
    pk bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    uuid uuid NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    created_at timestamptz NOT NULL DEFAULT now(),
    last_report_at timestamptz
);
CREATE UNIQUE INDEX installation_single ON installation ((true));
