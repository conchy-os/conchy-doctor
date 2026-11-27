//! Removing secrets from everything that goes into a bundle.
//!
//! A bug report travels: to an issue tracker, a chat, an AI assistant. So the
//! bundle keeps no VPN subscription or proxy links, tokens, passwords or
//! Wi-Fi keys. Rules err on the side of removing too much: a log line with
//! `token <redacted>` loses nothing a developer needs.

use std::borrow::Cow;

use regex::{Captures, Regex};

pub struct Redactor {
    proxy_links: Regex,
    urls: Regex,
    tokens: Regex,
    key_values: Regex,
    home: Option<String>,
    /// The user and host names as whole words, replaced by `<user>` and
    /// `<host>`.
    names: Vec<(Regex, &'static str)>,
}

impl Redactor {
    /// `home` is replaced by `~`, `user` and `host` by placeholders, so the
    /// bundle does not say whose machine it came from.
    pub fn new(home: Option<&str>, user: Option<&str>, host: Option<&str>) -> Self {
        let mut names = Vec::new();
        // The longer name first: a host name often contains the user's.
        let mut wanted = [(user, "<user>"), (host, "<host>")];
        wanted.sort_by_key(|(n, _)| std::cmp::Reverse(n.map_or(0, str::len)));
        for (name, placeholder) in wanted {
            // Short or generic names would mangle ordinary words.
            if let Some(n) = name
                .map(str::trim)
                .filter(|n| n.chars().count() >= 3 && !["root", "user", "localhost"].contains(n))
                && let Ok(re) = Regex::new(&format!(r"(?i)\b{}\b", regex::escape(n)))
            {
                names.push((re, placeholder));
            }
        }
        Self {
            names,
            // Proxy share links carry server, port and credentials in full.
            proxy_links: Regex::new(
                r"(?i)\b(?:vless|vmess|trojan|ssr?|hysteria2?|hy2|tuic|wireguard|wg|socks5?h?|anytls|juicity|mieru|naive\+https?)://[^\s\x22'<>]+",
            )
            .expect("valid regex"),
            // Any web address: subscription links hide their secret in the
            // path or query, so only scheme and host stay.
            urls: Regex::new(r"(?i)\b(https?://)([^/\s\x22'<>?#]+)([/?#][^\s\x22'<>]*)?")
                .expect("valid regex"),
            tokens: Regex::new(
                r"(?x)
                \b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b
                | \bgithub_pat_[A-Za-z0-9_]{20,}
                | \bxox[abprs]-[A-Za-z0-9-]{10,}
                | \bAKIA[0-9A-Z]{16}\b
                | (?i:\bbearer)\s+[A-Za-z0-9._~+/=-]{8,}
                | \beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}
                ",
            )
            .expect("valid regex"),
            // `password "x"`, `psk=x`, `"token": "x"`, `api-key: x`.
            key_values: Regex::new(
                r#"(?i)\b(password|passwd|passphrase|pass|psk|wpa[-_]?psk|secret|client[-_]?secret|token|access[-_]?token|refresh[-_]?token|api[-_]?key|auth[-_]?key|private[-_]?key|preshared[-_]?key|uuid|subscription)\b("?\s*[:=]\s*|\s+)("[^"]*"|'[^']*'|[^\s,;}\]]+)"#,
            )
            .expect("valid regex"),
            home: home
                .filter(|h| h.len() > 1)
                .map(|h| h.trim_end_matches('/').to_string()),
        }
    }

    pub fn text<'a>(&self, input: &'a str) -> Cow<'a, str> {
        let mut out: Cow<'a, str> = Cow::Borrowed(input);
        let apply = |s: Cow<'a, str>, f: &dyn Fn(&str) -> Option<String>| -> Cow<'a, str> {
            match f(&s) {
                Some(changed) => Cow::Owned(changed),
                None => s,
            }
        };
        out = apply(out, &|s| {
            replaced(&self.proxy_links, s, |_| "<redacted:proxy-link>".into())
        });
        out = apply(out, &|s| {
            replaced(&self.tokens, s, |_| "<redacted:token>".into())
        });
        out = apply(out, &|s| {
            replaced(&self.urls, s, |c| {
                // `user:pass@host` loses the user part too.
                let host = c[2].rsplit('@').next().unwrap_or("");
                let rest = if c.get(3).is_some() {
                    "/<redacted>"
                } else {
                    ""
                };
                format!("{}{host}{rest}", &c[1])
            })
        });
        out = apply(out, &|s| {
            replaced(&self.key_values, s, |c| {
                // A value already redacted above stays as it is.
                if c[3].contains("<redacted") {
                    c[0].to_string()
                } else {
                    format!("{}{}<redacted>", &c[1], &c[2])
                }
            })
        });
        if let Some(home) = &self.home
            && out.contains(home.as_str())
        {
            out = Cow::Owned(out.replace(home.as_str(), "~"));
        }
        for (re, placeholder) in &self.names {
            if re.is_match(&out) {
                out = Cow::Owned(re.replace_all(&out, *placeholder).into_owned());
            }
        }
        out
    }
}

fn replaced(re: &Regex, s: &str, f: impl Fn(&Captures) -> String) -> Option<String> {
    re.is_match(s)
        .then(|| re.replace_all(s, |c: &Captures| f(c)).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(s: &str) -> String {
        Redactor::new(Some("/home/alice"), Some("alice"), Some("alice-laptop"))
            .text(s)
            .into_owned()
    }

    #[test]
    fn vpn_subscription_and_proxy_links_go() {
        let sub = "fetching https://sub.example.net/api/v1/client/subscribe?token=Zk9aP3x7 done";
        let out = r(sub);
        assert_eq!(out, "fetching https://sub.example.net/<redacted> done");
        let link = "vless://3f1c9a2e-1111-2222-3333-444455556666@203.0.113.7:443?security=reality&sni=x#My%20VPN";
        assert_eq!(r(link), "<redacted:proxy-link>");
        assert_eq!(
            r("ss://YWVzLTI1Ni1nY206cGFzcw@1.2.3.4:8388"),
            "<redacted:proxy-link>"
        );
        assert_eq!(
            r("subscription \"https://a.b/c?d=e\""),
            "subscription \"https://a.b/<redacted>\""
        );
    }

    #[test]
    fn passwords_tokens_and_keys_go() {
        assert_eq!(r("password \"hunter2\""), "password <redacted>");
        assert_eq!(r("psk=correcthorse"), "psk=<redacted>");
        assert_eq!(r(r#"{"token": "abc.def"}"#), r#"{"token": <redacted>}"#);
        assert_eq!(r("api-key: k-123"), "api-key: <redacted>");
        assert_eq!(
            r("auth ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
            "auth <redacted:token>"
        );
        assert_eq!(
            r("Authorization: Bearer abcdef123456"),
            "Authorization: <redacted:token>"
        );
    }

    #[test]
    fn ordinary_text_stays_and_home_becomes_tilde() {
        let line = "2026-11-27 INFO conchy_shell::bar::view: Bar opened";
        assert_eq!(r(line), line);
        assert_eq!(
            r("loaded /home/alice/.config/conchy/wm.kdl"),
            "loaded ~/.config/conchy/wm.kdl"
        );
        assert_eq!(r("see https://github.com"), "see https://github.com");
        assert_eq!(
            r("Authenticate as alice on alice-laptop, /tmp/x-home-alice-y"),
            "Authenticate as <user> on <host>, /tmp/x-home-<user>-y"
        );
        // Generic names are left alone.
        let root = Redactor::new(Some("/root"), Some("root"), Some("pc"));
        assert_eq!(root.text("root owns /root/x"), "root owns ~/x");
        assert_eq!(
            r("https://user:pw@example.org/x"),
            "https://example.org/<redacted>"
        );
    }
}
