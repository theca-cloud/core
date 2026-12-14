//! The instance's error reports (wiki: Statistics and error reports): its panics and the
//! `error!` of Theca's crates go to the project's error tracker, with nothing that says whose
//! they are, while its admin lets them (`error_reports`, unless the operator forbids it with
//! `ERROR_REPORTS=off`). The SDK is process-wide, so the switch and the id it needs are too:
//! `sync` keeps them in line with the database.

use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use sentry::protocol::{
    Breadcrumb, Context, Event, Exception, Frame, LogEntry, Mechanism, Stacktrace, User, Value,
};
use sentry::{ClientOptions, Transport, TransportFactory, TransportOptions};
use tracing_subscriber::filter::{FilterFn, Filtered, filter_fn};
use tracing_subscriber::layer::Layer;
use uuid::Uuid;

use crate::api::AppState;
use crate::db;

/// The `instance` project's DSN on errors.theca.rs: a DSN lets anyone send and no one read, so
/// it is meant to be here, in the public source and in every binary.
pub const PROJECT_DSN: Option<&str> =
    Some("https://0a6a13ac04324609b86d48670f25ee75@errors.theca.rs/1");

/// Where the instance reports unless `ERROR_REPORTS_DSN` says: the project's own, in a
/// release build; nowhere in a debug build, so that tests and `cargo run` never report to the
/// project (as the usage statistics' collector, wiki: Usage statistics). An explicit
/// `ERROR_REPORTS_DSN` goes where it says.
pub const DEFAULT_DSN: Option<&str> = if cfg!(debug_assertions) {
    None
} else {
    PROJECT_DSN
};

/// The `web` project's DSN: where the web apps' reports, relayed by the instance, go.
pub const WEB_PROJECT_DSN: Option<&str> =
    Some("https://05d46fdda9d2419bb8ef91f0e0b4ec18@errors.theca.rs/2");

/// Where the relay sends unless `ERROR_REPORTS_WEB_DSN` says: the project's own in a release
/// build, nowhere in a debug build.
pub const DEFAULT_WEB_DSN: Option<&str> = if cfg!(debug_assertions) {
    None
} else {
    WEB_PROJECT_DSN
};

/// How long after its id was made an instance reports nothing: long enough for an admin who
/// reads the notes to turn the reports off before any leaves.
const QUIET: chrono::Duration = chrono::Duration::hours(24);

/// Whether an id made at `since` is past its quiet first day.
pub fn quiet_period_over(since: DateTime<Utc>) -> bool {
    Utc::now() - since >= QUIET
}

/// The events of one envelope taken: a browser sends one or a few, and each is parsed here.
const MAX_EVENTS_PER_ENVELOPE: usize = 10;

/// A report that leaves no later than this after its event, or is given up.
const TIMEOUT: Duration = Duration::from_secs(10);

/// What the operator decided about the error reports with the environment.
#[derive(Debug, Clone, Default)]
pub struct ErrorReports {
    /// `ERROR_REPORTS=off`: nothing is sent whatever the setting says, and it can't be
    /// turned on from the admin pages.
    pub off: bool,
    /// Where the web app's reports go (`POST /api/v1/error-reports`): a client of its own,
    /// for the project of web apps. None: nowhere to relay them.
    pub web: Option<Arc<sentry::Client>>,
}

impl ErrorReports {
    /// The operator forbids the error reports (`ERROR_REPORTS=off`).
    pub fn forced_off(off: bool) -> Self {
        Self {
            off,
            ..Self::default()
        }
    }

    /// With the client the web app's reports are relayed through.
    pub fn with_web(mut self, web: Option<Arc<sentry::Client>>) -> Self {
        self.web = web;
        self
    }

    /// Why the operator fixed this setting, when they did: it can't be changed from the
    /// admin pages.
    pub fn locked(&self, key: &str) -> Option<&'static str> {
        (key == "error_reports" && self.off).then_some("Turned off by ERROR_REPORTS on the server")
    }

    /// Whether this instance reports its errors: the setting, unless the operator forbids it.
    pub fn on(&self, state: &AppState) -> bool {
        !self.off && state.settings.get().error_reports
    }
}

/// What the reports are let out by while they are on: the id they carry, when it was made, and
/// when this process saw the reports turned on (what was logged before it, while they were off,
/// is not theirs to carry). `None`: the reports are off.
static REPORTER: RwLock<Option<(Uuid, DateTime<Utc>, SystemTime)>> = RwLock::new(None);

static SYNC: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Brings the id, and what the SDK is allowed to send, in line with the switch: made when the
/// reports are on, gone when they are off. At startup (an id from before `ERROR_REPORTS=off`
/// is erased, and an instance that has just been upgraded starts its 24 hours) and after the
/// admin or the setup changed it.
pub async fn sync(state: &AppState) -> sqlx::Result<()> {
    // One at a time: two changes of the setting at once could otherwise write the id of the
    // one that turned the reports on after the other erased it
    let _turn = SYNC.lock().await;
    let reporter = if state.errors.on(state) {
        let row = db::error_reporter::ensure(&state.pool).await?;
        Some((row.uuid, row.created_at))
    } else {
        db::error_reporter::forget(&state.pool).await?;
        None
    };
    let mut current = REPORTER.write().unwrap_or_else(PoisonError::into_inner);
    // The count starts when they go from off to on, not again at each `sync` while they stay on
    let on_since = current.map_or_else(SystemTime::now, |(_, _, since)| since);
    *current = reporter.map(|(id, created)| (id, created, on_since));
    Ok(())
}

/// The SDK's client for `dsn` (a build says which it is with `release`): nothing in an event
/// that says whose it is (`before_send`), twenty breadcrumbs, a small queue (a tracker that
/// answers slowly loses reports, never holds memory), the panic hook of the default
/// integrations.
pub fn client(dsn: &str, release: String) -> Option<Arc<sentry::Client>> {
    build(dsn, release, true)
}

/// The client of the web apps' reports: an event comes from a browser, so the panic hook and
/// the system of this server (`contexts`) are not added to it.
pub fn web_client(dsn: Option<&str>, release: String) -> Option<Arc<sentry::Client>> {
    build(dsn?, release, false)
}

fn build(dsn: &str, release: String, integrations: bool) -> Option<Arc<sentry::Client>> {
    let mut options = ClientOptions::default();
    options.default_integrations = integrations;
    options.dsn = Some(dsn.parse().ok()?);
    options.release = Some(release.into());
    options.send_default_pii = false;
    options.server_name = None;
    options.attach_stacktrace = true;
    options.max_breadcrumbs = 20;
    options.transport_channel_capacity = std::num::NonZeroUsize::new(10);
    options.before_send = Some(Arc::new(before_send));
    options.transport = Some(Arc::new(Transports));
    Some(Arc::new(sentry::Client::from_config(
        sentry::apply_defaults(options),
    )))
}

/// Starts the SDK for the process, when there is a DSN: no DSN, no SDK, nothing is captured.
/// Every thread reports through the process's hub (`sentry::init` binds the one it runs on
/// only).
pub fn init(dsn: Option<&str>, release: String) -> Option<Arc<sentry::Client>> {
    let client = client(dsn?, release)?;
    // The process's hub, and this thread's own if it already has one (a thread that used the
    // SDK before it started has a copy without the client)
    sentry::Hub::main().bind_client(Some(client.clone()));
    sentry::Hub::current().bind_client(Some(client.clone()));
    Some(client)
}

/// What a web app's SDK posted (an envelope): its events, as the instance's own, through the
/// web project's client: the same switch, 24 hours, redaction and id. Anything else in it
/// (attachments, sessions, another DSN's name) is dropped, and a body that isn't an envelope
/// is nothing. Nothing waits for the tracker: the client queues, and drops what it can't.
pub fn relay(web: &sentry::Client, body: &[u8]) {
    for payload in events_of(body) {
        if let Ok(event) = serde_json::from_slice::<Event<'static>>(payload) {
            // Only what the web app sends is kept: not the tag that lets an admin's test out
            // at once either, which is the admin's
            web.capture_event(from_browser(event), None);
        }
    }
}

/// What the instance keeps of an event a browser sent (wiki: Statistics and error reports): an
/// allowlist of what our web app sends (its error, the frames of its stack, the page's route
/// pattern, a message), each text redacted, in an event made here, so that a field a browser
/// puts anywhere else (a tag, a context, a fingerprint, the `release`...) or one a later SDK
/// adds is dropped. The `release` and the `environment` are left empty: the client fills in the
/// instance's own.
pub fn from_browser(sent: Event<'static>) -> Event<'static> {
    let exception: Vec<Exception> = sent
        .exception
        .values
        .into_iter()
        .map(|exception| Exception {
            ty: text(exception.ty),
            value: exception.value.map(text),
            mechanism: exception.mechanism.map(|mechanism| Mechanism {
                ty: text(mechanism.ty),
                handled: mechanism.handled,
                synthetic: mechanism.synthetic,
                ..Mechanism::default()
            }),
            stacktrace: exception.stacktrace.map(|stacktrace| Stacktrace {
                frames: stacktrace
                    .frames
                    .into_iter()
                    .map(|frame| Frame {
                        filename: frame.filename.map(|name| text(basename(&name))),
                        function: frame.function.map(text),
                        lineno: frame.lineno,
                        colno: frame.colno,
                        in_app: frame.in_app,
                        ..Frame::default()
                    })
                    .collect(),
                ..Stacktrace::default()
            }),
            ..Exception::default()
        })
        .collect();
    Event {
        event_id: sent.event_id,
        level: sent.level,
        timestamp: sent.timestamp,
        platform: "javascript".into(),
        message: sent.message.map(text),
        transaction: sent.transaction.filter(|name| is_route_pattern(name)),
        logentry: sent.logentry.map(|entry| {
            let mut params = entry.params;
            params.iter_mut().for_each(value);
            LogEntry {
                message: text(entry.message),
                params,
            }
        }),
        exception: exception.into(),
        ..Event::default()
    }
}

/// Whether a transaction is a route pattern as SvelteKit names them (`/admin/settings`,
/// `/[org=uuid]/[lib=uuid]/[[node=uuid]]`, `/[...rest]`): `/`, or `/`-separated segments, each
/// word characters or one parameter, at most 200 characters. `redact` can't be used on it (a
/// route is a path to it), and a path, an address or an email is none of these.
fn is_route_pattern(name: &str) -> bool {
    fn word(s: &str) -> bool {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    }
    /// `name`, `name=matcher` or `...name`, once its brackets are off.
    fn parameter(s: &str) -> bool {
        let s = s.strip_prefix("...").unwrap_or(s);
        match s.split_once('=') {
            Some((name, matcher)) => word(name) && word(matcher),
            None => word(s),
        }
    }
    fn segment(s: &str) -> bool {
        let inner = s
            .strip_prefix("[[")
            .and_then(|s| s.strip_suffix("]]"))
            .or_else(|| s.strip_prefix('[').and_then(|s| s.strip_suffix(']')));
        match inner {
            Some(inner) => parameter(inner),
            None => word(s),
        }
    }
    if name.len() > 200 {
        return false;
    }
    match name.strip_prefix('/') {
        Some("") => true,
        Some(rest) => rest.split('/').all(segment),
        None => false,
    }
}

/// The payloads of the `event` items of an envelope: a header line, then items, each a header
/// line (its `type`, and its `length` when the payload isn't one line) and its payload. Read
/// leniently: an item that is none of our business (a session, an attachment, a type the SDK
/// is newer than us for) is skipped by its length and costs the events beside it nothing,
/// which `sentry`'s own parser, failing the whole envelope on one, would. What can't be
/// followed (a length beyond the body, a header that isn't JSON) ends the reading.
fn events_of(body: &[u8]) -> Vec<&[u8]> {
    #[derive(serde::Deserialize)]
    struct Header {
        #[serde(rename = "type")]
        kind: String,
        length: Option<usize>,
    }
    /// The first line and what follows it.
    fn line(bytes: &[u8]) -> (&[u8], &[u8]) {
        match bytes.iter().position(|&b| b == b'\n') {
            Some(end) => (&bytes[..end], &bytes[end + 1..]),
            None => (bytes, &[]),
        }
    }
    let mut events = Vec::new();
    // The envelope's own header (its DSN, which isn't trusted, and its SDK) is of no use
    let mut rest = line(body).1;
    while !rest.is_empty() {
        let (header, after) = line(rest);
        if header.iter().all(u8::is_ascii_whitespace) {
            rest = after;
            continue;
        }
        let Ok(header) = serde_json::from_slice::<Header>(header) else {
            break;
        };
        let (payload, next) = match header.length {
            Some(length) if length <= after.len() => {
                let (payload, tail) = after.split_at(length);
                (payload, tail.strip_prefix(b"\n").unwrap_or(tail))
            }
            Some(_) => break,
            None => line(after),
        };
        if header.kind == "event" {
            events.push(payload);
            if events.len() == MAX_EVENTS_PER_ENVELOPE {
                break;
            }
        }
        rest = next;
    }
    events
}

/// How long the process waits for the reports it has queued when it stops.
const SHUTDOWN: Duration = Duration::from_secs(2);

/// The started SDK's clients; dropping it is the end of the reports.
pub struct Reporting(pub Vec<Arc<sentry::Client>>);

impl Drop for Reporting {
    /// The SDK's own `close` waits for the report being sent, which a tracker that never
    /// answers holds for the whole of its timeout: this gives up after two seconds, and the
    /// process goes on.
    fn drop(&mut self) {
        let (done, finished) = std::sync::mpsc::channel();
        for client in self.0.clone() {
            let done = done.clone();
            std::thread::spawn(move || {
                client.close(Some(SHUTDOWN));
                let _ = done.send(());
            });
        }
        // Together, not one after the other: two seconds for all, and a little to answer
        let deadline = std::time::Instant::now() + SHUTDOWN + Duration::from_millis(500);
        for _ in 0..self.0.len() {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if finished.recv_timeout(left).is_err() {
                break;
            }
        }
    }
}

/// The SDK's transport, with a client that gives up: a tracker that doesn't answer holds
/// nothing of the instance (the SDK sends from a thread of its own, one report after the
/// other, none retried).
pub struct Transports;

impl TransportFactory for Transports {
    fn create_transport_with_options(&self, options: TransportOptions) -> Arc<dyn Transport> {
        let client = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .build()
            .expect("an HTTP client");
        Arc::new(
            sentry::transports::ReqwestHttpTransportOptions::from(options)
                .with_client(client)
                .build(),
        )
    }
}

/// What the SDK calls on every event: it leaves while the reports are on and the id is a day
/// old (an admin's own test, tagged, leaves at once), sanitised, with the breadcrumbs of the
/// time the reports were on only (the SDK records them whatever the switch says).
pub fn before_send(event: Event<'static>) -> Option<Event<'static>> {
    let (id, since, on_since) = (*REPORTER.read().unwrap_or_else(PoisonError::into_inner))?;
    let test = event.tags.contains_key(TEST_TAG);
    (test || quiet_period_over(since)).then(|| {
        let mut event = sanitize(event, id);
        event
            .breadcrumbs
            .values
            .retain(|crumb| crumb.timestamp >= on_since);
        event
    })
}

/// The tag of an admin's test report.
const TEST_TAG: &str = "theca.test";

/// Whether there is somewhere to report to.
pub fn can_send() -> bool {
    sentry::Hub::main()
        .client()
        .is_some_and(|client| client.dsn().is_some())
}

/// An admin's test report: it leaves at once, if the reports are on (the caller checks).
pub fn send_test() {
    // The event carries its own tag: the hub's scope is every thread's, and a tag set on it
    // for a moment could be copied by a thread that takes its hub in that moment
    let mut event = Event {
        message: Some("Theca error report test".into()),
        level: sentry::Level::Info,
        ..Event::default()
    };
    event.tags.insert(TEST_TAG.into(), "true".into());
    sentry::Hub::main().capture_event(event);
}

/// The context sentry-tracing makes of where in the code an event happened: ours, kept as it
/// is (the other free-form contexts, a browser's or the tracing fields', are redacted).
const LOCATION: &str = "Rust Tracing Location";

/// What an event may keep: no host name, no request, no one but the installation's own id;
/// every text a person or a file could have put in it (a message, an error, a breadcrumb, a
/// field, a context) through `redact`; of a stack trace only the file's name (a browser's
/// frames name the page's whole address, a build's the machine's path), the function and the
/// line, never the code around it or its variables. Code locations (`crates/core/src/jobs.rs:42`)
/// stay: they are ours.
pub fn sanitize(mut event: Event<'static>, id: Uuid) -> Event<'static> {
    event.server_name = None;
    event.request = None;
    // GlitchTip makes its own from the frames
    event.culprit = None;
    event.user = Some(User {
        id: Some(id.to_string()),
        ..User::default()
    });
    event.message = event.message.map(text);
    if let Some(entry) = &mut event.logentry {
        entry.message = text(std::mem::take(&mut entry.message));
        entry.params.iter_mut().for_each(value);
    }
    for exception in &mut event.exception.values {
        exception.value = exception.value.take().map(text);
        if let Some(mechanism) = &mut exception.mechanism {
            mechanism.description = mechanism.description.take().map(text);
            mechanism.data.values_mut().for_each(value);
        }
        if let Some(stacktrace) = &mut exception.stacktrace {
            frames(stacktrace);
        }
    }
    if let Some(stacktrace) = &mut event.stacktrace {
        frames(stacktrace);
    }
    for thread in &mut event.threads.values {
        if let Some(stacktrace) = &mut thread.stacktrace {
            frames(stacktrace);
        }
    }
    for crumb in &mut event.breadcrumbs.values {
        breadcrumb(crumb);
    }
    event.extra.values_mut().for_each(value);
    event
        .tags
        .values_mut()
        .for_each(|tag| *tag = text(std::mem::take(tag)));
    for (name, context) in &mut event.contexts {
        if let (Context::Other(fields), true) = (context, name != LOCATION) {
            fields.values_mut().for_each(value);
        }
    }
    event
}

fn text(s: String) -> String {
    match theca_common::redact::redact(&s) {
        std::borrow::Cow::Borrowed(_) => s,
        std::borrow::Cow::Owned(redacted) => redacted,
    }
}

fn value(v: &mut Value) {
    match v {
        Value::String(s) => *s = text(std::mem::take(s)),
        Value::Array(items) => items.iter_mut().for_each(value),
        Value::Object(map) => map.values_mut().for_each(value),
        _ => {}
    }
}

fn breadcrumb(crumb: &mut Breadcrumb) {
    crumb.message = crumb.message.take().map(text);
    crumb.data.values_mut().for_each(value);
}

fn frames(stacktrace: &mut Stacktrace) {
    for frame in &mut stacktrace.frames {
        frame.abs_path = None;
        frame.filename = frame.filename.take().map(|name| basename(&name));
        frame.vars.clear();
        frame.context_line = None;
        frame.pre_context.clear();
        frame.post_context.clear();
    }
}

/// The last segment of a path or address, without its query: `https://host/_app/x.js?v=1` is
/// `x.js`.
fn basename(name: &str) -> String {
    let name = name.split(['?', '#']).next().unwrap_or(name);
    name.rsplit(['/', '\\']).next().unwrap_or(name).to_owned()
}

type Target = FilterFn<fn(&tracing::Metadata<'_>) -> bool>;

/// The events that become error reports: `error!` of Theca's own crates, nothing another
/// crate logs (it may carry what a person sent it).
fn errors_of_ours(metadata: &tracing::Metadata<'_>) -> bool {
    metadata.target().starts_with("theca_") && *metadata.level() == tracing::Level::ERROR
}

/// The events that become the breadcrumbs of a report: `warn!` of Theca's own crates. Not
/// `error!`: that is a report of its own, and a layer for each of the two on the same event
/// stops the process's subscriber from capturing it (tried).
fn warnings_of_ours(metadata: &tracing::Metadata<'_>) -> bool {
    metadata.target().starts_with("theca_") && *metadata.level() == tracing::Level::WARN
}

/// The layer that turns `error!` into error reports. Without a started SDK it does nothing.
pub fn error_layer<S>() -> Filtered<sentry::integrations::tracing::ErrorLayer, Target, S>
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    sentry::integrations::tracing::ErrorLayer::new().with_filter(filter_fn(
        errors_of_ours as fn(&tracing::Metadata<'_>) -> bool,
    ))
}

/// The layer that keeps `warn!` as the breadcrumbs of the report that follows.
pub fn breadcrumb_layer<S>() -> Filtered<sentry::integrations::tracing::BreadcrumbLayer, Target, S>
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    sentry::integrations::tracing::BreadcrumbLayer::new().with_filter(filter_fn(
        warnings_of_ours as fn(&tracing::Metadata<'_>) -> bool,
    ))
}

#[cfg(test)]
mod tests {
    use super::{PROJECT_DSN, WEB_PROJECT_DSN, events_of};

    /// A typo in a key or a project id would make every release report to nowhere, and nothing
    /// would say so: a release build can't be run by the tests (a debug build has no DSN).
    #[test]
    fn the_project_dsns_are_those_of_errors_theca_rs() {
        for (dsn, project) in [(PROJECT_DSN, 1), (WEB_PROJECT_DSN, 2)] {
            let text = dsn.expect("a project DSN");
            let parsed: sentry::types::Dsn = text.parse().expect("a DSN");
            assert_eq!(parsed.scheme().to_string(), "https");
            assert_eq!(parsed.host(), "errors.theca.rs");
            assert_eq!(parsed.project_id().value(), project.to_string());
            assert!(
                parsed.public_key().len() == 32
                    && parsed.public_key().chars().all(|c| c.is_ascii_hexdigit()),
                "a key is 32 hex characters: {text}"
            );
        }
        assert_ne!(PROJECT_DSN, WEB_PROJECT_DSN);
    }

    fn texts(body: &[u8]) -> Vec<String> {
        events_of(body)
            .into_iter()
            .map(|e| String::from_utf8_lossy(e).into_owned())
            .collect()
    }

    #[test]
    fn the_events_of_an_envelope_are_found_among_the_items_it_skips() {
        let body = b"{\"dsn\":\"x\"}\n{\"type\":\"session\"}\n{\"sid\":1}\n{\"type\":\"event\"}\n{\"a\":1}\n{\"type\":\"attachment\",\"length\":7}\nab\ncd\ne\n{\"type\":\"mystery\",\"length\":0}\n\n{\"type\":\"event\",\"length\":5}\n{\"b\"}\n";
        assert_eq!(texts(body), ["{\"a\":1}", "{\"b\"}"]);
    }

    #[test]
    fn an_envelope_without_its_last_newline_or_with_blank_lines_is_read() {
        assert_eq!(texts(b"{}\n{\"type\":\"event\"}\n{\"a\":1}"), ["{\"a\":1}"]);
        assert_eq!(
            texts(b"{}\n\n{\"type\":\"event\"}\n{\"a\":1}\n\n"),
            ["{\"a\":1}"]
        );
    }

    #[test]
    fn what_cannot_be_followed_ends_the_reading_and_keeps_what_came_before() {
        // A length beyond the body, then a header that isn't JSON
        assert_eq!(
            texts(b"{}\n{\"type\":\"event\"}\n{\"a\":1}\n{\"type\":\"attachment\",\"length\":99}\nab\n{\"type\":\"event\"}\n{\"c\":1}\n"),
            ["{\"a\":1}"]
        );
        assert_eq!(
            texts(
                b"{}\n{\"type\":\"event\"}\n{\"a\":1}\nnot json\n{\"type\":\"event\"}\n{\"c\":1}\n"
            ),
            ["{\"a\":1}"]
        );
    }

    #[test]
    fn an_envelope_gives_up_at_ten_events() {
        let mut body = b"{}\n".to_vec();
        for i in 0..25 {
            body.extend_from_slice(format!("{{\"type\":\"event\"}}\n{{\"n\":{i}}}\n").as_bytes());
        }
        let found = texts(&body);
        assert_eq!(found.len(), 10);
        assert_eq!(found[9], "{\"n\":9}");
    }

    #[test]
    fn nothing_is_nothing() {
        for body in [&b""[..], b"garbage", b"{}", b"{}\n", b"\n\n\n"] {
            assert!(texts(body).is_empty(), "{body:?}");
        }
    }
}
