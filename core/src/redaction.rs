use once_cell::sync::Lazy;
use regex::Regex;

/// High-confidence secret shapes — these are nearly always credentials.
/// We redact these aggressively because false positives are rare.
static HIGH_CONFIDENCE_PATTERNS: Lazy<Vec<Regex>> = Lazy::new(|| {
    vec![
        // JSON Web Tokens: three base64url parts, header and payload are JSON objects.
        // First and without a word boundary: GitHub App tokens are ghs_<app id>_<JWT>.
        Regex::new(r#"eyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}"#).unwrap(),
        // OpenAI / Anthropic style API keys
        Regex::new(r#"(?-u:\b)(sk-[A-Za-z0-9][A-Za-z0-9_-]{16,})(?-u:\b)"#).unwrap(),
        // Slack bot, user, app-level and refresh tokens
        Regex::new(r#"(?-u:\b)(xox[abeprs]-[A-Za-z0-9-]{10,}|xapp-\d-[A-Za-z0-9-]{10,})(?-u:\b)"#).unwrap(),
        // GitHub PATs / OAuth / App tokens, including fine-grained PATs
        Regex::new(r#"(?-u:\b)(gh[pousr]_[A-Za-z0-9_]{20,})(?-u:\b)"#).unwrap(),
        Regex::new(r#"(?-u:\b)(github_pat_[A-Za-z0-9_]{20,})(?-u:\b)"#).unwrap(),
        // AWS access keys, long-lived (AKIA) and temporary (ASIA)
        Regex::new(r#"(?-u:\b)((?:AKIA|ASIA)[0-9A-Z]{16})(?-u:\b)"#).unwrap(),
        // Stripe secret and restricted keys
        Regex::new(r#"(?-u:\b)((?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,})(?-u:\b)"#).unwrap(),
        // GitLab personal access tokens
        Regex::new(r#"(?-u:\b)(glpat-[A-Za-z0-9_-]{20,})"#).unwrap(),
        // npm access tokens
        Regex::new(r#"(?-u:\b)(npm_[A-Za-z0-9]{36})(?-u:\b)"#).unwrap(),
        // Hugging Face access tokens
        Regex::new(r#"(?-u:\b)(hf_[A-Za-z0-9]{30,})(?-u:\b)"#).unwrap(),
        // PEM private keys
        Regex::new(r#"-----BEGIN [A-Z ]*PRIVATE KEY(?: BLOCK)?-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY(?: BLOCK)?-----"#).unwrap(),
        // Google API keys
        Regex::new(r#"(?-u:\b)(AIza[0-9A-Za-z_-]{35})"#).unwrap(),
    ]
});

/// Medium-confidence — `password: hunterhunter` style. General memories are
/// always redacted; retrievable credentials belong in the secret vault.
static KV_PATTERNS: Lazy<Vec<Regex>> = Lazy::new(|| {
    vec![
        // password/api_key/token: VALUE or = VALUE, also prefixed env names
        // (DB_PASSWORD=, GITHUB_TOKEN=) and JSON-quoted keys ("password": "...")
        Regex::new(r#"(?i)\b((?:[A-Za-z0-9]+[_-])*(?:api[_-]?key|access[_-]?key|token|secret|password|passwd|pwd|authorization|bearer)(?:[_-][A-Za-z0-9]+)*)\b['\"]?\s*[:=]\s*['\"]?([^'\"\s,;]{8,})"#).unwrap(),
        // camelCase names in JSON, as `aws sts` prints them. Only a quoted value, because
        // code assigns to variables of these names all the time.
        Regex::new(r#"(?i)\b((?:secret_?access_?key|(?:session|access|refresh|auth)token|clientsecret))\b['\"]?\s*[:=]\s*['\"][^'\"\s]{16,}"#).unwrap(),
        // DB_PASS=, PGPASSWORD=
        Regex::new(r#"\b([A-Z0-9_]*(?:PASS|PASSWORD|PASSWD))=['\"]?[^'\"\s;]{4,}"#).unwrap(),
    ]
});

// Masking is permanent, so only a value that looks like a password is masked: ASCII
// with a digit or symbol ("비밀번호는 90일마다 바꾼다" is prose, not a disclosure).
// shortcut: all-Korean or letters-only passwords are missed; the vault is the place for those.
static KOREAN_PASSWORD: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"\b((?:비밀번호|비번|암호)(?:["']?[ \t]*[:=][ \t]*|[은는][ \t]+)["']?)([!-~]{4,}?)(["',;.]*(?:이야|야|이에요|예요|입니다|임)?["',;.!?]*(?:\s|$|[}\])]))"#).unwrap()
});

static BEARER_PATTERN: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?i)\bbearer\s+[A-Za-z0-9._~+/=-]{16,}"#).unwrap());

/// `scheme://user:password@host` keeps the user, masks the password.
static URL_PASSWORD_PATTERN: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?i)(\b[a-z][a-z0-9+.-]*://[^/\s:@]*:)[^\s/'"`,<>]{3,}@"#).unwrap());

/// Redact credentials in general memory text.
///
/// Designed to be safe for code/log content: shell ENV assignments are NOT
/// touched here because users frequently paste configuration snippets they
/// later need to read back. If the line genuinely contains a high-entropy
/// secret it will still be caught by `HIGH_CONFIDENCE_PATTERNS`.
pub fn redact_text(input: &str) -> String {
    let mut output = input.to_string();
    for pattern in HIGH_CONFIDENCE_PATTERNS.iter() {
        output = pattern
            .replace_all(&output, "[REDACTED_SECRET]")
            .to_string();
    }
    for (index, pattern) in KV_PATTERNS.iter().enumerate() {
        // Keep the key visible, mask the value only. `token: CancellationToken` and
        // `token = next_token()` are code: a real token without a digit is rare. A
        // quoted value or an environment name is not code.
        output = pattern
            .replace_all(&output, |caps: &regex::Captures<'_>| {
                let key = caps[1].to_ascii_lowercase();
                let named = ["pass", "pwd", "key"].iter().any(|word| key.contains(word));
                let code = index == 0
                    && !named
                    && caps[1].bytes().any(|b| b.is_ascii_lowercase())
                    && !caps[0][..caps[0].len() - caps[2].len()].ends_with(['"', '\''])
                    && !caps[2].bytes().any(|b| b.is_ascii_digit());
                if code {
                    caps[0].to_string()
                } else {
                    format!("{}: [REDACTED]", &caps[1])
                }
            })
            .into_owned();
    }
    output = KOREAN_PASSWORD
        .replace_all(&output, |caps: &regex::Captures<'_>| {
            let secret = caps[2]
                .bytes()
                .any(|b| b.is_ascii_digit() || b"!@#$%^&*+~?".contains(&b));
            if secret && !caps[2].contains("[REDACTED]") {
                format!("{}[REDACTED]{}", &caps[1], &caps[3])
            } else {
                caps[0].to_string()
            }
        })
        .into_owned();
    output = BEARER_PATTERN
        .replace_all(&output, "Bearer [REDACTED]")
        .to_string();
    URL_PASSWORD_PATTERN
        .replace_all(&output, "${1}[REDACTED]@")
        .to_string()
}

/// Return true when the input contains at least one high-confidence secret.
/// Used by the auto-classifier to nudge chunks into the secrets vault.
pub fn looks_like_secret(input: &str) -> bool {
    HIGH_CONFIDENCE_PATTERNS
        .iter()
        .any(|pattern| pattern.is_match(input))
}

#[cfg(test)]
mod tests {
    use super::{looks_like_secret, redact_text};

    #[test]
    fn redacts_common_secret_shapes() {
        let text = "OPENAI_API_KEY=sk-abcdefghijklmnopqrstuvwxyz\npassword: hunterhunter";
        let redacted = redact_text(text);
        // High-confidence pattern catches sk- prefix
        assert!(!redacted.contains("abcdefghijklmnopqrstuvwxyz"));
        // KV pattern catches password: VALUE
        assert!(!redacted.contains("hunterhunter"));
    }

    #[test]
    fn redacts_korean_password_assignments_and_disclosures() {
        for (input, expected) in [
            ("비밀번호: example98765", "비밀번호: [REDACTED]"),
            ("암호=example98765", "암호=[REDACTED]"),
            ("비번은 0731 입니다", "비번은 [REDACTED] 입니다"),
            ("비번은 example!98이야.", "비번은 [REDACTED]이야."),
            ("비밀번호는 Mango!23", "비밀번호는 [REDACTED]"),
            ("암호는 'Mango!23'", "암호는 '[REDACTED]'"),
            (
                r#"{"비밀번호": "example98765"}"#,
                r#"{"비밀번호": "[REDACTED]"}"#,
            ),
            (
                "비번: example12, 암호 = example34",
                "비번: [REDACTED], 암호 = [REDACTED]",
            ),
        ] {
            assert_eq!(redact_text(input), expected, "{input}");
            assert_eq!(redact_text(expected), expected, "repeat: {input}");
        }
    }

    #[test]
    fn preserves_korean_password_discussion() {
        for input in [
            "비밀번호를 바꿨다",
            "비밀번호 변경 후 재로그인",
            "비밀번호: 없음",
            "비밀번호: 없음. 다음 단계로 이동",
            "비번: 없어요!",
            "암호는 설정했습니다.",
            "암호=미설정",
            "비번은 없다",
            "비번은 자주 바꿔야 한다",
            "비밀번호는 공유하지 마세요",
            "비밀번호는 8자 이상이어야 합니다",
            "비밀번호는 잊어버렸어요",
            "암호는 설정하지 않았다",
            "암호화 설정을 바꿨다",
            "비밀번호:\n다음 항목을 확인한다",
            "비밀번호는 [REDACTED]",
            "비밀번호는 90일마다 바꾸라는 규칙을 폐기했다.",
            "비밀번호는 12글자 이상으로 정해 주세요.",
            "비밀번호는 8~16자 사이여야 합니다.",
            "비밀번호는 2단계 인증과 함께 사용해야 합니다.",
            "비밀번호는 영문·숫자·기호를 섞어서 만들어야 해요.",
            "비밀번호는 재설정됨.",
            "비번은 몰라.",
            "암호는 뭐였지?",
            "암호는 AES 방식으로 보호한다.",
            "비밀번호는 Git에 올리면 안 돼요.",
            "비밀번호는 SHA-256으로 저장하지 말자.",
            "비밀번호는 \"설정 > 계정 > 보안\"에서 변경한다.",
            "비밀번호: 확인 필요",
            "비밀번호: 발급 후 바로 변경할 것.",
            "암호: 설정 안 함",
            "오늘 비번은 3조야.",
            "다음 비번은 12월 25일이야.",
        ] {
            assert_eq!(redact_text(input), input);
        }
    }

    #[test]
    fn preserves_ordinary_env_lines_without_secrets() {
        // ENV assignments without high-entropy values should survive — users
        // routinely paste config they need to read back.
        let text = "DATABASE_URL=postgres://app@localhost/dev\nPORT=8080";
        let redacted = redact_text(text);
        assert!(redacted.contains("postgres://app@localhost/dev"));
        assert!(redacted.contains("PORT=8080"));
    }

    #[test]
    fn redacts_prefixed_quoted_bearer_and_url_credentials() {
        let text = "DB_PASSWORD=hunter2hunter2\nGITHUB_TOKEN=abcdefgh12345678\n\
                    {\"password\": \"quotedsecret1\"}\nAuthorization: Bearer abcdefghijklmnop1234\n\
                    postgres://app:dbpass123@localhost/dev\ngithub_pat_11ABCDEFG0123456789abcdef";
        let redacted = redact_text(text);
        for secret in [
            "hunter2hunter2",
            "abcdefgh12345678",
            "quotedsecret1",
            "abcdefghijklmnop1234",
            "dbpass123",
            "11ABCDEFG0123456789abcdef",
        ] {
            assert!(!redacted.contains(secret), "{secret} leaked: {redacted}");
        }
        assert!(redacted.contains("postgres://app:[REDACTED]@localhost/dev"));
        assert!(redact_text("max_tokens: 4096").contains("4096"));
    }

    #[test]
    fn redacts_vendor_token_shapes_without_touching_lookalikes() {
        let secrets = [
            concat!(
                "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9",
                ".eyJzdWIiOiIxMjM0NTY3ODkwIn0",
                ".dBjftJeZ4CVPmB92K27uhbUJU1p1r_wW1gFWFOEjXk"
            ),
            concat!("sk_live_", "51H8abcDEFghiJKLmnoPQRstu"),
            concat!("sk_test_", "51H8abcDEFghiJKLmnoPQRstu"),
            concat!("rk_live_", "51H8abcDEFghiJKLmnoPQRstu"),
            concat!("glpat-", "AbCdEfGhIjKlMnOpQrSt"),
            concat!("npm_", "abcdefghijklmnopqrstuvwxyz0123456789"),
            concat!("hf_", "abcdefghijklmnopqrstuvwxyzABCDEFGH"),
            concat!("xapp-1-", "A0123456789-1234567890123-abcdef0123456789"),
            concat!("xoxb-", "123456789012-abcdefghijklmnop"),
            concat!("ASIA", "IOSFODNN7EXAMPLE"),
            concat!("github_pat_", "11ABCDEFG0123456789abcdef"),
        ];
        for secret in secrets {
            let redacted = redact_text(&format!("deploy with {secret} today"));
            assert_eq!(redacted, "deploy with [REDACTED_SECRET] today", "{secret}");
            assert!(looks_like_secret(secret), "{secret}");
        }
        let ordinary = "hf_hub_download(repo) uses npm_config_registry; sk_live_ is a prefix, \
                        eyJ alone is not a token, ASIA Pacific, glpat- docs, xapp-store, \
                        pk_live_51H8abcDEFghiJKLmnoPQRstu is publishable";
        assert_eq!(redact_text(ordinary), ordinary);
        let packages = "apt install xapp-sn-watcher xapp-symbolic-icons";
        assert_eq!(redact_text(packages), packages);
        // Korean particles follow a token with no space.
        assert_eq!(
            redact_text(concat!(
                "토큰은 hf_",
                "abcdefghijklmnopqrstuvwxyzABCDEFGH입니다"
            )),
            "토큰은 [REDACTED_SECRET]입니다"
        );
        assert_eq!(
            redact_text(concat!("sk_live_", "51H8abcDEFghiJKLmnoPQRstu로 결제")),
            "[REDACTED_SECRET]로 결제"
        );
    }

    #[test]
    fn redacts_shapes_that_used_to_slip_through() {
        let jwt = concat!(
            "eyJhbGciOiJIUzI1NiJ9",
            ".eyJzdWIiOiIxMjM0NTY3ODkwIn0",
            ".dBjftJeZ4CVPmB92K27uhbUJ"
        );
        for (input, expected) in [
            (format!("ghs_1234567_{jwt}"), "ghs_1234567_[REDACTED_SECRET]"),
            ("redis://:q8Zr5tYw@cache:6379/0".into(), "redis://:[REDACTED]@cache:6379/0"),
            ("postgres://app:Summer@2026x@db/x".into(), "postgres://app:[REDACTED]@db/x"),
            ("PGPASSWORD=q8Zr5tYw psql".into(), "PGPASSWORD: [REDACTED] psql"),
            (
                r#""SecretAccessKey": "wJalrXUtnFEMI/K7MDENG""#.into(),
                r#""SecretAccessKey: [REDACTED]""#,
            ),
            (
                "-----BEGIN ENCRYPTED PRIVATE KEY-----\nMIIFHDBO\n-----END ENCRYPTED PRIVATE KEY-----".into(),
                "[REDACTED_SECRET]",
            ),
        ] {
            assert_eq!(redact_text(&input), expected, "{input}");
        }
        for human in [
            "JWT_SECRET=correcthorsebattery",
            r#"client_secret: "correcthorsebattery""#,
        ] {
            assert!(!redact_text(human).contains("battery"), "{human}");
        }
        for code in [
            "cancel_token: CancellationToken,",
            "const token = getTokenFromHeader(req);",
            r#""redis://a:6379","x@y""#,
        ] {
            assert_eq!(redact_text(code), code);
        }
    }

    #[test]
    fn identifies_pat_shapes() {
        assert!(looks_like_secret(
            "ghp_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA1234"
        ));
        assert!(looks_like_secret("sk-abcdefghijklmnopqrstuvwx"));
        assert!(!looks_like_secret("just a normal sentence"));
    }
}
