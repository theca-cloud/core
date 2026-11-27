-- The instance's daily update check (stats.theca.rs, sprint "Usage statistics"): when it
-- last got an answer, and what that was (the newest CE and where to read about it). At
-- most one row: the admin pages show it, and the first-check flags of the next check
-- (first of its UTC day, week, month) are computed from `checked_at`.
CREATE TABLE update_check (
    pk bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    checked_at timestamptz NOT NULL,
    latest text,
    url text
);
CREATE UNIQUE INDEX update_check_single ON update_check ((true));
