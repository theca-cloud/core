// The error tracker the error reports are tried against: a real GlitchTip (scripts/dev.sh starts
// it and writes GLITCHTIP_URL and the account's GLITCHTIP_TOKEN into .env; CI's service is
// provisioned by scripts/ci.sh). Each test makes a project of its own, with its own DSN, so the
// tests can't see each other's reports. `include!`d by the tests that need it, with no `use`
// of its own, so it goes beside any other include.

struct Glitchtip {
    url: String,
    token: String,
}

/// A project of the tracker made for one test.
struct TrackerProject {
    /// Its DSN: `http://<key>@<host>/<id>`, what an instance is told to report to.
    dsn: String,
    /// Its slug, in the API's paths.
    slug: String,
}

impl Glitchtip {
    fn from_env() -> Self {
        dotenvy::dotenv().ok();
        let var = |name: &str| {
            std::env::var(name).unwrap_or_else(|_| panic!("{name} is required: run scripts/dev.sh"))
        };
        theca_core::install_crypto_provider();
        Self {
            url: var("GLITCHTIP_URL").trim_end_matches('/').to_owned(),
            token: var("GLITCHTIP_TOKEN"),
        }
    }

    /// The API, as the test account: the answer's JSON (an error answer is a failed test).
    async fn api(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Value {
        // A client of its own for each call: the tracker of a test binary is shared by tests that
        // each have a runtime, and a pooled connection dies with the runtime that opened it
        // ("runtime dropped the dispatch task")
        let mut request = reqwest::Client::new()
            .request(method, format!("{}{path}", self.url))
            .bearer_auth(&self.token);
        if let Some(body) = body {
            request = request
                .header("content-type", "application/json")
                .body(body.to_string());
        }
        let response = request.send().await.unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert!(status.is_success(), "GlitchTip {path} answered {status}: {text}");
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }

    /// A new project (its name a random id) in the organization `theca`.
    async fn project(&self) -> TrackerProject {
        let name = uuid::Uuid::now_v7().to_string();
        let project = self
            .api(
                reqwest::Method::POST,
                "/api/0/teams/theca/theca/projects/",
                Some(json!({ "name": name, "platform": "rust" })),
            )
            .await;
        let slug = project["slug"].as_str().expect("the project's slug").to_owned();
        let keys = self
            .api(reqwest::Method::GET, &format!("/api/0/projects/theca/{slug}/keys/"), None)
            .await;
        let dsn = keys[0]["dsn"]["public"].as_str().expect("the project's DSN").to_owned();
        TrackerProject { dsn, slug }
    }

    /// The events the project holds now, newest first.
    async fn events(&self, project: &TrackerProject) -> Vec<Value> {
        let events = self
            .api(
                reqwest::Method::GET,
                &format!("/api/0/projects/theca/{}/events/", project.slug),
                None,
            )
            .await;
        events.as_array().cloned().unwrap_or_default()
    }

    /// The events once there are `count` of them: GlitchTip's worker takes a moment (about a
    /// second, tried), so it asks again for up to `seconds`. Fewer at the end is the answer,
    /// not an error: a test that expects nothing waits the whole time.
    async fn wait_for_events(
        &self,
        project: &TrackerProject,
        count: usize,
        seconds: u64,
    ) -> Vec<Value> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
        loop {
            let events = self.events(project).await;
            if events.len() >= count || std::time::Instant::now() >= deadline {
                return events;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    }
}

impl TrackerProject {
    /// Posts one event the way an SDK does (an envelope to the project's ingest), as the
    /// harness's own check that the project receives. The answer's status.
    async fn post_event(&self, message: &str) -> reqwest::StatusCode {
        let dsn = reqwest::Url::parse(&self.dsn).unwrap();
        let key = dsn.username();
        let id = dsn.path().trim_start_matches('/');
        let origin = format!(
            "{}://{}",
            dsn.scheme(),
            dsn.host_str().unwrap().to_owned() + &dsn.port().map(|p| format!(":{p}")).unwrap_or_default()
        );
        let event_id = uuid::Uuid::new_v4().simple().to_string();
        let envelope = format!(
            "{}\n{}\n{}\n",
            json!({ "event_id": event_id }),
            json!({ "type": "event" }),
            json!({
                "event_id": event_id,
                "timestamp": chrono::Utc::now().timestamp(),
                "platform": "rust",
                "level": "error",
                "message": message,
            })
        );
        reqwest::Client::new()
            .post(format!("{origin}/api/{id}/envelope/"))
            .header(
                "x-sentry-auth",
                format!("Sentry sentry_key={key}, sentry_version=7"),
            )
            .body(envelope)
            .send()
            .await
            .unwrap()
            .status()
    }
}
