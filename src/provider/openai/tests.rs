//! OpenAI's adapter against a fake provider: what it reads from its spec, what its listing keeps, what each call sends
//! (URL, key, form or JSON), what each answer becomes, and how refusals read; no key, no network.

use serde_json::json;

use super::OpenAi;
use crate::backend::BackendModel;
use crate::provider::{Adapter, Facts, RemoteModelInfo};
use crate::test_support::{block_on, contains, header, openai_spec, remote_api};
use crate::Capability;

#[cfg(web)]
use wasm_bindgen_test::wasm_bindgen_test as test;

fn transcriber() -> RemoteModelInfo {
    RemoteModelInfo {
        id: "gpt-4o-transcribe".into(),
        capabilities: vec![Capability::Stt],
        languages: Vec::new(),
        voices: Vec::new(),
        speed: None,
    }
}

fn facts() -> Facts {
    OpenAi.facts(&openai_spec()).expect("facts")
}

#[test]
fn its_facts_come_from_its_requests_and_a_spec_without_them_is_unreadable() {
    let facts = facts();
    let ids = |models: &[crate::provider::facts::ModelFacts]| -> Vec<String> {
        models.iter().map(|model| model.model.clone()).collect()
    };
    assert_eq!(
        ids(&facts.speech_to_text),
        [
            "whisper-1",
            "gpt-4o-transcribe",
            "gpt-4o-transcribe-diarize"
        ]
    );
    let chunking = |id: &str| facts.of(Capability::Stt, id).chunking;
    assert_eq!(
        chunking("gpt-4o-transcribe-diarize").as_deref(),
        Some("auto")
    );
    assert_eq!(
        chunking("whisper-1"),
        None,
        "the spec does not say it takes it"
    );
    assert_eq!(chunking("gpt-4o-transcribe"), None);
    assert_eq!(
        facts.transcription.chunking, None,
        "nor does a model it does not name"
    );
    assert_eq!(
        OpenAi.facts(&json!({})).map_err(|e| e.code),
        Err("provider-spec-unreadable")
    );
}

#[test]
fn what_a_model_takes_comes_from_its_request() {
    let facts = facts();
    let stt = facts.of(Capability::Stt, "gpt-4o-transcribe");
    assert_eq!(
        (stt.language.as_deref(), stt.speed),
        (Some("language"), None)
    );
}

#[test]
fn the_listing_keeps_the_speech_to_text_models_the_spec_describes() {
    let (api, provider) = remote_api("openai");
    assert_eq!(
        block_on(OpenAi.models(&api, &facts())).map_err(|e| e.code),
        Err("credential-missing")
    );
    assert!(provider.requests().is_empty(), "no key, no call");

    provider.key("openai", "sk-test");
    provider.answer(
        "https://api.openai.com/v1/models",
        200,
        br#"{"object": "list", "data": [{"id": "gpt-4o-mini-tts"}, {"id": "gpt-4o"}, {"id": "gpt-4o-transcribe"}]}"#,
    );
    let models = block_on(OpenAi.models(&api, &facts())).expect("listed");
    let listed: Vec<_> = models
        .iter()
        .map(|model| (model.id.as_str(), model.capabilities.clone()))
        .collect();
    assert_eq!(
        listed,
        [("gpt-4o-transcribe", vec![Capability::Stt])],
        "without the models that speak or chat"
    );
    let request = &provider.requests()[0];
    assert_eq!(
        (request.method, header(request, "authorization")),
        ("GET", Some("Bearer sk-test"))
    );
}

#[test]
fn a_listing_refused_reads_as_the_providers_status() {
    for (status, expected) in [
        (401, "credential-rejected"),
        (403, "listing-not-permitted"),
        (429, "provider-quota"),
        (503, "provider-unreachable"),
        (404, "listing-failed"),
    ] {
        let (api, provider) = remote_api("openai");
        provider.key("openai", "sk-test");
        provider.answer("https://api.openai.com/", status, b"{}");
        let listed = block_on(OpenAi.models(&api, &facts())).map_err(|e| e.code);
        assert_eq!(listed, Err(expected), "{status}");
    }
    let (api, provider) = remote_api("openai");
    provider.key("openai", "sk-test");
    let listed = block_on(OpenAi.models(&api, &facts())).map_err(|e| e.code);
    assert_eq!(listed, Err("provider-unreachable"), "no answer");
}

/// What OpenAI answers a refused call with (`{"error": {"message", "type", "code"}}`): a spent quota is a 429 like a
/// rate limit, and only its `code` (or, with a null code, its `type`) tells them apart. Speech to text and a listing
/// read it alike.
#[test]
fn a_refusal_is_told_by_what_openai_says_and_not_by_its_429() {
    let body = |code: &str, kind: &str| {
        let code = if code.is_empty() {
            "null".to_owned()
        } else {
            format!("\"{code}\"")
        };
        format!(
            r#"{{"error": {{"message": "m", "type": "{kind}", "param": null, "code": {code}}}}}"#
        )
    };
    // (http, code, type, stt, listing)
    for (http, code, kind, stt, listing) in [
        (
            429,
            "insufficient_quota",
            "insufficient_quota",
            "provider-quota",
            "provider-quota",
        ),
        (
            429,
            "",
            "insufficient_quota",
            "provider-quota",
            "provider-quota",
        ),
        (
            429,
            "credit_balance_exhausted",
            "",
            "provider-quota",
            "provider-quota",
        ),
        (
            429,
            "project_spend_limit_exceeded",
            "",
            "provider-quota",
            "provider-quota",
        ),
        (
            429,
            "organization_spend_limit_exceeded",
            "",
            "provider-quota",
            "provider-quota",
        ),
        (
            429,
            "organization_usage_limit_exceeded",
            "",
            "provider-quota",
            "provider-quota",
        ),
        (
            429,
            "rate_limit_exceeded",
            "requests",
            "rate-limited",
            "provider-quota",
        ),
        (
            429,
            "slow_down",
            "rate_limit_error",
            "rate-limited",
            "provider-quota",
        ),
        (
            401,
            "invalid_api_key",
            "invalid_request_error",
            "credential-rejected",
            "credential-rejected",
        ),
        (
            404,
            "model_not_found",
            "invalid_request_error",
            "plan-not-allowed",
            "plan-not-allowed",
        ),
        (
            403,
            "model_not_found",
            "invalid_request_error",
            "plan-not-allowed",
            "plan-not-allowed",
        ),
        (
            403,
            "unsupported_country_region_territory",
            "request_forbidden",
            "plan-not-allowed",
            "plan-not-allowed",
        ),
        (
            403,
            "insufficient_permissions",
            "invalid_request_error",
            "permission-missing",
            "listing-not-permitted",
        ),
        (
            400,
            "invalid_value",
            "invalid_request_error",
            "transcription-failed",
            "listing-failed",
        ),
        (
            403,
            "something_new",
            "invalid_request_error",
            "credential-rejected",
            "listing-not-permitted",
        ),
    ] {
        let said = body(code, kind);
        let (mut model, provider) = open(&transcriber());
        provider.key("openai", "sk-test");
        provider.answer("https://api.openai.com/", http, said.as_bytes());
        let heard = block_on(model.as_stt().expect("stt").transcribe(&[0.0; 160], None))
            .unwrap_err()
            .code;
        assert_eq!(heard, stt, "stt {http} {code} {kind}");

        let (api, provider) = remote_api("openai");
        provider.key("openai", "sk-test");
        provider.answer("https://api.openai.com/", http, said.as_bytes());
        let listed = block_on(OpenAi.models(&api, &facts())).map_err(|e| e.code);
        assert_eq!(listed, Err(listing), "listing {http} {code} {kind}");
    }
}

fn open(
    model: &RemoteModelInfo,
) -> (
    Box<dyn BackendModel>,
    std::sync::Arc<crate::test_support::FakeProvider>,
) {
    let (api, provider) = remote_api("openai");
    (OpenAi.open(api, model, &facts()).expect("opened"), provider)
}

#[test]
fn a_turn_is_sent_as_a_wav_in_a_form_with_the_model_and_the_language() {
    let (mut model, provider) = open(&transcriber());
    provider.key("openai", "sk-test");
    provider.answer(
        "https://api.openai.com/v1/audio/transcriptions",
        200,
        r#"{"text": " Hola, ¿qué tal? "}"#.as_bytes(),
    );
    let stt = model.as_stt().expect("speech to text");
    let text = block_on(stt.transcribe(&[0.0; 1_600], Some("es-ES")));
    assert_eq!(text.as_deref(), Ok("Hola, ¿qué tal?"));

    let requests = provider.requests();
    let request = &requests[0];
    assert_eq!(request.method, "POST");
    assert_eq!(header(request, "authorization"), Some("Bearer sk-test"));
    let content_type = header(request, "content-type").unwrap_or_default();
    assert!(content_type.starts_with("multipart/form-data; boundary="));
    let body = &request.body;
    assert!(contains(
        body,
        "name=\"model\"\r\n\r\ngpt-4o-transcribe\r\n"
    ));
    assert!(contains(body, "name=\"language\"\r\n\r\nes\r\n"));
    assert!(contains(body, "name=\"response_format\"\r\n\r\njson\r\n"));
    assert!(contains(
        body,
        "filename=\"turn.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFF"
    ));
}

#[test]
fn without_a_key_nothing_is_sent_and_refusals_have_their_codes() {
    let (mut model, provider) = open(&transcriber());
    let stt = model.as_stt().expect("speech to text");
    let code = |stt: &mut dyn crate::backend::SttModel| {
        block_on(stt.transcribe(&[0.0; 160], None))
            .unwrap_err()
            .code
    };
    assert_eq!(code(stt), "credential-missing");
    assert!(provider.requests().is_empty());

    provider.key("openai", "sk-test");
    assert_eq!(code(stt), "request-failed", "no answer");
    for (status, expected) in [
        (401, "credential-rejected"),
        (402, "provider-quota"),
        (429, "rate-limited"),
        (500, "transcription-failed"),
    ] {
        let (mut model, provider) = open(&transcriber());
        provider.key("openai", "sk-test");
        provider.answer("https://api.openai.com/", status, b"{}");
        assert_eq!(code(model.as_stt().expect("stt")), expected, "{status}");
    }
}

#[test]
fn a_model_of_no_kind_is_unsupported() {
    let (api, _) = remote_api("openai");
    let unknown = RemoteModelInfo {
        id: "gpt-4o".into(),
        capabilities: Vec::new(),
        ..transcriber()
    };
    assert_eq!(
        OpenAi
            .open(api, &unknown, &facts())
            .map(drop)
            .unwrap_err()
            .code,
        "unsupported-model"
    );
}

/// ENG-07: a turn longer than 30 seconds asks the provider to cut it, as the spec says `gpt-4o-transcribe-diarize`
/// requires; a shorter one is sent as one block, as before.
#[test]
fn a_turn_longer_than_30_seconds_is_sent_with_the_specs_chunking_strategy() {
    let diarize = RemoteModelInfo {
        id: "gpt-4o-transcribe-diarize".into(),
        ..transcriber()
    };
    let (mut model, provider) = open(&diarize);
    provider.key("openai", "sk-test");
    provider.answer(
        "https://api.openai.com/v1/audio/transcriptions",
        200,
        br#"{"text": "hi"}"#,
    );
    let stt = model.as_stt().expect("speech to text");
    block_on(stt.transcribe(&[0.0; 16_000 * 45], None)).expect("transcribed");
    block_on(stt.transcribe(&[0.0; 16_000 * 5], None)).expect("transcribed");
    let requests = provider.requests();
    let chunked = "name=\"chunking_strategy\"\r\n\r\nauto\r\n";
    assert!(
        contains(&requests[0].body, chunked),
        "45 s: cut by the provider"
    );
    assert!(!contains(&requests[1].body, chunked), "5 s: one block");
}

/// `whisper-1` is never sent `chunking_strategy`, however long the turn: the spec does not say it takes it.
#[test]
fn whisper_1_is_never_sent_a_chunking_strategy() {
    let whisper = RemoteModelInfo {
        id: "whisper-1".into(),
        ..transcriber()
    };
    let (mut model, provider) = open(&whisper);
    provider.key("openai", "sk-test");
    provider.answer(
        "https://api.openai.com/v1/audio/transcriptions",
        200,
        br#"{"text": "hi"}"#,
    );
    let stt = model.as_stt().expect("speech to text");
    block_on(stt.transcribe(&[0.0; 16_000 * 45], None)).expect("transcribed");
    assert!(!contains(
        &provider.requests()[0].body,
        "name=\"chunking_strategy\""
    ));
}
