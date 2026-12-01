//! Sessions through the router: login, transparent refresh, logout, the
//! sessions list, CSRF, accounts in several organizations, restricted sessions.

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;
use theca_common::api;
use theca_core::api::{AppState, router};
use theca_core::auth::hash_password;
use theca_core::settings::Settings;
use theca_core::storage::{Backends, UrlSigner};
use tower::ServiceExt;
use uuid::Uuid;

const PASSWORD: &str = "correct horse battery staple";

/// Accounts a (joined in organizations one and two) and b (joined in one,
/// only invited to two); a filesystem storage for libraries.
struct World {
    app: Router,
    pool: PgPool,
    organizations: [Uuid; 2],
    /// The app's settings, reloaded after a test changes them.
    settings: theca_core::settings::LiveSettings,
    _dir: tempfile::TempDir,
}

async fn world(pool: PgPool) -> World {
    theca_core::install_crypto_provider();
    let dir = tempfile::tempdir().unwrap();
    let hash = hash_password(PASSWORD);
    sqlx::raw_sql(&format!(
        r#"
        BEGIN;
        INSERT INTO account (pk, email, verified) OVERRIDING SYSTEM VALUE VALUES (1, 'a@x.ch', true), (2, 'b@x.ch', true);
        INSERT INTO identity (account, kind, details)
            SELECT pk, 'password', jsonb_build_object('hash', '{hash}') FROM account;
        INSERT INTO organization (pk, name, owner) OVERRIDING SYSTEM VALUE VALUES (1, 'one', 1), (2, 'two', 2);
        INSERT INTO "user" (pk, account, organization, joined_at) OVERRIDING SYSTEM VALUE
            VALUES (1, 1, 1, now()), (2, 1, 2, now()), (3, 2, 1, now()), (4, 2, 2, NULL);
        INSERT INTO storage (name, implementation, details, is_default)
            VALUES ('main', 'filesystem', '{{"path": "{}"}}', true);
        -- The rows above have explicit keys: move the sequences past them.
        SELECT setval(pg_get_serial_sequence(t, 'pk'), 100) FROM unnest(ARRAY['account', 'organization', '"user"']) AS t;
        COMMIT;
        "#,
        dir.path().display()
    ))
    .execute(&pool)
    .await
    .unwrap();
    let organizations: Vec<Uuid> = sqlx::query_scalar("SELECT uuid FROM organization ORDER BY pk")
        .fetch_all(&pool)
        .await
        .unwrap();
    let settings = theca_core::settings::LiveSettings::new(Settings::load(&pool).await.unwrap());
    World {
        settings: settings.clone(),
        app: router(AppState {
            pool: pool.clone(),
            settings,
            signer: UrlSigner::new([9; 32], "http://test"),
            backends: Backends::new(pool.clone()),
            cipher: theca_core::keys::DataCipher::new(&[7; 32]),
            setup: theca_core::api::setup::SetupState::done(),
            limits: Default::default(),
            proxies: Default::default(),
            events: theca_core::events::Registry::new(theca_core::events::INTERVAL),
            stats: theca_core::stats::Stats::new(theca_core::stats::DEFAULT_URL, None).unwrap(),
            errors: Default::default(),
        }),
        pool,
        organizations: [organizations[0], organizations[1]],
        _dir: dir,
    }
}

#[derive(Debug)]
struct Response {
    status: StatusCode,
    location: Option<String>,
    /// `name=value` of each `Set-Cookie`.
    cookies: Vec<String>,
    body: Value,
}

impl Response {
    fn cookie(&self, name: &str) -> Option<&str> {
        self.cookies
            .iter()
            .find_map(|c| c.strip_prefix(name)?.strip_prefix('='))
    }

    /// The `Cookie` header a browser would send back.
    fn session(&self) -> String {
        self.cookies.join("; ")
    }

    fn code(&self) -> &str {
        self.body["code"].as_str().unwrap_or_default()
    }
}

impl World {
    async fn send(&self, request: axum::http::request::Builder, body: Option<Value>) -> Response {
        let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
        let response = self
            .app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let location = response
            .headers()
            .get("location")
            .map(|v| v.to_str().unwrap().to_owned());
        let cookies = response
            .headers()
            .get_all("set-cookie")
            .iter()
            .map(|v| v.to_str().unwrap().split(';').next().unwrap().to_owned())
            .collect();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        Response {
            status,
            location,
            cookies,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }

    async fn login(&self, email: &str, password: &str) -> Response {
        let request =
            Request::post("/api/v1/auth/login").header("content-type", "application/json");
        self.send(
            request,
            Some(json!({ "email": email, "password": password })),
        )
        .await
    }

    /// A request with a `Cookie` header (or an `Authorization` header).
    async fn with(
        &self,
        method: &str,
        path: &str,
        header: (&str, &str),
        body: Option<Value>,
    ) -> Response {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header.0, header.1);
        if body.is_some() {
            request = request.header("content-type", "application/json");
        }
        self.send(request, body).await
    }

    async fn get(&self, path: &str, cookies: &str) -> Response {
        self.with("GET", path, ("cookie", cookies), None).await
    }

    async fn create_library(&self, cookies: &str, organization: Uuid, name: &str) -> Response {
        let body = json!({ "name": name, "organization": organization });
        self.with("POST", "/api/v1/libraries", ("cookie", cookies), Some(body))
            .await
    }
}

#[sqlx::test]
async fn login_and_wrong_credentials(pool: PgPool) {
    let w = world(pool).await;
    let ok = w.login("A@x.ch", PASSWORD).await;
    assert_eq!(ok.status, StatusCode::OK);
    assert!(ok.cookie("theca_session").is_some());
    let me: api::Me = serde_json::from_value(ok.body.clone()).unwrap();
    assert_eq!(me.email, "a@x.ch");
    assert_eq!(me.organizations.len(), 2);

    let me = w.get("/api/v1/me", &ok.session()).await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.body["email"], "a@x.ch");

    // Wrong password and unknown email: the same error.
    for (email, password) in [("a@x.ch", "wrong"), ("nobody@x.ch", PASSWORD)] {
        let refused = w.login(email, password).await;
        assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
        assert_eq!(refused.code(), "invalid_credentials");
        assert!(refused.cookies.is_empty());
    }

    // No cookies, garbage cookies.
    assert_eq!(
        w.get("/api/v1/me", "").await.status,
        StatusCode::UNAUTHORIZED
    );
    let garbage = "theca_session=th_nope.nope";
    assert_eq!(
        w.get("/api/v1/me", garbage).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[sqlx::test]
async fn sliding_expiry(pool: PgPool) {
    let w = world(pool).await;
    let session = w.login("a@x.ch", PASSWORD).await.session();
    let pool = &w.pool;
    let age = || async move {
        sqlx::query_scalar::<_, f64>(
            "SELECT extract(epoch FROM now() - last_seen)::float8 FROM token",
        )
        .fetch_one(pool)
        .await
        .unwrap()
    };
    let set_age = |interval: &'static str| async move {
        sqlx::query(&format!(
            "UPDATE token SET last_seen = now() - interval '{interval}'"
        ))
        .execute(pool)
        .await
        .unwrap();
    };

    // Used a minute ago: last_seen isn't rewritten on every request.
    set_age("1 minute").await;
    assert_eq!(w.get("/api/v1/me", &session).await.status, StatusCode::OK);
    assert!(age().await >= 60.0);

    // Used 6 days ago: still valid, and slides to now.
    set_age("6 days").await;
    assert_eq!(w.get("/api/v1/me", &session).await.status, StatusCode::OK);
    assert!(age().await < 60.0);

    // Unused for more than 7 days: expired.
    set_age("8 days").await;
    assert_eq!(
        w.get("/api/v1/me", &session).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[sqlx::test]
async fn logout_and_sessions(pool: PgPool) {
    let w = world(pool).await;
    let laptop = w.login("a@x.ch", PASSWORD).await;
    let phone = w.login("a@x.ch", PASSWORD).await;

    let sessions = w.get("/api/v1/auth/sessions", &laptop.session()).await;
    let sessions: Vec<api::Session> = serde_json::from_value(sessions.body).unwrap();
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions.iter().filter(|s| s.current).count(), 1);
    let phone_id = sessions.iter().find(|s| !s.current).unwrap().id;

    // Revoke the phone from the laptop: it stops working at once.
    let revoked = w
        .with(
            "DELETE",
            &format!("/api/v1/auth/sessions/{phone_id}"),
            ("cookie", &laptop.session()),
            None,
        )
        .await;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT);
    assert_eq!(
        w.get("/api/v1/me", &phone.session()).await.status,
        StatusCode::UNAUTHORIZED
    );
    let again = w
        .with(
            "DELETE",
            &format!("/api/v1/auth/sessions/{phone_id}"),
            ("cookie", &laptop.session()),
            None,
        )
        .await;
    assert_eq!(again.status, StatusCode::NOT_FOUND);

    // b can't revoke a's sessions.
    let b = w.login("b@x.ch", PASSWORD).await;
    let laptop_id = sessions.iter().find(|s| s.current).unwrap().id;
    let foreign = w
        .with(
            "DELETE",
            &format!("/api/v1/auth/sessions/{laptop_id}"),
            ("cookie", &b.session()),
            None,
        )
        .await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);

    // Logout: cookie cleared, the session revoked at once.
    let logout = w
        .with(
            "POST",
            "/api/v1/auth/logout",
            ("cookie", &laptop.session()),
            Some(json!({})),
        )
        .await;
    assert_eq!(logout.status, StatusCode::NO_CONTENT);
    assert_eq!(logout.cookie("theca_session"), Some(""));
    assert_eq!(
        w.get("/api/v1/me", &laptop.session()).await.status,
        StatusCode::UNAUTHORIZED
    );
    // Again with the dead session, or none: the cookie is cleared all the same.
    for cookie in [laptop.session(), String::new()] {
        let again = w
            .with(
                "POST",
                "/api/v1/auth/logout",
                ("cookie", &cookie),
                Some(json!({})),
            )
            .await;
        assert_eq!(again.status, StatusCode::NO_CONTENT);
        assert_eq!(again.cookie("theca_session"), Some(""));
    }
}

#[sqlx::test]
async fn password_change(pool: PgPool) {
    let w = world(pool).await;
    let laptop = w.login("a@x.ch", PASSWORD).await;
    let phone = w.login("a@x.ch", PASSWORD).await;
    let change = |current: &str, new: &str| json!({ "current": current, "new": new });
    let post = |body: Value, session: String| {
        let w = &w;
        async move {
            w.with(
                "POST",
                "/api/v1/auth/password",
                ("cookie", &session),
                Some(body),
            )
            .await
        }
    };

    let wrong = post(
        change("not it", "violet tractor on the moon"),
        laptop.session(),
    )
    .await;
    assert_eq!(wrong.body["code"], "invalid_credentials");
    // Weak (common); then the instance's level.
    let weak = post(change(PASSWORD, "password1234"), laptop.session()).await;
    assert_eq!(weak.body["code"], "weak_password");
    sqlx::query("INSERT INTO setting (key, value) VALUES ('password_strength', '0')")
        .execute(&w.pool)
        .await
        .unwrap();
    w.settings.set(Settings::load(&w.pool).await.unwrap());
    let short = post(change(PASSWORD, "short"), laptop.session()).await;
    assert_eq!(
        short.body["code"], "weak_password",
        "8 characters at every level"
    );
    sqlx::query("DELETE FROM setting WHERE key = 'password_strength'")
        .execute(&w.pool)
        .await
        .unwrap();
    w.settings.set(Settings::load(&w.pool).await.unwrap());

    // Changed: this session kept, the others logged out.
    let changed = post(
        change(PASSWORD, "violet tractor on the moon"),
        laptop.session(),
    )
    .await;
    assert_eq!(changed.status, StatusCode::NO_CONTENT);
    assert_eq!(
        w.get("/api/v1/me", &laptop.session()).await.status,
        StatusCode::OK
    );
    assert_eq!(
        w.get("/api/v1/me", &phone.session()).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        w.login("a@x.ch", PASSWORD).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        w.login("a@x.ch", "violet tractor on the moon").await.status,
        StatusCode::OK
    );

    // Without a password (OIDC only): the reset email sets one.
    let b = w.login("b@x.ch", PASSWORD).await;
    sqlx::query("DELETE FROM identity WHERE account = 2")
        .execute(&w.pool)
        .await
        .unwrap();
    let none = post(change(PASSWORD, "violet tractor on the moon"), b.session()).await;
    assert_eq!(none.body["code"], "no_password");
}

#[sqlx::test]
async fn csrf(pool: PgPool) {
    let w = world(pool).await;
    let a = w.login("a@x.ch", PASSWORD).await;
    let body = json!({ "name": "Docs", "organization": w.organizations[0] }).to_string();
    let form = |extra: Option<&str>| {
        let mut request = Request::post("/api/v1/libraries")
            .header("cookie", a.session())
            .header("content-type", "text/plain");
        if let Some(header) = extra {
            request = request.header(header, "1");
        }
        request
    };

    // What a cross-site form can send: refused before the handler.
    let forged = w.send(form(None), None).await;
    assert_eq!(forged.status, StatusCode::FORBIDDEN);
    assert_eq!(forged.code(), "csrf");

    // Our header gets past the check (then the handler wants JSON).
    let request = form(Some("x-theca-csrf")).body(Body::from(body)).unwrap();
    let status = w.app.clone().oneshot(request).await.unwrap().status();
    assert_ne!(status, StatusCode::FORBIDDEN);

    // Bearer requests can't be forged by another site: no check.
    let token = a.cookie("theca_session").unwrap();
    let bearer = w
        .send(
            Request::post("/api/v1/libraries")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "text/plain"),
            None,
        )
        .await;
    assert_ne!(bearer.code(), "csrf");
}

#[sqlx::test]
async fn one_session_several_organizations(pool: PgPool) {
    let w = world(pool).await;
    let a = w.login("a@x.ch", PASSWORD).await.session();
    let b = w.login("b@x.ch", PASSWORD).await.session();
    let [one, two] = w.organizations;

    // a works on both organizations with the same session.
    assert_eq!(
        w.create_library(&a, one, "Docs").await.status,
        StatusCode::CREATED
    );
    assert_eq!(
        w.create_library(&a, two, "Docs").await.status,
        StatusCode::CREATED
    );
    let listed: Vec<api::Library> =
        serde_json::from_value(w.get("/api/v1/libraries", &a).await.body).unwrap();
    let mut orgs: Vec<Uuid> = listed.iter().map(|l| l.organization).collect();
    orgs.sort();
    let mut expected = vec![one, two];
    expected.sort();
    assert_eq!(orgs, expected);

    // b is only invited to two: nothing there is reachable.
    let refused = w.create_library(&b, two, "Mine").await;
    assert_eq!(refused.status, StatusCode::NOT_FOUND);
    let library_of_two = listed.iter().find(|l| l.organization == two).unwrap();
    let children = w
        .get(
            &format!("/api/v1/nodes/{}/children", library_of_two.root),
            &b,
        )
        .await;
    assert_eq!(children.status, StatusCode::NOT_FOUND);
    let listed: Vec<api::Library> =
        serde_json::from_value(w.get("/api/v1/libraries", &b).await.body).unwrap();
    assert!(listed.iter().all(|l| l.organization == one));
}

#[sqlx::test]
async fn restricted_session(pool: PgPool) {
    let w = world(pool).await;
    let a = w.login("a@x.ch", PASSWORD).await.session();
    let [one, two] = w.organizations;
    assert_eq!(
        w.create_library(&a, one, "Docs").await.status,
        StatusCode::CREATED
    );
    assert_eq!(
        w.create_library(&a, two, "Docs").await.status,
        StatusCode::CREATED
    );

    // A session opened through organization two's provider (step 06 part 4
    // opens them; here, directly).
    let account: Uuid = sqlx::query_scalar("SELECT uuid FROM account WHERE pk = 1")
        .fetch_one(&w.pool)
        .await
        .unwrap();
    let (token, _) = theca_core::db::account::create_session(&w.pool, account, Some(2), None, None)
        .await
        .unwrap();
    let bearer = format!("Bearer {}", token.token);
    let auth = ("authorization", bearer.as_str());

    // Only organization two is reachable.
    let listed = w.with("GET", "/api/v1/libraries", auth, None).await;
    let listed: Vec<api::Library> = serde_json::from_value(listed.body).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].organization, two);
    let body = |org: Uuid| Some(json!({ "name": "New", "organization": org }));
    assert_eq!(
        w.with("POST", "/api/v1/libraries", auth, body(two))
            .await
            .status,
        StatusCode::CREATED
    );
    assert_eq!(
        w.with("POST", "/api/v1/libraries", auth, body(one))
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    // No account-level actions.
    let sessions = w.with("GET", "/api/v1/auth/sessions", auth, None).await;
    assert_eq!(sessions.status, StatusCode::FORBIDDEN);
    assert_eq!(sessions.code(), "full_session_required");
    let me = w.with("GET", "/api/v1/me", auth, None).await;
    assert_eq!(
        me.body["can_create_organizations"], false,
        "a full session's right"
    );
}

impl World {
    /// Creates an app password with the given session; returns the Bearer
    /// header value (or the refusal).
    async fn app_password(&self, session: (&str, &str), scope: Value) -> Result<String, Response> {
        let created = self
            .with("POST", "/api/v1/auth/app-passwords", session, Some(scope))
            .await;
        if created.status != StatusCode::CREATED {
            return Err(created);
        }
        Ok(format!(
            "Bearer {}",
            created.body["password"].as_str().unwrap()
        ))
    }

    /// The names of the libraries a credential lists.
    async fn library_names(&self, auth: (&str, &str)) -> Vec<String> {
        let listed = self.with("GET", "/api/v1/libraries", auth, None).await;
        let listed: Vec<api::Library> = serde_json::from_value(listed.body).unwrap();
        let mut names: Vec<String> = listed.into_iter().map(|l| l.name).collect();
        names.sort();
        names
    }

    /// Whether a credential can write into a library (an empty lookup needs `write`).
    async fn can_write(&self, auth: (&str, &str), library: Uuid) -> StatusCode {
        let body = json!({ "library": library, "chunks": [] });
        self.with("POST", "/api/v1/chunks/lookup", auth, Some(body))
            .await
            .status
    }
}

#[sqlx::test]
async fn app_password_scopes(pool: PgPool) {
    let w = world(pool).await;
    let session = w.login("a@x.ch", PASSWORD).await.session();
    let a = ("cookie", session.as_str());
    let [one, two] = w.organizations;
    let mut libraries = Vec::new();
    for (org, name) in [(one, "A1"), (one, "A2"), (two, "B1")] {
        let created = w.create_library(&session, org, name).await;
        libraries.push(
            serde_json::from_value::<api::Library>(created.body)
                .unwrap()
                .id,
        );
    }
    let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();

    // The whole account.
    let all = w.app_password(a, json!({ "name": "cli" })).await.unwrap();
    assert_eq!(
        w.library_names(("authorization", &all)).await,
        names(&["A1", "A2", "B1"])
    );
    assert_eq!(
        w.can_write(("authorization", &all), libraries[2]).await,
        StatusCode::OK
    );

    // One organization.
    let org = w
        .app_password(a, json!({ "name": "one", "organization": one }))
        .await
        .unwrap();
    let org = ("authorization", org.as_str());
    assert_eq!(w.library_names(org).await, names(&["A1", "A2"]));
    assert_eq!(w.can_write(org, libraries[2]).await, StatusCode::NOT_FOUND);
    assert_eq!(
        w.create_library(&session, one, "A3").await.status,
        StatusCode::CREATED
    );
    let body = json!({ "name": "A4", "organization": one });
    let created = w.with("POST", "/api/v1/libraries", org, Some(body)).await;
    assert_eq!(created.status, StatusCode::CREATED);

    // One library: nothing else, and no new libraries.
    let lib = w
        .app_password(a, json!({ "name": "backup", "library": libraries[0] }))
        .await
        .unwrap();
    let lib = ("authorization", lib.as_str());
    assert_eq!(w.library_names(lib).await, names(&["A1"]));
    assert_eq!(w.can_write(lib, libraries[0]).await, StatusCode::OK);
    assert_eq!(w.can_write(lib, libraries[1]).await, StatusCode::NOT_FOUND);
    let body = json!({ "name": "A5", "organization": one });
    let refused = w.with("POST", "/api/v1/libraries", lib, Some(body)).await;
    assert_eq!(refused.status, StatusCode::NOT_FOUND);

    // Read-only: reads, never writes.
    let ro = w
        .app_password(
            a,
            json!({ "name": "ro", "organization": one, "read_only": true }),
        )
        .await
        .unwrap();
    let ro = ("authorization", ro.as_str());
    assert_eq!(w.library_names(ro).await.len(), 4);
    assert_eq!(w.can_write(ro, libraries[0]).await, StatusCode::FORBIDDEN);
    let body = json!({ "name": "A6", "organization": one });
    let refused = w.with("POST", "/api/v1/libraries", ro, Some(body)).await;
    assert_eq!(refused.status, StatusCode::NOT_FOUND);

    // A library and an organization that don't match, or out of reach.
    let mismatch = json!({ "name": "x", "organization": two, "library": libraries[0] });
    assert_eq!(
        w.app_password(a, mismatch).await.unwrap_err().status,
        StatusCode::NOT_FOUND
    );
    let b = w.login("b@x.ch", PASSWORD).await.session();
    let b = ("cookie", b.as_str());
    let foreign = json!({ "name": "x", "library": libraries[2] });
    assert_eq!(
        w.app_password(b, foreign).await.unwrap_err().status,
        StatusCode::NOT_FOUND
    );
    let invited = json!({ "name": "x", "organization": two });
    assert_eq!(
        w.app_password(b, invited).await.unwrap_err().status,
        StatusCode::NOT_FOUND
    );
    let unnamed = json!({ "name": "  " });
    assert_eq!(
        w.app_password(b, unnamed).await.unwrap_err().code(),
        "invalid_name"
    );
}

#[sqlx::test]
async fn app_passwords_only_reach_data(pool: PgPool) {
    let w = world(pool).await;
    let session = w.login("a@x.ch", PASSWORD).await.session();
    let a = ("cookie", session.as_str());
    let password = w.app_password(a, json!({ "name": "cli" })).await.unwrap();
    let cli = ("authorization", password.as_str());
    assert_eq!(
        w.with("GET", "/api/v1/me", cli, None).await.status,
        StatusCode::OK
    );

    // No account actions, no more app passwords (logging out revokes it:
    // an_app_password_logs_itself_out).
    let sessions = w.with("GET", "/api/v1/auth/sessions", cli, None).await;
    assert_eq!(sessions.code(), "full_session_required");
    let more = w
        .app_password(cli, json!({ "name": "more" }))
        .await
        .unwrap_err();
    assert_eq!(more.code(), "session_required");
    let listed = w.with("GET", "/api/v1/auth/app-passwords", cli, None).await;
    assert_eq!(listed.code(), "session_required");

    // Not a login password either.
    let token = password.strip_prefix("Bearer ").unwrap();
    assert_eq!(
        w.login("a@x.ch", token).await.status,
        StatusCode::UNAUTHORIZED
    );

    // Listed (never with the secret), then revoked: refused at once.
    let listed = w.with("GET", "/api/v1/auth/app-passwords", a, None).await;
    let listed: Vec<api::AppPassword> = serde_json::from_value(listed.body).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "cli");
    let path = format!("/api/v1/auth/app-passwords/{}", listed[0].id);
    let b = w.login("b@x.ch", PASSWORD).await.session();
    let foreign = w.with("DELETE", &path, ("cookie", &b), None).await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);
    assert_eq!(
        w.with("DELETE", &path, a, None).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        w.with("GET", "/api/v1/me", cli, None).await.status,
        StatusCode::UNAUTHORIZED
    );
}

/// Basic auth is WebDAV's only: on the API it's ignored, so a browser still
/// sending the app password it once gave /dav/ keeps its session (it could
/// otherwise neither log out nor reach its account).
#[sqlx::test]
async fn basic_auth_only_on_webdav(pool: PgPool) {
    use base64::Engine;
    let w = world(pool).await;
    let session = w.login("a@x.ch", PASSWORD).await.session();
    let password = w
        .app_password(("cookie", session.as_str()), json!({ "name": "dav" }))
        .await
        .unwrap();
    let token = password.strip_prefix("Bearer ").unwrap();
    let basic = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("me:{token}"))
    );
    let both = |method: &str, path: &str| {
        Request::builder()
            .method(method)
            .uri(path)
            .header("cookie", session.as_str())
            .header("authorization", basic.as_str())
            .header("content-type", "application/json")
    };

    // Alone on the API: not a credential.
    let alone = w
        .with("GET", "/api/v1/me", ("authorization", &basic), None)
        .await;
    assert_eq!(alone.status, StatusCode::UNAUTHORIZED);
    // With the session's cookie: the session, account actions and logout included.
    let sessions = w.send(both("GET", "/api/v1/auth/sessions"), None).await;
    assert_eq!(sessions.status, StatusCode::OK);
    let logout = w
        .send(both("POST", "/api/v1/auth/logout"), Some(json!({})))
        .await;
    assert_eq!(logout.status, StatusCode::NO_CONTENT);

    // On WebDAV, with or without the trailing slash: the app password.
    for path in ["/dav/", "/dav"] {
        let listed = w
            .with("PROPFIND", path, ("authorization", &basic), None)
            .await;
        assert_ne!(listed.status, StatusCode::UNAUTHORIZED, "{path}");
    }
}

#[sqlx::test]
async fn app_passwords_from_a_restricted_session(pool: PgPool) {
    let w = world(pool).await;
    let full = w.login("a@x.ch", PASSWORD).await.session();
    let [one, two] = w.organizations;
    w.create_library(&full, one, "A1").await;
    w.create_library(&full, two, "B1").await;
    let account: Uuid = sqlx::query_scalar("SELECT uuid FROM account WHERE pk = 1")
        .fetch_one(&w.pool)
        .await
        .unwrap();
    let (token, _) = theca_core::db::account::create_session(&w.pool, account, Some(2), None, None)
        .await
        .unwrap();
    let bearer = format!("Bearer {}", token.token);
    let restricted = ("authorization", bearer.as_str());

    // Unscoped: limited to the session's organization anyway.
    let password = w
        .app_password(restricted, json!({ "name": "sso cli" }))
        .await
        .unwrap();
    assert_eq!(
        w.library_names(("authorization", &password)).await,
        vec!["B1".to_owned()]
    );
    let outside = json!({ "name": "x", "organization": one });
    assert_eq!(
        w.app_password(restricted, outside)
            .await
            .unwrap_err()
            .status,
        StatusCode::NOT_FOUND
    );

    // It only sees app passwords of its organization; the full session sees all.
    w.app_password(("cookie", &full), json!({ "name": "account-wide" }))
        .await
        .unwrap();
    let count = |auth: (&'static str, String)| {
        let w = &w;
        async move {
            let listed = w
                .with("GET", "/api/v1/auth/app-passwords", (auth.0, &auth.1), None)
                .await;
            listed.body.as_array().unwrap().len()
        }
    };
    assert_eq!(count(("authorization", bearer.clone())).await, 1);
    assert_eq!(count(("cookie", full.clone())).await, 2);
}

#[sqlx::test]
async fn session_lifetime_settings(pool: PgPool) {
    sqlx::query(
        "INSERT INTO setting (key, value) VALUES
            ('session_idle_lifetime_secs', '3600'), ('session_max_lifetime_secs', '86400')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let w = world(pool).await;
    let session = w.login("a@x.ch", PASSWORD).await.session();
    let age = |last_seen: &str, created: &str| {
        let sql = format!(
            "UPDATE token SET last_seen = now() - interval '{last_seen}', \
                              created_at = now() - interval '{created}'"
        );
        let pool = &w.pool;
        async move { sqlx::query(&sql).execute(pool).await.unwrap() }
    };
    let me = || w.get("/api/v1/me", &session);

    // Idle for 2 hours: past the 1-hour idle lifetime.
    age("2 hours", "2 hours").await;
    assert_eq!(me().await.status, StatusCode::UNAUTHORIZED);

    // Used every few minutes, but logged in 2 days ago: past the 1-day cap.
    age("1 minute", "23 hours").await;
    assert_eq!(me().await.status, StatusCode::OK);
    age("1 minute", "2 days").await;
    assert_eq!(me().await.status, StatusCode::UNAUTHORIZED);
}

/// The code an authenticator app shows `offset` seconds from now.
fn totp_code(base32: &str, offset: i64) -> String {
    let secret = totp_rs::Secret::try_from_base32(base32).unwrap();
    let totp = totp_rs::Builder::new().with_secret(secret).build().unwrap();
    totp.generate(now_secs().saturating_add_signed(offset))
        .to_string()
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

impl World {
    async fn login_with(&self, password: &str, totp: Option<&str>) -> Response {
        let request =
            Request::post("/api/v1/auth/login").header("content-type", "application/json");
        let body = json!({ "email": "a@x.ch", "password": password, "totp": totp });
        self.send(request, Some(body)).await
    }
}

#[sqlx::test]
async fn totp(pool: PgPool) {
    let w = world(pool).await;
    // Codes for the previous, current and next 30-second steps are all valid:
    // start early in a step, so the server's step doesn't change mid-test.
    if now_secs() % 30 > 20 {
        tokio::time::sleep(std::time::Duration::from_secs(31 - now_secs() % 30)).await;
    }
    let session = w.login("a@x.ch", PASSWORD).await.session();
    let a = ("cookie", session.as_str());
    let post = |path: &'static str, body: Value| {
        let w = &w;
        async move { w.with("POST", path, a, Some(body)).await }
    };

    // Set up: not required until confirmed.
    let setup: api::TotpSetup =
        serde_json::from_value(post("/api/v1/auth/totp", json!({})).await.body).unwrap();
    assert!(setup.uri.starts_with("otpauth://totp/Theca:a%40x.ch?"));
    assert_eq!(w.login_with(PASSWORD, None).await.status, StatusCode::OK);
    let wrong = post("/api/v1/auth/totp/confirm", json!({ "code": "000000" })).await;
    if totp_code(&setup.secret, 0) != "000000" {
        assert_eq!(wrong.code(), "invalid_totp");
    }
    let confirmed = post(
        "/api/v1/auth/totp/confirm",
        json!({ "code": totp_code(&setup.secret, -30) }),
    )
    .await;
    let recovery: api::RecoveryCodes = serde_json::from_value(confirmed.body).unwrap();
    assert_eq!(recovery.codes.len(), 10);
    assert_eq!(w.get("/api/v1/me", &session).await.body["totp"], true);
    assert_eq!(
        post("/api/v1/auth/totp", json!({})).await.code(),
        "totp_enabled"
    );

    // Stored encrypted: the database alone doesn't reveal the secret.
    let stored: String =
        sqlx::query_scalar("SELECT details->>'secret' FROM identity WHERE kind = 'totp'")
            .fetch_one(&w.pool)
            .await
            .unwrap();
    let raw = totp_rs::Secret::try_from_base32(&setup.secret).unwrap();
    use base64::Engine;
    let stored = base64::engine::general_purpose::STANDARD
        .decode(stored)
        .unwrap();
    assert!(
        !stored
            .windows(raw.as_bytes().len())
            .any(|w| w == raw.as_bytes())
    );

    // Login: the password alone isn't enough; codes work once.
    let required = w.login_with(PASSWORD, None).await;
    assert_eq!(required.code(), "totp_required");
    assert!(required.cookies.is_empty());
    let wrong_password = w
        .login_with("wrong", Some(&totp_code(&setup.secret, 0)))
        .await;
    assert_eq!(wrong_password.code(), "invalid_credentials");
    let replayed = w
        .login_with(PASSWORD, Some(&totp_code(&setup.secret, -30)))
        .await;
    assert_eq!(
        replayed.code(),
        "invalid_totp",
        "the confirmation code was used"
    );
    assert_eq!(
        w.login_with(PASSWORD, Some(&totp_code(&setup.secret, 0)))
            .await
            .status,
        StatusCode::OK
    );
    let replayed = w
        .login_with(PASSWORD, Some(&totp_code(&setup.secret, 0)))
        .await;
    assert_eq!(replayed.code(), "invalid_totp");

    // Recovery codes: once each, typed loosely.
    let first = recovery.codes[0].to_uppercase().replace('-', " ");
    assert_eq!(
        w.login_with(PASSWORD, Some(&first)).await.status,
        StatusCode::OK
    );
    assert_eq!(
        w.login_with(PASSWORD, Some(&first)).await.code(),
        "invalid_totp"
    );

    // New recovery codes: the old ones stop working.
    let renewed = post(
        "/api/v1/auth/totp/recovery-codes",
        json!({ "code": totp_code(&setup.secret, 30) }),
    )
    .await;
    let renewed: api::RecoveryCodes = serde_json::from_value(renewed.body).unwrap();
    let old = w.login_with(PASSWORD, Some(&recovery.codes[1])).await;
    assert_eq!(old.code(), "invalid_totp");

    // Disable (a lost phone: with a recovery code).
    let disabled = post(
        "/api/v1/auth/totp/disable",
        json!({ "code": renewed.codes[0] }),
    )
    .await;
    assert_eq!(disabled.status, StatusCode::NO_CONTENT);
    assert_eq!(w.login_with(PASSWORD, None).await.status, StatusCode::OK);
    assert_eq!(w.get("/api/v1/me", &session).await.body["totp"], false);
    let gone = w.login_with(PASSWORD, Some(&renewed.codes[1])).await;
    assert_eq!(gone.status, StatusCode::OK, "no TOTP: the code is ignored");
    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM token WHERE usage = 'recovery_code' AND revoked_at IS NULL",
    )
    .fetch_one(&w.pool)
    .await
    .unwrap();
    assert_eq!(left, 0);
}

#[sqlx::test]
async fn totp_needs_a_full_session(pool: PgPool) {
    let w = world(pool).await;
    let session = w.login("a@x.ch", PASSWORD).await.session();
    let password = w
        .app_password(("cookie", &session), json!({ "name": "cli" }))
        .await
        .unwrap();
    let refused = w
        .with(
            "POST",
            "/api/v1/auth/totp",
            ("authorization", &password),
            Some(json!({})),
        )
        .await;
    assert_eq!(refused.code(), "full_session_required");
}

// OIDC, against a fake provider served by the test (HS256 ID tokens signed
// with the client secret, as the spec allows; `fake_idp_es256`: ES256 ones, verified
// against the provider's published key, which is what a real provider's are).

const IDP_SECRET: &str = "the client secret";

/// What the fake provider asserts at the next token request.
#[derive(Default)]
struct Assertion {
    subject: String,
    email: String,
    verified: bool,
    nonce: String,
}

struct FakeIdp {
    issuer: String,
    assertion: Arc<std::sync::Mutex<Assertion>>,
    secret_file: tempfile::NamedTempFile,
    /// ES256 only: sign the next ID tokens with a key the provider doesn't publish.
    wrong_key: Arc<std::sync::atomic::AtomicBool>,
}

async fn fake_idp() -> FakeIdp {
    fake_idp_signing(false).await
}

/// A provider whose ID tokens are ES256, checked against the key in its JWKS.
async fn fake_idp_es256() -> FakeIdp {
    fake_idp_signing(true).await
}

async fn fake_idp_signing(es256: bool) -> FakeIdp {
    use axum::routing::{get, post};
    use std::sync::atomic::Ordering;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let assertion = Arc::new(std::sync::Mutex::new(Assertion::default()));
    let discovery = json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/authorize"),
        "token_endpoint": format!("{issuer}/token"),
        "jwks_uri": format!("{issuer}/jwks"),
        "response_types_supported": ["code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": [if es256 { "ES256" } else { "HS256" }],
    });
    let jwks = if es256 {
        es256_jwks()
    } else {
        json!({ "keys": [] })
    };
    let wrong_key = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (iss, shared, wrong) = (issuer.clone(), assertion.clone(), wrong_key.clone());
    let app = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(move || async move { axum::Json(discovery) }),
        )
        .route("/jwks", get(move || async move { axum::Json(jwks) }))
        .route(
            "/token",
            post(move || async move {
                let a = shared.lock().unwrap();
                let claims = json!({
                    "iss": iss, "sub": a.subject, "aud": "theca", "nonce": a.nonce,
                    "iat": now_secs(), "exp": now_secs() + 300,
                    "email": a.email, "email_verified": a.verified,
                });
                let id_token = if es256 {
                    es256_token(&claims, !wrong.load(Ordering::SeqCst))
                } else {
                    hs256(&claims)
                };
                axum::Json(json!({
                    "access_token": "x", "token_type": "Bearer", "expires_in": 300,
                    "id_token": id_token,
                }))
            }),
        );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let secret_file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(secret_file.path(), IDP_SECRET).unwrap();
    FakeIdp {
        issuer,
        assertion,
        secret_file,
        wrong_key,
    }
}

/// The ES256 provider's keys: fixed scalars, no randomness. The first is published in its
/// JWKS, the second never is.
fn es256_key(published: bool) -> p256::ecdsa::SigningKey {
    p256::ecdsa::SigningKey::from_slice(&[if published { 1 } else { 2 }; 32]).unwrap()
}

fn es256_jwks() -> Value {
    use base64::Engine;
    let b64 = |bytes: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    let point = es256_key(true).verifying_key().to_sec1_point(false);
    json!({ "keys": [{
        "kty": "EC", "crv": "P-256", "alg": "ES256", "use": "sig", "kid": "es256",
        "x": b64(point.x().unwrap()), "y": b64(point.y().unwrap()),
    }] })
}

/// An ID token signed with the published key, or with the one that isn't.
fn es256_token(claims: &Value, published: bool) -> String {
    use base64::Engine;
    use p256::ecdsa::{Signature, signature::Signer};
    let b64 = |bytes: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    let header = b64(br#"{"alg":"ES256","typ":"JWT","kid":"es256"}"#);
    let payload = b64(claims.to_string().as_bytes());
    let signature: Signature = es256_key(published).sign(format!("{header}.{payload}").as_bytes());
    format!("{header}.{payload}.{}", b64(&signature.to_bytes()))
}

fn hs256(claims: &Value) -> String {
    use base64::Engine;
    use hmac::{KeyInit, Mac};
    let b64 = |bytes: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    let header = b64(br#"{"alg":"HS256","typ":"JWT"}"#);
    let payload = b64(claims.to_string().as_bytes());
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(IDP_SECRET.as_bytes()).unwrap();
    mac.update(format!("{header}.{payload}").as_bytes());
    format!("{header}.{payload}.{}", b64(&mac.finalize().into_bytes()))
}

impl World {
    /// Registers the fake provider, instance-wide or for an organization (pk).
    /// An organization's provider gets its secret encrypted (with the test
    /// world's key) and the instance lets it use internal addresses.
    async fn provider(&self, idp: &FakeIdp, name: &str, organization: Option<i64>) -> Uuid {
        let (file, sealed) = match organization {
            None => (
                Some(idp.secret_file.path().to_str().unwrap().to_owned()),
                None,
            ),
            Some(_) => {
                sqlx::query("INSERT INTO setting (key, value) VALUES ('oidc_allow_internal_issuers', 'true') ON CONFLICT DO NOTHING")
                    .execute(&self.pool)
                    .await
                    .unwrap();
                self.settings.set(Settings::load(&self.pool).await.unwrap());
                let cipher = theca_core::keys::DataCipher::new(&[7; 32]);
                let secret = std::fs::read(idp.secret_file.path()).unwrap();
                (
                    None,
                    Some(cipher.encrypt(&secret, theca_core::oidc::SECRET_AAD)),
                )
            }
        };
        sqlx::query_scalar(
            "INSERT INTO identity_provider (organization, name, issuer, client_id, client_secret_file, client_secret_encrypted)
             VALUES ($1, $2, $3, 'theca', $4, $5) RETURNING uuid",
        )
        .bind(organization)
        .bind(name)
        .bind(&idp.issuer)
        .bind(file)
        .bind(sealed)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// Goes to the provider (`flow`: the start or link response), which
    /// asserts `(subject, email, verified)`, and comes back to the callback.
    async fn oidc_return(
        &self,
        provider: Uuid,
        idp: &FakeIdp,
        flow: &Response,
        url: &str,
        who: (&str, &str, bool),
    ) -> Response {
        let param = |name: &str| {
            url.split(['?', '&'])
                .find_map(|p| p.strip_prefix(&format!("{name}=")))
                .unwrap()
                .to_owned()
        };
        assert!(url.starts_with(&format!("{}/authorize?", idp.issuer)));
        *idp.assertion.lock().unwrap() = Assertion {
            subject: who.0.into(),
            email: who.1.into(),
            verified: who.2,
            nonce: param("nonce"),
        };
        let callback = format!(
            "/api/v1/auth/oidc/{provider}/callback?code=c&state={}",
            param("state")
        );
        self.get(&callback, &flow.session()).await
    }

    /// A full OIDC login: start, provider, callback.
    async fn oidc_login(&self, provider: Uuid, idp: &FakeIdp, who: (&str, &str, bool)) -> Response {
        let start = self
            .get(&format!("/api/v1/auth/oidc/{provider}/start"), "")
            .await;
        assert_eq!(start.status, StatusCode::SEE_OTHER);
        let url = start.location.clone().unwrap();
        self.oidc_return(provider, idp, &start, &url, who).await
    }

    /// Links an identity to the account of `session`.
    async fn oidc_link(
        &self,
        session: &str,
        provider: Uuid,
        idp: &FakeIdp,
        who: (&str, &str, bool),
    ) -> Response {
        let path = format!("/api/v1/auth/oidc/{provider}/link");
        let flow = self
            .with("POST", &path, ("cookie", session), Some(json!({})))
            .await;
        assert_eq!(flow.status, StatusCode::OK, "{flow:?}");
        let url = flow.body["url"].as_str().unwrap().to_owned();
        self.oidc_return(provider, idp, &flow, &url, who).await
    }
}

const HOME: &str = "http://test/";

/// A real provider signs its ID tokens with a key it publishes (ES256 here: the P-256 curve
/// and ECDSA the verification relies on): a token checked against that key logs in, and one
/// signed by another key is refused, with no session.
#[sqlx::test]
async fn oidc_checks_an_es256_id_token_against_the_providers_published_key(pool: PgPool) {
    let w = world(pool).await;
    let idp = fake_idp_es256().await;
    let provider = w.provider(&idp, "Google", None).await;
    let a = w.login("a@x.ch", PASSWORD).await.session();
    let linked = w
        .oidc_link(&a, provider, &idp, ("g-a", "whatever", false))
        .await;
    assert_eq!(linked.location.as_deref(), Some("http://test/account"));

    let login = w.oidc_login(provider, &idp, ("g-a", "", false)).await;
    assert_eq!(login.location.as_deref(), Some(HOME));
    assert!(login.cookie("theca_session").is_some());

    // The same identity, a token signed by a key the provider doesn't publish.
    idp.wrong_key
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let forged = w.oidc_login(provider, &idp, ("g-a", "", false)).await;
    let location = forged.location.as_deref().unwrap_or_default();
    assert_eq!(
        location, "http://test/login?error=oidc_failed",
        "{forged:?}"
    );
    assert!(forged.cookie("theca_session").is_none());
}

#[sqlx::test]
async fn oidc_login_and_linking(pool: PgPool) {
    let w = world(pool).await;
    let idp = fake_idp().await;
    let provider = w.provider(&idp, "Google", None).await;
    let listed = w.get("/api/v1/auth/oidc/providers", "").await;
    assert_eq!(listed.body[0]["name"], "Google");

    // Unknown identity, linking by email off: refused.
    let unknown = w.oidc_login(provider, &idp, ("g-a", "a@x.ch", true)).await;
    assert_eq!(
        unknown.location.as_deref(),
        Some("http://test/login?error=unknown_identity")
    );
    assert!(unknown.cookie("theca_session").is_none());

    // Linked from a's session; then a logs in with it: a full session.
    let a = w.login("a@x.ch", PASSWORD).await.session();
    let linked = w
        .oidc_link(&a, provider, &idp, ("g-a", "whatever", false))
        .await;
    assert_eq!(linked.location.as_deref(), Some("http://test/account"));
    let login = w.oidc_login(provider, &idp, ("g-a", "", false)).await;
    assert_eq!(login.location.as_deref(), Some(HOME));
    let session = format!("theca_session={}", login.cookie("theca_session").unwrap());
    assert_eq!(w.get("/api/v1/me", &session).await.body["email"], "a@x.ch");
    assert_eq!(
        w.get("/api/v1/auth/sessions", &session).await.status,
        StatusCode::OK
    );

    // An identity belongs to one account.
    let b = w.login("b@x.ch", PASSWORD).await.session();
    let taken = w.oidc_link(&b, provider, &idp, ("g-a", "", false)).await;
    assert_eq!(
        taken.location.as_deref(),
        Some("http://test/login?error=identity_taken")
    );

    // A callback that doesn't match the browser's flow (CSRF, replay).
    let start = w
        .get(&format!("/api/v1/auth/oidc/{provider}/start"), "")
        .await;
    let forged = format!("/api/v1/auth/oidc/{provider}/callback?code=c&state=forged");
    let refused = w.get(&forged, &start.session()).await;
    assert_eq!(
        refused.location.as_deref(),
        Some("http://test/login?error=oidc_expired")
    );
    assert_eq!(
        w.get(&forged, "").await.location.as_deref(),
        Some("http://test/login?error=oidc_expired")
    );

    // A token not signed with this client's secret: refused.
    let mut other = fake_idp().await;
    other.secret_file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(other.secret_file.path(), "another secret").unwrap();
    let forger = w.provider(&other, "Forger", None).await;
    let forged = w.oidc_login(forger, &other, ("g-a", "", false)).await;
    assert_eq!(
        forged.location.as_deref(),
        Some("http://test/login?error=oidc_failed")
    );

    // Identities: never remove the last way to log in.
    let identities: Vec<api::Identity> =
        serde_json::from_value(w.get("/api/v1/auth/identities", &a).await.body).unwrap();
    assert_eq!(identities.len(), 2);
    let remove = |id: Uuid| {
        let (w, a) = (&w, &a);
        async move {
            w.with(
                "DELETE",
                &format!("/api/v1/auth/identities/{id}"),
                ("cookie", a),
                None,
            )
            .await
        }
    };
    let password = identities.iter().find(|i| i.kind == "password").unwrap().id;
    let google = identities.iter().find(|i| i.kind == "oidc").unwrap().id;
    assert_eq!(remove(password).await.status, StatusCode::NO_CONTENT);
    assert_eq!(remove(google).await.code(), "last_identity");
    assert_eq!(
        w.login("a@x.ch", PASSWORD).await.status,
        StatusCode::UNAUTHORIZED
    );
}

/// Testing an issuer before saving it: discovery and its keys; an
/// organization's owner through the SSRF guard (a local, http provider is
/// refused there, as its logins would be); nothing saved.
#[sqlx::test]
async fn provider_tests(pool: PgPool) {
    let w = world(pool).await;
    sqlx::query("UPDATE account SET instance_admin = true WHERE pk = 1")
        .execute(&w.pool)
        .await
        .unwrap();
    let a = w.login("a@x.ch", PASSWORD).await.session();
    let idp = fake_idp().await;
    let test = |path: String, issuer: String| {
        let (w, a) = (&w, &a);
        async move {
            let r = w
                .with(
                    "POST",
                    &path,
                    ("cookie", a),
                    Some(json!({ "issuer": issuer })),
                )
                .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.body);
            serde_json::from_value::<api::ConnectionTest>(r.body).unwrap()
        }
    };
    let admin = || "/api/v1/admin/identity-providers/test".to_owned();

    let ok = test(admin(), idp.issuer.clone()).await;
    assert!(ok.ok, "{}", ok.message);
    // A typo in the issuer: the declared one differs, or nothing answers.
    let slash = test(admin(), format!("{}/realms/x", idp.issuer)).await;
    assert!(!slash.ok);
    let nobody = test(admin(), "http://127.0.0.1:1".into()).await;
    assert!(!nobody.ok);

    // An organization's owner: the guard, as for its logins.
    let [one, _] = w.organizations;
    let org = format!("/api/v1/organizations/{one}/identity-providers/test");
    let guarded = test(org.clone(), idp.issuer.clone()).await;
    assert!(!guarded.ok, "{}", guarded.message);
    assert_eq!(
        w.with(
            "GET",
            &format!("/api/v1/organizations/{one}/identity-providers"),
            ("cookie", &a),
            None
        )
        .await
        .body,
        json!([]),
        "nothing saved"
    );
    // A member of organization one, not its owner: refused, as its other
    // provider endpoints refuse.
    let b = w.login("b@x.ch", PASSWORD).await.session();
    let member = w
        .with(
            "POST",
            &org,
            ("cookie", &b),
            Some(json!({ "issuer": idp.issuer })),
        )
        .await;
    assert_ne!(member.status, StatusCode::OK);
}

#[sqlx::test]
async fn oidc_link_by_email(pool: PgPool) {
    sqlx::query("INSERT INTO setting (key, value) VALUES ('oidc_link_by_email', 'true')")
        .execute(&pool)
        .await
        .unwrap();
    let w = world(pool).await;
    let idp = fake_idp().await;
    let provider = w.provider(&idp, "Google", None).await;

    // Only a verified email links.
    let unverified = w.oidc_login(provider, &idp, ("g-a", "a@x.ch", false)).await;
    assert_eq!(
        unverified.location.as_deref(),
        Some("http://test/login?error=unknown_identity")
    );
    let verified = w.oidc_login(provider, &idp, ("g-a", "A@x.ch", true)).await;
    assert_eq!(verified.location.as_deref(), Some(HOME));
    let session = format!(
        "theca_session={}",
        verified.cookie("theca_session").unwrap()
    );
    assert_eq!(w.get("/api/v1/me", &session).await.body["email"], "a@x.ch");
    let nobody = w
        .oidc_login(provider, &idp, ("g-x", "nobody@x.ch", true))
        .await;
    assert_eq!(
        nobody.location.as_deref(),
        Some("http://test/login?error=unknown_identity")
    );
}

/// An organization's admin runs their own provider and asserts another
/// account's (verified) email: they only get a session restricted to their
/// organization, which reaches neither the account's other organizations nor
/// the account itself.
#[sqlx::test]
async fn oidc_takeover_is_contained(pool: PgPool) {
    sqlx::query("INSERT INTO setting (key, value) VALUES ('oidc_link_by_email', 'true')")
        .execute(&pool)
        .await
        .unwrap();
    let w = world(pool).await;
    let [one, two] = w.organizations;
    let a = w.login("a@x.ch", PASSWORD).await.session();
    w.create_library(&a, one, "A1").await;
    w.create_library(&a, two, "B1").await;
    let idp = fake_idp().await;
    let evil = w.provider(&idp, "Two's SSO", Some(2)).await;
    assert_eq!(
        w.get("/api/v1/auth/oidc/providers", "").await.body,
        json!([]),
        "not listed"
    );

    let login = w.oidc_login(evil, &idp, ("anything", "a@x.ch", true)).await;
    assert_eq!(login.location.as_deref(), Some(HOME));
    let stolen = format!("theca_session={}", login.cookie("theca_session").unwrap());

    // Organization two only.
    let libraries: Vec<api::Library> =
        serde_json::from_value(w.get("/api/v1/libraries", &stolen).await.body).unwrap();
    assert_eq!(libraries.len(), 1);
    assert_eq!(libraries[0].organization, two);
    let into_one = w.create_library(&stolen, one, "Exfiltrate").await;
    assert_eq!(into_one.status, StatusCode::NOT_FOUND);

    // Nothing on the account: sessions, identities, TOTP, linking.
    let s = ("cookie", stolen.as_str());
    for (method, path) in [
        ("GET", "/api/v1/auth/sessions".to_owned()),
        ("GET", "/api/v1/auth/identities".to_owned()),
        ("POST", "/api/v1/auth/totp".to_owned()),
        ("POST", format!("/api/v1/auth/oidc/{evil}/link")),
    ] {
        let refused = w.with(method, &path, s, Some(json!({}))).await;
        assert_eq!(refused.code(), "full_session_required", "{method} {path}");
    }
    // App passwords stay inside organization two.
    let outside = json!({ "name": "x", "organization": one });
    assert_eq!(
        w.app_password(s, outside).await.unwrap_err().status,
        StatusCode::NOT_FOUND
    );

    // An account outside organization two isn't linked at all: b is only
    // invited there (an invitation isn't membership).
    let outsider = w.oidc_login(evil, &idp, ("other", "b@x.ch", true)).await;
    assert_eq!(
        outsider.location.as_deref(),
        Some("http://test/login?error=unknown_identity")
    );
}

/// With registration open, an unknown identity from an instance-wide provider
/// creates an account; never over an unverified account (someone may have
/// registered the address first), never through an organization's provider.
#[sqlx::test]
async fn oidc_sign_up(pool: PgPool) {
    sqlx::query(
        "INSERT INTO setting (key, value) VALUES ('registration', 'open'), ('oidc_link_by_email', 'true')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let w = world(pool).await;
    let idp = fake_idp().await;
    let google = w.provider(&idp, "Google", None).await;

    let new = w
        .oidc_login(google, &idp, ("g-new", "new@x.ch", true))
        .await;
    assert_eq!(new.location.as_deref(), Some(HOME));
    let session = format!("theca_session={}", new.cookie("theca_session").unwrap());
    let me: api::Me = serde_json::from_value(w.get("/api/v1/me", &session).await.body).unwrap();
    assert_eq!(me.email, "new@x.ch");
    assert!(me.organizations[0].personal);
    assert_eq!(
        w.get("/api/v1/auth/sessions", &session).await.status,
        StatusCode::OK,
        "a full session"
    );
    let again = w.oidc_login(google, &idp, ("g-new", "", false)).await;
    assert_eq!(
        again.location.as_deref(),
        Some(HOME),
        "the identity was linked"
    );

    sqlx::query("INSERT INTO account (email) VALUES ('squat@x.ch')")
        .execute(&w.pool)
        .await
        .unwrap();
    let squatted = w
        .oidc_login(google, &idp, ("g-squat", "squat@x.ch", true))
        .await;
    assert_eq!(
        squatted.location.as_deref(),
        Some("http://test/login?error=unknown_identity")
    );

    let theirs = w.provider(&idp, "Two's SSO", Some(2)).await;
    let refused = w
        .oidc_login(theirs, &idp, ("o-new", "other@x.ch", true))
        .await;
    assert_eq!(
        refused.location.as_deref(),
        Some("http://test/login?error=unknown_identity")
    );
}

impl World {
    /// A request without any credential.
    async fn anonymous(&self, method: &str, path: &str, body: Value) -> Response {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json");
        self.send(request, Some(body)).await
    }

    /// Starts a login flow: (its UUID, poll secret, code).
    async fn start_flow(&self, name: &str) -> (Uuid, String, String) {
        let started = self
            .anonymous("POST", "/api/v1/auth/flows", json!({ "name": name }))
            .await;
        assert_eq!(started.status, StatusCode::CREATED, "{started:?}");
        let flow: api::LoginFlow = serde_json::from_value(started.body).unwrap();
        let id = flow
            .url
            .rsplit_once("/connect/")
            .unwrap()
            .1
            .parse()
            .unwrap();
        (id, flow.poll, flow.code)
    }

    async fn poll_flow(&self, poll: &str) -> Response {
        self.anonymous("POST", "/api/v1/auth/flows/poll", json!({ "poll": poll }))
            .await
    }
}

/// A device logs in through the browser: started anonymously, shown and
/// approved from a full session, its app password returned by one poll only.
#[sqlx::test]
async fn login_flow(pool: PgPool) {
    let w = world(pool).await;
    let session = w.login("a@x.ch", PASSWORD).await.session();
    let a = ("cookie", session.as_str());
    let (id, poll, code) = w.start_flow("pascal-mbp").await;
    assert!(
        code.len() == 7
            && code.chars().enumerate().all(|(i, c)| if i == 3 {
                c == '-'
            } else {
                c.is_ascii_uppercase() || c.is_ascii_digit()
            }),
        "{code}"
    );

    // Pending: the device waits; the page shows its name and code.
    assert_eq!(w.poll_flow(&poll).await.status, StatusCode::ACCEPTED);
    let shown = w
        .with("GET", &format!("/api/v1/auth/flows/{id}"), a, None)
        .await;
    assert_eq!(shown.status, StatusCode::OK);
    assert_eq!(shown.body["name"], "pascal-mbp");
    assert_eq!(shown.body["code"], code.as_str());

    // Approved: one poll gets an app password for the whole account.
    let approve = format!("/api/v1/auth/flows/{id}/approve");
    assert_eq!(
        w.with("POST", &approve, a, Some(json!({}))).await.status,
        StatusCode::NO_CONTENT
    );
    let polled = w.poll_flow(&poll).await;
    assert_eq!(polled.status, StatusCode::OK);
    let created: api::NewAppPassword = serde_json::from_value(polled.body).unwrap();
    assert_eq!(created.app_password.name, "pascal-mbp");
    assert!(created.app_password.organization.is_none() && !created.app_password.read_only);
    let bearer = format!("Bearer {}", created.password);
    let device = ("authorization", bearer.as_str());
    assert_eq!(
        w.with("GET", "/api/v1/libraries", device, None)
            .await
            .status,
        StatusCode::OK
    );
    let listed = w.with("GET", "/api/v1/auth/app-passwords", a, None).await;
    assert_eq!(listed.body[0]["name"], "pascal-mbp");

    // Gone: a second poll, the page, a second approval.
    assert_eq!(w.poll_flow(&poll).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        w.with("GET", &format!("/api/v1/auth/flows/{id}"), a, None)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        w.with("POST", &approve, a, Some(json!({}))).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(w.poll_flow("th_00.00").await.status, StatusCode::NOT_FOUND);
}

/// Only a full session approves (an app password for the whole account);
/// nobody anonymous sees a flow; a flow expires after 15 minutes; a name is
/// checked.
#[sqlx::test]
async fn login_flow_refusals(pool: PgPool) {
    let w = world(pool).await;
    let session = w.login("a@x.ch", PASSWORD).await.session();
    let a = ("cookie", session.as_str());
    let (id, poll, _) = w.start_flow("laptop").await;
    let show = format!("/api/v1/auth/flows/{id}");
    let approve = format!("/api/v1/auth/flows/{id}/approve");

    let shown = w.anonymous("GET", &show, json!({})).await;
    assert_eq!(shown.status, StatusCode::UNAUTHORIZED);
    let password = w.app_password(a, json!({ "name": "cli" })).await.unwrap();
    let refused = w
        .with(
            "POST",
            &approve,
            ("authorization", &password),
            Some(json!({})),
        )
        .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(refused.code(), "full_session_required");
    let account: Uuid = sqlx::query_scalar("SELECT uuid FROM account WHERE pk = 1")
        .fetch_one(&w.pool)
        .await
        .unwrap();
    let (token, _) = theca_core::db::account::create_session(&w.pool, account, Some(2), None, None)
        .await
        .unwrap();
    let restricted = format!("Bearer {}", token.token);
    let refused = w
        .with(
            "POST",
            &approve,
            ("authorization", &restricted),
            Some(json!({})),
        )
        .await;
    assert_eq!(refused.code(), "full_session_required");
    assert_eq!(w.poll_flow(&poll).await.status, StatusCode::ACCEPTED);

    // Expired, approved or not.
    sqlx::query("UPDATE login_flow SET created_at = now() - interval '16 minutes'")
        .execute(&w.pool)
        .await
        .unwrap();
    assert_eq!(
        w.with("GET", &show, a, None).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        w.with("POST", &approve, a, Some(json!({}))).await.status,
        StatusCode::NOT_FOUND
    );
    let (late, late_poll, _) = w.start_flow("late").await;
    let late_approve = format!("/api/v1/auth/flows/{late}/approve");
    assert_eq!(
        w.with("POST", &late_approve, a, Some(json!({})))
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    sqlx::query("UPDATE login_flow SET created_at = now() - interval '16 minutes'")
        .execute(&w.pool)
        .await
        .unwrap();
    assert_eq!(w.poll_flow(&late_poll).await.status, StatusCode::NOT_FOUND);
    assert_eq!(w.poll_flow(&poll).await.status, StatusCode::NOT_FOUND);

    for name in ["", "   ", &"x".repeat(201)] {
        let refused = w
            .anonymous("POST", "/api/v1/auth/flows", json!({ "name": name }))
            .await;
        assert_eq!(refused.code(), "invalid_name", "{name:?}");
    }
}

/// An app password logging out revokes itself, and nothing else.
#[sqlx::test]
async fn an_app_password_logs_itself_out(pool: PgPool) {
    let w = world(pool).await;
    let session = w.login("a@x.ch", PASSWORD).await.session();
    let a = ("cookie", session.as_str());
    let one = w.app_password(a, json!({ "name": "one" })).await.unwrap();
    let two = w.app_password(a, json!({ "name": "two" })).await.unwrap();
    let out = w
        .with(
            "POST",
            "/api/v1/auth/logout",
            ("authorization", &one),
            Some(json!({})),
        )
        .await;
    assert_eq!(out.status, StatusCode::NO_CONTENT);
    assert!(
        out.cookies.is_empty(),
        "no cookie to clear for a Bearer credential"
    );
    for (auth, expected) in [
        (("authorization", one.as_str()), StatusCode::UNAUTHORIZED),
        (("authorization", two.as_str()), StatusCode::OK),
        (a, StatusCode::OK),
    ] {
        assert_eq!(
            w.with("GET", "/api/v1/libraries", auth, None).await.status,
            expected
        );
    }
}

// The kind of client of a token (`token.client`), counted by the instance's report.

impl World {
    /// `GET /api/v1/libraries` with a credential and a `User-Agent` (or none).
    async fn get_as(&self, auth: (&str, &str), user_agent: Option<&str>) -> StatusCode {
        let mut request = Request::builder()
            .method("GET")
            .uri("/api/v1/libraries")
            .header(auth.0, auth.1);
        if let Some(user_agent) = user_agent {
            request = request.header("user-agent", user_agent);
        }
        self.send(request, None).await.status
    }

    /// The `client` of the tokens with this name (an app password's name, or
    /// `session`).
    async fn client_of(&self, name: &str) -> Option<String> {
        sqlx::query_scalar(
            "SELECT client FROM token WHERE name = $1 OR usage = $1 ORDER BY pk DESC LIMIT 1",
        )
        .bind(name)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// Makes a token look last used `minutes` ago, so that its next use slides it.
    async fn age_tokens(&self, minutes: i32) {
        sqlx::query("UPDATE token SET last_seen = now() - make_interval(mins => $1)")
            .bind(minutes)
            .execute(&self.pool)
            .await
            .unwrap();
    }
}

#[sqlx::test]
async fn a_session_is_a_web_client_from_the_moment_it_opens(pool: PgPool) {
    let w = world(pool).await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM token WHERE client IS NOT NULL")
            .fetch_one(&w.pool)
            .await
            .unwrap(),
        0
    );
    let login = w.login("a@x.ch", PASSWORD).await;
    assert_eq!(login.status, StatusCode::OK);
    // Opened a moment ago, so its `last_seen` doesn't slide for 5 minutes: the kind
    // is written by the INSERT, whatever the browser says it is.
    assert_eq!(w.client_of("session").await.as_deref(), Some("web"));
}

#[sqlx::test]
async fn a_session_without_a_kind_gets_it_the_next_time_it_slides(pool: PgPool) {
    // A session opened before the column existed.
    let w = world(pool).await;
    let session = w.login("a@x.ch", PASSWORD).await.session();
    sqlx::query("UPDATE token SET client = NULL")
        .execute(&w.pool)
        .await
        .unwrap();
    assert_eq!(w.client_of("session").await, None);
    w.age_tokens(10).await;
    assert_eq!(
        w.get_as(
            ("cookie", session.as_str()),
            Some("Mozilla/5.0 Firefox/150")
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(w.client_of("session").await.as_deref(), Some("web"));
}

#[sqlx::test]
async fn an_app_password_is_the_kind_of_client_its_user_agent_says(pool: PgPool) {
    let w = world(pool).await;
    let session = w.login("a@x.ch", PASSWORD).await.session();
    let a = ("cookie", session.as_str());
    let mut passwords = Vec::new();
    for name in ["computer", "mobile", "script", "silent", "impostor"] {
        passwords.push((
            name,
            w.app_password(a, json!({ "name": name })).await.unwrap(),
        ));
    }
    // Nothing is known of an app password that was never used.
    for (name, _) in &passwords {
        assert_eq!(w.client_of(name).await, None, "{name} before its first use");
    }
    let agents = [
        Some("theca-computer/1.5.0 (linux; x86_64)"),
        Some("theca-mobile/0.1.0 (ios; aarch64)"),
        Some("curl/8.5.0"),
        None,
        // Only a prefix counts: this is a script that mentions the app.
        Some("my-script (compatible; theca-computer/1.5.0)"),
    ];
    for ((_, bearer), agent) in passwords.iter().zip(agents) {
        assert_eq!(
            w.get_as(("authorization", bearer.as_str()), agent).await,
            StatusCode::OK
        );
    }
    let kinds: Vec<Option<String>> = {
        let mut kinds = Vec::new();
        for (name, _) in &passwords {
            kinds.push(w.client_of(name).await);
        }
        kinds
    };
    assert_eq!(
        kinds,
        [
            Some("computer".to_owned()),
            Some("mobile".to_owned()),
            None,
            None,
            None
        ]
    );
}

#[sqlx::test]
async fn an_app_password_takes_the_kind_of_its_latest_use(pool: PgPool) {
    let w = world(pool).await;
    let session = w.login("a@x.ch", PASSWORD).await.session();
    let bearer = w
        .app_password(("cookie", session.as_str()), json!({ "name": "shared" }))
        .await
        .unwrap();
    let auth = ("authorization", bearer.as_str());
    for (agent, expected) in [
        ("theca-computer/1.5.0 (linux; x86_64)", Some("computer")),
        ("curl/8.5.0", None),
        ("theca-mobile/0.1.0 (ios; aarch64)", Some("mobile")),
    ] {
        // It slides at most every 5 minutes: age it, then use it.
        w.age_tokens(10).await;
        assert_eq!(w.get_as(auth, Some(agent)).await, StatusCode::OK);
        assert_eq!(w.client_of("shared").await.as_deref(), expected, "{agent}");
    }
    // Used again at once with another agent: the kind of the use that slid it stays.
    assert_eq!(w.get_as(auth, Some("curl/8.5.0")).await, StatusCode::OK);
    assert_eq!(w.client_of("shared").await.as_deref(), Some("mobile"));
}

#[sqlx::test]
async fn the_clients_seen_are_counted_once_each_by_kind_within_the_window(pool: PgPool) {
    let w = world(pool).await;
    // (usage, client, days since last used, revoked)
    let tokens = [
        ("session", Some("web"), 0, false),
        ("session", Some("web"), 10, false),
        ("app_password", Some("computer"), 0, false),
        ("app_password", Some("computer"), 40, false),
        ("app_password", None, 0, false),
        ("app_password", Some("mobile"), 0, true),
    ];
    for (usage, client, days, revoked) in tokens {
        sqlx::query(
            "INSERT INTO token (usage, resource, name, prefix, hash, client, last_seen, revoked_at, revocation_reason)
             VALUES ($1, (SELECT uuid FROM account WHERE pk = 1), 'a client', gen_random_uuid()::text,
                     decode(repeat('ab', 32), 'hex'), $2, now() - make_interval(days => $3),
                     CASE WHEN $4 THEN now() END, CASE WHEN $4 THEN 'revoked' END)",
        )
        .bind(usage)
        .bind(client)
        .bind(days)
        .bind(revoked)
        .execute(&w.pool)
        .await
        .unwrap();
    }
    let day =
        theca_core::db::account::clients_seen(&w.pool, std::time::Duration::from_secs(86_400))
            .await
            .unwrap();
    // The revoked mobile client and everything older than a day are out.
    assert_eq!(
        day.into_iter().collect::<Vec<_>>(),
        [
            ("computer".to_owned(), 1),
            ("other".to_owned(), 1),
            ("web".to_owned(), 1)
        ]
    );
    let month =
        theca_core::db::account::clients_seen(&w.pool, std::time::Duration::from_secs(30 * 86_400))
            .await
            .unwrap();
    assert_eq!(
        month.into_iter().collect::<Vec<_>>(),
        [
            ("computer".to_owned(), 1),
            ("other".to_owned(), 1),
            ("web".to_owned(), 2)
        ]
    );
}

#[test]
fn only_our_own_user_agents_name_a_kind_of_client() {
    use theca_core::db::account::client_of_agent;
    assert_eq!(
        client_of_agent(Some("theca-computer/1.5.0 (linux; x86_64)")),
        Some("computer")
    );
    assert_eq!(
        client_of_agent(Some("theca-mobile/0.1.0 (ios; aarch64)")),
        Some("mobile")
    );
    for other in [
        None,
        Some(""),
        Some("curl/8.5.0"),
        Some("Mozilla/5.0 (X11; Linux x86_64) Firefox/150.0"),
        // The name, not at the start, or without its slash, or in another case.
        Some("a theca-computer/1.5.0"),
        Some("theca-computer"),
        Some("THECA-COMPUTER/1.5.0"),
        Some("theca-computers/1.5.0"),
    ] {
        assert_eq!(client_of_agent(other), None, "{other:?}");
    }
}
