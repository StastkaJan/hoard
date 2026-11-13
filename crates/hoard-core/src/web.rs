//! The web UI (ADR 0005): three static files, the same bytes on every host.

/// Sent on every response: a second wall behind the `textContent` rule, since the token
/// sits in `sessionStorage`.
pub const HEADERS: [(&str, &str); 3] = [
    (
        "Content-Security-Policy",
        "default-src 'self'; script-src 'self'; style-src 'self'; frame-ancestors 'none'",
    ),
    ("X-Content-Type-Options", "nosniff"),
    ("Referrer-Policy", "no-referrer"),
];

/// `(content type, body)` of a UI file; served without auth (every `/api` call needs it).
pub fn asset(path: &str) -> Option<(&'static str, &'static str)> {
    Some(match path {
        "/" | "/index.html" => (
            "text/html; charset=utf-8",
            include_str!("../web/index.html"),
        ),
        "/app.js" => (
            "text/javascript; charset=utf-8",
            include_str!("../web/app.js"),
        ),
        "/style.css" => ("text/css; charset=utf-8", include_str!("../web/style.css")),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_stays_small_and_never_parses_html() {
        let files = ["/", "/app.js", "/style.css"].map(|p| asset(p).unwrap().1);
        let total: usize = files.iter().map(|f| f.len()).sum();
        assert!(total <= 30 * 1024, "web/ is {total} bytes");
        for bad in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
            "eval(",
            " style=",
        ] {
            assert!(files.iter().all(|f| !f.contains(bad)), "{bad} in web/");
        }
        assert!(!files[0].contains("<script>") && !files[0].contains("<style"));
    }
}
