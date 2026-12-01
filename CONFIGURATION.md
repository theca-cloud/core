# Configuration

How to configure a Theca server (`theca-server`). Its environment variables and instance settings are also the configuration reference of the CE's operator documentation ([OPERATING.md](https://github.com/theca-cloud/ce/blob/main/OPERATING.md)), copied from here at each CE release: they're written for an operator.

Two kinds of configuration:

- **Environment variables**: only what the server needs to start and reach its database. Read once at startup.
- **Instance settings**: everything else, stored in the database (`setting` table), editable from the admin interface without a restart.

A test (`tests/configuration.rs`) fails if a variable or a setting read by the code is missing from this file.

## Environment variables

**Secrets only exist as `X__FILE`**: the variable holds the path to a file containing the value (a trailing newline is ignored). Everything else is a plain variable. The server only reads these files, never writes them (they can be read-only, e.g. Docker secrets): a missing or empty one stops it at startup, naming the variable.

| Variable | Required | Default | Description |
|---|---|---|---|
| `DATABASE_URL__FILE` | yes | | File containing the PostgreSQL URL, e.g. `postgres://user:password@host:5432/theca`. PostgreSQL 18+ with the built-in `C.UTF-8` collation (`initdb --locale-provider=builtin --builtin-locale=C.UTF-8`); the server refuses to start otherwise. |
| `SERVER_KEY__FILE` | yes | | File containing the server's key: 64 hex characters, e.g. `openssl rand -hex 32`. Derives the key signing the server's own upload/download URLs: rotating it only invalidates the URLs in flight. |
| `DATA_KEY__FILE` | yes | | File containing the key encrypting secrets stored in the database (TOTP secrets): 64 hex characters, e.g. `openssl rand -hex 32`. **Back it up with the database and never change it**: without it, those secrets are lost (users must set up TOTP again). |
| `SETUP_OPEN` | no | `false` | `true`: a fresh instance's setup needs no token (the first visitor sets it up). Otherwise the server prints the setup URL, token included, in its logs at startup. |
| `TRUSTED_PROXIES` | no | | Comma-separated addresses or CIDRs of the reverse proxies in front of the server (e.g. `172.17.0.1, 10.0.0.0/8`). Their `X-Forwarded-For` gives the client's address. Unset: the peer is the client, so behind an undeclared proxy every client shares the proxy's address (and its rate limits). |
| `METRICS_ADDR` | no | | Where Prometheus metrics are served (`/metrics`), e.g. `127.0.0.1:9090` or an internal address. Unset: no metrics. Never the public port. |
| `WEB_DIR` | no | | A directory of static files served for every path the API doesn't use (the web app's build; `index.html` for unknown paths, as a single-page app needs). Unknown `/api/` and `/dav/` paths stay `404`. Set by the CE image. |
| `PUBLIC_URL` | yes | | The URL clients reach the server at, e.g. `https://cloud.example.com`. Used in links and in the server's own presigned URLs. |
| `LISTEN_ADDR` | no | `0.0.0.0:8080` | Address and port the server listens on. |
| `STATS_URL` | no | `https://stats.theca.rs` (a debug build: none, `http://127.0.0.1:9`, so tests and `cargo run` never count as an instance) | Where the instance's daily update check and usage report go: the project's collector, or your own (its image is `thecacloud/stats`). An `http` or `https` URL, with no user or password in it. |
| `CE_VERSION_FILE` | no | | A file holding the CE's version (`MAJOR.MINOR.PATCH`, the product version users see), which the instance reports to the collector instead of the server's own. Set by the CE image; a file that can't be read or isn't a version stops the server at startup. |
| `USAGE_STATISTICS` | no | | `off` turns the usage report off whatever the setting says, and the admin pages can't turn it on; any other value but `on` stops the server at startup. An id left by an earlier run is erased once at startup (the collector is asked to forget it). |
| `ERROR_REPORTS` | no | | `off` turns the error reports off whatever the setting says, and the admin pages can't turn it on; any other value but `on` stops the server at startup. An error id left by an earlier run is erased at startup. |
| `ERROR_REPORTS_DSN` | no | the project's own tracker (a debug build: none) | Where the error reports go: a Sentry DSN, `https://<key>@<host>/<project id>`. An operator who sets their own sends only there. A value that isn't a DSN stops the server at startup. |
| `ERROR_REPORTS_WEB_DSN` | no | the project's own tracker (a debug build: none) | Where the web app's error reports go, which the instance relays (`POST /api/v1/error-reports`: the web app never talks to the tracker itself, and the DSN in what it posts is ignored): a Sentry DSN, as `ERROR_REPORTS_DSN`. |
| `RUST_LOG` | no | `info` | Log filter (`tracing` syntax), e.g. `info,theca_core=debug`. |

## Instance settings

Changed in the web app's **Administration → Settings**, or through the admin API (`PATCH /api/v1/admin/settings`), which validates them and applies them at once, without a restart. Stored as strings in the `setting` table and typed by the server. A missing key takes its default; an invalid value is refused by the API (and stops the server at startup if written to the database by hand); an unknown key is logged as a warning.

| Key | Default | Description |
|---|---|---|
| `instance_name` | `Theca` | Shown in emails and the web app. |
| `gc_grace_period_secs` | `86400` (24 h) | How long an unreferenced chunk, untouched, is kept before garbage collection deletes it (abandoned uploads). |
| `presigned_url_lifetime_secs` | `900` (15 min) | How long presigned upload and download URLs stay valid. |
| `max_pending_uploads` | `15` | Most chunks a user may have being uploaded at once (declared, upload URL still valid, not uploaded yet). Requesting more upload URLs is refused (`429`); clients read it (`GET /api/v1/limits`) and size their upload window by it, so raising it speeds every client up, lowering it never makes them fail. |
| `registration` | `closed` | `open`: anyone can create an account (verified by email, so it needs SMTP). `closed`: accounts come from invitations (and the setup). |
| `password_strength` | `3` | The zxcvbn score (0 to 4) a new password needs, wherever one is chosen (registration, setup, reset, invitation, change), the account's email counting against it. `0`: no score asked. At least 8 characters at every level. The web app shows the same score as the user types (`GET /api/v1/instance` gives the level). |
| `organization_creation` | `anyone` | `anyone`: every account can create company organizations (and owns them). `admins`: only instance admins (the admin API creates them for others). |
| `smtp_host` | | The SMTP server. Unset: emails stay queued (and registration and invitations are unavailable). Changes apply to the next sending run, no restart needed. |
| `smtp_port` | `587` | Its port. |
| `smtp_tls` | `starttls` | `starttls` (587), `tls` (465), or `none` (a server on the same host or network only). |
| `smtp_username` | | Login, if the server needs one. |
| `smtp_password_file` | | Path to a file holding the SMTP password (never the password itself). |
| `smtp_from` | | The sender, e.g. `Theca <noreply@example.com>`. Required with `smtp_host`. |
| `rate_limit_login_ip` | `30/300` | Login attempts from one client address: count/seconds. Beyond: `429` with `Retry-After`. Limits slow guessing down; none locks anyone out for good. |
| `rate_limit_login_account` | `10/300` | **Failed** logins on one account (a user logging in normally is never slowed down). |
| `rate_limit_totp` | `10/300` | Failed TOTP or recovery codes on one account. |
| `rate_limit_email_address` | `5/3600` | Emails asked for one address (registration, verification, password reset). |
| `rate_limit_email_ip` | `30/3600` | Emails asked from one client address. |
| `rate_limit_setup_ip` | `10/60` | Setup attempts from one client address (the setup token). |
| `rate_limit_invitations` | `100/3600` | Members added to one organization. |
| `job_chunk_gc_interval_secs` | `3600` (1 h) | How often unreferenced chunks are collected. |
| `job_trash_purge_interval_secs` | `3600` (1 h) | How often the trash past its retention is purged. |
| `job_cleanup_interval_secs` | `86400` (24 h) | How often expired tokens, invitations, unverified accounts, old emails and job history are cleaned. |
| `job_orphan_check_interval_secs` | `86400` (24 h) | How often storage backends are checked for objects without a row. |
| `job_email_send_interval_secs` | `30` | How often queued emails are sent. |
| `job_update_check_interval_secs` | `86400` (24 h) | How often the instance asks whether a newer CE is out. |
| `job_usage_report_interval_secs` | `86400` (24 h) | How often the instance sends its usage report. |
| `update_check` | `true` | Once a day (`job_update_check_interval_secs`) the instance asks `STATS_URL` whether a newer CE is out, and the admin pages say so. What it sends: the version (the CE's), the operating system and architecture, whether this is its first check of the day, the week and the month, and the package (`ce`, or `other`). No identifier, no address kept, nothing about your data; the project's collector counts the checks per day to know how many instances run. `false`: nothing is sent. |
| `usage_statistics` | `true` | Once a day (`job_usage_report_interval_secs`) the instance sends `STATS_URL` a report under a random id of its own, made when the statistics are first on; nothing is sent in its first 24 hours. What it sends: the version, system and package, and rounded numbers (never exact: `0`, `1`, `2-10`, `11-100`, `101-1000`, `>1000`): accounts, accounts active in 30 days, organizations, libraries, the size of what is stored, whether the storages are files, S3 or both, whether an OIDC provider is set, and the clients seen in the last day and 30 days by kind (web, computer, mobile, other). No name, email, address, library or file name. `false`: nothing is sent, and the id is erased now, once: the collector is asked to forget it, and not asked again. Turning it on again makes a new, unrelated id. `USAGE_STATISTICS=off` on the server overrides it. |
| `statistics_notice_seen` | `false` | Set by the web app when an admin has seen the notice about the usage statistics, or chose them at the setup. |
| `error_reports` | `true` | The instance reports its panics and the errors of Theca's own code (and its web app's, through it) to the project, never to anyone else, with every path, email address, IP address and link in them replaced by `[redacted]` (a host name stays: it can't be told from a word), no host name, no request and no account: what it sends is the error, the place in Theca's code it happened, the warnings of Theca's code just before, the version and the system, under a random id of its own, made when the reports are first on and different from the usage statistics' id; nothing is sent in the first 24 hours. `false`: nothing is sent, the web app loads no error reporting, and the id is erased now (what was already sent expires at the project after 90 days). Turning it on again makes a new, unrelated id. `ERROR_REPORTS=off` on the server overrides it. An admin can send one test report, at once, with `POST /api/v1/admin/error-reports/test`. |
| `error_reports_notice_seen` | `false` | Set by the web app when an admin has seen the notice about the error reports, or chose them at the setup. |
| `rate_limit_error_report_ip` | `30/60` | Error reports of the web app relayed for one client address: count/seconds. Beyond it the answer is 429. |
| `trash_retention_secs` | `2592000` (30 days) | How long trashed files and folders stay restorable; then the hourly purge deletes them for good (their chunks follow with the garbage collection). `0`: purged at the next run. |
| `session_idle_lifetime_secs` | `604800` (7 days) | A session expires after this long without being used (each use extends it). At least `600`. Applies to existing sessions at once. |
| `oidc_link_by_email` | `false` | Logging in through an OIDC provider with an identity not linked yet links it to the account with the same email, if the provider says that email is verified. Off: identities are only linked by their owner, from a session. Turn on only if you trust every provider's email verification. An organization's provider only links that organization's members (an invitation isn't enough), and only opens sessions restricted to it. |
| `oidc_allow_internal_issuers` | `false` | Organizations' identity providers may use `http` and internal addresses (private networks, localhost). Off, an organization's issuer must be `https` and resolve to public addresses only, so an organization's owner can't make the server call into its own network. Turn on only when every organization on the instance is trusted (e.g. a single company's install with its Keycloak inside). Instance-wide providers are never restricted. |
| `session_max_lifetime_secs` | `0` (no cap) | A session expires this long after login, even if used every day (users log in again). At least `600`, or `0` for no cap. |

## Storage backends

Storage backends are rows of the `storage` table (created by the setup wizard). Their `details` depend on the implementation. Credentials are **file paths**, never values.

| Implementation | `details` |
|---|---|
| `filesystem` | `{"path": "/data/chunks"}`: a directory the server can write to. Uploads and downloads go through the server (`/api/v1/blobs`, URLs signed by the server). |
| `s3` | `{"host": "https://s3.example.com", "region": "...", "bucket": "...", "access_key_file": "/run/secrets/s3_access", "secret_key_file": "/run/secrets/s3_secret", "path_style": true}`. Clients upload and download directly with S3 presigned URLs. `path_style` (default `true`): `host/bucket/key` URLs, what self-hosted S3 servers (e.g. Garage) usually need. |

**An S3 bucket needs a CORS rule**: browsers upload and download chunks with presigned URLs, on the bucket's origin, so the bucket must allow the web app's origin. The rule: origin `PUBLIC_URL`, methods `PUT` and `GET`, the headers the URLs sign (`x-amz-checksum-sha256`, `If-None-Match`), and `ETag` exposed. As S3 XML (`PutBucketCors`):

```xml
<CORSConfiguration>
  <CORSRule>
    <AllowedOrigin>https://cloud.example.com</AllowedOrigin>
    <AllowedMethod>PUT</AllowedMethod>
    <AllowedMethod>GET</AllowedMethod>
    <AllowedHeader>x-amz-checksum-sha256</AllowedHeader>
    <AllowedHeader>if-none-match</AllowedHeader>
    <ExposeHeader>ETag</ExposeHeader>
    <MaxAgeSeconds>3600</MaxAgeSeconds>
  </CORSRule>
</CORSConfiguration>
```

Without it, WebDAV works (it doesn't run in a browser) but the web app's uploads and downloads fail. The CE's Garage example sets it up (`ce/examples/s3-garage/`). The filesystem backend needs nothing: its URLs are the server's own.

## WebDAV

Libraries mount as network drives at `{PUBLIC_URL}/dav/`, with an **app password** as the password (any username). The drive follows the app password's scope: the whole account (organizations, then libraries), one organization (its libraries), or one library (its files); a read-only app password gives a read-only drive.

Uploads through WebDAV are spooled to the server's temporary directory (`TMPDIR`, `/tmp` by default) before being chunked and stored: it needs as much free space as the largest files being uploaded at once.

## Health check

`theca-server healthcheck` probes `/api/health` on `LISTEN_ADDR` and exits `0` (ready) or `1`: use it as Docker's `HEALTHCHECK`. The server only listens once its database is migrated, so give it a start period.
