use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

pub const ALLOW_NONSECRET_MARKER: &str = "<!-- sb-allow-nonsecret -->";

/// A secret detection finding. Deliberately omits the matched text so secret
/// values can never leak into logs, errors, or serialized responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretFinding {
    pub rule: String,
    pub description: String,
    pub line: usize,
    pub column: usize,
}

impl std::fmt::Display for SecretFinding {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.line == 0 {
            write!(formatter, "{} ({})", self.description, self.rule)
        } else {
            write!(
                formatter,
                "line {}, col {}: {} ({})",
                self.line, self.column, self.description, self.rule
            )
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ScanOptions {
    /// Whether an existing inline `<!-- sb-allow-nonsecret -->` marker skips a
    /// line. Must remain `false` for agent/MCP writes so agents cannot bypass
    /// the secret scanner.
    pub allow_inline_override: bool,
}

struct SecretPattern {
    rule: &'static str,
    description: &'static str,
    regex: Regex,
    value_group: Option<usize>,
}

#[cfg(test)]
const SECRET_PATTERN_COUNT: usize = 22;

static SECRET_PATTERNS: LazyLock<Vec<SecretPattern>> = LazyLock::new(|| {
    let definitions: &[(&str, &str, &str, Option<usize>)] = &[
        (
            "private_key_block",
            "Private key block header detected",
            r"(?-u)(?:-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----|PuTTY-User-Key-File-[0-9]+:|\bAGE-SECRET-KEY-1[QPZRY9X8GF2TVDW0S3JN54KHCE6MUUA7L]{58}\b)",
            None,
        ),
        (
            "anthropic_api_key",
            "Potential Anthropic API key detected",
            r"(?-u)\bsk-ant-[A-Za-z0-9_-]{20,}\b",
            None,
        ),
        (
            "openai_api_key",
            "Potential OpenAI API key detected",
            r"(?-u)\bsk-(?:proj-|svcacct-)?[A-Za-z0-9_-]{20,}\b",
            None,
        ),
        (
            "google_api_key",
            "Potential Google API key detected",
            r"(?-u)\bAIza[0-9A-Za-z_-]{35}\b",
            None,
        ),
        (
            "google_oauth_token",
            "Potential Google OAuth access token detected",
            r"(?-u)\bya29\.[0-9A-Za-z_-]{20,}\b",
            None,
        ),
        (
            "github_token",
            "Potential GitHub token detected",
            r"(?-u)\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{30,}\b",
            None,
        ),
        (
            "github_fine_grained_pat",
            "Potential GitHub fine-grained personal access token detected",
            r"(?-u)\bgithub_pat_[A-Za-z0-9_]{20,}\b",
            None,
        ),
        (
            "gitlab_token",
            "Potential GitLab token detected",
            r"(?-u)\bgl(?:pat|ptt|dt|rt|oas)-[A-Za-z0-9_-]{20,}\b",
            None,
        ),
        (
            "aws_access_key_id",
            "Potential AWS access key ID detected",
            r"(?-u)\b(?:AKIA|ASIA)[0-9A-Z]{16}\b",
            None,
        ),
        (
            "slack_token",
            "Potential Slack token detected",
            r"(?-u)\b(?:xox[baprs]-[A-Za-z0-9-]{10,}|xoxe(?:\.xox[bp])?-[A-Za-z0-9-]{10,})\b",
            None,
        ),
        (
            "webhook_secret_url",
            "Webhook URL with embedded secret token detected",
            r"(?-u)https://(?:hooks\.slack\.com/services/T[A-Z0-9]+/B[A-Z0-9]+/[A-Za-z0-9]+|(?:ptb\.|canary\.)?discord(?:app)?\.com/api/webhooks/[0-9]+/[A-Za-z0-9_-]{20,})",
            None,
        ),
        (
            "stripe_live_key",
            "Potential Stripe live or webhook key detected",
            r"(?-u)\b(?:(?:sk|rk)_live_[0-9A-Za-z]{16,}|whsec_[0-9A-Za-z]{24,})\b",
            None,
        ),
        (
            "huggingface_token",
            "Potential Hugging Face token detected",
            r"(?-u)\bhf_[A-Za-z0-9]{20,}\b",
            None,
        ),
        (
            "package_registry_token",
            "Potential npm or PyPI registry token detected",
            r"(?-u)\b(?:npm_[A-Za-z0-9]{30,}|pypi-[A-Za-z0-9_-]{32,})\b",
            None,
        ),
        (
            "cloud_service_token",
            "Potential SendGrid, DigitalOcean, or Databricks token detected",
            r"(?-u)\b(?:SG\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}|do[po]_v1_[a-f0-9]{64}|dapi[a-f0-9]{32})\b",
            None,
        ),
        (
            "bot_token",
            "Potential Discord or Telegram bot token detected",
            r"(?-u)\b(?:[0-9]{8,10}:AA[A-Za-z0-9_-]{33}|[MN][A-Za-z0-9_-]{23,}\.[A-Za-z0-9_-]{6}\.[A-Za-z0-9_-]{27,})\b",
            None,
        ),
        (
            "jwt_token",
            "Potential JWT token detected",
            r"(?-u)\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b",
            None,
        ),
        (
            "bearer_auth_header",
            "Authorization Bearer token detected",
            r"(?-u:\b)(?i-u:authorization)[ \t]*:[ \t]*(?i-u:bearer)[ \t]+([A-Za-z0-9._~+/=-]{16,})",
            Some(1),
        ),
        (
            "basic_or_token_auth_header",
            "Authorization Basic or Token credential detected",
            r"(?-u:\b)(?i-u:authorization)[ \t]*:[ \t]*(?i-u:basic|token)[ \t]+([A-Za-z0-9._~+/=-]{12,})",
            Some(1),
        ),
        (
            "connection_string_password",
            "Connection string with embedded credentials detected",
            r"(?-u:\b)(?i-u:postgres(?:ql)?|mysql|mariadb|mongodb(?:\+srv)?|redis|rediss|amqp|amqps|https?)://[^/ \t\r\n:@]+:([^/ \t\r\n@]+)@[^ \t\r\n]+",
            Some(1),
        ),
        (
            "url_single_token_credential",
            "URL with embedded token credential detected",
            r"(?-u:\b)(?i-u:https?|git)://([A-Za-z0-9._~+/-]{16,})@[^/ \t\r\n@]+",
            Some(1),
        ),
        (
            "azure_account_key",
            "Potential Azure storage account key detected",
            r"(?-u)\bAccountKey=([A-Za-z0-9+/=]{40,})",
            Some(1),
        ),
    ];

    definitions
        .iter()
        .filter_map(
            |(rule, description, pattern, value_group)| match Regex::new(pattern) {
                Ok(regex) => Some(SecretPattern {
                    rule,
                    description,
                    regex,
                    value_group: *value_group,
                }),
                Err(error) => {
                    log::error!("Invalid secret scanner regex for rule {rule}: {error}");
                    None
                }
            },
        )
        .collect()
});

static KEY_VALUE_ASSIGNMENT_REGEX: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r#"(?:["'`])?([A-Za-z_][A-Za-z0-9_.-]{1,64})(?:["'`])?[ \t]*[:=][ \t]*(?:"([^"\r\n]+)"|'([^'\r\n]+)'|`([^`\r\n]+)`|([^ \t\r\n,;'"`<>]+))"#,
    )
    .ok()
});

static ENTROPY_TOKEN_REGEX: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?-u)[A-Za-z0-9+/=_-]{24,}").ok());

static UUID_REGEX: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i-u)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").ok()
});

const EXTRA_REDACTED_SUFFIXES: &[&str] = &[
    "PWD",
    "PASSWD",
    "APIKEY",
    "AUTH",
    "PRIVATE_KEY",
    "CLIENT_SECRET",
    "SIGNING_KEY",
];

const ENTROPY_CONTEXT_KEYWORDS: &[&str] = &[
    "secret",
    "token",
    "apikey",
    "api_key",
    "api-key",
    "password",
    "passwd",
    "credential",
    "private_key",
    "private-key",
    "bearer",
    "access_key",
    "access-key",
    "client_secret",
    "client-secret",
    "auth_key",
    "auth-key",
];

pub fn scan_filename(relative_path: &str) -> Vec<SecretFinding> {
    let mut findings = Vec::new();
    let path = Path::new(relative_path);

    let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
        return findings;
    };
    let lower_name = file_name.to_ascii_lowercase();

    let forbidden_extensions = [".pem", ".key", ".p12", ".pfx", ".jks", ".kdbx", ".keystore"];
    let forbidden_exact = [
        ".env",
        "id_rsa",
        "id_ed25519",
        "id_ecdsa",
        "id_dsa",
        ".netrc",
        ".npmrc",
        ".pypirc",
        "secrets.json",
        "secrets.yaml",
        "secrets.yml",
        "secrets.toml",
        "secrets.ini",
    ];

    let is_forbidden = lower_name.starts_with(".env.")
        || forbidden_exact.contains(&lower_name.as_str())
        || forbidden_extensions
            .iter()
            .any(|extension| lower_name.ends_with(extension))
        || (lower_name.contains("credentials")
            && (lower_name.ends_with(".json")
                || lower_name.ends_with(".yaml")
                || lower_name.ends_with(".yml")
                || lower_name.ends_with(".toml")
                || lower_name.ends_with(".ini")));

    if is_forbidden {
        findings.push(SecretFinding {
            rule: "forbidden_filename".to_string(),
            description: "Filename matches a forbidden secret or credential file pattern"
                .to_string(),
            line: 0,
            column: 0,
        });
    }

    findings
}

fn strip_invisible_format_chars(input: &str) -> std::borrow::Cow<'_, str> {
    let is_invisible = |character: char| {
        matches!(
            character,
            '\u{00ad}'
                | '\u{200b}'
                | '\u{200c}'
                | '\u{200d}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{2060}'
                | '\u{feff}'
        )
    };
    if input.chars().any(is_invisible) {
        std::borrow::Cow::Owned(
            input
                .chars()
                .filter(|character| !is_invisible(*character))
                .collect(),
        )
    } else {
        std::borrow::Cow::Borrowed(input)
    }
}

pub fn scan_text(text: &str, options: ScanOptions) -> Vec<SecretFinding> {
    let mut findings = Vec::new();
    let mut carried_suspicious_context = false;

    for (line_index, raw_line) in text.lines().enumerate() {
        let line_number = line_index + 1;
        let normalized_cow = strip_invisible_format_chars(raw_line);
        let line = normalized_cow.as_ref();

        if line.contains(ALLOW_NONSECRET_MARKER) {
            carried_suspicious_context = false;
            if options.allow_inline_override {
                continue;
            }
            let column = line
                .find(ALLOW_NONSECRET_MARKER)
                .map(|offset| offset + 1)
                .unwrap_or(1);
            findings.push(SecretFinding {
                rule: "disallowed_allow_marker".to_string(),
                description:
                    "Inline secret-scanner override marker is not permitted in automated writes"
                        .to_string(),
                line: line_number,
                column,
            });
            continue;
        }

        let mut matched_ranges: Vec<(usize, usize)> = Vec::new();

        for pattern in SECRET_PATTERNS.iter() {
            for captures in pattern.regex.captures_iter(line) {
                let Some(full_match) = captures.get(0) else {
                    continue;
                };
                if let Some(group_index) = pattern.value_group
                    && let Some(value_match) = captures.get(group_index)
                    && is_placeholder_value(value_match.as_str())
                {
                    continue;
                }
                if overlaps_existing(&matched_ranges, full_match.start(), full_match.end()) {
                    continue;
                }
                matched_ranges.push((full_match.start(), full_match.end()));
                findings.push(SecretFinding {
                    rule: pattern.rule.to_string(),
                    description: pattern.description.to_string(),
                    line: line_number,
                    column: full_match.start() + 1,
                });
            }
        }

        if let Some(assignment_regex) = KEY_VALUE_ASSIGNMENT_REGEX.as_ref() {
            for captures in assignment_regex.captures_iter(line) {
                let Some(key_match) = captures.get(1) else {
                    continue;
                };
                let value_match = captures
                    .get(2)
                    .or_else(|| captures.get(3))
                    .or_else(|| captures.get(4))
                    .or_else(|| captures.get(5));
                let Some(value_match) = value_match else {
                    continue;
                };

                if !is_suspicious_key_name(key_match.as_str()) {
                    continue;
                };
                let raw_value = value_match.as_str().trim();
                if raw_value.len() < 8 || is_placeholder_value(raw_value) {
                    continue;
                }
                if overlaps_existing(&matched_ranges, value_match.start(), value_match.end()) {
                    continue;
                }
                matched_ranges.push((value_match.start(), value_match.end()));
                findings.push(SecretFinding {
                    rule: "credential_assignment".to_string(),
                    description: "Potential credential or secret value assignment detected"
                        .to_string(),
                    line: line_number,
                    column: key_match.start() + 1,
                });
            }
        }

        let lower_line = line.to_ascii_lowercase();
        let line_has_keyword = ENTROPY_CONTEXT_KEYWORDS
            .iter()
            .any(|keyword| lower_line.contains(keyword));
        let has_suspicious_context = line_has_keyword || carried_suspicious_context;

        if has_suspicious_context && let Some(token_regex) = ENTROPY_TOKEN_REGEX.as_ref() {
            for token_match in token_regex.find_iter(line) {
                if overlaps_existing(&matched_ranges, token_match.start(), token_match.end()) {
                    continue;
                }
                let token = token_match.as_str();
                if is_entropy_exempt(line, token_match.start(), token) {
                    continue;
                }
                let classes = character_class_count(token);
                let entropy = shannon_entropy(token);
                let is_high_entropy = (classes >= 3 && entropy >= 3.8)
                    || (token.len() >= 32
                        && classes >= 2
                        && token.bytes().all(|byte| byte.is_ascii_hexdigit())
                        && entropy >= 3.5);
                if is_high_entropy {
                    matched_ranges.push((token_match.start(), token_match.end()));
                    findings.push(SecretFinding {
                        rule: "high_entropy_secret".to_string(),
                        description:
                            "High-entropy secret-like token detected near sensitive keyword"
                                .to_string(),
                        line: line_number,
                        column: token_match.start() + 1,
                    });
                }
            }
        }

        carried_suspicious_context = line_has_keyword && matched_ranges.is_empty();
    }

    findings
}

fn overlaps_existing(ranges: &[(usize, usize)], start: usize, end: usize) -> bool {
    ranges
        .iter()
        .any(|(existing_start, existing_end)| start < *existing_end && end > *existing_start)
}

fn is_suspicious_key_name(raw_key: &str) -> bool {
    let normalized: String = raw_key
        .chars()
        .map(|character| {
            if character == '-' || character == '.' {
                '_'
            } else {
                character.to_ascii_uppercase()
            }
        })
        .collect();

    // Common non-secret markdown/config keys that end with KEY or TOKEN in prose
    const SAFE_KEY_NAMES: &[&str] = &[
        "PRIMARY_KEY",
        "FOREIGN_KEY",
        "SORT_KEY",
        "PARTITION_KEY",
        "CACHE_KEY",
        "HOTKEY",
        "SHORTCUT_KEY",
        "MAX_TOKENS",
        "TOKEN_COUNT",
        "TOKEN_LIMIT",
        "PUBLIC_KEY",
        "SSH_PUBLIC_KEY",
    ];
    if SAFE_KEY_NAMES.contains(&normalized.as_str()) {
        return false;
    }

    util::redact::should_redact(&normalized)
        || EXTRA_REDACTED_SUFFIXES
            .iter()
            .any(|suffix| normalized.ends_with(suffix))
}

fn is_placeholder_value(raw_value: &str) -> bool {
    let trimmed = raw_value.trim();
    if trimmed.is_empty() {
        return true;
    }

    if (trimmed.starts_with('<') && trimmed.ends_with('>'))
        || trimmed.starts_with("${")
        || trimmed.starts_with("$(")
        || (trimmed.starts_with('$')
            && trimmed[1..]
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '_'))
        || trimmed.starts_with("env:")
    {
        return true;
    }

    if trimmed.chars().all(|character| {
        character == '*' || character == 'x' || character == 'X' || character == '.'
    }) {
        return true;
    }

    let lower = trimmed.to_ascii_lowercase();
    const PLACEHOLDER_TOKENS: &[&str] = &[
        "redacted",
        "[redacted]",
        "changeme",
        "change_me",
        "change-me",
        "placeholder",
        "example",
        "your_token",
        "your-token",
        "your_api_key",
        "your-api-key",
        "your_password",
        "your-password",
        "replace_me",
        "replace-me",
        "dummy",
        "none",
        "null",
        "true",
        "false",
        "pass",
        "password",
        "secret",
        "token",
    ];
    if PLACEHOLDER_TOKENS.contains(&lower.as_str()) {
        return true;
    }

    lower.starts_with("your_")
        || lower.starts_with("your-")
        || lower.starts_with("example_")
        || lower.starts_with("example-")
        || lower.starts_with("placeholder")
        || lower.contains("redacted")
}

fn is_entropy_exempt(line: &str, start: usize, token: &str) -> bool {
    if is_placeholder_value(token) {
        return true;
    }

    if UUID_REGEX
        .as_ref()
        .is_some_and(|regex| regex.is_match(token))
    {
        return true;
    }

    // Pure lowercase/uppercase hex strings of standard hash lengths (SHA-1, SHA-256)
    if (token.len() == 40 || token.len() == 64)
        && token.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return true;
    }

    // Exclude URL host segments immediately following `://`, unless followed by `@` (URL credentials)
    let prefix = &line[..start];
    let after = &line[start + token.len()..];
    !after.starts_with('@')
        && (prefix.ends_with("://") || prefix.ends_with("http://") || prefix.ends_with("https://"))
}

fn character_class_count(token: &str) -> usize {
    let mut has_lower = false;
    let mut has_upper = false;
    let mut has_digit = false;
    let mut has_symbol = false;

    for byte in token.bytes() {
        if byte.is_ascii_lowercase() {
            has_lower = true;
        } else if byte.is_ascii_uppercase() {
            has_upper = true;
        } else if byte.is_ascii_digit() {
            has_digit = true;
        } else {
            has_symbol = true;
        }
    }

    usize::from(has_lower)
        + usize::from(has_upper)
        + usize::from(has_digit)
        + usize::from(has_symbol)
}

fn shannon_entropy(input: &str) -> f64 {
    if input.is_empty() {
        return 0.0;
    }
    let mut counts: HashMap<u8, usize> = HashMap::new();
    for byte in input.bytes() {
        *counts.entry(byte).or_insert(0) += 1;
    }
    let length = input.len() as f64;
    counts.values().fold(0.0, |accumulator, &count| {
        let probability = count as f64 / length;
        accumulator - probability * probability.log2()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_secret_scanner_regexes_compile() {
        assert_eq!(SECRET_PATTERNS.len(), SECRET_PATTERN_COUNT);
        assert!(KEY_VALUE_ASSIGNMENT_REGEX.is_some());
        assert!(ENTROPY_TOKEN_REGEX.is_some());
        assert!(UUID_REGEX.is_some());
    }

    #[test]
    fn detects_fake_provider_keys_without_leaking_secret() {
        let fake_openai = ["sk-", "fake9876543210abcdefghijklm"].concat();
        let fake_github = ["ghp_", "1234567890abcdefghijklmnopqrstuvwxyz"].concat();
        let fake_aws = ["AKIA", "IOSFODNN7EXAMPLE"].concat();
        let fake_pem = ["-----BEGIN ", "RSA PRIVATE KEY-----"].concat();

        let sample = format!(
            "line1: {}\nline2: {}\nline3: {}\nline4: {}\n",
            fake_openai, fake_github, fake_aws, fake_pem
        );

        let findings = scan_text(&sample, ScanOptions::default());
        assert_eq!(findings.len(), 4);

        let serialized = serde_json::to_string(&findings).expect("serialize findings");
        for finding in &findings {
            let formatted = format!("{finding} {finding:?}");
            assert!(!formatted.contains(&fake_openai));
            assert!(!formatted.contains(&fake_github));
            assert!(!formatted.contains(&fake_aws));
            assert!(!formatted.contains(&fake_pem));
        }
        assert!(!serialized.contains(&fake_openai));
        assert!(!serialized.contains(&fake_github));
    }

    #[test]
    fn detects_suspicious_assignments_and_ignores_placeholders() {
        let fake_password = ["SuperS3cret", "Pass!9921"].concat();
        let safe_text =
            "API_KEY=<YOUR_API_KEY>\nDB_PASSWORD=${DB_PASS}\nTOKEN=REDACTED\nmax_tokens: 4096\n";
        assert!(scan_text(safe_text, ScanOptions::default()).is_empty());

        let unsafe_text = format!("DB_PASSWORD=\"{fake_password}\"\n");
        let findings = scan_text(&unsafe_text, ScanOptions::default());
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].rule, "credential_assignment");
        assert!(!findings[0].to_string().contains(&fake_password));
    }

    #[test]
    fn rejects_inline_override_for_automated_writes() {
        let fake_token = ["ghp_", "0987654321abcdefghijklmnopqrstuvwxyz"].concat();
        let text = format!("{fake_token} {ALLOW_NONSECRET_MARKER}\n");

        let automated_findings = scan_text(
            &text,
            ScanOptions {
                allow_inline_override: false,
            },
        );
        assert_eq!(automated_findings.len(), 1);
        assert_eq!(automated_findings[0].rule, "disallowed_allow_marker");

        let manual_findings = scan_text(
            &text,
            ScanOptions {
                allow_inline_override: true,
            },
        );
        assert!(manual_findings.is_empty());
    }

    #[test]
    fn detects_forbidden_filenames() {
        assert!(!scan_filename("shared/.env").is_empty());
        assert!(!scan_filename("projects/demo/.env.local").is_empty());
        assert!(!scan_filename("projects/demo/server.pem").is_empty());
        assert!(!scan_filename("projects/demo/google_credentials.json").is_empty());
        assert!(scan_filename("projects/demo/notes/secret-scanner-design.md").is_empty());
    }

    #[test]
    fn detects_connection_string_with_password_and_high_entropy() {
        let fake_db_url = [
            "postgres://admin:",
            "FakeDbP4ss987!",
            "@db.example.internal:5432/app",
        ]
        .concat();
        let findings = scan_text(&fake_db_url, ScanOptions::default());
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].rule, "connection_string_password");

        let fake_high_entropy = ["custom_secret_val: ", "aB9kL2mN5pQ8rS1tU4vW7xY0z+/"].concat();
        let entropy_findings = scan_text(&fake_high_entropy, ScanOptions::default());
        assert!(!entropy_findings.is_empty());
    }

    #[test]
    fn detects_zero_width_smuggled_tokens_and_expanded_provider_patterns() {
        let smuggled_pat = ["gh", "\u{200b}p_", "fake1234567890abcdefghijklmnop"].concat();
        assert!(
            !scan_text(&smuggled_pat, ScanOptions::default()).is_empty(),
            "zero-width smuggled token must be detected"
        );

        let fake_gitlab = ["glpat-", "fake1234567890abcdef1234"].concat();
        let fake_npm = ["npm_", "fake0123456789abcdefghijklmnopqrstuvwxyz"].concat();
        let fake_google_oauth = ["ya29.", "fake0123456789abcdefghijklmnop"].concat();
        let fake_pgp = ["-----BEGIN ", "PGP PRIVATE KEY BLOCK-----"].concat();
        let fake_age = [
            "AGE-SECRET-KEY-1",
            "FAKEFAKEFAKEFAKEFAKEFAKEFAKEFAKEFAKEFAKEFAKEFAKEFAKEFAKEFA",
        ]
        .concat();
        let fake_url_token = [
            "https://",
            "fakeurltoken9988776655",
            "@github.com/example/repo.git",
        ]
        .concat();

        for sample in [
            fake_gitlab,
            fake_npm,
            fake_google_oauth,
            fake_pgp,
            fake_age,
            fake_url_token,
        ] {
            assert!(
                !scan_text(&sample, ScanOptions::default()).is_empty(),
                "expected expanded secret scanner to detect synthetic pattern"
            );
        }

        let multiline_yaml = ["api_secret:\n  ", "aB9kL2mN5pQ8rS1tU4vW7xY0z+/"].concat();
        assert!(
            !scan_text(&multiline_yaml, ScanOptions::default()).is_empty(),
            "multiline YAML secret value after suspicious key must be detected"
        );
    }
}
