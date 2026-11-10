//! Secret-file and secret-line patterns: matching files are never indexed or pushed.

use std::sync::LazyLock;

use regex::Regex;

/// True for `.env*`, key/keystore files and credential files (by file name only).
pub fn is_secret_path(path: &str) -> bool {
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_ascii_lowercase();
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e);
    name.starts_with(".env")
        || name.ends_with(".env")
        || name.contains(".env.")
        || name.starts_with("id_rsa")
        || name.starts_with("id_ed25519")
        || (name.starts_with("credentials") && ext == "json")
        || matches!(ext, "pem" | "key" | "p12" | "pfx" | "keystore" | "jks")
}

static SECRET_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"-----BEGIN [A-Z ]*PRIVATE KEY-----",
        r"|AKIA[0-9A-Z]{16}",
        r"|gh[pousr]_[A-Za-z0-9]{36,}",
        r"|xox[abpr]-[A-Za-z0-9-]{10,}",
        r"|sk_live_[A-Za-z0-9]{10,}",
        // No whitespace in the value, so prose and `${{ secrets.X }}` placeholders do not match.
        r#"|(?i:api[_-]?key|secret|token|password)['"]?\s*[:=]\s*['"][^'"\s]{12,}['"]"#,
    ))
    .unwrap()
});

/// 1-based number of the first line that looks like a secret.
pub fn find_secret_line(text: &str) -> Option<usize> {
    text.lines()
        .position(|l| SECRET_LINE.is_match(l))
        .map(|i| i + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_paths() {
        for p in [
            ".env",
            "a/.env.local",
            "prod.env.local",
            "deploy/prod.env",
            "C:\\x\\server.PEM",
            "tls.key",
            "cert.p12",
            "cert.pfx",
            "release.keystore",
            "id_rsa",
            "~/.ssh/id_rsa.pub",
            "id_ed25519",
            "credentials.json",
            "credentials-prod.json",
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
            "docs/id_rsa_howto.md.txt.bak/readme.md",
            "monkey.py",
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
            concat!("aws_access_key_id = AKIA", "IOSFODNN7EXAMPLE"),
            concat!("GH=ghp_", "abcdefghijklmnopqrstuvwxyz0123456789"),
            concat!("slack: xoxb-", "1234567890-abcdef"),
            concat!("STRIPE=sk_live_", "4eC39HqLyjWDarjtT1zdp7dc"),
            concat!("api_key = \"", "abcdef123456789\""),
            concat!("  \"apiKey\": \"", "abcdef123456789\""),
            concat!("DB_PASSWORD='", "hunter2hunter2'"),
            concat!("client_secret: \"", "s3cr3t-v4lue-xyz\""),
        ] {
            assert_eq!(
                find_secret_line(&format!("ok\n{line}\n")),
                Some(2),
                "{line}"
            );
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
            "sk_test_4eC39HqLyjWDarjtT1zdp7dc",
        ] {
            assert_eq!(find_secret_line(line), None, "{line}");
        }
    }
}
