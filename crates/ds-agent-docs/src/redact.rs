//! Redaction and text hygiene shared by the `audit` and `collect` commands.
//!
//! Port of the Python helpers' `redact()`, `fold()` and `clip()` plus the
//! hygiene pattern set used to flag instruction files that carry secrets.
//!
//! Held literals (token prefixes, home roots and the PEM header) are assembled
//! at runtime so this source file never carries a raw token prefix or a
//! home-root literal. Only [`regex::Regex`] is used: every pattern is
//! linear-time, and Python's single lookbehind is expressed as a capture-group
//! boundary.

use std::sync::OnceLock;

use regex::Regex;

/// GitHub's classic token prefix; assembled so the file holds no raw prefix.
fn token_prefix() -> String {
    String::from("gh")
}

/// GitHub fine-grained personal-access-token prefix.
fn github_pat() -> String {
    ["git", "hub", "_pat_"].concat()
}

/// Shopify access-token prefix family.
fn shopify_token() -> String {
    ["shp", "(?:at|ca|pa|ss)_"].concat()
}

/// macOS home root.
fn home_users() -> String {
    ["/", "Users"].concat()
}

/// Linux home root.
fn home_root() -> String {
    ["/", "home"].concat()
}

/// PEM private-key block opening marker.
fn pem_begin() -> String {
    ["-----", "BEGIN "].concat()
}

/// PEM private-key block closing marker.
fn pem_end() -> String {
    ["-----", "END "].concat()
}

/// Candidate `bearer <value>` / `bearer: <value>` assignment pattern.
const BEARER_ASSIGNMENT_PATTERN: &str = r"(?i)\b(bearer)(\s*[:=]\s*|\s+)(\S{6,})";

/// Candidate `key: <value>` / `key=<value>` assignment pattern.
const KEY_ASSIGNMENT_PATTERN: &str =
    r"(?i)\b(token|password|passwd|secret|api[_-]?key)\b(\s*[:=]\s*)(\S{6,})";

/// Every pattern family used for redaction and hygiene checks.
///
/// `secrets` holds the two Python secret patterns in their original order; the
/// first one carries a leading boundary group because the regex crate rejects
/// lookbehind.
#[derive(Debug)]
pub struct HygienePatterns {
    /// Home-directory path.
    pub home_path: Regex,
    /// PEM private-key block, including an unterminated one.
    pub pem_key: Regex,
    /// JSON Web Token.
    pub jwt: Regex,
    /// Credentials embedded in a URL.
    pub url_credentials: Regex,
    /// Email address.
    pub email: Regex,
    /// Candidate secret regexes: token prefixes and candidate `bearer`/`key: value`
    /// assignments. The regexes match candidate assignments; `has_hygiene_hit`
    /// and `redact` filter bearer prose and repo-path false positives before
    /// flagging or replacing them.
    pub secrets: [Regex; 2],
}

impl HygienePatterns {
    fn build() -> Self {
        let token = token_prefix();
        let mut alternatives = Vec::new();
        alternatives.push("sk-[A-Za-z0-9_-]{16,}".to_string());
        alternatives.push(format!("{token}p_[A-Za-z0-9]{{20,}}"));
        alternatives.push(format!("{token}[ousr]_[A-Za-z0-9]{{20,}}"));
        alternatives.push(format!("{}[A-Za-z0-9_]{{20,}}", github_pat()));
        alternatives.push(format!("{}[A-Za-z0-9_]{{16,}}", shopify_token()));
        alternatives.push("xox[abpr]-[A-Za-z0-9-]{10,}".to_string());
        alternatives.push("AKIA[0-9A-Z]{16}".to_string());
        alternatives.push("AIza[0-9A-Za-z_-]{30,}".to_string());
        let secrets_primary = format!("(^|[^A-Za-z0-9_-])({})", alternatives.join("|"));
        let secrets_assignment = format!(
            "(?:{})|(?:{})",
            BEARER_ASSIGNMENT_PATTERN, KEY_ASSIGNMENT_PATTERN
        );
        let pem_key = format!(
            r"(?s){}[A-Z0-9 ]*PRIVATE KEY-----.*?(?:{}[A-Z0-9 ]*PRIVATE KEY-----|\z)",
            pem_begin(),
            pem_end()
        );
        let home_path = format!("(?:{}|{})/[^/\\s\"'`]+", home_users(), home_root());

        Self {
            home_path: compile(&home_path),
            pem_key: compile(&pem_key),
            jwt: compile(r"\beyJ[A-Za-z0-9_-]{4,}\.[A-Za-z0-9_-]{4,}\.[A-Za-z0-9_-]{4,}"),
            url_credentials: compile(r"(?i)\b([a-z][a-z0-9+.\-]*://)[^/\s:@]+:[^/\s@]+@"),
            email: compile(r"\b[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}\b"),
            secrets: [compile(&secrets_primary), compile(&secrets_assignment)],
        }
    }
}

fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("redaction pattern must compile")
}

/// The redaction/hygiene patterns, compiled once per process.
pub fn patterns() -> &'static HygienePatterns {
    static PATTERNS: OnceLock<HygienePatterns> = OnceLock::new();
    PATTERNS.get_or_init(HygienePatterns::build)
}

/// Common auth/docs prose nouns that follow `bearer` in English text.
const BEARER_PROSE_WORDS: [&str; 67] = [
    "token",
    "tokens",
    "webhook",
    "webhooks",
    "auth",
    "authentication",
    "authorization",
    "header",
    "headers",
    "credential",
    "credentials",
    "scheme",
    "schemes",
    "string",
    "strings",
    "value",
    "values",
    "prefix",
    "prefixes",
    "format",
    "formats",
    "flow",
    "flows",
    "grant",
    "grants",
    "access",
    "session",
    "sessions",
    "request",
    "requests",
    "middleware",
    "strategy",
    "mechanism",
    "validation",
    "verification",
    "extraction",
    "parsing",
    "check",
    "checks",
    "guard",
    "guards",
    "mode",
    "modes",
    "type",
    "types",
    "field",
    "fields",
    "claim",
    "claims",
    "scope",
    "scopes",
    "secret",
    "secrets",
    "key",
    "keys",
    "client",
    "clients",
    "server",
    "endpoint",
    "endpoints",
    "route",
    "routes",
    "payload",
    "signature",
    "refresh",
    "rotation",
    "revocation",
];

/// Prose punctuation trimmed around a word following `bearer`; `<` and `>`
/// are deliberately absent so placeholders like `Bearer <token>` stay secret.
const BEARER_PROSE_PUNCTUATION: [char; 17] = [
    ',', ';', '.', ':', '!', '?', ')', ']', '}', '(', '[', '{', '"', '\'', '`', '*', '_',
];

/// Non-secret source, doc and config extensions accepted in repo citations.
const REPO_FILE_EXTENSIONS: [&str; 30] = [
    ".rs", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".svelte", ".py", ".go", ".rb", ".php",
    ".sql", ".json", ".jsonc", ".yaml", ".yml", ".toml", ".md", ".mdx", ".sh", ".bash", ".zsh",
    ".css", ".html", ".xml", ".txt", ".cfg", ".ini", ".mdc",
];

/// Quotes/backticks trimmed around a repo path citation.
const PATH_QUOTES: [char; 3] = ['`', '"', '\''];

/// Trailing punctuation trimmed from a repo path citation.
const PATH_TRAILING_PUNCTUATION: [char; 8] = [',', ';', '.', ')', ']', '}', '`', '"'];

/// Trailing line, column or range suffix on a repo path citation.
fn repo_line_suffix() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"(?i)(?::\d+(?:[-:]\d+)?|#L\d+(?:-L\d+)?)$")
            .expect("repo line suffix pattern must compile")
    })
}

/// Candidate bearer assignment pattern, compiled once.
fn bearer_assignment_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| compile(BEARER_ASSIGNMENT_PATTERN))
}

/// Candidate key assignment pattern, compiled once.
fn key_assignment_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| compile(KEY_ASSIGNMENT_PATTERN))
}

/// True when `value` is a common English prose word after a bare `bearer`.
fn is_bearer_prose_word(value: &str) -> bool {
    let trimmed = value.trim_matches(|character| BEARER_PROSE_PUNCTUATION.contains(&character));
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    BEARER_PROSE_WORDS.contains(&lower.as_str())
}

/// True when `value` is a safe repository-relative source/doc/config path citation.
fn is_repo_file_path(value: &str) -> bool {
    let mut trimmed = value;
    loop {
        let previous = trimmed;
        trimmed = trimmed.trim_matches(|character| PATH_QUOTES.contains(&character));
        trimmed =
            trimmed.trim_end_matches(|character| PATH_TRAILING_PUNCTUATION.contains(&character));
        if trimmed == previous {
            break;
        }
    }
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.starts_with('~')
        || trimmed.contains("://")
        || trimmed.contains('@')
    {
        return false;
    }
    let without_suffix = repo_line_suffix().replace(trimmed, "");
    if !without_suffix.contains('/') {
        return false;
    }
    let mut segments = without_suffix.split('/');
    let mut leaf = "";
    for segment in &mut segments {
        if segment.is_empty()
            || segment == ".."
            || !segment.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
            })
        {
            return false;
        }
        leaf = segment;
    }
    let lower = leaf.to_ascii_lowercase();
    REPO_FILE_EXTENSIONS
        .iter()
        .any(|extension| lower.len() > extension.len() && lower.ends_with(extension))
}

/// True when a bearer assignment match is a real secret.
///
/// Exempts only a bare `bearer` followed by a prose word with a separator that
/// is neither `:` nor `=`; malformed or missing captures fail closed as secrets.
fn is_real_bearer_secret(caps: &regex::Captures<'_>) -> bool {
    if let (Some(_bearer), Some(sep), Some(value)) = (caps.get(1), caps.get(2), caps.get(3)) {
        let sep = sep.as_str();
        if !sep.contains(':') && !sep.contains('=') && is_bearer_prose_word(value.as_str()) {
            return false;
        }
        return true;
    }
    true
}

/// True when a key assignment match is a real secret.
///
/// Exempts only a `key: path` repo file citation with a `:` separator and no
/// `=`; malformed or missing captures fail closed as secrets.
fn is_real_key_assignment_secret(caps: &regex::Captures<'_>) -> bool {
    if let (Some(_key), Some(sep), Some(value)) = (caps.get(1), caps.get(2), caps.get(3)) {
        let sep = sep.as_str();
        if sep.contains(':') && !sep.contains('=') && is_repo_file_path(value.as_str()) {
            return false;
        }
        return true;
    }
    true
}

/// True when `line` carries a real assignment secret.
fn has_assignment_secret(line: &str) -> bool {
    bearer_assignment_pattern()
        .captures_iter(line)
        .any(|caps| is_real_bearer_secret(&caps))
        || key_assignment_pattern()
            .captures_iter(line)
            .any(|caps| is_real_key_assignment_secret(&caps))
}

/// Redact only real assignment secrets in `text`.
///
/// The bearer pass runs before the key-assignment pass so exempt bearer prose
/// leaves the trailing `token:`/`secret` key visible to the key pass, while a
/// nested `token: Bearer <value>` is redacted as a bearer secret first and then
/// collapsed by the key pass.
fn redact_assignments(text: &str) -> String {
    let after_bearer = bearer_assignment_pattern()
        .replace_all(text, |caps: &regex::Captures<'_>| {
            if is_real_bearer_secret(caps) {
                "[REDACTED]".to_string()
            } else {
                caps[0].to_string()
            }
        })
        .into_owned();
    key_assignment_pattern()
        .replace_all(&after_bearer, |caps: &regex::Captures<'_>| {
            if is_real_key_assignment_secret(caps) {
                "[REDACTED]".to_string()
            } else {
                caps[0].to_string()
            }
        })
        .into_owned()
}

/// True when `line` carries a secret, an embedded URL credential, a JWT, a PEM
/// private key or a home path. Email addresses are intentionally not hygiene
/// hits (they are redacted in output but not flagged as files to fix).
pub fn has_hygiene_hit(line: &str) -> bool {
    let patterns = patterns();
    patterns.home_path.is_match(line)
        || patterns.pem_key.is_match(line)
        || patterns.jwt.is_match(line)
        || patterns.url_credentials.is_match(line)
        || patterns.secrets[0].is_match(line)
        || has_assignment_secret(line)
}

/// Replace every match, repeating until the text stops changing.
///
/// The group-boundary form of the secret pattern can consume a boundary
/// character, so a single pass is not always exhaustive. Each pass only shrinks
/// the text, which makes the loop terminate; the cap is a defensive guard.
fn replace_until_stable(pattern: &Regex, text: &str, replacement: &str) -> String {
    let mut current = text.to_string();
    for _ in 0..64 {
        let next = pattern.replace_all(&current, replacement).into_owned();
        if next == current {
            return next;
        }
        current = next;
    }
    current
}

/// Redact secrets, credentials, emails and home paths from `value`.
pub fn redact(value: &str) -> String {
    let patterns = patterns();
    let mut text = value.to_string();
    text = patterns
        .pem_key
        .replace_all(&text, "[REDACTED]")
        .into_owned();
    text = patterns.jwt.replace_all(&text, "[REDACTED]").into_owned();
    text = patterns
        .url_credentials
        .replace_all(&text, "${1}[REDACTED]@")
        .into_owned();
    text = patterns.email.replace_all(&text, "[REDACTED]").into_owned();
    text = replace_until_stable(&patterns.secrets[0], &text, "${1}[REDACTED]");
    text = redact_assignments(&text);
    text = patterns
        .home_path
        .replace_all(&text, "[REDACTED]")
        .into_owned();
    text
}

/// Whitespace-folded text used for quote matching.
pub fn fold(value: &str) -> String {
    static WHITESPACE: OnceLock<Regex> = OnceLock::new();
    let whitespace = WHITESPACE.get_or_init(|| compile(r"\s+"));
    whitespace.replace_all(value, " ").trim().to_string()
}

/// Collapse whitespace and truncate to at most `limit` Unicode scalar values,
/// ending an over-long value with `…` (so the result is exactly `limit` chars).
pub fn clip(text: &str, limit: usize) -> String {
    let folded = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if folded.chars().count() <= limit {
        return folded;
    }
    let keep = limit.saturating_sub(1);
    let mut clipped: String = folded.chars().take(keep).collect();
    clipped.push('…');
    clipped
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a fake credential without leaving the literal in this source file.
    fn fake(prefix_parts: &[&str], fill: char, len: usize) -> String {
        let mut value = prefix_parts.concat();
        value.extend(std::iter::repeat_n(fill, len));
        value
    }

    fn assert_redacted(sample: &str, literal: &str) {
        let redacted = redact(sample);
        assert!(
            redacted.contains("[REDACTED]"),
            "{sample:?} produced {redacted:?}"
        );
        assert!(!redacted.contains(literal), "{redacted:?} kept {literal:?}");
    }

    #[test]
    fn redacts_sk_tokens() {
        let token = fake(&["sk-"], 'a', 24);
        assert_eq!(redact(&token), "[REDACTED]");
        assert_redacted(&format!("key {token} here"), &token);
    }

    #[test]
    fn redacts_github_classic_tokens() {
        for family in ["p_", "o_", "u_", "s_", "r_"] {
            let token = fake(&["gh", family], 'b', 24);
            assert_eq!(redact(&token), "[REDACTED]", "{token:?}");
        }
    }

    #[test]
    fn redacts_github_fine_grained_tokens() {
        let token = fake(&["git", "hub", "_pat_"], 'c', 24);
        assert_eq!(redact(&token), "[REDACTED]");
    }

    #[test]
    fn redacts_shopify_tokens() {
        for family in ["at_", "ca_", "pa_", "ss_"] {
            let token = fake(&["shp", family], 'd', 24);
            assert_eq!(redact(&token), "[REDACTED]", "{token:?}");
        }
    }

    #[test]
    fn redacts_slack_tokens() {
        for family in ["b-", "p-", "a-", "r-"] {
            let token = fake(&["xox", family], 'e', 12);
            assert_eq!(redact(&token), "[REDACTED]", "{token:?}");
        }
    }

    #[test]
    fn redacts_aws_and_google_api_keys() {
        let aws = format!("{}{}", "AKIA", "ABCDEFGHIJKLMNOP");
        assert_eq!(redact(&aws), "[REDACTED]");
        let google = fake(&["AIza"], 'f', 35);
        assert_eq!(redact(&google), "[REDACTED]");
    }

    #[test]
    fn redacts_bearer_and_assignment_secrets() {
        let bearer = format!("Authorization: Bearer {}", "abcdefgh");
        assert!(redact(&bearer).contains("[REDACTED]"));
        assert!(!redact(&bearer).contains("abcdefgh"));
        for assignment in [
            "token: abcdef123",
            "password=supersecret1",
            "passwd: hunter2hunter2",
            "secret: abcdef123",
            "api_key=abc123456",
            "api-key: abc123456",
        ] {
            let redacted = redact(assignment);
            assert!(
                redacted.contains("[REDACTED]"),
                "{assignment:?} produced {redacted:?}"
            );
            assert!(!redacted.contains("abcdef123"));
        }
    }

    #[test]
    fn redacts_pem_private_key_blocks() {
        let begin = ["-----", "BEGIN ", "PRIVATE KEY-----"].concat();
        let end = ["-----", "END ", "PRIVATE KEY-----"].concat();
        let body = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASC";
        let pem = [begin.clone(), body.to_string(), end].join("\n");
        assert_eq!(redact(&pem), "[REDACTED]");
        let rsa_begin = ["-----", "BEGIN ", "RSA PRIVATE KEY-----"].concat();
        let rsa_end = ["-----", "END ", "RSA PRIVATE KEY-----"].concat();
        assert_eq!(
            redact(&[rsa_begin, body.to_string(), rsa_end].join("\n")),
            "[REDACTED]"
        );
        // An unterminated block is redacted to the end of the text.
        let truncated = [begin, body.to_string()].join("\n");
        assert_eq!(redact(&truncated), "[REDACTED]");
    }

    #[test]
    fn redacts_jwts() {
        let jwt = [
            format!("eyJ{}", "a".repeat(10)),
            "b".repeat(10),
            "c".repeat(10),
        ]
        .join(".");
        assert_eq!(redact(&jwt), "[REDACTED]");
    }

    #[test]
    fn redacts_url_credentials() {
        let url = format!("{}user:{}@example.com/path", "https://", "s3cretpass");
        assert_eq!(
            redact(&url),
            format!("{}[REDACTED]@example.com/path", "https://")
        );
    }

    #[test]
    fn redacts_email_addresses() {
        assert_eq!(redact("mail alice@example.com."), "mail [REDACTED].");
        assert_eq!(redact("a.b+c@sub.example.co"), "[REDACTED]");
    }

    #[test]
    fn redacts_home_paths() {
        for root in [home_users(), home_root()] {
            let path = format!("{root}/alice/secret");
            let redacted = redact(&path);
            assert_eq!(redacted, "[REDACTED]/secret");
            assert!(!redacted.contains("alice"));
        }
    }

    #[test]
    fn keeps_prose_and_embedded_prefixes_intact() {
        for prose in [
            "Keep the token budget under 5,000.",
            "Enforce a 5,000-token budget for root memory.",
            "Never commit secret files to git.",
            "Use argon2 for password hashing.",
            "See #high-risk-decision-protocol for details.",
        ] {
            assert_eq!(redact(prose), prose);
        }
        // A prefix glued to a longer identifier is not a boundary match.
        let glued = format!("x{}", fake(&["sk-"], 'a', 24));
        assert_eq!(redact(&glued), glued);
    }

    #[test]
    fn redacts_every_secret_in_a_dense_line() {
        let first = fake(&["sk-"], 'a', 24);
        let second = fake(&["gh", "p_"], 'b', 24);
        let redacted = redact(&format!("{first},{second}"));
        assert_eq!(redacted, "[REDACTED],[REDACTED]");
    }

    #[test]
    fn has_hygiene_hit_flags_each_pattern_family() {
        let hits = [
            fake(&["sk-"], 'a', 24),
            fake(&["gh", "p_"], 'b', 24),
            fake(&["git", "hub", "_pat_"], 'c', 24),
            fake(&["shp", "at_"], 'd', 24),
            fake(&["xox", "b-"], 'e', 12),
            format!("{}{}", "AKIA", "ABCDEFGHIJKLMNOP"),
            fake(&["AIza"], 'f', 35),
            "api_key=abcdef123".to_string(),
            "Authorization: Bearer abcdefgh".to_string(),
            [
                format!("eyJ{}", "a".repeat(10)),
                "b".repeat(10),
                "c".repeat(10),
            ]
            .join("."),
            format!("{}/alice/repo", home_users()),
            ["-----", "BEGIN ", "PRIVATE KEY-----"].concat(),
            format!("{}user:pass@host", "https://"),
        ];
        for line in hits {
            assert!(has_hygiene_hit(&line), "{line:?} was not a hygiene hit");
        }
        for line in [
            "Keep the token budget under 5,000.",
            "Use argon2 for password hashing.",
            "mail alice@example.com",
        ] {
            assert!(!has_hygiene_hit(line), "{line:?} was a false hit");
        }
    }

    #[test]
    fn keeps_bearer_prose_and_repo_file_citations_unchanged() {
        for sample in [
            "bearer tokens",
            "bearer tokens,",
            "Bearer token;",
            "bearer webhook",
            "Use bearer tokens in the header",
            "bearer token: src/lib/server/db/schema.ts:710-778",
            "token: src/lib/server/db/schema.ts:710-778",
            "token: src/lib/server/db/schema.ts:710",
            "token: src/lib/server/db/schema.ts#L710-L778",
            "token: src/lib/server/db/schema.ts:710:4",
            "See `token: src/lib/server/db/schema.ts:710-778` here",
            "token: `src/lib/server/db/schema.ts:710-778`",
        ] {
            assert!(!has_hygiene_hit(sample), "{sample:?} was a false hit");
            assert_eq!(redact(sample), sample, "{sample:?} was changed");
        }
    }

    #[test]
    fn redacts_real_assignment_secrets_even_mixed_with_exempt_text() {
        let cases: [(String, &str); 15] = [
            ("Authorization: Bearer abcdefgh".to_string(), "abcdefgh"),
            ("Bearer <token>".to_string(), "<token>"),
            ("bearer: tokens".to_string(), "tokens"),
            ("token: abcdef123".to_string(), "abcdef123"),
            ("bearer token: abcdef123".to_string(), "abcdef123"),
            ("Bearer secret: supersecret1".to_string(), "supersecret1"),
            ("bearer secret = supersecret1".to_string(), "supersecret1"),
            ("token: Bearer abcdefgh".to_string(), "abcdefgh"),
            ("token: src/.ts".to_string(), "src/.ts"),
            ("token=src/lib/server/db/schema.ts".to_string(), "schema.ts"),
            ("token: keys/prod.pem".to_string(), "prod.pem"),
            (format!("token: {}/alice/schema.ts", home_users()), "alice"),
            (
                "token: src/a.ts:10 and token: abcdef123".to_string(),
                "abcdef123",
            ),
            (
                "bearer tokens with Authorization: Bearer abcdefgh".to_string(),
                "abcdefgh",
            ),
            (
                format!("token: src/a.ts:10 and {}/alice/secret", home_users()),
                "alice",
            ),
        ];
        for (sample, literal) in cases {
            assert!(has_hygiene_hit(&sample), "{sample:?} was not a hit");
            let redacted = redact(&sample);
            assert!(
                redacted.contains("[REDACTED]"),
                "{sample:?} produced {redacted:?}"
            );
            assert!(
                !redacted.contains(literal),
                "{sample:?} kept {literal:?} in {redacted:?}"
            );
        }
        assert_eq!(
            redact("bearer tokens with Authorization: Bearer abcdefgh"),
            "bearer tokens with Authorization: [REDACTED]"
        );
        assert_eq!(
            redact("token: src/a.ts:10 and token: abcdef123"),
            "token: src/a.ts:10 and [REDACTED]"
        );
    }

    #[test]
    fn fold_collapses_whitespace() {
        assert_eq!(fold("  a \n\t b  c "), "a b c");
        assert_eq!(fold(""), "");
        assert_eq!(fold("one"), "one");
    }

    #[test]
    fn clip_folds_and_truncates_on_char_boundaries() {
        assert_eq!(clip("short", 10), "short");
        assert_eq!(clip("  many   spaces\nhere ", 50), "many spaces here");
        let long = "x".repeat(20);
        let clipped = clip(&long, 10);
        assert_eq!(clipped.chars().count(), 10);
        assert!(clipped.ends_with('…'));
        let unicode = clip("日本語テキスト", 4);
        assert_eq!(unicode, "日本語…");
        assert_eq!(unicode.chars().count(), 4);
    }
}
