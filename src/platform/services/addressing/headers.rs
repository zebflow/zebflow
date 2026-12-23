//! Which request headers a pipeline sees (`addressing.md` §2a, `headers`).
//!
//! A webhook hands its pipeline a short default list of request headers
//! (`$trigger.headers`). A project adds to it with `allow` and takes from it
//! with `deny`, so a new header (a CDN's country code, a language) needs a
//! setting, not a Zebflow release. One floor holds whatever the settings say:
//! headers that carry a sign-in or a key never reach a pipeline, because the
//! payload is stored in the run record. Zebflow's own sign-in check
//! (`--auth`) reads them before the pipeline runs, and credentials hold keys.

use serde::{Deserialize, Serialize};

use crate::platform::error::PlatformError;

/// The headers every pipeline sees unless the project denies them.
pub const DEFAULT_HEADERS: &[&str] = &[
    // Where the request arrived (`addressing.md`): a sitemap or an e-mail
    // link needs an absolute URL, and the project must not store one.
    "host",
    "x-forwarded-host",
    "x-forwarded-proto",
    "content-type",
    "accept",
    "user-agent",
    "x-forwarded-for",
    "x-real-ip",
    "referer",
    "origin",
    "sec-fetch-mode",
    "sec-fetch-dest",
];

/// Header names that carry a sign-in or a key: never shown, whatever the
/// project allows.
const SECRET_NAMES: &[&str] = &["cookie", "set-cookie", "authorization", "proxy-authorization"];
/// Words that mark a header as a secret wherever they appear in its name.
const SECRET_WORDS: &[&str] = &["token", "secret", "password", "api-key", "apikey", "signature", "session", "credential"];
/// The most rules one list may hold.
const MAX_RULES: usize = 64;

/// The project's additions to and removals from [`DEFAULT_HEADERS`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct HeaderRules {
    /// Headers shown beside the defaults: a name (`cf-ipcountry`), a prefix
    /// ending in `*` (`cf-*`), or `*` for every header outside the floor.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    /// Headers never shown, defaults included, in the same forms.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny: Vec<String>,
}

impl HeaderRules {
    pub fn is_empty(&self) -> bool {
        self.allow.is_empty() && self.deny.is_empty()
    }

    /// Whether a pipeline sees the header `name`.
    pub fn shows(&self, name: &str) -> bool {
        let name = name.trim().to_ascii_lowercase();
        if is_secret(&name) || self.deny.iter().any(|rule| matches(rule, &name)) {
            return false;
        }
        DEFAULT_HEADERS.contains(&name.as_str()) || self.allow.iter().any(|rule| matches(rule, &name))
    }

    /// The rules as they are stored: lower case, trimmed, deduplicated. A rule
    /// that is not a header name or prefix is refused, and so is an `allow`
    /// of a header the floor keeps out, so a setting never promises a header
    /// that will not come.
    pub fn normalized(&self) -> Result<HeaderRules, PlatformError> {
        Ok(HeaderRules { allow: list(&self.allow, "allow")?, deny: list(&self.deny, "deny")? })
    }
}

/// A header that carries a sign-in or a key.
pub fn is_secret(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    SECRET_NAMES.contains(&name.as_str()) || SECRET_WORDS.iter().any(|word| name.contains(word))
}

fn matches(rule: &str, name: &str) -> bool {
    match rule.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => rule == name,
    }
}

fn list(rules: &[String], which: &str) -> Result<Vec<String>, PlatformError> {
    if rules.len() > MAX_RULES {
        return Err(PlatformError::new(
            "ADDRESSING_HEADERS_INVALID",
            format!("headers.{which} holds {} rules; at most {MAX_RULES}", rules.len()),
        ));
    }
    let mut out: Vec<String> = Vec::new();
    for raw in rules {
        let rule = raw.trim().to_ascii_lowercase();
        if rule.is_empty() {
            continue;
        }
        let stem = rule.strip_suffix('*').unwrap_or(&rule);
        let well_formed = rule == "*"
            || (!stem.is_empty()
                && stem.len() <= 80
                && stem.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                && !stem.starts_with('-'));
        if !well_formed {
            return Err(PlatformError::new(
                "ADDRESSING_HEADERS_INVALID",
                format!("headers.{which}: `{raw}` is not a header name; write a name (`cf-ipcountry`), a prefix (`cf-*`) or `*`"),
            ));
        }
        if which == "allow" && rule == stem && is_secret(&rule) {
            return Err(PlatformError::new(
                "ADDRESSING_HEADERS_SECRET",
                format!("headers.allow: `{rule}` carries a sign-in or a key and never reaches a pipeline; `--auth` reads it, and a credential holds a key"),
            ));
        }
        if !out.contains(&rule) {
            out.push(rule);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(allow: &[&str], deny: &[&str]) -> HeaderRules {
        HeaderRules { allow: allow.iter().map(|s| s.to_string()).collect(), deny: deny.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn the_default_list_is_what_an_unset_project_sees() {
        let none = HeaderRules::default();
        assert!(none.shows("Host") && none.shows("x-forwarded-for") && none.shows("user-agent"));
        assert!(!none.shows("cf-ipcountry"));
        assert!(!none.shows("accept-language"));
    }

    #[test]
    fn allow_adds_names_and_prefixes_and_deny_takes_away() {
        let r = rules(&["cf-ipcountry", "x-vendor-*"], &["user-agent"]);
        assert!(r.shows("CF-IPCountry"));
        assert!(r.shows("x-vendor-trace"));
        assert!(!r.shows("cf-ray"));
        assert!(!r.shows("user-agent"), "deny removes a default");
        let all = rules(&["*"], &["cf-*"]);
        assert!(all.shows("accept-language"));
        assert!(!all.shows("cf-ipcountry"), "deny wins over allow");
    }

    #[test]
    fn the_floor_holds_whatever_the_rules_say() {
        let all = rules(&["*", "x-*"], &[]);
        for name in ["cookie", "authorization", "proxy-authorization", "x-api-key", "x-auth-token", "x-hub-signature-256", "x-session-id", "x-client-secret"] {
            assert!(!all.shows(name), "{name} must never reach a pipeline");
        }
    }

    #[test]
    fn normalizing_cleans_rules_and_refuses_what_cannot_work() {
        let r = rules(&[" CF-IPCountry ", "cf-ipcountry", ""], &["Referer"]).normalized().expect("valid");
        assert_eq!(r.allow, vec!["cf-ipcountry".to_string()]);
        assert_eq!(r.deny, vec!["referer".to_string()]);
        assert_eq!(rules(&["cookie"], &[]).normalized().unwrap_err().code, "ADDRESSING_HEADERS_SECRET");
        assert_eq!(rules(&["x-api-key"], &[]).normalized().unwrap_err().code, "ADDRESSING_HEADERS_SECRET");
        assert_eq!(rules(&["bad header"], &[]).normalized().unwrap_err().code, "ADDRESSING_HEADERS_INVALID");
        assert_eq!(rules(&["-x"], &[]).normalized().unwrap_err().code, "ADDRESSING_HEADERS_INVALID");
        assert!(rules(&[], &["cookie"]).normalized().is_ok(), "denying a secret is harmless");
    }
}
