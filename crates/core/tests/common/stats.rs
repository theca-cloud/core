// The real collector, stats.theca.rs's own code (the `theca-stats` crate, a dev-dependency
// pinned to its release tag), started in this process on a free port and a database of its
// own: what an instance reports to, and what the tests read back. `include!`d by the tests
// that need it (with no `use` of its own, so it goes beside any other include).
//
// The tags of the CE it reads from GitHub every hour are a local stand-in, so no test reaches
// the network.

/// A web server on a free port that answers one path (any method) with a fixed status
/// and body, and counts the requests it gets.
struct Fixed {
    url: String,
    hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl Fixed {
    async fn start(path: &'static str, status: u16, body: &'static str) -> Self {
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = hits.clone();
        let app = axum::Router::new().route(
            path,
            axum::routing::any(move || {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                async move { (axum::http::StatusCode::from_u16(status).unwrap(), body) }
            }),
        );
        Self::serve(app, hits).await
    }

    /// The same for every path and method.
    async fn start_any(status: u16) -> Self {
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = hits.clone();
        let app = axum::Router::new().fallback(move || {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async move { axum::http::StatusCode::from_u16(status).unwrap() }
        });
        Self::serve(app, hits).await
    }

    async fn serve(
        app: axum::Router,
        hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self { url, hits, task }
    }

    fn hits(&self) -> usize {
        self.hits.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Drop for Fixed {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// An address nothing listens on.
fn nothing_listens() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    format!("http://{}", listener.local_addr().unwrap())
}

/// The password the collector's dashboard would take (its hash, an argon2id PHC string,
/// is all the collector reads: the tests never log in).
const COLLECTOR_ADMIN_HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$pUgxOvyO4RZxdrziRpnRkQ$WWJyIXtVo7q4FxSsaCjCTx+Uo2SXZO8hR5ysPAmTEEQ";

/// The collector, running: its address, and its own database, where what it stored can be
/// read. Stopped with `stop` (which also drops the database); dropping it stops the server.
struct Collector {
    /// What `STATS_URL` is set to.
    url: String,
    /// The collector's database: `check_count`, `installation`, `report`, `departure`.
    db: PgPool,
    database: String,
    task: tokio::task::JoinHandle<()>,
    /// The CE's tags, as GitHub would list them.
    tags: Fixed,
    _dir: tempfile::TempDir,
}

impl Collector {
    /// Starts it on a new database of the server `pool` is connected to, and waits until it
    /// answers. The CE's latest release, as the collector reads it, is `1.9.0`.
    async fn start(pool: &PgPool) -> Self {
        theca_core::install_crypto_provider();
        dotenvy::dotenv().ok();
        let base = std::env::var("DATABASE_URL").expect("DATABASE_URL: run scripts/dev.sh");
        let database = format!("stats_{}", Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE {database}"))
            .execute(pool)
            .await
            .unwrap();
        let database_url = format!("{}/{database}", base.rsplit_once('/').unwrap().0);

        let dir = tempfile::tempdir().unwrap();
        let hash = dir.path().join("admin-hash");
        std::fs::write(&hash, COLLECTOR_ADMIN_HASH).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let tags = Fixed::start("/tags", 200, r#"[{"name":"1.9.0"},{"name":"1.8.0"}]"#).await;
        let tags_url = format!("{}/tags", tags.url);
        let config = theca_stats::Config::from_lookup(|name| match name {
            "DATABASE_URL" => Some(database_url.clone()),
            "LISTEN_ADDR" => Some(format!("127.0.0.1:{port}")),
            "ADMIN_PASSWORD_FILE" => Some(hash.display().to_string()),
            "CE_TAGS_URL" => Some(tags_url.clone()),
            _ => None,
        })
        .unwrap();
        let task = tokio::spawn(async move {
            if let Err(e) = theca_stats::run(config).await {
                eprintln!("the collector stopped: {e}");
            }
        });

        let url = format!("http://127.0.0.1:{port}");
        let mut up = false;
        for _ in 0..300 {
            if let Ok(response) = reqwest::get(format!("{url}/health")).await
                && response.status().is_success()
            {
                up = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(up, "the collector didn't answer on {url}");
        // It has read the tags (its first read is at start): the next answer has `latest`.
        for _ in 0..300 {
            if tags.hits() > 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(tags.hits() > 0, "the collector didn't read the tags");
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;

        let db = PgPool::connect(&database_url).await.unwrap();
        Self {
            url,
            db,
            database,
            task,
            tags,
            _dir: dir,
        }
    }

    /// One number out of the collector's database.
    async fn rows(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(&self.db).await.unwrap()
    }

    /// Stops it and drops its database (`pool`: the test's, on the same server).
    async fn stop(self, pool: &PgPool) {
        self.task.abort();
        self.db.close().await;
        sqlx::query(&format!(
            "DROP DATABASE IF EXISTS {} WITH (FORCE)",
            self.database
        ))
        .execute(pool)
        .await
        .unwrap();
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        self.task.abort();
    }
}
