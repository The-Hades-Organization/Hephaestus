//! Response headers per domain: what the Caddy route sets (`set`) or removes (`delete`) before it delivers
//! the app's response. Only names from a closed list, so that the panel and the API do not become a way to
//! rewrite any response (`Set-Cookie`, `Location`...).

use hephaestus_api::tr;
use hephaestus_api::{ErrorCode, header_value_has_braces};
use serde_json::{Map, Value, json};

use crate::app::Domain;
use crate::error::CoreError;

pub const MAX_HEADERS_PER_APP: usize = 32;
pub const MAX_VALUE_LEN: usize = 1024;
const MAX_NAME_LEN: usize = 64;
/// Exact names allowed (lowercase).
const ALLOWED_NAMES: [&str; 7] = [
    "cache-control",
    "x-frame-options",
    "content-security-policy",
    "strict-transport-security",
    "referrer-policy",
    "permissions-policy",
    "x-content-type-options",
];
/// A whole family allowed (`Access-Control-Allow-Origin`, `-Methods`, `-Headers`...).
const ALLOWED_PREFIX: &str = "access-control-allow-";

/// A response header of a domain. `value: None` tells Caddy to remove the header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseHeader {
    pub host: Domain,
    /// In lowercase: uniqueness in the database does not depend on the case that the user typed.
    pub name: String,
    pub value: Option<String>,
}

impl ResponseHeader {
    pub fn parse(host: Domain, name: &str, value: Option<&str>) -> Result<Self, CoreError> {
        Ok(Self {
            host,
            name: parse_name(name)?,
            value: value.map(parse_value).transpose()?,
        })
    }

    /// Stored before braces were refused: kept in the database, never sent to Caddy.
    pub fn is_ignored(&self) -> bool {
        self.value.as_deref().is_some_and(header_value_has_braces)
    }
}

/// Name normalized to lowercase, only if it is in the allowed list.
pub fn parse_name(name: &str) -> Result<String, CoreError> {
    let lower = name.to_ascii_lowercase();
    let token = !lower.is_empty()
        && lower.len() <= MAX_NAME_LEN
        && lower
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let suffix = lower.strip_prefix(ALLOWED_PREFIX).unwrap_or("");
    let allowed = ALLOWED_NAMES.contains(&lower.as_str()) || !suffix.is_empty();
    if token && allowed {
        Ok(lower)
    } else {
        Err(CoreError::source(
            ErrorCode::HeaderNotAllowed,
            tr(
                "header not on the allowed list (Access-Control-Allow-*, Cache-Control, \
             X-Frame-Options, Content-Security-Policy, Strict-Transport-Security, \
             Referrer-Policy, Permissions-Policy, X-Content-Type-Options)",
                "cabeçalho fora da lista permitida (Access-Control-Allow-*, Cache-Control, \
             X-Frame-Options, Content-Security-Policy, Strict-Transport-Security, \
             Referrer-Policy, Permissions-Policy, X-Content-Type-Options)",
            ),
        ))
    }
}

/// Printable ASCII (and tab), without CR/LF or braces, from 1 to `MAX_VALUE_LEN` bytes.
pub fn parse_value(value: &str) -> Result<String, CoreError> {
    let printable = value
        .bytes()
        .all(|b| b == b'\t' || (0x20..0x7f).contains(&b));
    if value.is_empty()
        || value.len() > MAX_VALUE_LEN
        || !printable
        || header_value_has_braces(value)
    {
        return Err(CoreError::source(
            ErrorCode::HeaderValueInvalid,
            tr!(
                "header value: printable ASCII, no CR/LF, no {{ or }}, 1 to {MAX_VALUE_LEN} bytes",
                "valor do cabeçalho: ASCII imprimível, sem CR/LF, sem {{ ou }}, de 1 a {MAX_VALUE_LEN} bytes"
            ),
        ));
    }
    Ok(value.to_string())
}

/// Caddy handler(s) that apply the headers, only on the hosts that have a rule. Empty without rules. One
/// `subroute` per host: the `headers` handler does not match hosts, and the subroute does not end the chain,
/// so the `reverse_proxy` that follows still applies to all hosts.
pub fn caddy_handlers(headers: &[ResponseHeader]) -> Vec<Value> {
    let headers: Vec<&ResponseHeader> = headers.iter().filter(|h| !h.is_ignored()).collect();
    let mut hosts: Vec<&Domain> = Vec::new();
    for header in &headers {
        if !hosts.contains(&&header.host) {
            hosts.push(&header.host);
        }
    }
    if hosts.is_empty() {
        return Vec::new();
    }
    let routes: Vec<Value> = hosts
        .iter()
        .map(|host| {
            let mut set = Map::new();
            let mut delete = Vec::new();
            for header in headers.iter().filter(|h| &h.host == *host) {
                match &header.value {
                    Some(value) => {
                        set.insert(header.name.clone(), json!([value]));
                    }
                    None => delete.push(header.name.clone()),
                }
            }
            // `deferred` applies the rules after the proxy; otherwise the app's response overwrites the
            // effect.
            let mut response = Map::new();
            response.insert("deferred".into(), Value::Bool(true));
            if !set.is_empty() {
                response.insert("set".into(), Value::Object(set));
            }
            if !delete.is_empty() {
                response.insert("delete".into(), json!(delete));
            }
            json!({
                "match": [{ "host": [host.as_str()] }],
                "handle": [{ "handler": "headers", "response": Value::Object(response) }],
            })
        })
        .collect();
    vec![json!({ "handler": "subroute", "routes": routes })]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(text: &str) -> Domain {
        Domain::parse(text).unwrap()
    }

    #[test]
    fn allowed_names_are_normalized_to_lowercase() {
        assert_eq!(
            parse_name("Access-Control-Allow-Origin").unwrap(),
            "access-control-allow-origin"
        );
        assert_eq!(parse_name("Cache-Control").unwrap(), "cache-control");
    }

    #[test]
    fn names_outside_the_list_are_refused_with_a_stable_code() {
        for bad in [
            "Set-Cookie",
            "Location",
            "access-control-allow-",
            "",
            "x y",
            "Cache_Control",
        ] {
            let error = parse_name(bad).unwrap_err();
            assert_eq!(error.code(), ErrorCode::HeaderNotAllowed, "{bad}");
        }
    }

    #[test]
    fn values_with_control_characters_empty_or_too_long_are_refused() {
        for bad in [
            "a\r\nSet-Cookie: x",
            "a\nb",
            "",
            "caf\u{e9}",
            &"x".repeat(MAX_VALUE_LEN + 1),
            "{a}",
            "a{",
            "}",
            "\\{a\\}",
        ] {
            let error = parse_value(bad).unwrap_err();
            assert_eq!(error.code(), ErrorCode::HeaderValueInvalid, "{bad:?}");
        }
        assert!(parse_value(&"x".repeat(MAX_VALUE_LEN)).is_ok());
        assert_eq!(parse_value("*").unwrap(), "*");
    }

    #[test]
    fn no_rules_produce_no_handler() {
        assert!(caddy_handlers(&[]).is_empty());
    }

    #[test]
    fn a_stored_value_with_braces_never_reaches_the_route() {
        let stored = |name: &str, value: &str| ResponseHeader {
            host: host("media.exemplo.com"),
            name: name.into(),
            value: Some(value.into()),
        };
        assert!(caddy_handlers(&[stored("cache-control", "{a.b}")]).is_empty());
        let handlers = caddy_handlers(&[
            stored("cache-control", "x {a.b}"),
            stored("x-frame-options", "DENY"),
        ]);
        let set = &handlers[0]["routes"][0]["handle"][0]["response"]["set"];
        assert_eq!(*set, json!({ "x-frame-options": ["DENY"] }));
    }

    #[test]
    fn rules_become_one_subroute_entry_per_host_with_set_and_delete() {
        let rules = [
            ResponseHeader::parse(
                host("media.exemplo.com"),
                "Access-Control-Allow-Origin",
                Some("*"),
            )
            .unwrap(),
            ResponseHeader::parse(host("media.exemplo.com"), "X-Frame-Options", None).unwrap(),
            ResponseHeader::parse(host("www.exemplo.com"), "Cache-Control", Some("no-store"))
                .unwrap(),
        ];
        let handlers = caddy_handlers(&rules);
        assert_eq!(handlers.len(), 1);
        let routes = &handlers[0]["routes"];
        assert_eq!(handlers[0]["handler"], "subroute");
        assert_eq!(routes[0]["match"][0]["host"][0], "media.exemplo.com");
        let first = &routes[0]["handle"][0];
        assert_eq!(first["handler"], "headers");
        assert_eq!(
            first["response"]["set"]["access-control-allow-origin"][0],
            "*"
        );
        assert_eq!(first["response"]["delete"][0], "x-frame-options");
        assert_eq!(first["response"]["deferred"], true);
        let second = &routes[1]["handle"][0]["response"];
        assert_eq!(second["set"]["cache-control"][0], "no-store");
        assert!(second.get("delete").is_none());
    }
}
