//! Google Analytics 4 in a project page's head (`rwe.analytics`).
//!
//! The project keeps one table: a default tag and, per public domain, a tag
//! of its own or `""` (no tracking there). The server cannot know the address
//! a visitor sees: a generated site is plain files any web server may serve
//! under any name, and behind a proxy even a live page sees an internal Host.
//! So the document shell embeds the whole table in one inline script, and the
//! browser picks the tag from `location.hostname` (`analytics/pick.js`): test
//! names (`localhost`, `*.localhost`, loopback, `.internal`) send nothing.
//! With a tag chosen, the script loads Google's `gtag.js` and installs the
//! `data-track` click and view listeners (`analytics/track.js`); without one
//! it loads nothing and installs nothing.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

/// The browser's choice: `(table, hostname) → id`, `''` for none.
pub const PICK_JS: &str = include_str!("analytics/pick.js");
/// The `data-track` click and view listeners, run once a tag is chosen.
const TRACK_JS: &str = include_str!("analytics/track.js");

/// Whether `id` is a GA4 measurement id: `G-` then 4 to 20 capital letters or
/// digits. The one check for the setting, its save and the shell.
pub fn is_google_tag_id(id: &str) -> bool {
    id.strip_prefix("G-").is_some_and(|rest| {
        (4..=20).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    })
}

/// Whether `domain` may key the table: a lower-case DNS name with at least
/// one dot (`lagu.example.com`), or `*.` and one (`*.example.org`, its
/// subdomains, not itself).
pub fn is_analytics_domain(domain: &str) -> bool {
    let name = domain.strip_prefix("*.").unwrap_or(domain);
    name.len() <= 253
        && name.contains('.')
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
        && !name.rsplit('.').next().unwrap_or_default().bytes().all(|b| b.is_ascii_digit())
}

/// The table's entries checked, with a plain message for the first wrong one.
pub fn check_table(google: Option<&str>, hosts: &BTreeMap<String, String>) -> Result<(), String> {
    if let Some(id) = google
        && !is_google_tag_id(id)
    {
        return Err(format!("`{id}` is not a Google Analytics 4 tag: write G- then 4 to 20 capital letters or digits, e.g. G-EXAMPLE01"));
    }
    for (domain, id) in hosts {
        if !is_analytics_domain(domain) {
            return Err(format!("`{domain}` is not a domain: lower-case letters, digits, `-` and dots, like `lagu.example.com`, or `*.example.org` for its subdomains"));
        }
        if !id.is_empty() && !is_google_tag_id(id) {
            return Err(format!("`{id}` on `{domain}` is not a Google Analytics 4 tag: write G- then 4 to 20 capital letters or digits, empty for no tracking there, or leave the domain out to use the project tag"));
        }
    }
    Ok(())
}

/// A project page's analytics: the table the browser picks from, and the
/// `gtag('config')` parameters a page gets unless it sets them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PageTag {
    pub google: Option<String>,
    pub hosts: BTreeMap<String, String>,
    /// `content_group` for a docs site's pages.
    pub defaults: Map<String, Value>,
}

impl PageTag {
    /// The table as the browser reads it (`{"d": default, "h": {domain: id}}`),
    /// invalid entries left out; `None` when no entry names a tag.
    pub fn table(&self) -> Option<Value> {
        let google = self.google.as_deref().filter(|id| is_google_tag_id(id));
        let hosts: Map<String, Value> = self
            .hosts
            .iter()
            .filter(|(domain, id)| is_analytics_domain(domain) && (id.is_empty() || is_google_tag_id(id)))
            .map(|(domain, id)| (domain.clone(), Value::String(id.clone())))
            .collect();
        if google.is_none() && !hosts.values().any(|id| id.as_str().is_some_and(|id| !id.is_empty())) {
            return None;
        }
        Some(json!({ "d": google.unwrap_or(""), "h": hosts }))
    }
}

const MAX_PARAMS: usize = 25;

fn is_param_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 40
        && bytes[0].is_ascii_lowercase()
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

/// The `gtag('config')` parameters: `defaults`, then the page's
/// `head.analytics` over them; only `[a-z][a-z0-9_]{0,39}` names with a
/// string, number or boolean value, strings cut to 100 characters, at most
/// 25 of them.
pub fn config_params(defaults: &Map<String, Value>, page: Option<&Value>) -> Map<String, Value> {
    let mut merged = defaults.clone();
    if let Some(Value::Object(page)) = page {
        for (key, value) in page {
            merged.insert(key.clone(), value.clone());
        }
    }
    let mut out = Map::new();
    for (key, value) in merged {
        if out.len() >= MAX_PARAMS || !is_param_name(&key) {
            continue;
        }
        let value = match value {
            Value::String(text) => Value::String(text.chars().take(100).collect()),
            Value::Number(_) | Value::Bool(_) => value,
            _ => continue,
        };
        out.insert(key, value);
    }
    out
}

/// The one inline script for `tag`'s table and `params`, or nothing when the
/// table names no tag.
pub fn google_tag_head(tag: &PageTag, params: &Map<String, Value>) -> String {
    let Some(table) = tag.table() else {
        return String::new();
    };
    format!(
        "<script data-zf-analytics>(function(){{var t={},p={},id=({})(t,location.hostname);if(!id)return;\
         var s=document.createElement('script');s.async=true;\
         s.src='https://www.googletagmanager.com/gtag/js?id='+encodeURIComponent(id);document.head.appendChild(s);\
         window.dataLayer=window.dataLayer||[];window.gtag=function(){{window.dataLayer.push(arguments)}};\
         window.gtag('js',new Date());window.gtag('config',id,p);\n{}}})();</script>",
        script_json(&table),
        script_json(&Value::Object(params.clone())),
        PICK_JS.trim(),
        TRACK_JS.trim(),
    )
}

/// JSON that cannot end the script it sits in, nor break a JS line.
fn script_json(value: &Value) -> String {
    serde_json::to_string(value)
        .unwrap_or_else(|_| "{}".to_string())
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

#[cfg(test)]
#[path = "analytics/tests.rs"]
mod tests;
