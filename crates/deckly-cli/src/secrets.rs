//! Looks for likely secrets in what `release` would make public. It knows
//! common kinds only: finding nothing does not mean there is nothing. A
//! finding names the rule and the line, never the value.

use std::borrow::Cow;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    pub line: usize,
    pub rule: &'static str,
}

/// The most findings kept for one file.
const MAX_FINDINGS: usize = 20;

struct Token {
    prefix: &'static str,
    /// How many characters follow the prefix at least.
    min: usize,
    kind: Chars,
    rule: &'static str,
}

#[derive(Clone, Copy)]
enum Chars {
    /// Letters and digits.
    Alnum,
    /// Capital letters and digits.
    Upper,
    /// Letters, digits, `-` and `_`.
    Word,
    /// The same with dots.
    Dotted,
}

impl Chars {
    fn has(self, b: u8) -> bool {
        match self {
            Chars::Alnum => b.is_ascii_alphanumeric(),
            Chars::Upper => b.is_ascii_uppercase() || b.is_ascii_digit(),
            Chars::Word => word(b),
            Chars::Dotted => word(b) || b == b'.',
        }
    }
}

const fn token(prefix: &'static str, min: usize, kind: Chars, rule: &'static str) -> Token {
    Token {
        prefix,
        min,
        kind,
        rule,
    }
}

const TOKENS: &[Token] = &[
    token("ghp_", 30, Chars::Alnum, "GitHub token"),
    token("gho_", 30, Chars::Alnum, "GitHub token"),
    token("ghu_", 30, Chars::Alnum, "GitHub token"),
    token("ghs_", 30, Chars::Alnum, "GitHub token"),
    token("ghr_", 30, Chars::Alnum, "GitHub token"),
    token("github_pat_", 22, Chars::Word, "GitHub token"),
    token("glpat-", 20, Chars::Word, "GitLab token"),
    token("AKIA", 16, Chars::Upper, "AWS access key"),
    token("ASIA", 16, Chars::Upper, "AWS access key"),
    token("AIza", 35, Chars::Word, "Google API key"),
    token("GOCSPX-", 20, Chars::Word, "Google client secret"),
    token("xoxb-", 20, Chars::Word, "Slack token"),
    token("xoxp-", 20, Chars::Word, "Slack token"),
    token("xoxa-", 20, Chars::Word, "Slack token"),
    token("xapp-", 20, Chars::Word, "Slack token"),
    token("sk_live_", 16, Chars::Alnum, "Stripe key"),
    token("rk_live_", 16, Chars::Alnum, "Stripe key"),
    token("sk-ant-", 20, Chars::Word, "Anthropic API key"),
    token("sk-proj-", 20, Chars::Word, "OpenAI API key"),
    token("sk-", 40, Chars::Alnum, "API key"),
    token("npm_", 36, Chars::Alnum, "npm token"),
    token("cio", 32, Chars::Alnum, "crates.io token"),
    token("hf_", 30, Chars::Alnum, "Hugging Face token"),
    token("dop_v1_", 40, Chars::Alnum, "DigitalOcean token"),
    token("SG.", 40, Chars::Dotted, "SendGrid key"),
    token("PuTTY-User-Key-File-", 1, Chars::Alnum, "private key"),
];

/// Parts of addresses that carry their own secret.
const HOOKS: &[(&str, &str)] = &[
    ("hooks.slack.com/services/", "Slack webhook"),
    ("discord.com/api/webhooks/", "Discord webhook"),
    ("discordapp.com/api/webhooks/", "Discord webhook"),
];

/// Names that something secret is assigned to.
const NAMES: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "api-key",
    "access_key",
    "access-key",
    "accesskey",
    "private_key",
    "private-key",
    "privatekey",
];

fn word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')
}

/// A file whose name alone says that it holds secrets.
pub fn file_name(path: &str) -> Option<&'static str> {
    let lower = path.to_ascii_lowercase();
    let mut parts = lower.rsplit('/');
    let name = parts.next().unwrap_or_default();
    let folder = parts.next().unwrap_or_default();
    let sample = ["example", "sample", "template", "dist"]
        .iter()
        .any(|s| name.ends_with(s));
    if (name == ".env" || name.starts_with(".env.")) && !sample {
        return Some("environment file");
    }
    if ["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"].contains(&name) {
        return Some("private key file");
    }
    if [".p12", ".pfx", ".jks", ".keystore", ".kdbx", ".ppk"]
        .iter()
        .any(|end| name.ends_with(end))
    {
        return Some("key store file");
    }
    if [
        ".netrc",
        "_netrc",
        ".git-credentials",
        ".pypirc",
        ".htpasswd",
    ]
    .contains(&name)
        || (folder == ".cargo" && ["credentials", "credentials.toml"].contains(&name))
        || (folder == ".aws" && name == "credentials")
        || (folder == ".docker" && name == "config.json")
        || (folder == "gh" && name == "hosts.yml")
    {
        return Some("credentials file");
    }
    None
}

/// The likely secrets in one file, commit or name.
pub fn scan(bytes: &[u8]) -> Vec<Finding> {
    // Windows tools write UTF-16, which hides ASCII text behind zeros.
    let bytes: Cow<[u8]> = if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        Cow::Owned(bytes.iter().copied().filter(|b| *b != 0).collect())
    } else {
        Cow::Borrowed(bytes)
    };
    let text = !bytes.contains(&0);
    let mut found: Vec<Finding> = Vec::new();
    for (i, line) in bytes.split(|b| *b == b'\n').enumerate() {
        let mut rules = Vec::new();
        tokens(line, &mut rules);
        if text {
            assignments(line, &mut rules);
        }
        rules.sort_unstable();
        rules.dedup();
        found.extend(rules.into_iter().map(|rule| Finding { line: i + 1, rule }));
        if found.len() >= MAX_FINDINGS {
            found.truncate(MAX_FINDINGS);
            break;
        }
    }
    found
}

fn tokens(line: &[u8], rules: &mut Vec<&'static str>) {
    for (i, first) in line.iter().enumerate() {
        let rest = line.get(i..).unwrap_or_default();
        match first {
            b'-' if rest.starts_with(b"-----BEGIN ") => {
                let title = rest.get(11..rest.len().min(80)).unwrap_or_default();
                if contains(title, b"PRIVATE KEY") {
                    rules.push("private key");
                }
            }
            b':' if rest.starts_with(b"://") && login(rest.get(3..).unwrap_or_default()) => {
                rules.push("password in an address");
            }
            b'h' | b'd' => {
                for (prefix, rule) in HOOKS {
                    if let Some(after) = rest.strip_prefix(prefix.as_bytes())
                        && after
                            .iter()
                            .take_while(|b| word(**b) || **b == b'/')
                            .count()
                            >= 20
                    {
                        rules.push(rule);
                    }
                }
            }
            _ => {}
        }
        if i > 0 && line.get(i - 1).is_some_and(|b| word(*b)) {
            continue;
        }
        for t in TOKENS {
            if let Some(after) = rest.strip_prefix(t.prefix.as_bytes()) {
                let len = after.iter().take_while(|b| t.kind.has(**b)).count();
                let value = after.get(..len).unwrap_or_default();
                if len >= t.min && !placeholder(value) {
                    rules.push(t.rule);
                    break;
                }
            }
        }
        if rest.starts_with(b"eyJ") && web_token(rest) {
            rules.push("JSON web token");
        }
        if first.is_ascii_digit() && bot_token(rest) {
            rules.push("Telegram bot token");
        }
    }
}

/// `user:password@host`, right after `://`.
fn login(rest: &[u8]) -> bool {
    let end = rest
        .iter()
        .position(|b| {
            matches!(b, b'/' | b'"' | b'\'' | b'`' | b'<' | b'>') || b.is_ascii_whitespace()
        })
        .unwrap_or(rest.len());
    let host = rest.get(..end).unwrap_or_default();
    let Some(at) = host.iter().rposition(|b| *b == b'@') else {
        return false;
    };
    let user = host.get(..at).unwrap_or_default();
    let Some(colon) = user.iter().position(|b| *b == b':') else {
        return false;
    };
    let password = user.get(colon + 1..).unwrap_or_default();
    // `{password}` and `$PASSWORD` are filled in elsewhere.
    !password.is_empty()
        && !password
            .iter()
            .any(|b| matches!(b, b'{' | b'$' | b'%' | b'*'))
        && !placeholder(password)
}

fn web_token(rest: &[u8]) -> bool {
    let len = rest.iter().take_while(|b| Chars::Dotted.has(**b)).count();
    let mut parts = rest.get(..len).unwrap_or_default().split(|b| *b == b'.');
    let (head, body, end) = (parts.next(), parts.next(), parts.next());
    head.is_some_and(|p| p.len() >= 10)
        && body.is_some_and(|p| p.starts_with(b"eyJ") && p.len() >= 10)
        && end.is_some_and(|p| p.len() >= 16)
}

/// `123456789:AA...`, 8 to 10 digits and 35 characters.
fn bot_token(rest: &[u8]) -> bool {
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    (8..=10).contains(&digits)
        && rest
            .get(digits..)
            .and_then(|r| r.strip_prefix(b":AA"))
            .is_some_and(|r| r.iter().take_while(|b| word(**b)).count() == 33)
}

/// `api_key = "..."` and the like, with a value that looks made by a
/// computer.
fn assignments(line: &[u8], rules: &mut Vec<&'static str>) {
    let lower = line.to_ascii_lowercase();
    for name in NAMES {
        let mut from = 0;
        while let Some(at) = lower
            .get(from..)
            .and_then(|rest| rest.windows(name.len()).position(|w| w == name.as_bytes()))
        {
            from += at + name.len();
            if assigned(line.get(from..).unwrap_or_default()) {
                rules.push("password, key or token in plain text");
                return;
            }
        }
    }
}

fn assigned(rest: &[u8]) -> bool {
    // The end of the name, its closing quote, then `:` or `=`.
    let mut i = rest.iter().take_while(|b| word(**b)).count();
    if rest.get(i).is_some_and(|b| matches!(b, b'"' | b'\'')) {
        i += 1;
    }
    i += rest
        .get(i..)
        .unwrap_or_default()
        .iter()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count();
    if !rest.get(i).is_some_and(|b| matches!(b, b':' | b'=')) {
        return false;
    }
    let rest = rest.get(i + 1..rest.len().min(i + 600)).unwrap_or_default();
    // The first quoted text after it, so `KEY: &str = "..."` counts.
    if let Some(open) = rest.iter().position(|b| matches!(b, b'"' | b'\'')) {
        let quote = rest.get(open).copied().unwrap_or_default();
        let value = rest.get(open + 1..).unwrap_or_default();
        let end = value.iter().position(|b| *b == quote);
        return end.is_some_and(|end| random(value.get(..end).unwrap_or_default(), 16));
    }
    // Settings files need no quotes; there the value ends the line.
    let value = rest.trim_ascii();
    let len = value.iter().position(|b| *b == b' ').unwrap_or(value.len());
    let value = value.get(..len).unwrap_or_default();
    !value.contains(&b'.') && random(value, 20)
}

/// Whether a value looks generated instead of written: long, letters and
/// digits mixed, many different characters, and no name or path.
fn random(value: &[u8], min: usize) -> bool {
    let allowed = |b: &u8| word(*b) || matches!(b, b'+' | b'/' | b'=' | b'.' | b'~');
    if value.len() < min
        || value.len() > 512
        || !value.iter().all(allowed)
        || value.starts_with(b"/")
        || value.starts_with(b"./")
        || placeholder(value)
    {
        return false;
    }
    let digits = value.iter().filter(|b| b.is_ascii_digit()).count();
    let lower = value.iter().any(u8::is_ascii_lowercase);
    let upper = value.iter().any(u8::is_ascii_uppercase);
    let mut different: Vec<u8> = value.to_vec();
    different.sort_unstable();
    different.dedup();
    if digits == 0 || !(lower || upper) || different.len() < 8 {
        return false;
    }
    // `com.example.token-2` and `MY_TOKEN_2` are names; a key in one case
    // has several digits.
    (lower && upper) || (digits >= 4 && !value.contains(&b'.'))
}

fn placeholder(value: &[u8]) -> bool {
    let lower = value.to_ascii_lowercase();
    [
        "example",
        "placeholder",
        "changeme",
        "xxxx",
        "your",
        "dummy",
        "0000000",
        "1234567",
    ]
    .iter()
    .any(|p| contains(&lower, p.as_bytes()))
        || ["password", "pass", "pw", "secret", "token"]
            .iter()
            .any(|p| lower == p.as_bytes())
}

fn contains(text: &[u8], part: &[u8]) -> bool {
    text.windows(part.len()).any(|w| w == part)
}

#[cfg(test)]
mod tests {
    use super::*;

    // The values are put together here, so that no scanner takes this file
    // for a leak.
    const RANDOM: &str = "a8Fk2Lq9Zx7Vb3Nm5Tr1Wp6Yc4Hd0Js8Ge2Ku";

    fn rules(text: &str) -> Vec<&'static str> {
        scan(text.as_bytes()).into_iter().map(|f| f.rule).collect()
    }

    #[test]
    fn common_secrets_are_found_with_their_line() {
        for (text, rule) in [
            (format!("x = {}{RANDOM}", "ghp_"), "GitHub token"),
            (format!("{}{RANDOM}", "github_pat_"), "GitHub token"),
            (
                format!("id {}{}", "AKIA", "Q7RZ2MWX9KLT4BVN"),
                "AWS access key",
            ),
            (format!("'{}{RANDOM}'", "sk-ant-"), "Anthropic API key"),
            (format!("{}{RANDOM}", "cio"), "crates.io token"),
            (
                format!("-----BEGIN {} KEY-----", "RSA PRIVATE"),
                "private key",
            ),
            (
                format!("-----BEGIN {} KEY BLOCK-----", "PGP PRIVATE"),
                "private key",
            ),
            (
                format!("https://ada:{}@example.org/x", "hunter2"),
                "password in an address",
            ),
            (
                format!("https://hooks.slack.com/{}/T0A1/B2C3/{RANDOM}", "services"),
                "Slack webhook",
            ),
            (
                format!("12345678{}{}", ":AA", &RANDOM[..33]),
                "Telegram bot token",
            ),
            (
                format!("{}abcdefgh.{}ijklmnop.{RANDOM}", "eyJ", "eyJ"),
                "JSON web token",
            ),
        ] {
            assert_eq!(rules(&text), [rule], "{text}");
            let below = format!("one\ntwo\n{text}\n");
            assert_eq!(scan(below.as_bytes())[0].line, 3);
        }
        for text in [
            format!("const API_KEY: &str = \"{RANDOM}\";"),
            format!("{{\"client_secret\": \"{RANDOM}\"}}"),
            format!("password: '{RANDOM}'"),
            format!("WEATHER_TOKEN={RANDOM}"),
            format!("api-key: {RANDOM} # mine"),
            "let token = \"3f9a1c7be2d04586\";".to_owned(),
        ] {
            assert_eq!(
                rules(&text),
                ["password, key or token in plain text"],
                "{text}"
            );
        }
    }

    #[test]
    fn a_utf_16_file_is_read_too() {
        let mut bytes = vec![0xff, 0xfe];
        for unit in format!("TOKEN={RANDOM}\r\n").encode_utf16() {
            bytes.extend(unit.to_le_bytes());
        }
        assert_eq!(scan(&bytes).len(), 1);
    }

    #[test]
    fn ordinary_plugin_text_is_not_a_secret() {
        for text in [
            "let token = std::env::var(\"MY_SERVICE_TOKEN_2\");",
            "Field::secret(\"api_key\", \"API key\")",
            "const TOKEN_ACTION: &str = \"com.example.clock.token-action2\";",
            "password: String,",
            "api_key = \"your-api-key-goes-here-123\"",
            "secret = \"AKIAIOSFODNN7EXAMPLE\"",
            "GH_TOKEN: ${{ github.token }}",
            "let secret = generate_a_secret_value2();",
            "https://ada@example.org/x",
            "https://{user}:{password}@example.org",
            "checksum = \"3f9a1c7be2d045863f9a1c7be2d045863f9a1c7be2d045863f9a1c7be2d04586\"",
            "uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1",
            "ask-for-something-very-long-indeed-with-many-words",
            "-----BEGIN CERTIFICATE-----",
            "-----BEGIN PUBLIC KEY-----",
        ] {
            assert_eq!(rules(text), Vec::<&str>::new(), "{text}");
        }
    }

    #[test]
    fn file_names_that_hold_secrets() {
        for path in [
            ".env",
            "a/.env.local",
            "id_ed25519",
            "keys/Release.PFX",
            ".cargo/credentials.toml",
            "x/.netrc",
        ] {
            assert!(file_name(path).is_some(), "{path}");
        }
        for path in [
            ".env.example",
            "src/env.rs",
            "id_rsa.pub",
            "credentials.toml",
            "a.pem",
        ] {
            assert!(file_name(path).is_none(), "{path}");
        }
    }
}
