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
            // Bare tokens: hex, base62, and a UUID.
            "/v1/sk-0123456789abcdef0123456789abcdef/gen",
            "/v1/botsk-0123456789abcdef0123456789abcdef/gen",
            "/v1/sk-FaKe1FaKeFaKeFaKeFaKe/gen",
            "/v1/sk-3f2b8c1e-5d47-4a90-9c11-0a1b2c3d4e5f/gen",
            // Short tokens, and tokens whose own `-`, `_`, or `.` splits them into short pieces.
            "/sk-abc123/generate",
            "/v1/sk-brFxNnT9_5_IfcmvRsMqXI/gen",
            "/v1/sk-Ab1-cD2_eF3-gH4_iJ5/gen",
            "/v1/sk-Wfqmn-GQnmm-yoxpob/gen",
            "/v1/sk-FAKE.0f3Kq9.Zt7/gen",
            "/v1/botsk-brFxNnT9_5_IfcmvRsMqXI/gen",
            "/v1/gen?sk-brFxNnT9_5_IfcmvRsMqXI",
            "/v1/gen#sk-brFxNnT9_5_IfcmvRsMqXI",
            // After a locale or an ordinary word.
            "/v1/sk-SK-FAKE0000FAKE0000/gen",
            "/v1/task-live-FAKE0000FAKE0000/gen",
            "/v1/task-sk-FAKE0000FAKE0000/gen",
            // Glued to a word, even where the result ends like an ordinary one.
            "/v1/datask-0123456789abcdef0123456789abcdef/gen",
            "/v1/mediask-0123456789abcdef0123456789abcdef/gen",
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
            "/voices/sk-SK-Chirp3-HD-Achernar/speech",
            "/voices/sk-SK-Wavenet-A/speech",
            "/voices/sk-female001/speech",
            "/voices/sk-sk-viktoriamultilingualneural/speech",
            "/models/sk-Latn-SK/x",
            "/models/sk-learn/predict",
            "/task-0123456789abcdef0123456789abcdef/gen",
            "/disk-1234567890abcdef/render",
            "/mask-1234567890abcdef/render",
            "/Task-3f2b8c1e-5d47-4a90-9c11-0a1b2c3d4e5f/run",
            "/videoTask-3f2b8c1e-5d47-4a90-9c11-0a1b2c3d4e5f/run",
            "/ask-0123456789abcdef0123456789abcdef/run",
            "/flask-0123456789abcdef0123456789abcdef/run",
            "/helpdesk-0123456789abcdef0123456789abcdef/run",
            "/multitask-0123456789abcdef0123456789abcdef/run",
            "/models/modelver8_final/run",
            "/models/basic%20diffusion/run",
            "/gen?sort=author=asc",
        ],
        true,
    );
}

/// SplitMix64: deterministic, so a failure always names the same keys.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn text(&mut self, alphabet: &str, len: usize) -> String {
        let chars: Vec<char> = alphabet.chars().collect();
        (0..len)
            .map(|_| chars[(self.next() % chars.len() as u64) as usize])
            .collect()
    }
}

#[test]
fn generated_keys_are_rejected_in_every_url_position() {
    const KEYS_PER_FORMAT: usize = 5_000;
    const HEX: &str = "0123456789abcdef";
    const ALPHANUMERIC: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    const URL_SAFE: &str = "-0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ_abcdefghijklmnopqrstuvwxyz";

    let mut random = Random(173);
    for (prefix, alphabet, len) in [
        ("sk-", URL_SAFE, 22),
        ("sk-", URL_SAFE, 43),
        ("sk-", ALPHANUMERIC, 20),
        ("sk-", ALPHANUMERIC, 48),
        ("sk-", HEX, 32),
        ("r8_", ALPHANUMERIC, 37),
    ] {
        let mut leaked = Vec::new();
        for _ in 0..KEYS_PER_FORMAT {
            let key = format!("{prefix}{}", random.text(alphabet, len));
            for url in [
                format!("/v1/{key}/gen"),
                format!("/v1/bot{key}/gen"),
                format!("/v1/gen?{key}"),
                format!("/v1/gen#{key}"),
            ] {
                if accepted(&url) {
                    leaked.push(url);
                }
            }
        }
        assert!(
            leaked.is_empty(),
            "{} URLs with a {prefix}<{len} characters> key were accepted, such as {:?}",
            leaked.len(),
            leaked.first()
        );
    }
}
