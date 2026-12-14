# Changelog

Every release of `core`: the server, `@theca/client`, `openapi.json`.
## [1.9.1] - 2026-12-14

### Fixes

- **errors**: Error reports keep to the consent and the redaction (theca/core#56, theca/core#61)
- **deps**: Serde 1.0.229 was yanked, update it to 1.0.230
- **deps**: Update lettre to 0.11.26 (five advisories) and ecdsa to 0.17.1 (yanked)
- **name**: Name::key leaves the 20 letters Rust 1.100 lowercases and PostgreSQL 18 doesn't

## [1.9.0] - 2026-12-08

### Features

- **files**: POST /nodes/sizes answers the size of folders (theca/core#31)

### Fixes

- **deps**: Update pin-project-lite 0.2.17 to 0.2.19, yanked
- **dev**: A worktree's scripts/dev.sh starts services of its own

### Documentation

- **password**: Say why the scorer is a crate of its own

## [1.8.0] - 2026-12-01

### Features

- **errors**: An instance sends its panics and errors as redacted error reports, and relays its web app's

### Fixes

- **stats**: A debug build never reaches stats.theca.rs unless STATS_URL says so

## [1.7.0] - 2026-11-27

### Features

- **stats**: An instance checks for updates and, if its admin allows, sends rounded usage statistics

### Fixes

- **deps**: Lettre 0.11.24 and url 2.5.9 for their advisories

### Documentation

- Cite the wiki instead of the docs repo's files

## [1.6.2] - 2026-11-11

### Fixes

- **client**: A network error no longer carries its URL's query

## [1.6.1] - 2026-11-10

### Fixes

- **client**: A cancel right after an upload starts is never lost; ignore files on gix-ignore

## [1.6.0] - 2026-11-09

### Features

- Ignore files (.thecaignore): WebDAV and the engine skip what they name

### Fixes

- **ci**: Run the checks on prod and version tags, before any release

## [1.5.0] - 2026-11-07

### Features

- **client**: Check_version gives the server's version

## [1.4.0] - 2026-11-07

### Features

- The feed's cursor names its event; client fixes from sprint 12

### Documentation

- **claude**: Reqwest's read timeout and the paused clock, two traps of sprint 11

## [1.3.3] - 2026-11-06

### Fixes

- Uploads on a slow uplink, very large commits (1.3.2's review)

## [1.3.2] - 2026-11-06

### Fixes

- Dev.sh on a fresh clone (no .env)
- What the sync client needs to never lose files (sprint 11)

### Documentation

- **readme**: A Discord link, for questions, support and saying you run Theca

## [1.3.1] - 2026-11-05

### Documentation

- **readme**: A Discord link, for questions, support and saying you run Theca

## [1.3.0] - 2026-11-03

### Features

- The event feed: every change numbered per library, followed over SSE
- Devices log in through the browser, a library's size, an app password logging itself out

## [1.2.0] - 2026-10-28

### Features

- Ignored files: skipped by the upload engine, discarded by WebDAV

## [1.1.0] - 2026-10-27

### Features

- Deduplicate across every library the uploader can access

### Fixes

- **deps**: The security advisories published since 1.0.0

### Documentation

- The README sends users to the CE and its demo; CONFIGURATION.md reads for operators

## [1.0.0] - 2026-10-16

### Features

- Data safety for 1.0, on the global workflow (**breaking**)

## [0.19.0] - 2026-10-12

### Features

- **core**: Connection tests for SMTP, storages and identity providers

### Fixes

- **core**: Basic auth only on WebDAV (**breaking**)
- **core**: Emptying the trash frees the space at once

### Documentation

- **claude**: Keep only what is specific to theca, the rest is global
## [0.18.0] - 2026-10-08

### Features

- **core**: Versions keep their client's modification time
## [0.17.1] - 2026-10-08

### Fixes

- **core**: An organization's provider links by email only its members

### Documentation

- **core**: The CORS rule an S3 bucket needs for the web app
## [0.17.0] - 2026-10-08

### Features

- **core**: Secret files are only read, an empty key file stops the server (**breaking**)
## [0.16.0] - 2026-10-08

### Features

- **core**: The admin gives an organization another owner
## [0.15.0] - 2026-10-08

### Features

- **core**: Me says whether the account may create organizations
## [0.14.1] - 2026-10-08

### Fixes

- **core**: Every API operation has its own id
## [0.14.0] - 2026-10-08

### Features

- **core**: Password strength (zxcvbn), password change, a link's email (**breaking**)
## [0.13.0] - 2026-10-08

### Features

- **core**: Search in an organization or below a folder
## [0.12.0] - 2026-10-08

### Features

- **core**: A file always has a current version, checked at commit (**breaking**)
## [0.11.1] - 2026-10-08

### Fixes

- **core**: Query parameters are declared as such in openapi.json
## [0.11.0] - 2026-10-08

### Features

- **core**: Node operations take lists: PATCH /nodes, POST /nodes/copy, /nodes/trash, /nodes/restore (**breaking**)

### Fixes

- **core**: Logout needs no valid session, and always clears the cookie
## [0.10.0] - 2026-10-07

### Features

- **core**: GET /instance, the instance's name and whether accounts can be created, for login pages
## [0.9.0] - 2026-10-07

### Features

- What the web app needs (members, namespaces, organizations, shared client code, the WASM API) (**breaking**)
## [0.8.0] - 2026-10-07

### Features

- **core**: One-way doors reviewed (step 15): object layout, RFC 3339 dates (**breaking**)

### Fixes

- **ci**: Skip pushes that change nothing built, and the release merge back into dev
- **ci**: CONFIGURATION.md triggers the checks (a test reads it)
## [0.7.0] - 2026-10-07

### Features

- **core**: GET /nodes/{id}/tree streamed; folders created from a list of paths (**breaking**)
- **core**: File sizes, summed from their chunks at commit
## [0.5.0] - 2026-10-07

### Features

- **client**: A staged upload engine for many files; feat(core): batch commits
- **core**: Commits only in batches; feat(client): cancelling one file of the upload engine (**breaking**)
- **core**: Lists everywhere (POST /files/commit, POST /files/download); feat(client): a staged download engine (**breaking**)
- **core**: GET /limits; feat(client): the upload window follows the server, 16 transfers at once

### Fixes

- **ci**: Release notes keep their line breaks (curl -d strips them)
- **ci**: The release JSON sent as is (sh's echo turned its \n into line breaks: 422)
## [0.4.0] - 2026-10-06

### Features

- **core**: Library trash and rename, moves and copies onto files, RCS version numbers
## [0.3.0] - 2026-10-06

### Features

- **core**: Unchanged content creates no version; listings carry the current version
## [0.2.0] - 2026-10-06

### Features

- **client**: Logout

### Fixes

- **ci**: The release commit updates openapi.json, which carries the version

### Build and CI

- Try/, a local instance from the released image
## [0.1.0] - 2026-10-05

### Features

- **core**: Add workspace skeleton, dev environment and CI
- **common**: Add chunking, hashing, compression and name rules
- **core**: Add server foundation
- **core**: Full schema and vertical slice of the upload protocol
- **core**: S3 backend, signed chunk declarations, quota and abuse protections
- **core**: Identity and authentication (**breaking**)
- **core**: First-run setup
- **core**: File operations
- **core**: Background jobs
- **core**: Emails, registration, invitations and members
- **core**: WebDAV and streaming previews
- **client**: The client engine, with an end-to-end smoke test
- **core**: Admin API and live settings
- **core**: Rate limits, trusted proxies and metrics
- **core**: Account and organization deletion, export

### Fixes

- **ci**: Run the release pipeline on manual triggers too
- **ci**: Send the registry token, re-runnable publish
- **client**: Allow the wasm features Rust emits in wasm-opt

### Build and CI

- Split the pipeline into steps, skip documentation-only changes
- Release pipeline, images and packages
- Dry-run the publish step locally
