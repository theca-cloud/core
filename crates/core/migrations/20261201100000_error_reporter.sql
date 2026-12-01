-- This instance's identity for its error reports, while they are on: a random id (v4: it says
-- nothing, not even when it was made) sent as the reports' user, so that the error tracker tells
-- one instance failing 40 times from 40 failing once. Not the usage statistics' `installation`:
-- turning those off deletes that id and asks their collector to forget it, which error reports
-- kept elsewhere would contradict, and one id would join the two datasets.
-- At most one row. Turning the error reports off deletes it (what was sent expires in the
-- tracker); turning them on again makes a new one, unrelated to the old.
CREATE TABLE error_reporter (
    pk bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    uuid uuid NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX error_reporter_single ON error_reporter ((true));
