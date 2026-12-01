//! What an error report's text may keep (wiki: Statistics and error reports): paths, email
//! addresses, IP addresses and URLs become `[redacted]`, the rest stays. A host name stays: it
//! can't be told from a word (`config.rs` looks the same).

use std::borrow::Cow;
use std::sync::LazyLock;

use regex::{Captures, NoExpand, Regex};

const REDACTED: &str = "[redacted]";

/// A character of a name in a path with a space in it: anything a file name may hold.
const NAME: &str = r#"[^\\/:*?"<>|\r\n]"#;

/// First what has a shape of its own: a URL (scheme, `://`, then up to a space or a quote), an
/// email address, an IPv4 address (with its port), a UNC path and a Windows drive path. Those
/// last two may hold spaces and their last segment runs on to the end of the line, up to a
/// character no file name has: a name with a space can't be told from the words after it, and
/// leaving the end of one is worse than redacting a word.
static SHAPED: LazyLock<Regex> = LazyLock::new(|| {
    let url = r#"[A-Za-z][A-Za-z0-9+.\-]*://[^\s"'<>()\[\]{}]+"#;
    let email = r"[\p{L}\p{N}._%+\-]+@[\p{L}\p{N}\-]+(?:\.[\p{L}\p{N}\-]+)+";
    let ipv4 = r"\b\d{1,3}(?:\.\d{1,3}){3}(?::\d{1,5})?\b";
    let unc = format!(r"\\\\[^\\\s]+\\(?:{NAME}+\\)*{NAME}*");
    let drive = format!(r"[A-Za-z]:[\\/](?:{NAME}+[\\/])*{NAME}*");
    Regex::new(&format!("{url}|{email}|{ipv4}|{unc}|{drive}")).expect("the redaction pattern")
});

/// Then the paths, on what the first pass left: a quoted string with a `/` in it (a name between
/// quotes is delimited, spaces and all), an absolute or `~` path (its segments may hold spaces,
/// and like a Windows path it runs to a colon or the end of the line), and a relative name of two
/// segments or more, which has no spaces: a file's place in a library tells as much about its
/// owner as a local path. One segment (`/api`, `a.txt`) stays.
static PATHS: LazyLock<Regex> = LazyLock::new(|| {
    let quoted = r#""[^"\r\n]*/[^"\r\n]*"|'[^'\r\n]*/[^'\r\n]*'|`[^`\r\n]*/[^`\r\n]*`"#;
    let absolute = format!(r"(?:~|\.{{1,2}})/{NAME}+(?:/{NAME}+)*|/{NAME}+(?:/{NAME}+)+");
    let segment = r#"[^\s/\\"'<>|*?:;,()\[\]{}]"#;
    let relative = format!("{segment}+(?:/{segment}+)+");
    Regex::new(&format!("{quoted}|{absolute}|{relative}")).expect("the redaction pattern")
});

/// `text` with every path, email address, IP address and URL replaced by `[redacted]`.
pub fn redact(text: &str) -> Cow<'_, str> {
    let first = SHAPED.replace_all(text, NoExpand(REDACTED));
    let second = PATHS.replace_all(&first, |found: &Captures| {
        // A quoted name keeps its quotes
        match found[0].chars().next() {
            Some(quote @ ('"' | '\'' | '`')) => format!("{quote}{REDACTED}{quote}"),
            _ => REDACTED.to_owned(),
        }
    });
    match second {
        Cow::Owned(done) => Cow::Owned(done),
        Cow::Borrowed(_) => first,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_redacted(input: &str, expected: &str) {
        assert_eq!(redact(input), expected, "redacting {input:?}");
    }

    #[test]
    fn an_absolute_unix_path_goes() {
        is_redacted(
            "cannot open /home/alice/Documents/a.txt: permission denied",
            "cannot open [redacted]: permission denied",
        );
    }

    #[test]
    fn a_home_path_goes() {
        is_redacted(
            "reading ~/theca/state.json: failed",
            "reading [redacted]: failed",
        );
    }

    #[test]
    fn a_windows_drive_path_goes_with_its_spaces() {
        is_redacted(
            r"cannot open C:\Users\Alice Smith\Documents\a.txt",
            "cannot open [redacted]",
        );
        is_redacted(
            "cannot open C:/Users/alice/a.txt: busy",
            "cannot open [redacted]: busy",
        );
    }

    #[test]
    fn a_unc_path_goes() {
        is_redacted(
            r"cannot reach \\server\share\folder\a.txt",
            "cannot reach [redacted]",
        );
    }

    #[test]
    fn an_email_address_goes() {
        is_redacted(
            "no account for alice@example.com yet",
            "no account for [redacted] yet",
        );
    }

    #[test]
    fn a_url_goes_with_its_query() {
        is_redacted(
            "GET https://example.com/a/b?token=abc123 failed",
            "GET [redacted] failed",
        );
    }

    #[test]
    fn a_database_url_goes_with_its_password() {
        let out = redact("connect postgres://theca:s3cret@db:5432/theca refused");
        assert_eq!(out, "connect [redacted] refused");
        assert!(!out.contains("s3cret"));
    }

    #[test]
    fn a_library_path_goes() {
        is_redacted(
            "folder 'Photos/Holidays/2026/a.jpg' not found",
            "folder '[redacted]' not found",
        );
    }

    #[test]
    fn several_in_one_text_all_go() {
        is_redacted(
            "alice@example.com: /home/alice/a.txt: https://example.com/x",
            "[redacted]: [redacted]: [redacted]",
        );
    }

    #[test]
    fn a_unix_path_with_spaces_or_brackets_goes_whole() {
        is_redacted("/home/alice/Photos (2024)/passport.jpg", "[redacted]");
        is_redacted("/home/alice/My Documents/tax return.pdf", "[redacted]");
        is_redacted(
            "open /home/alice/a b.txt: denied",
            "open [redacted]: denied",
        );
        is_redacted(
            "reading ~/My Files/a b.txt: busy",
            "reading [redacted]: busy",
        );
    }

    #[test]
    fn a_path_runs_to_a_colon_or_the_end_of_the_line() {
        // What can't be told from the path is redacted with it, the reason after a colon stays
        is_redacted(
            "cannot open /home/alice/a.txt and more",
            "cannot open [redacted]",
        );
        is_redacted(
            "cannot open /home/alice/a.txt: and more",
            "cannot open [redacted]: and more",
        );
        is_redacted(r"C:\a\b.txt is missing", "[redacted]");
    }

    #[test]
    fn a_quoted_name_with_a_slash_goes_whole_with_its_quotes_kept() {
        is_redacted(
            "folder 'Photos/My Holidays/a.jpg' not found",
            "folder '[redacted]' not found",
        );
        is_redacted(
            r#"no "Shared Files/Q4 report.pdf" here"#,
            r#"no "[redacted]" here"#,
        );
        is_redacted("no `Work/My Notes` here", "no `[redacted]` here");
    }

    #[test]
    fn an_ip_address_goes_with_its_port_and_a_unicode_email_goes() {
        is_redacted(
            "connect 192.168.1.20:5432 refused",
            "connect [redacted] refused",
        );
        is_redacted("from 10.0.0.5", "from [redacted]");
        is_redacted("mail alice@bücher.de now", "mail [redacted] now");
    }

    #[test]
    fn what_is_not_one_stays() {
        for text in [
            "theca 1.7.0 on 1.6.0",
            "library 3f2b8c1e-9a4d-4e0b-8a55-0c1d2e3f4a5b is gone",
            "theca_core::jobs::update_check failed",
            "the server answered error 404",
            // One segment is a word, not a place
            "GET /api failed",
            "opened a.txt",
            "name 'a.txt' is taken",
            "say 'hello' to the world",
            "built on 2026-12-01 at 10:30",
            "",
        ] {
            assert!(
                matches!(redact(text), Cow::Borrowed(t) if t == text),
                "{text:?} changed"
            );
        }
    }
}
