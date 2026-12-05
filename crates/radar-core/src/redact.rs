//! Secret redaction and URL sanitisation.
//!
//! Every secret loaded from the deployment `.env` is registered in a
//! [`Redactor`]. Log output is piped through [`RedactingWriter`]; anything that
//! can reach a log line, an error response or a report goes through
//! [`Redactor::redact`] first.

use std::borrow::Cow;
use std::io::{self, Write};
use std::sync::Arc;

use once_cell::sync::Lazy;
use regex::Regex;

static PATTERNS: Lazy<Vec<Regex>> = Lazy::new(|| {
    vec![
        // Provider-style API keys and bearer tokens that were never registered.
        // Schemed credentials are handled first and as a whole, so that a
        // generic "key: value" rule can never strip the scheme and leave the
        // token itself visible.
        Regex::new(r"(?i)((?:bearer|basic)\s+)[A-Za-z0-9._\-+/=]{8,}").unwrap(),
        Regex::new(r"(?i)\b((?:sk|rk|pk|key|token)[-_])[A-Za-z0-9_\-]{12,}").unwrap(),
        // URL credentials and secret-looking query parameters.
        Regex::new(r"(?i)(https?://)[^/\s:@]+:[^/\s@]+@").unwrap(),
        Regex::new(r#"(?i)([?&](?:api[_-]?key|access[_-]?token|token|secret|password|passwd|sign|signature|auth|authorization|key|code|credential)=)[^&\s"'<>]+"#).unwrap(),
        // Header-style assignments in free text (an optional auth scheme is
        // consumed together with its credential).
        Regex::new(r"(?i)((?:api[_-]?key|password|passwd|secret|access[_-]?token|authorization)\s*[:=]\s*)(?:bearer\s+|basic\s+)?\S+").unwrap(),
        Regex::new(r"\$argon2(id|i|d)\$[^,\s]+").unwrap(),
    ]
});

#[derive(Debug, Clone)]
pub struct Redactor {
    secrets: Arc<Vec<String>>,
}

impl Default for Redactor {
    fn default() -> Self {
        Self { secrets: Arc::new(Vec::new()) }
    }
}

impl Redactor {
    /// `secrets` should contain raw secret values. Very short values are
    /// ignored so that ordinary text is not mangled.
    pub fn new<I, S>(secrets: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut list: Vec<String> = secrets
            .into_iter()
            .map(|s| s.as_ref().trim().to_string())
            .filter(|s| s.len() >= 6)
            .collect();
        // Longest first so that overlapping secrets are fully covered.
        list.sort_by(|a, b| b.len().cmp(&a.len()));
        list.dedup();
        Self { secrets: Arc::new(list) }
    }

    pub fn is_empty(&self) -> bool {
        self.secrets.is_empty()
    }

    pub fn redact<'a>(&self, input: &'a str) -> Cow<'a, str> {
        let mut cow: Cow<'a, str> = Cow::Borrowed(input);
        if self.secrets.is_empty() {
            return redact_patterns(cow);
        }
        // Fast reject.
        if !self.secrets.iter().any(|s| input.contains(s.as_str())) {
            return redact_patterns(cow);
        }
        let mut owned = input.to_string();
        for s in self.secrets.iter() {
            if s.is_empty() {
                continue;
            }
            owned = owned.replace(s.as_str(), "[REDACTED]");
        }
        cow = Cow::Owned(owned);
        redact_patterns(cow)
    }

    /// Redacts every string inside a JSON value (recursive, copies).
    pub fn redact_json(&self, value: &serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::String(s) => serde_json::Value::String(self.redact(s).into_owned()),
            serde_json::Value::Array(a) => serde_json::Value::Array(a.iter().map(|v| self.redact_json(v)).collect()),
            serde_json::Value::Object(m) => {
                serde_json::Value::Object(m.iter().map(|(k, v)| (k.clone(), self.redact_json(v))).collect())
            }
            other => other.clone(),
        }
    }
}

fn redact_patterns<'a>(cow: Cow<'a, str>) -> Cow<'a, str> {
    if !PATTERNS.iter().any(|re| re.is_match(&cow)) {
        return cow;
    }
    let mut s = cow.into_owned();
    for re in PATTERNS.iter() {
        // Replace the secret part only, keeping the prefix (first capture group
        // when present) so the log stays readable.
        s = re
            .replace_all(&s, |caps: &regex::Captures| {
                let prefix = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                format!("{prefix}[REDACTED]")
            })
            .into_owned();
    }
    Cow::Owned(s)
}

/// Removes credentials and secret-looking query parameters from a URL and
/// returns a displayable string. Malformed input is returned truncated.
pub fn sanitize_url(input: &str) -> String {
    match url::Url::parse(input.trim()) {
        Ok(mut u) => {
            let _ = u.set_username("");
            let _ = u.set_password(None);
            let sensitive: Vec<String> = u
                .query_pairs()
                .filter(|(k, _)| {
                    let k = k.to_ascii_lowercase();
                    ["token", "key", "secret", "sign", "signature", "auth", "password", "passwd", "code", "credential", "api_key", "apikey", "access_token"]
                        .iter()
                        .any(|s| k.contains(s))
                })
                .map(|(k, _)| k.to_string())
                .collect();
            {
                let mut pairs: Vec<(String, String)> = u.query_pairs().map(|(k, v)| (k.to_string(), v.to_string())).collect();
                for k in &sensitive {
                    if let Some(pos) = pairs.iter().position(|(pk, _)| pk == k) {
                        pairs[pos].1 = "[REDACTED]".into();
                    }
                }
                if pairs.is_empty() {
                    u.set_query(None);
                } else {
                    let q: String = pairs
                        .iter()
                        .map(|(k, v)| format!("{}={}", url::form_urlencoded::byte_serialize(k.as_bytes()).collect::<String>(), url::form_urlencoded::byte_serialize(v.as_bytes()).collect::<String>()))
                        .collect::<Vec<_>>()
                        .join("&");
                    u.set_query(Some(&q));
                }
            }
            u.set_fragment(None);
            let s = u.to_string();
            s.chars().take(600).collect()
        }
        Err(_) => input.chars().take(200).collect(),
    }
}

/// A writer that redacts whole lines before passing them on.
pub struct RedactingWriter<W: Write> {
    inner: W,
    buf: Vec<u8>,
    redactor: Redactor,
}

impl<W: Write> RedactingWriter<W> {
    pub fn new(inner: W, redactor: Redactor) -> Self {
        Self { inner, buf: Vec::with_capacity(512), redactor }
    }
}

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        for &b in buf {
            self.buf.push(b);
            if b == b'\n' {
                self.flush_line()?;
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flush_line()?;
        self.inner.flush()
    }
}

impl<W: Write> RedactingWriter<W> {
    fn flush_line(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let line = String::from_utf8_lossy(&self.buf);
        let red = self.redactor.redact(&line);
        self.inner.write_all(red.as_bytes())?;
        self.buf.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_registered_secrets_and_patterns() {
        let r = Redactor::new(["s3cr3t-value-xyz", "short"]);
        assert_eq!(r.redact("key=s3cr3t-value-xyz ok"), "key=[REDACTED] ok");
        assert_eq!(r.redact("Authorization: Bearer abcdef123456789"), "Authorization: [REDACTED]");
        assert_eq!(r.redact("Authorization: Basic dXNlcjpwYXNzd29yZA=="), "Authorization: [REDACTED]");
        assert_eq!(r.redact("authorization: abcdef123456789"), "authorization: [REDACTED]");
        assert!(!r.redact("Authorization: Bearer abcdef123456789").contains("abcdef"));
        assert!(!r.redact("X-API-Key: 9f8e7d6c5b4a3921").contains("9f8e7d6c"));
        assert_eq!(r.redact("token sk-abcdefghijklmnopqrst in text"), "token sk-[REDACTED] in text");
        assert_eq!(r.redact("plain text"), "plain text");
        let v = serde_json::json!({"a": "s3cr3t-value-xyz", "b": ["x", 1]});
        assert_eq!(r.redact_json(&v)["a"], "[REDACTED]");
    }

    #[test]
    fn sanitizes_urls() {
        assert_eq!(sanitize_url("https://user:pw@example.com/a/b?token=abc&q=1#frag"), "https://example.com/a/b?token=%5BREDACTED%5D&q=1");
        assert_eq!(sanitize_url("https://example.com/path"), "https://example.com/path");
        assert_eq!(sanitize_url("not a url"), "not a url");
    }

    #[test]
    fn redacting_writer_works_line_by_line() {
        let r = Redactor::new(["hunter2hunter2"]);
        let mut out = Vec::new();
        {
            let mut w = RedactingWriter::new(&mut out, r);
            w.write_all(b"a hunter2hunter2 b\nsplit ").unwrap();
            w.write_all(b"hunter2hunter2\n").unwrap();
            w.flush().unwrap();
        }
        let s = String::from_utf8(out).unwrap();
        assert_eq!(s, "a [REDACTED] b\nsplit [REDACTED]\n");
    }
}
