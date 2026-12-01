//! Startup configuration, from environment variables only.
//!
//! Secrets only exist as `X__FILE` (a path to a file holding the value); every
//! other setting only as a plain variable.

use std::env;
use std::net::SocketAddr;
use std::path::PathBuf;

use sqlx::types::ipnetwork::IpNetwork;

use crate::Error;

/// What the server needs before it can reach its database.
#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: String,
    pub listen_addr: SocketAddr,
    pub public_url: String,
    pub server_key_file: PathBuf,
    pub data_key_file: PathBuf,
    /// `SETUP_OPEN=true`: a fresh instance's setup needs no token.
    pub setup_open: bool,
    /// `TRUSTED_PROXIES`: reverse proxies whose `X-Forwarded-For` is believed.
    pub trusted_proxies: Vec<IpNetwork>,
    /// `METRICS_ADDR`: where Prometheus metrics are served (never the public port).
    pub metrics_addr: Option<SocketAddr>,
    /// `WEB_DIR`: the web app's files, served for paths the API doesn't know.
    pub web_dir: Option<PathBuf>,
    /// `STATS_URL`: the collector the instance's update check and report go to.
    pub stats_url: String,
    /// `CE_VERSION_FILE`: the CE's version (the product version users see), which the
    /// instance reports instead of core's own. Set by the CE image.
    pub ce_version: Option<String>,
    /// `USAGE_STATISTICS=off`: the usage report is off whatever the setting says, and
    /// admins can't turn it on (the operator decides, not the web UI).
    pub usage_statistics_off: bool,
    /// `ERROR_REPORTS=off`: the error reports are off whatever the setting says, and
    /// admins can't turn them on.
    pub error_reports_off: bool,
    /// `ERROR_REPORTS_DSN`: where the error reports go; unset, the project's own in a
    /// release build and nowhere in a debug build (`errors::DEFAULT_DSN`).
    pub error_reports_dsn: Option<String>,
    /// `ERROR_REPORTS_WEB_DSN`: where the web app's error reports, relayed by the instance,
    /// go; unset, the project's own in a release build and nowhere in a debug build.
    pub error_reports_web_dsn: Option<String>,
}

impl Config {
    /// Reads the configuration from the environment.
    pub fn from_env() -> Result<Self, Error> {
        Ok(Self {
            database_url: secret("DATABASE_URL__FILE")?,
            listen_addr: listen_addr()?,
            public_url: required("PUBLIC_URL")?,
            server_key_file: required("SERVER_KEY__FILE")?.into(),
            data_key_file: required("DATA_KEY__FILE")?.into(),
            setup_open: setup_open()?,
            trusted_proxies: trusted_proxies()?,
            web_dir: env::var("WEB_DIR").ok().map(PathBuf::from),
            stats_url: stats_url(env::var("STATS_URL").ok().as_deref())?,
            ce_version: match env::var("CE_VERSION_FILE") {
                Ok(path) => Some(ce_version(&path)?),
                Err(_) => None,
            },
            usage_statistics_off: usage_statistics_off(
                env::var("USAGE_STATISTICS").ok().as_deref(),
            )?,
            error_reports_off: error_reports_off(env::var("ERROR_REPORTS").ok().as_deref())?,
            error_reports_dsn: error_reports_dsn(env::var("ERROR_REPORTS_DSN").ok().as_deref())?,
            error_reports_web_dsn: error_reports_web_dsn(
                env::var("ERROR_REPORTS_WEB_DSN").ok().as_deref(),
            )?,
            metrics_addr: match env::var("METRICS_ADDR") {
                Err(_) => None,
                Ok(v) => Some(v.parse().map_err(|e| Error::InvalidEnv {
                    name: "METRICS_ADDR",
                    reason: format!("{e}"),
                })?),
            },
        })
    }
}

/// `STATS_URL`: an http(s) URL (a trailing slash is dropped); by default theca.rs' collector
/// in a release build, and a dead local address in a debug build (`stats::DEFAULT_URL`).
pub fn stats_url(raw: Option<&str>) -> Result<String, Error> {
    let raw = raw.unwrap_or(crate::stats::DEFAULT_URL);
    let invalid = |reason: String| Error::InvalidEnv {
        name: "STATS_URL",
        reason,
    };
    let url = reqwest::Url::parse(raw).map_err(|e| invalid(format!("{raw:?}: {e}")))?;
    // The admin pages show this address, and errors may carry it: no password in it.
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid(
            "it holds credentials, which aren't allowed".to_owned(),
        ));
    }
    match url.scheme() {
        "http" | "https" => Ok(raw.trim_end_matches('/').to_owned()),
        scheme => Err(invalid(format!("{raw:?}: {scheme} isn't http or https"))),
    }
}

/// `USAGE_STATISTICS`: `off` forces the usage report off; unset or `on` leaves it to the
/// setting. Anything else stops the server (a typo must not read as "on").
pub fn usage_statistics_off(raw: Option<&str>) -> Result<bool, Error> {
    forced_off("USAGE_STATISTICS", raw)
}

/// `ERROR_REPORTS`: `off` forces the error reports off; unset or `on` leaves it to the
/// setting. Anything else stops the server.
pub fn error_reports_off(raw: Option<&str>) -> Result<bool, Error> {
    forced_off("ERROR_REPORTS", raw)
}

/// `ERROR_REPORTS_DSN`: a Sentry DSN (`https://<key>@<host>/<project id>`), where the error
/// reports go. One that isn't stops the server at startup, naming the variable.
pub fn error_reports_dsn(raw: Option<&str>) -> Result<Option<String>, Error> {
    dsn("ERROR_REPORTS_DSN", raw, crate::errors::DEFAULT_DSN)
}

/// `ERROR_REPORTS_WEB_DSN`: the same, for the web app's reports.
pub fn error_reports_web_dsn(raw: Option<&str>) -> Result<Option<String>, Error> {
    dsn("ERROR_REPORTS_WEB_DSN", raw, crate::errors::DEFAULT_WEB_DSN)
}

fn dsn(
    name: &'static str,
    raw: Option<&str>,
    default: Option<&str>,
) -> Result<Option<String>, Error> {
    match raw {
        None => Ok(default.map(str::to_owned)),
        Some(dsn) => {
            dsn.parse::<sentry::types::Dsn>()
                .map_err(|e| Error::InvalidEnv {
                    name,
                    reason: e.to_string(),
                })?;
            Ok(Some(dsn.to_owned()))
        }
    }
}

fn forced_off(name: &'static str, raw: Option<&str>) -> Result<bool, Error> {
    match raw {
        None | Some("on") => Ok(false),
        Some("off") => Ok(true),
        Some(other) => Err(Error::InvalidEnv {
            name,
            reason: format!("{other:?} isn't on or off"),
        }),
    }
}

/// `CE_VERSION_FILE`: the file holding the CE's version, `MAJOR.MINOR.PATCH` (a
/// trailing newline is ignored). A file that can't be read or isn't one stops the
/// server at startup, naming the variable.
pub fn ce_version(path: &str) -> Result<String, Error> {
    let invalid = |reason: String| Error::InvalidEnv {
        name: "CE_VERSION_FILE",
        reason,
    };
    let content = std::fs::read_to_string(path).map_err(|e| invalid(format!("{path}: {e}")))?;
    let version = content.trim();
    if !is_version(version) {
        return Err(invalid(format!(
            "{path}: {version:?} isn't MAJOR.MINOR.PATCH"
        )));
    }
    Ok(version.to_owned())
}

/// `MAJOR.MINOR.PATCH`, digits only: what the collector takes for a version (no
/// pre-release, no build part) and what an admin page may show as one.
pub fn is_version(text: &str) -> bool {
    let numbers = text.split('.').collect::<Vec<_>>();
    numbers.len() == 3
        && numbers
            .iter()
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// `TRUSTED_PROXIES`: comma-separated addresses or CIDRs (e.g.
/// `10.0.0.0/8, 172.17.0.1`). None by default: the peer is the client.
fn trusted_proxies() -> Result<Vec<IpNetwork>, Error> {
    let Ok(raw) = env::var("TRUSTED_PROXIES") else {
        return Ok(Vec::new());
    };
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.parse().map_err(|e| Error::InvalidEnv {
                name: "TRUSTED_PROXIES",
                reason: format!("{s:?}: {e}"),
            })
        })
        .collect()
}

/// `SETUP_OPEN`, false by default.
fn setup_open() -> Result<bool, Error> {
    match env::var("SETUP_OPEN") {
        Err(_) => Ok(false),
        Ok(v) => v.parse().map_err(|_| Error::InvalidEnv {
            name: "SETUP_OPEN",
            reason: format!("{v:?} isn't true or false"),
        }),
    }
}

/// `LISTEN_ADDR`, `0.0.0.0:8080` by default.
pub fn listen_addr() -> Result<SocketAddr, Error> {
    let raw = env::var("LISTEN_ADDR").unwrap_or_else(|_| "0.0.0.0:8080".into());
    raw.parse().map_err(|e| Error::InvalidEnv {
        name: "LISTEN_ADDR",
        reason: format!("{e}"),
    })
}

fn required(name: &'static str) -> Result<String, Error> {
    env::var(name).map_err(|_| Error::MissingEnv(name))
}

/// Reads a secret from the file named by the `name` variable (trailing newline trimmed).
pub fn secret(name: &'static str) -> Result<String, Error> {
    read_secret(name, PathBuf::from(required(name)?))
}

/// Reads a secret file, never writing it: a missing or empty one is an error
/// naming the variable.
pub(crate) fn read_secret(name: &'static str, path: PathBuf) -> Result<String, Error> {
    let value = match std::fs::read_to_string(&path) {
        Ok(value) => value,
        Err(source) => return Err(Error::SecretFile { name, path, source }),
    };
    if value.trim().is_empty() {
        return Err(Error::EmptySecret { name, path });
    }
    Ok(value.trim_end_matches(['\n', '\r']).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_file_is_read_and_trimmed() {
        let path = std::env::temp_dir().join(format!("theca-secret-{}", std::process::id()));
        std::fs::write(&path, "postgres://u:p@h/db\n").unwrap();
        assert_eq!(read_secret("X__FILE", path).unwrap(), "postgres://u:p@h/db");
    }

    #[test]
    fn missing_secret_file_names_the_variable() {
        let err = read_secret("X__FILE", "/nonexistent/theca".into()).unwrap_err();
        assert!(err.to_string().contains("X__FILE"), "{err}");
    }

    #[test]
    fn empty_secret_file_names_the_variable() {
        let path = std::env::temp_dir().join(format!("theca-secret-empty-{}", std::process::id()));
        std::fs::write(&path, "\n").unwrap();
        let err = read_secret("X__FILE", path).unwrap_err();
        assert!(matches!(err, Error::EmptySecret { .. }), "{err}");
        assert!(err.to_string().contains("X__FILE"), "{err}");
    }

    #[test]
    fn missing_variable() {
        assert!(matches!(
            secret("THECA_TEST_UNSET__FILE"),
            Err(Error::MissingEnv(_))
        ));
    }

    #[test]
    fn usage_statistics_are_forced_off_only_by_off() {
        assert!(!usage_statistics_off(None).unwrap());
        assert!(!usage_statistics_off(Some("on")).unwrap());
        assert!(usage_statistics_off(Some("off")).unwrap());
        for bad in ["false", "OFF", "", "0"] {
            let error = usage_statistics_off(Some(bad)).unwrap_err().to_string();
            assert!(error.contains("USAGE_STATISTICS"), "{bad:?}: {error}");
        }
    }

    #[test]
    fn error_reports_are_forced_off_only_by_off() {
        assert!(!error_reports_off(None).unwrap());
        assert!(!error_reports_off(Some("on")).unwrap());
        assert!(error_reports_off(Some("off")).unwrap());
        for bad in ["false", "OFF", "", "0"] {
            let error = error_reports_off(Some(bad)).unwrap_err().to_string();
            assert!(error.contains("ERROR_REPORTS"), "{bad:?}: {error}");
        }
    }

    #[test]
    fn the_error_reports_dsn_defaults_and_must_be_a_dsn() {
        assert_eq!(
            error_reports_dsn(None).unwrap().as_deref(),
            crate::errors::DEFAULT_DSN
        );
        let dsn = "https://0123456789abcdef@errors.example.org/7";
        assert_eq!(error_reports_dsn(Some(dsn)).unwrap().as_deref(), Some(dsn));
        for bad in ["", "errors.example.org", "https://errors.example.org/7"] {
            let error = error_reports_dsn(Some(bad)).unwrap_err().to_string();
            assert!(error.contains("ERROR_REPORTS_DSN"), "{bad:?}: {error}");
        }
    }

    #[test]
    fn the_error_reports_web_dsn_defaults_and_must_be_a_dsn() {
        assert_eq!(
            error_reports_web_dsn(None).unwrap().as_deref(),
            crate::errors::DEFAULT_WEB_DSN
        );
        let dsn = "https://0123456789abcdef@errors.example.org/8";
        assert_eq!(
            error_reports_web_dsn(Some(dsn)).unwrap().as_deref(),
            Some(dsn)
        );
        let error = error_reports_web_dsn(Some("nope")).unwrap_err().to_string();
        assert!(error.contains("ERROR_REPORTS_WEB_DSN"), "{error}");
        assert!(
            !error.contains("\"nope\""),
            "the value isn't echoed: {error}"
        );
    }

    #[test]
    fn the_stats_url_defaults_and_must_be_http() {
        assert_eq!(stats_url(None).unwrap(), crate::stats::DEFAULT_URL);
        assert_eq!(
            stats_url(Some("https://stats.example.org/")).unwrap(),
            "https://stats.example.org"
        );
        assert_eq!(
            stats_url(Some("http://localhost:8090")).unwrap(),
            "http://localhost:8090"
        );
        for bad in [
            "ftp://x.example",
            "not a url",
            "",
            "https://user:secret@stats.example.org",
            "https://user@stats.example.org",
        ] {
            let error = stats_url(Some(bad)).unwrap_err().to_string();
            assert!(error.contains("STATS_URL"), "{bad}: {error}");
        }
    }

    #[test]
    fn the_ce_version_file_holds_a_plain_version() {
        let dir = std::env::temp_dir().join(format!("theca-ce-version-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, content: &str| {
            let path = dir.join(name);
            std::fs::write(&path, content).unwrap();
            path.display().to_string()
        };
        assert_eq!(ce_version(&file("ok", "1.5.0\n")).unwrap(), "1.5.0");
        for bad in ["1.5", "1.5.0-rc", "v1.5.0", "1..0", "", "1.5.0.1"] {
            let error = ce_version(&file("bad", bad)).unwrap_err().to_string();
            assert!(error.contains("CE_VERSION_FILE"), "{bad:?}: {error}");
        }
        let missing = dir.join("missing").display().to_string();
        assert!(
            ce_version(&missing)
                .unwrap_err()
                .to_string()
                .contains("CE_VERSION_FILE")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
