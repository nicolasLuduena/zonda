//! `zonda-plugin` Media Tool manifest, URL/SSRF, IP, provenance, and `zonda-proto` video_gen
//! validation (`tool.*`).

use std::collections::BTreeMap;
use std::net::IpAddr;

use serde::Serialize;
use serde_json::Value;
use zonda_plugin::{
    HttpEndpointPolicy, MediaProvenanceExt, MediaToolBackendKind, MediaToolManifest,
    ParsedHttpEndpointUrl, PluginError, PluginParseLimits, is_forbidden_endpoint_ip,
    parse_validated_download_url, parse_validated_http_endpoint_url, validate_video_gen_manifest,
};
use zonda_proto::{ProtoError, VideoGenRequest, VideoGenResult, validate_aspect_ratio};

use super::{Table, answer, bad, bytes, ok, text};
use crate::{Answer, Args};

pub const OPS: Table = &[
    ("tool.check_url", check_url),
    ("tool.manifest", check_manifest),
    ("tool.video_gen", check_video_gen),
    ("tool.provenance", check_provenance),
    ("tool.check_ip", check_ip),
];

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

#[derive(Serialize)]
struct ManifestSummary {
    backend_kind: MediaToolBackendKind,
    uses_output_file: bool,
    manifest: MediaToolManifest,
}

#[derive(Serialize)]
struct ProvenanceSummary {
    ext: MediaProvenanceExt,
    source_asset_ids: BTreeMap<String, Option<String>>,
}

#[derive(Serialize)]
struct CheckedIp {
    parsed: bool,
    forbidden: Option<bool>,
}

fn parse_policy(a: &Args) -> Result<HttpEndpointPolicy, crate::Fail> {
    match a.get("policy").and_then(Value::as_str) {
        None | Some("strict") => Ok(HttpEndpointPolicy::strict()),
        Some("loopback") => Ok(HttpEndpointPolicy::allow_loopback_for_tests()),
        Some(other) => bad(format!("unknown policy `{other}`")),
    }
}

fn check_url(a: &Args) -> Answer {
    let url = text(a, "url")?;
    let policy = parse_policy(a)?;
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

fn check_manifest(a: &Args) -> Answer {
    let raw = bytes(a)?;
    let policy = parse_policy(a)?;
    let mut limits = PluginParseLimits::default();
    if let Some(mb) = a.get("max_bytes").and_then(Value::as_u64) {
        limits.max_bytes = mb as usize;
    }
    if let Some(md) = a.get("max_depth").and_then(Value::as_u64) {
        limits.max_depth = md as usize;
    }
    let check_vg = a
        .get("validate_video_gen")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let result: Result<ManifestSummary, PluginError> = (|| {
        let manifest = MediaToolManifest::from_json_bytes_with_policy(&raw, limits, policy)?;
        if check_vg {
            validate_video_gen_manifest(&manifest, policy)?;
        }
        Ok(ManifestSummary {
            backend_kind: manifest.backend_kind(),
            uses_output_file: manifest.uses_output_file(),
            manifest,
        })
    })();
    answer(result)
}

fn check_video_gen(a: &Args) -> Answer {
    let mode = text(a, "mode")?;
    match mode {
        "request" => {
            let raw = text(a, "text")?;
            let result: Result<VideoGenRequest, ProtoError> = (|| {
                let req: VideoGenRequest = serde_json::from_str(raw)
                    .map_err(|source| ProtoError::MalformedJson { source })?;
                req.validate()?;
                Ok(req)
            })();
            answer(result)
        }
        "result" => {
            let raw = text(a, "text")?;
            let result: Result<VideoGenResult, ProtoError> = (|| {
                let res: VideoGenResult = serde_json::from_str(raw)
                    .map_err(|source| ProtoError::MalformedJson { source })?;
                res.validate()?;
                Ok(res)
            })();
            answer(result)
        }
        "aspect_ratio" => {
            let ratio = text(a, "ratio")?;
            answer(validate_aspect_ratio(ratio).map(|()| true))
        }
        other => bad(format!("unknown mode `{other}`")),
    }
}

fn check_provenance(a: &Args) -> Answer {
    let raw = text(a, "text")?;
    let result: Result<ProvenanceSummary, PluginError> = (|| {
        let ext: MediaProvenanceExt = serde_json::from_str(raw)
            .map_err(|source| PluginError::MalformedJson { source })?;
        ext.validate()?;
        let source_asset_ids = ext
            .entries
            .iter()
            .map(|(k, v)| (k.clone(), v.source_asset_id().map(str::to_string)))
            .collect();
        Ok(ProvenanceSummary {
            ext,
            source_asset_ids,
        })
    })();
    answer(result)
}

fn check_ip(a: &Args) -> Answer {
    let raw = text(a, "ip")?;
    let policy = parse_policy(a)?;
    match raw.parse::<IpAddr>() {
        Ok(ip) => ok(CheckedIp {
            parsed: true,
            forbidden: Some(is_forbidden_endpoint_ip(ip, policy)),
        }),
        Err(_) => ok(CheckedIp {
            parsed: false,
            forbidden: None,
        }),
    }
}
