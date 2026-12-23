//! `zonda-plugin` Media Tool URL & SSRF validation (`tool.*`).

use serde::Serialize;
use serde_json::Value;
use zonda_plugin::{
    HttpEndpointPolicy, ParsedHttpEndpointUrl, parse_validated_download_url,
    parse_validated_http_endpoint_url,
};

use super::{Table, answer, bad, text};
use crate::{Answer, Args};

pub const OPS: Table = &[("tool.check_url", check_url)];

#[derive(Serialize)]
struct CheckedUrl {
    is_https: bool,
    host: String,
    port: u16,
    host_header: String,
    path_and_query: String,
}

impl From<ParsedHttpEndpointUrl> for CheckedUrl {
    fn from(p: ParsedHttpEndpointUrl) -> Self {
        Self {
            is_https: p.is_https,
            host: p.host,
            port: p.port,
            host_header: p.host_header,
            path_and_query: p.path_and_query,
        }
    }
}

fn check_url(a: &Args) -> Answer {
    let url = text(a, "url")?;
    let policy = match a.get("policy").and_then(Value::as_str) {
        None | Some("strict") => HttpEndpointPolicy::strict(),
        Some("loopback") => HttpEndpointPolicy::allow_loopback_for_tests(),
        Some(other) => return bad(format!("unknown policy `{other}`")),
    };
    let mode = match a.get("mode").and_then(Value::as_str) {
        None | Some("endpoint") => "endpoint",
        Some("download") => "download",
        Some(other) => return bad(format!("unknown mode `{other}`")),
    };
    let result = if mode == "download" {
        parse_validated_download_url(url, policy).map(CheckedUrl::from)
    } else {
        parse_validated_http_endpoint_url(url, policy).map(CheckedUrl::from)
    };
    answer(result)
}
