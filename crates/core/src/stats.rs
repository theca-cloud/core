//! What an instance tells stats.theca.rs (the sprint "Usage statistics"): its daily
//! update check, answered with the newest CE release; its daily usage report and the one
//! request that erases it; and the buckets every number of the report is rounded into.
//! Where it goes (`STATS_URL`) and as which version (CE's, `CE_VERSION_FILE`, else its
//! own) are decided at startup.

use std::time::Duration;

use serde::Deserialize;
use uuid::Uuid;

/// The project's own collector: what `is_default` calls ours.
pub const PROJECT_URL: &str = "https://stats.theca.rs";

/// The collector an instance reports to unless `STATS_URL` says another: the project's in a
/// release build, and in a debug build (every test server, `cargo run`, the servers computer's
/// tests build from these sources) a dead local address, so that none of those counts as an
/// instance. Port 9 is the discard port: refused at once. Only the default is guarded: a
/// `STATS_URL` that names the project's collector goes there.
pub const DEFAULT_URL: &str = if cfg!(debug_assertions) {
    "http://127.0.0.1:9"
} else {
    PROJECT_URL
};

/// A request to the collector gives up after this: nothing waits for it.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Where an instance reports and what it reports itself as.
#[derive(Debug, Clone)]
pub struct Stats {
    /// `STATS_URL`, without a trailing slash.
    pub url: String,
    /// The version it reports: the CE's (`CE_VERSION_FILE`), else core's own.
    pub version: String,
    /// `ce` when the version is the CE's, else `other` (the SaaS, a dev build).
    pub package: &'static str,
    /// `USAGE_STATISTICS=off`: no report, and the setting can't turn it on.
    pub usage_statistics_off: bool,
    client: reqwest::Client,
}

/// The collector's answer to an update check.
#[derive(Debug, Deserialize)]
pub struct Answer {
    /// The newest CE release it knows (none before it has read GitHub's tags once).
    pub latest: Option<String>,
    /// Where to read about it.
    pub url: String,
}

impl Answer {
    /// What an admin page may show: `url` an http(s) address (it becomes a link) and
    /// `latest`, when there is one, a plain version. A collector (or whoever sits between
    /// it and an `http` STATS_URL) can't plant anything else.
    fn checked(self) -> Result<Self, StatsError> {
        let link = reqwest::Url::parse(&self.url)
            .is_ok_and(|url| matches!(url.scheme(), "http" | "https"));
        let version = self.latest.as_deref().is_none_or(crate::config::is_version);
        if link && version {
            Ok(self)
        } else {
            Err(StatsError::Answer(
                "the answer holds a link that isn't http(s) or a version that isn't MAJOR.MINOR.PATCH"
                    .to_owned(),
            ))
        }
    }
}

/// Why a request to the collector failed.
#[derive(Debug, thiserror::Error)]
pub enum StatsError {
    #[error("asking the collector: {0}")]
    Request(reqwest::Error),
    #[error("the collector's URL or answer is wrong: {0}")]
    Answer(String),
}

impl From<reqwest::Error> for StatsError {
    /// Without its URL: the erasure's holds the installation's id, and the error ends
    /// up in the logs and in the job history, which an admin reads.
    fn from(error: reqwest::Error) -> Self {
        Self::Request(error.without_url())
    }
}

impl Stats {
    /// `url` is `STATS_URL` (an http(s) URL, already checked), `ce_version` the content
    /// of `CE_VERSION_FILE` when there is one.
    pub fn new(url: &str, ce_version: Option<&str>) -> Result<Self, reqwest::Error> {
        // reqwest panics without a TLS provider, and every caller (the server, each test's
        // state) builds this: installing it here is a no-op once the server has.
        crate::install_crypto_provider();
        Ok(Self {
            url: url.trim_end_matches('/').to_owned(),
            version: ce_version.unwrap_or(env!("CARGO_PKG_VERSION")).to_owned(),
            package: if ce_version.is_some() { "ce" } else { "other" },
            usage_statistics_off: false,
            client: reqwest::Client::builder()
                .user_agent(concat!("theca-core/", env!("CARGO_PKG_VERSION")))
                .timeout(TIMEOUT)
                .build()?,
        })
    }

    /// This instance's operator forbids the usage report (`USAGE_STATISTICS=off`).
    pub fn with_usage_statistics_off(mut self, off: bool) -> Self {
        self.usage_statistics_off = off;
        self
    }

    /// Why the operator fixed this setting, when they did (an environment variable): it
    /// can't be changed from the admin pages.
    pub fn locked(&self, key: &str) -> Option<&'static str> {
        (key == "usage_statistics" && self.usage_statistics_off)
            .then_some("Turned off by USAGE_STATISTICS on the server")
    }

    /// Whether it reports to theca.rs' own collector: an admin is told when it doesn't.
    pub fn is_default(&self) -> bool {
        self.url == PROJECT_URL
    }

    /// Asks the collector whether a newer CE is out, and so counts this instance
    /// as active. `firsts` says which first check this is: `d`, `w`, `m` for the
    /// first of its UTC day, week, month. No id goes with it.
    pub async fn check(&self, firsts: &str) -> Result<Answer, StatsError> {
        // `url` was checked as an http(s) URL at startup: it parses with a path added.
        let url = reqwest::Url::parse_with_params(
            &format!("{}/v1/check/instance", self.url),
            [
                ("version", self.version.as_str()),
                ("os", std::env::consts::OS),
                ("arch", std::env::consts::ARCH),
                ("package", self.package),
                ("new", firsts),
            ],
        )
        .map_err(|e| StatsError::Answer(e.to_string()))?;
        let response = self.client.get(url).send().await?.error_for_status()?;
        serde_json::from_slice::<Answer>(&response.bytes().await?)
            .map_err(|e| StatsError::Answer(e.to_string()))?
            .checked()
    }

    /// Sends the usage report (`counts`: the rounded numbers, see `db::usage`). One
    /// try: tomorrow's report replaces it anyway.
    pub async fn report(&self, uuid: Uuid, counts: serde_json::Value) -> Result<(), StatsError> {
        let body = serde_json::json!({
            "uuid": uuid,
            "component": "instance",
            "version": self.version,
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "package": self.package,
            "counts": counts,
        });
        // By hand: the workspace's reqwest is built without its `json` feature.
        self.client
            .post(format!("{}/v1/report", self.url))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    /// Asks the collector to forget this installation and its reports. Once: whatever
    /// it answers, it isn't asked again (its reports expire after 13 months).
    pub async fn erase(&self, uuid: Uuid) -> Result<(), StatsError> {
        self.client
            .delete(format!("{}/v1/installation/{uuid}", self.url))
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }
}

/// Turning the usage statistics off: deletes this instance's id and, in the background,
/// asks the collector once to forget it. Whatever the collector answers (or that it is
/// down), nothing is retried: the id is gone here, and its reports expire there.
pub async fn forget(state: &crate::api::AppState) -> sqlx::Result<()> {
    // After a report that is being sent, never before it (see `db::installation::lock`).
    let _lock = crate::db::installation::lock(&state.pool).await?;
    if let Some(uuid) = crate::db::installation::take(&state.pool).await? {
        let stats = state.stats.clone();
        tokio::spawn(async move {
            if let Err(e) = stats.erase(uuid).await {
                tracing::warn!(error = %e, "the collector wasn't told to forget this instance");
            }
        });
    }
    Ok(())
}

/// A number of things, rounded the way the collector accepts it: never the exact one.
pub fn count_bucket(n: i64) -> &'static str {
    match n {
        ..=0 => "0",
        1 => "1",
        2..=10 => "2-10",
        11..=100 => "11-100",
        101..=1000 => "101-1000",
        _ => ">1000",
    }
}

/// A size in bytes, rounded the way the collector accepts it (GB and TB are powers of
/// ten: they are the sizes a disk is sold in).
pub fn bytes_bucket(n: i64) -> &'static str {
    const GB: i64 = 1_000_000_000;
    const BUCKETS: [(i64, &str); 5] = [
        (GB, "<1 GB"),
        (10 * GB, "<10 GB"),
        (100 * GB, "<100 GB"),
        (1000 * GB, "<1 TB"),
        (10_000 * GB, "<10 TB"),
    ];
    BUCKETS
        .iter()
        .find(|(limit, _)| n < *limit)
        .map_or(">=10 TB", |(_, bucket)| bucket)
}
