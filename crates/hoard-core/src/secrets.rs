//! Secret-file and secret-line patterns: matching files are never indexed or pushed, matching
//! lines are redacted before indexing.

use std::sync::LazyLock;

use regex::Regex;

/// True for `.env*`, key/keystore files, credential files and anything under `.ssh/` or `.aws/`.
pub fn is_secret_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let mut parts = lower.split(['/', '\\']);
    let name = parts.next_back().unwrap_or_default();
    if parts.any(|d| d == ".ssh" || d == ".aws") {
        return true;
    }
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e);
    name.starts_with(".env")
        || name.ends_with(".env")
        || name.contains(".env.")
        || ["id_rsa", "id_ed25519", "id_ecdsa", "id_dsa"]
            .iter()
            .any(|k| name.starts_with(k))
        || matches!(
            name,
            ".npmrc" | ".netrc" | ".pypirc" | ".git-credentials" | ".pgpass"
        )
        || (name.starts_with("credentials") && ext == "json")
        || matches!(
            ext,
            "pem" | "key" | "p12" | "pfx" | "keystore" | "jks" | "ppk" | "tfvars"
        )
}

static SECRET_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"-----BEGIN [A-Z ]*PRIVATE KEY( BLOCK)?-----",
        r"|AKIA[0-9A-Z]{16}",
        r"|gh[pousr]_[A-Za-z0-9]{36,}",
        r"|github_pat_\w{20,}",
        r"|glpat-[\w-]{20,}",
        r"|xox[abpr]-[A-Za-z0-9-]{10,}",
        r"|sk_live_[A-Za-z0-9]{10,}",
        r"|\bsk-ant-[A-Za-z0-9_-]{20,}",
        r"|\bsk-proj-[A-Za-z0-9_-]{20,}",
        r"|\bsk-[A-Za-z0-9]{32,}",
        r"|AIza[\w-]{35}",
        r"|\bnpm_[A-Za-z0-9]{36}",
        // No whitespace in the value, so prose and `${{ secrets.X }}` placeholders do not match.
        r#"|(?i:api[_-]?key|secret|token|password)['"]?\s*[:=]\s*['"][^'"\s]{12,}['"]"#,
    ))
    .unwrap()
});

/// Unquoted `key = value`. The value's class excludes `$ { < %`, so templates and placeholders
/// never start a match; it must end the token, so `password = cfg.get_password_v2()` is code.
static SECRET_ASSIGN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i:api[_-]?key|secret|token|passw(?:or)?d)['"]?\s*[:=]\s*([A-Za-z0-9/+_.-]{16,})(?:$|[\s'",;])"#,
    )
    .unwrap()
});

fn is_secret_line(line: &str) -> bool {
    SECRET_LINE.is_match(line)
        || SECRET_ASSIGN.captures_iter(line).any(|c| {
            let v = &c[1];
            v.bytes().any(|b| b.is_ascii_alphabetic()) && v.bytes().any(|b| b.is_ascii_digit())
        })
}

/// `text` with every secret-like line replaced by `[redacted]` (line count unchanged), and the
/// 1-based numbers of those lines.
pub fn redact(text: &str) -> (String, Vec<usize>) {
    let mut hits = Vec::new();
    let lines: Vec<&str> = text
        .split('\n')
        .enumerate()
        .map(|(i, l)| {
            if is_secret_line(l) {
                hits.push(i + 1);
                "[redacted]"
            } else {
                l
            }
        })
        .collect();
    (lines.join("\n"), hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flagged(line: &str) -> bool {
        let (out, hits) = redact(&format!("ok\n{line}\nok\n"));
        assert!(hits.is_empty() || out == "ok\n[redacted]\nok\n", "{out}");
        hits == [2]
    }

    #[test]
    fn secret_paths() {
        for p in [
            ".env",
            "a/.env.local",
            "prod.env.local",
            "deploy/prod.env",
            r"C:\x\server.PEM",
            "tls.key",
            "cert.p12",
            "cert.pfx",
            "release.keystore",
            "id_rsa",
            "~/.ssh/id_rsa.pub",
            "id_ed25519",
            "keys/id_ecdsa",
            "id_ecdsa.pub",
            "id_dsa",
            "putty.ppk",
            "credentials.json",
            "credentials-prod.json",
            ".npmrc",
            "web/.netrc",
            ".pypirc",
            ".git-credentials",
            ".pgpass",
            "infra/prod.tfvars",
            ".aws/credentials",
            r"home\.aws\config",
            ".ssh/known_hosts",
            "x/.SSH/config",
        ] {
            assert!(is_secret_path(p), "{p}");
        }
    }

    #[test]
    fn clean_paths() {
        for p in [
            "src/env.rs",
            "src/environment.ts",
            "keys.rs",
            "keyboard.md",
            "credentials.md",
            "aws/credentials.md",
            "docs/id_rsa_howto.md.txt.bak/readme.md",
            "monkey.py",
            "npmrc.md",
            "docs/netrc.md",
            "tfvars.md",
            "src/ssh.rs",
            "src/aws/config.rs",
            "my.ssh.notes/a.md",
        ] {
            assert!(!is_secret_path(p), "{p}");
        }
    }

    // Test secrets are split with concat! so this file itself does not trip the filter.
    #[test]
    fn secret_lines() {
        for line in [
            concat!("-----BEGIN RSA ", "PRIVATE KEY-----"),
            concat!("-----BEGIN ", "PRIVATE KEY-----"),
            concat!("-----BEGIN PGP ", "PRIVATE KEY BLOCK-----"),
            concat!("aws_access_key_id = AKIA", "IOSFODNN7EXAMPLE"),
            concat!("GH=ghp_", "abcdefghijklmnopqrstuvwxyz0123456789"),
            concat!("GH=github_", "pat_11ABCDEFG0123456789_abcdefXYZ"),
            concat!("CI_TOKEN glpat-", "xY12zW34vU56tS78rQ90"),
            concat!("slack: xoxb-", "1234567890-abcdef"),
            concat!("STRIPE=sk_live_", "4eC39HqLyjWDarjtT1zdp7dc"),
            concat!("ANTHROPIC=sk-", "ant-api03-abcDEF123_ghiJKL456-mno"),
            concat!("OPENAI=sk-", "proj-abcDEF123_ghiJKL456-mnoPQR"),
            concat!("OPENAI=sk-", "abcdefghijKLMNOPQRST0123456789uv"),
            concat!("maps: AIza", "SyA1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q"),
            concat!(
                "//registry.npmjs.org/:_authToken=npm_",
                "abcdefghijklmnopqrstuvwxyz0123456789"
            ),
            concat!("api_key = \"", "abcdef123456789\""),
            concat!("  \"apiKey\": \"", "abcdef123456789\""),
            concat!("DB_PASSWORD='", "hunter2hunter2'"),
            concat!("client_secret: \"", "s3cr3t-v4lue-xyz\""),
            concat!("export API_KEY=", "a1b2c3d4e5f6g7h8i9"),
            concat!("auth_token: ", "Zm9vYmFy/MTIz+NDU2.Nzg5"),
            concat!("passwd=", "correct-horse-42-battery"),
            concat!("secret: ", "abcdefgh12345678 # prod"),
        ] {
            assert!(flagged(line), "{line}");
        }
    }

    #[test]
    fn clean_lines() {
        for line in [
            "token = \"\"",
            "password = \"short\"",
            "Use a strong password: at least twelve characters.",
            "let token = read_token(path)?;",
            "token: ${{ secrets.GITHUB_TOKEN }}",
            "secret = \"${{ secrets.NPM }}\"",
            "AKIA is the prefix of AWS access key ids",
            "-----BEGIN PUBLIC KEY-----",
            "-----BEGIN PGP PUBLIC KEY BLOCK-----",
            "sk_test_4eC39HqLyjWDarjtT1zdp7dc",
            "github_pat_ is the prefix of fine-grained tokens",
            "glpat-short",
            "sk-ant-short",
            "sk-proj-short",
            "sk-short",
            "task-abcdefghijKLMNOPQRST0123456789uv",
            "AIza is the Google API key prefix",
            "npm_config_cache=/tmp/npm-cache",
            // Unquoted generic: placeholders, templates, no digit, no letter, too short, code.
            "API_KEY=${API_KEY_FROM_THE_ENVIRONMENT_1}",
            "token: {{ vault_token_value_2024 }}",
            "password = <your-password-here-123>",
            "secret=%SECRET_VALUE_FROM_ENV_1%",
            "api_key = abcdefghijklmnopqrst",
            "token = 12345678901234567890",
            "password = abc123",
            "let password = cfg.get_password_v2_from_env();",
        ] {
            assert!(!flagged(line), "{line}");
        }
    }

    #[test]
    fn redact_keeps_line_count_and_trailing_newline() {
        let text = concat!("a\nkey = AKIA", "IOSFODNN7EXAMPLE\nb\n");
        assert_eq!(redact(text), ("a\n[redacted]\nb\n".into(), vec![2]));
        assert_eq!(redact("a\nb"), ("a\nb".into(), vec![]));
    }
}
