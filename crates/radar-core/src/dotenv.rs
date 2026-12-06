//! A minimal `.env` parser.
//!
//! Deliberately **does not** interpolate `${VAR}` or `$VAR`: values such as
//! Argon2id hashes legitimately contain `$` and must survive verbatim. Nothing
//! is read from the process environment and no other file is consulted — the
//! file next to the executable is the single source of deployment
//! configuration.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum DotenvError {
    NotFound(PathBuf),
    Io(PathBuf, std::io::Error),
    InvalidUtf8(PathBuf),
}

impl std::fmt::Display for DotenvError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DotenvError::NotFound(p) => write!(f, "configuration file not found: {}", p.display()),
            DotenvError::Io(p, e) => write!(f, "cannot read configuration file {}: {e}", p.display()),
            DotenvError::InvalidUtf8(p) => write!(f, "configuration file {} is not valid UTF-8", p.display()),
        }
    }
}

impl std::error::Error for DotenvError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            DotenvError::Io(_, e) => Some(e),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct EnvFile {
    path: PathBuf,
    map: BTreeMap<String, String>,
}

impl EnvFile {
    /// Loads `dir/.env`.
    pub fn load_in(dir: &Path) -> Result<Self, DotenvError> {
        Self::load_from(&dir.join(".env"))
    }

    pub fn load_from(path: &Path) -> Result<Self, DotenvError> {
        if !path.is_file() {
            return Err(DotenvError::NotFound(path.to_path_buf()));
        }
        let mut raw = Vec::new();
        std::fs::File::open(path)
            .map_err(|e| DotenvError::Io(path.to_path_buf(), e))?
            .read_to_end(&mut raw)
            .map_err(|e| DotenvError::Io(path.to_path_buf(), e))?;
        let text = String::from_utf8(raw).map_err(|_| DotenvError::InvalidUtf8(path.to_path_buf()))?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        Ok(Self { path: path.to_path_buf(), map: parse(text) })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Parses dotenv text without reading a file (tests, diagnostics).
    pub fn from_text(path: PathBuf, text: &str) -> Self {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        Self { path, map: parse(text) }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.map.get(key).map(String::as_str)
    }
}

/// Parses dotenv text into a map. Later duplicate keys win (last assignment).
pub fn parse(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map(str::trim_start).unwrap_or(line);
        let Some(eq) = line.find('=') else { continue };
        let key = line[..eq].trim();
        let valid_key = !key.is_empty()
            && key.chars().enumerate().all(|(i, c)| c == '_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit()));
        if !valid_key {
            continue;
        }
        map.insert(key.to_string(), parse_value(line[eq + 1..].trim()));
    }
    map
}

fn parse_value(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    if let Some(&q) = chars.first() {
        if q == '"' || q == '\'' {
            // Quoted value: everything up to the matching closing quote is the
            // value; a trailing `# comment` after it is ignored.
            let mut inner: Vec<char> = Vec::new();
            let mut i = 1;
            while i < chars.len() {
                if chars[i] == '\\' && q == '"' && i + 1 < chars.len() {
                    inner.push(chars[i]);
                    inner.push(chars[i + 1]);
                    i += 2;
                    continue;
                }
                if chars[i] == q {
                    return if q == '"' { unescape_double(&inner) } else { inner.iter().collect() };
                }
                inner.push(chars[i]);
                i += 1;
            }
            // Unterminated quote: keep the text as-is.
            return raw[q.len_utf8()..].to_string();
        }
    }
    // Unquoted: strip an inline comment that follows whitespace (`KEY=value # note`).
    match raw.find(" #") {
        Some(i) => raw[..i].trim_end().to_string(),
        None => raw.to_string(),
    }
}

fn unescape_double(chars: &[char]) -> String {
    let mut out = String::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() {
            let c = chars[i + 1];
            match c {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
            i += 2;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quotes_comments_and_keeps_dollars() {
        let m = parse("# c\nA=1\nexport B = \"x y\" # note\nC='$argon2id$v=19$m=19,t=2$abc'\nD=\"a\\\"b\"\nE=\nA=2\nbad key=1\nNOEQ\nF=abc # trailing\nG=\"tab\\there\"\n");
        assert_eq!(m.get("A").map(String::as_str), Some("2"));
        assert_eq!(m.get("B").map(String::as_str), Some("x y"));
        assert_eq!(m.get("C").map(String::as_str), Some("$argon2id$v=19$m=19,t=2$abc"));
        assert_eq!(m.get("D").map(String::as_str), Some("a\"b"));
        assert_eq!(m.get("E").map(String::as_str), Some(""));
        assert_eq!(m.get("F").map(String::as_str), Some("abc"));
        assert_eq!(m.get("G").map(String::as_str), Some("tab\there"));
        assert!(!m.contains_key("bad key"));
        assert!(!m.contains_key("NOEQ"));
    }

    #[test]
    fn loads_from_a_directory_and_reports_missing_files() {
        let dir = std::env::temp_dir().join(format!("radar-dotenv-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(matches!(EnvFile::load_in(&dir), Err(DotenvError::NotFound(_))));
        std::fs::write(dir.join(".env"), "K=\"v\"\n").unwrap();
        let env = EnvFile::load_in(&dir).unwrap();
        assert_eq!(env.get("K"), Some("v"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
