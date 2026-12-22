//! Which Media Tool endpoint URLs count as carrying a credential, and which only contain words
//! that resemble one. Every credential below is an obviously fake literal.

use zonda_plugin::{HttpEndpointPolicy, validate_http_endpoint_url};

fn accepted(path_and_query: &str) -> bool {
    let url = format!("https://api.example.com{path_and_query}");
    validate_http_endpoint_url(&url, HttpEndpointPolicy::strict()).is_ok()
}

fn assert_each(paths: &[&str], expect_accepted: bool) {
    let wrong: Vec<_> = paths
        .iter()
        .filter(|path| accepted(path) != expect_accepted)
        .collect();
    assert!(
        wrong.is_empty(),
        "expected accepted={expect_accepted} for: {wrong:#?}"
    );
}

#[test]
fn sensitive_parameters_are_rejected_whatever_their_value_starts_with() {
    assert_each(
        &[
            "/gen?api_key=/abc123DEF456",
            "/gen?api_key=%2Fabc123DEF456",
            "/gen?client_secret=/wJalrFAKE0000EXAMPLEKEY",
            "/gen?token=?abc123DEF456",
            "/gen?token=,abc123DEF456",
            "/gen?token=;abc123DEF456",
            "/gen?token=%26abc123DEF456",
            "/gen?token=%3Babc123DEF456",
            "/gen?format=png&token==abc123DEF456",
            // The same with an escaped parameter name.
            "/gen?api%5Fkey=/abc123DEF456",
            "/gen?t%6Fken=%26abc123DEF456",
            "/gen?format=png;token=/abc123DEF456",
            "/v1/token=%2Fabc123DEF456/gen",
            "/v1/token=/abc123DEF456/gen",
            "/v1/token=%3Babc123DEF456/gen",
            "/v1/gen;api_key=,abc123DEF456",
            "/v1/gen#access_token=/abc123DEF456",
            "/v1/gen#access_token=%26abc123DEF456",
        ],
        false,
    );
}

#[test]
fn sensitive_parameters_without_a_value_are_accepted() {
    assert_each(&["/gen?token=", "/gen?token=&format=png"], true);
}

#[test]
fn query_values_containing_a_credential_prefix_are_rejected() {
    assert_each(
        &[
            "/gen?q=sk-abc",
            "/gen?q=mysk-proj-Ab1cdEf2-Gh3ij",
            "/gen?q=r8_abc",
        ],
        false,
    );
}

#[test]
fn key_shaped_path_segments_are_rejected() {
    assert_each(
        &[
            // Vendor key families, with or without digits.
            "/v1/sk-live-FAKE/gen",
            "/v1/sk-proj-FAKEfakeFAKE/gen",
            "/v1/sk-ant-api03-FAKE/gen",
            "/v1/botsk-live-abcdefghijklmnop/gen",
            // Bare tokens: hex, base62, a UUID, and lowercase letters only.
            "/v1/sk-0123456789abcdef0123456789abcdef/gen",
            "/v1/botsk-0123456789abcdef0123456789abcdef/gen",
            "/v1/sk-FaKe1FaKeFaKeFaKeFaKe/gen",
            "/v1/sk-3f2b8c1e-5d47-4a90-9c11-0a1b2c3d4e5f/gen",
            "/v1/sk-abcdefghijklmnopqrst/gen",
            // After a locale or an ordinary word.
            "/v1/sk-SK-FAKE0000FAKE0000/gen",
            "/v1/task-live-FAKE0000FAKE0000/gen",
            "/v1/task-sk-FAKE0000FAKE0000/gen",
            "/v1/r8_FAKE0000FAKE0000/gen",
        ],
        false,
    );
}

#[test]
fn paths_naming_the_slovak_language_or_ordinary_words_are_accepted() {
    assert_each(
        &[
            "/models/Helsinki-NLP/opus-mt-sk-en",
            "/models/Helsinki-NLP/opus-mt-en-sk-v2/run",
            "/models/opus-mt-sk-20200616/run",
            "/voices/sk-female/speech",
            "/voices/sk-SK-LukasNeural/speech",
            "/voices/sk-SK-ViktoriaMultilingualNeural/speech",
            "/models/sk-Latn-SK/x",
            "/models/sk-learn/predict",
            "/task-0123456789abcdef0123456789abcdef/gen",
            "/disk-1234567890abcdef/render",
            "/mask-1234567890abcdef/render",
            "/models/basic%20diffusion/run",
            "/gen?sort=author=asc",
        ],
        true,
    );
}
