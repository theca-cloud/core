-- The kind of client a token is used from, for the instance's usage report: `web` for
-- a session, and for an app password the kind its `User-Agent` says (`theca-computer/`,
-- `theca-mobile/`). NULL: a script or a WebDAV client, or a token not used yet. Written
-- when `last_seen` slides (db::account::authenticate), and when a session is opened.
ALTER TABLE token ADD COLUMN client text CHECK (client IN ('web', 'computer', 'mobile'));
