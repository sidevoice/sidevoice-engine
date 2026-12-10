//! Mistral's adapter against a fake provider: what it reads from its spec, what its listings keep (models by the
//! listing's own flags, voices page by page), what each call sends (URL, key, form or JSON), what each answer becomes
//! (a WAV file in base64, read by its header), and how refusals read; no key, no network.

use base64::Engine as _;
use serde_json::{json, Value};

use super::Mistral;
use crate::backend::BackendModel;
use crate::provider::api::wav;
use crate::provider::{Adapter, Facts, RemoteModelInfo};
use crate::test_support::{block_on, contains, header, remote_api, FakeProvider};
use crate::{Capability, Gender, Voice};

#[cfg(web)]
use wasm_bindgen_test::wasm_bindgen_test as test;

/// The parts of Mistral's spec its facts come from, shaped as the spec shapes them (`docs.mistral.ai/openapi.yaml`,
/// read as JSON values).
fn spec() -> Value {
    json!({
        "paths": {
            "/v1/audio/transcriptions": { "post": { "operationId": "audio_api_v1_transcriptions_post" } },
            "/v1/audio/speech": { "post": { "responses": { "200": { "content": {
                "application/json": { "schema": { "type": "object", "properties": {
                    "audio_data": { "type": "string", "description": "Base64 encoded audio data" },
                }}},
            }}}}},
            "/v2/audio/voices": { "get": { "operationId": "audio_v2_voices_list" } },
        },
        "components": { "schemas": {
            "AudioTranscriptionRequest": { "properties": {
                "model": { "type": "string", "examples": ["voxtral-mini-latest", "voxtral-mini-2507"] },
                "file": { "anyOf": [{ "$ref": "#/components/schemas/File" }, { "type": "null" }] },
                "language": { "anyOf": [{ "type": "string" }, { "type": "null" }] },
            }},
            "SpeechRequest": { "properties": {
                "model": { "anyOf": [{ "type": "string" }, { "type": "null" }] },
                "voice_id": { "anyOf": [{ "type": "string" }, { "type": "null" }] },
                "input": { "type": "string" },
                "response_format": { "$ref": "#/components/schemas/SpeechOutputFormat", "default": "mp3" },
            }},
            "SpeechOutputFormat": { "type": "string", "enum": ["pcm", "wav", "mp3", "flac", "opus"] },
            "ModelCapabilities": { "properties": {
                "completion_chat": { "type": "boolean" },
                "audio_transcription": { "type": "boolean" },
                "audio_transcription_realtime": { "type": "boolean" },
                "audio_speech": { "type": "boolean" },
            }},
            "BaseModelCard": { "properties": {
                "id": { "type": "string" },
                "capabilities": { "$ref": "#/components/schemas/ModelCapabilities" },
                "audio_transcription_capabilities": { "anyOf": [
                    { "$ref": "#/components/schemas/AudioTranscriptionCapabilities" }, { "type": "null" },
                ]},
                "audio_speech_capabilities": { "anyOf": [
                    { "$ref": "#/components/schemas/AudioSpeechCapabilities" }, { "type": "null" },
                ]},
            }},
            "AudioTranscriptionCapabilities": { "properties": {
                "modes": { "type": "array", "items": { "type": "string" } },
                "languages": { "type": "array", "items": { "type": "string" } },
            }},
            "AudioSpeechCapabilities": { "properties": {
                "modes": { "type": "array", "items": { "type": "string" } },
                "response_formats": { "type": "array", "items": { "type": "string" } },
            }},
        }},
    })
}

fn facts() -> Facts {
    Mistral.facts(&spec()).expect("facts")
}

fn voice(id: &str) -> Voice {
    Voice {
        id: id.into(),
        name: None,
        languages: Vec::new(),
        gender: None,
    }
}

fn transcriber(languages: &[&str]) -> RemoteModelInfo {
    RemoteModelInfo {
        id: "voxtral-mini-transcribe-3-0".into(),
        capabilities: vec![Capability::Stt],
        languages: languages.iter().map(|tag| (*tag).to_owned()).collect(),
        voices: Vec::new(),
        speed: None,
    }
}

fn speaker() -> RemoteModelInfo {
    RemoteModelInfo {
        id: "voxtral-mini-tts-3-0".into(),
        capabilities: vec![Capability::Tts],
        languages: Vec::new(),
        voices: vec![voice("gb_jane_neutral"), voice("fr_marie")],
        speed: None,
    }
}

fn open(model: &RemoteModelInfo) -> (Box<dyn BackendModel>, std::sync::Arc<FakeProvider>) {
    let (api, provider) = remote_api("mistral");
    (
        Mistral.open(api, model, &facts()).expect("opened"),
        provider,
    )
}

#[test]
fn its_facts_come_from_its_spec_and_a_spec_without_them_is_unreadable() {
    let facts = facts();
    assert!(
        facts.speech_to_text.is_empty() && facts.text_to_speech.is_empty(),
        "the spec enumerates no audio model: the listing says"
    );
    assert!(facts.voices.is_empty(), "the voices are listed live");
    let stt = facts.of(Capability::Stt, "voxtral-mini-transcribe-3-0");
    assert_eq!(
        (stt.model.as_str(), stt.language.as_deref(), stt.speed),
        ("voxtral-mini-transcribe-3-0", Some("language"), None)
    );
    let tts = facts.of(Capability::Tts, "voxtral-mini-tts-3-0");
    assert_eq!(
        (tts.language.as_deref(), tts.speed),
        (None, None),
        "the speech request takes neither a language nor a speed"
    );

    let broken = |path: &[&str]| {
        let mut spec = spec();
        let (last, parents) = path.split_last().expect("a path");
        let parent = parents
            .iter()
            .fold(&mut spec, |value, key| &mut value[*key]);
        parent.as_object_mut().expect("an object").remove(*last);
        Mistral.facts(&spec).map(drop).map_err(|e| e.code)
    };
    for path in [
        &[
            "components",
            "schemas",
            "SpeechRequest",
            "properties",
            "voice_id",
        ][..],
        &[
            "components",
            "schemas",
            "ModelCapabilities",
            "properties",
            "audio_speech",
        ],
        &[
            "components",
            "schemas",
            "ModelCapabilities",
            "properties",
            "audio_transcription",
        ],
        &["components", "schemas", "AudioTranscriptionRequest"],
        &["paths", "/v2/audio/voices"],
        &["paths", "/v1/audio/speech"],
        &["paths", "/v1/audio/transcriptions"],
        &[
            "components",
            "schemas",
            "BaseModelCard",
            "properties",
            "audio_transcription_capabilities",
        ],
        &[
            "components",
            "schemas",
            "BaseModelCard",
            "properties",
            "audio_speech_capabilities",
        ],
        &[
            "components",
            "schemas",
            "AudioTranscriptionCapabilities",
            "properties",
            "modes",
        ],
        &[
            "components",
            "schemas",
            "AudioTranscriptionCapabilities",
            "properties",
            "languages",
        ],
        &[
            "components",
            "schemas",
            "AudioSpeechCapabilities",
            "properties",
            "modes",
        ],
        &[
            "components",
            "schemas",
            "AudioSpeechCapabilities",
            "properties",
            "response_formats",
        ],
        &["components", "schemas", "AudioSpeechCapabilities"],
    ] {
        assert_eq!(broken(path), Err("provider-spec-unreadable"), "{path:?}");
    }
    let mut no_wav = spec();
    no_wav["components"]["schemas"]["SpeechOutputFormat"]["enum"] = json!(["pcm", "mp3"]);
    assert_eq!(
        Mistral.facts(&no_wav).map(drop).map_err(|e| e.code),
        Err("provider-spec-unreadable")
    );
    let mut no_language = spec();
    no_language["components"]["schemas"]["AudioTranscriptionRequest"]["properties"]
        .as_object_mut()
        .expect("an object")
        .remove("language");
    let facts = Mistral.facts(&no_language).expect("facts");
    assert_eq!(facts.transcription.language, None, "no field, no language");
    assert_eq!(
        Mistral.facts(&json!({})).map(drop).map_err(|e| e.code),
        Err("provider-spec-unreadable")
    );
}

/// A part of Mistral's `GET /v1/models` answer: a chat model, an offline and a realtime-only transcriber, a speaker,
/// a model whose listing gives no details, and models whose details list no mode or no format at all.
const MODELS: &[u8] = br#"{"object": "list", "data": [
    {"id": "mistral-small-latest", "capabilities": {"completion_chat": true, "audio_transcription": false, "audio_speech": false}},
    {"id": "voxtral-mini-tts-3-0", "capabilities": {"audio_speech": true},
     "audio_speech_capabilities": {"modes": ["offline", "realtime"], "response_formats": ["pcm", "wav", "mp3"]}},
    {"id": "voxtral-mini-transcribe-3-0", "capabilities": {"audio_transcription": true},
     "audio_transcription_capabilities": {"modes": ["offline"], "languages": ["en", "es", "fr"]}},
    {"id": "voxtral-mini-transcribe-realtime-3-0", "capabilities": {"audio_transcription": true, "audio_transcription_realtime": true},
     "audio_transcription_capabilities": {"modes": ["realtime"], "languages": ["en"]}},
    {"id": "voxtral-small-transcribe-3", "capabilities": {"audio_transcription": true}, "audio_transcription_capabilities": null},
    {"id": "voxtral-tts-mp3-only", "capabilities": {"audio_speech": true},
     "audio_speech_capabilities": {"modes": ["offline"], "response_formats": ["mp3"]}},
    {"id": "voxtral-transcribe-no-modes", "capabilities": {"audio_transcription": true},
     "audio_transcription_capabilities": {"modes": [], "languages": ["en"]}},
    {"id": "voxtral-tts-no-modes", "capabilities": {"audio_speech": true},
     "audio_speech_capabilities": {"modes": [], "response_formats": ["wav"]}},
    {"id": "voxtral-tts-no-formats", "capabilities": {"audio_speech": true},
     "audio_speech_capabilities": {"modes": ["offline"], "response_formats": []}},
    {"id": "voxtral-tts-unstated", "capabilities": {"audio_speech": true},
     "audio_speech_capabilities": {"instruction": false}}
]}"#;

#[test]
fn the_listing_keeps_the_models_it_flags_as_audio_that_work_on_a_whole_recording() {
    let (api, provider) = remote_api("mistral");
    assert_eq!(
        block_on(Mistral.models(&api, &facts())).map_err(|e| e.code),
        Err("credential-missing")
    );
    assert!(provider.requests().is_empty(), "no key, no call");

    provider.key("mistral", "mk-test");
    provider.answer("https://api.mistral.ai/v1/models", 200, MODELS);
    let models = block_on(Mistral.models(&api, &facts())).expect("listed");
    let listed: Vec<_> = models
        .iter()
        .map(|model| {
            (
                model.id.as_str(),
                model.capabilities.clone(),
                model.languages.clone(),
                model.speed,
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            (
                "voxtral-mini-transcribe-3-0",
                vec![Capability::Stt],
                vec!["en".to_owned(), "es".to_owned(), "fr".to_owned()],
                None
            ),
            ("voxtral-small-transcribe-3", vec![Capability::Stt], Vec::new(), None),
            ("voxtral-mini-tts-3-0", vec![Capability::Tts], Vec::new(), None),
            ("voxtral-tts-unstated", vec![Capability::Tts], Vec::new(), None),
        ],
        "speech to text first, each in the listing's order; no chat model, no realtime-only one, no speaker without wav, \
         and an empty list of modes or formats supports nothing (a field left out restricts nothing)"
    );
    let request = &provider.requests()[0];
    assert_eq!(
        (request.method, header(request, "authorization")),
        ("GET", Some("Bearer mk-test"))
    );

    provider.answer(
        "https://api.mistral.ai/v1/models",
        200,
        br#"{"detail": "nope"}"#,
    );
    assert_eq!(
        block_on(Mistral.models(&api, &facts())).map_err(|e| e.code),
        Err("listing-failed")
    );
}

#[test]
fn a_listing_refused_reads_as_the_providers_status() {
    for (status, body, expected) in [
        (
            401,
            &br#"{"detail": "Invalid API Key"}"#[..],
            "credential-rejected",
        ),
        (403, b"{}", "listing-not-permitted"),
        (429, b"{}", "provider-quota"),
        (503, b"{}", "provider-unreachable"),
        (404, b"{}", "listing-failed"),
    ] {
        let (api, provider) = remote_api("mistral");
        provider.key("mistral", "mk-test");
        provider.answer("https://api.mistral.ai/", status, body);
        let listed = block_on(Mistral.models(&api, &facts())).map_err(|e| e.code);
        assert_eq!(listed, Err(expected), "{status}");
    }
    let (api, provider) = remote_api("mistral");
    provider.key("mistral", "mk-test");
    let listed = block_on(Mistral.models(&api, &facts())).map_err(|e| e.code);
    assert_eq!(listed, Err("provider-unreachable"), "no answer");
}

#[test]
fn the_voices_are_every_page_of_the_listing_by_slug_or_id() {
    let (api, provider) = remote_api("mistral");
    provider.key("mistral", "mk-test");
    provider.answer(
        "https://api.mistral.ai/v2/audio/voices?page_size=100",
        200,
        br#"{"data": [
            {"id": "4b1d2c3e-0000-4000-8000-000000000001", "slug": "gb_jane_neutral", "name": "Jane", "languages": ["en"], "gender": "female", "type": "preset"},
            {"id": "4b1d2c3e-0000-4000-8000-000000000002", "slug": "fr_paul", "name": "Paul", "languages": ["fr"], "gender": "male", "type": "preset"}
        ], "next_page_token": "page 2/="}"#,
    );
    provider.answer(
        "https://api.mistral.ai/v2/audio/voices?page_size=100&page_token=page+2%2F%3D",
        200,
        br#"{"data": [
            {"id": "a3e8f2b1-4c9d-4a6b-8e2f-1c3d5e7a9b0c", "slug": null, "name": "Mine", "languages": ["en", "fr"], "gender": "neutral", "type": "custom"},
            {"name": "no id"}
        ], "next_page_token": null}"#,
    );
    let voices = block_on(Mistral.voices(&api, &facts())).expect("listed");
    let listed: Vec<_> = voices
        .iter()
        .map(|voice| {
            (
                voice.id.as_str(),
                voice.name.as_deref(),
                voice.languages.clone(),
                voice.gender,
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            (
                "gb_jane_neutral",
                Some("Jane"),
                vec!["en".to_owned()],
                Some(Gender::Female)
            ),
            (
                "fr_paul",
                Some("Paul"),
                vec!["fr".to_owned()],
                Some(Gender::Male)
            ),
            (
                "a3e8f2b1-4c9d-4a6b-8e2f-1c3d5e7a9b0c",
                Some("Mine"),
                vec!["en".to_owned(), "fr".to_owned()],
                None
            ),
        ],
        "a preset by its slug, a saved voice by its id; a voice with no id is left out"
    );
    let requests = provider.requests();
    assert_eq!(requests.len(), 2, "two pages, then no token");
    assert_eq!(
        header(&requests[1], "authorization"),
        Some("Bearer mk-test")
    );

    let (api, provider) = remote_api("mistral");
    provider.key("mistral", "mk-test");
    provider.answer("https://api.mistral.ai/v2/audio/voices", 200, b"not json");
    let listed = block_on(Mistral.voices(&api, &facts())).map_err(|e| e.code);
    assert_eq!(listed, Err("listing-failed"));
}

/// A listing that always gives another page is cut after twenty: the voices it gave are kept.
#[test]
fn a_voice_listing_that_never_ends_is_cut() {
    let (api, provider) = remote_api("mistral");
    provider.key("mistral", "mk-test");
    provider.answer(
        "https://api.mistral.ai/v2/audio/voices",
        200,
        br#"{"data": [{"id": "x", "name": "X"}], "next_page_token": "again"}"#,
    );
    let voices = block_on(Mistral.voices(&api, &facts())).expect("listed");
    assert_eq!(voices.len(), 20);
    assert_eq!(provider.requests().len(), 20);
}

#[test]
fn a_turn_is_sent_as_a_wav_in_a_form_with_the_model_and_a_language_the_model_lists() {
    let (mut model, provider) = open(&transcriber(&["en", "es"]));
    provider.key("mistral", "mk-test");
    provider.answer(
        "https://api.mistral.ai/v1/audio/transcriptions",
        200,
        r#"{"model": "voxtral-mini-transcribe-3-0", "text": " Hola, ¿qué tal? ", "language": "es"}"#.as_bytes(),
    );
    let stt = model.as_stt().expect("speech to text");
    let text = block_on(stt.transcribe(&[0.0; 1_600], Some("es-ES")));
    assert_eq!(text.as_deref(), Ok("Hola, ¿qué tal?"));
    block_on(stt.transcribe(&[0.0; 1_600], Some("ja"))).expect("transcribed");

    let requests = provider.requests();
    let request = &requests[0];
    assert_eq!(request.method, "POST");
    assert_eq!(header(request, "authorization"), Some("Bearer mk-test"));
    let content_type = header(request, "content-type").unwrap_or_default();
    assert!(content_type.starts_with("multipart/form-data; boundary="));
    let body = &request.body;
    assert!(contains(
        body,
        "name=\"model\"\r\n\r\nvoxtral-mini-transcribe-3-0\r\n"
    ));
    assert!(contains(body, "name=\"language\"\r\n\r\nes\r\n"));
    assert!(contains(
        body,
        "filename=\"turn.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFF"
    ));
    assert!(
        !contains(body, "response_format"),
        "the request has no such field"
    );
    assert!(
        !contains(&requests[1].body, "name=\"language\""),
        "a language the model does not list is not sent"
    );

    // A model whose listing names no language cannot be told one.
    let (mut model, provider) = open(&transcriber(&[]));
    provider.key("mistral", "mk-test");
    provider.answer(
        "https://api.mistral.ai/v1/audio/transcriptions",
        200,
        br#"{"text": "hi"}"#,
    );
    let stt = model.as_stt().expect("speech to text");
    block_on(stt.transcribe(&[0.0; 160], Some("en"))).expect("transcribed");
    assert!(!contains(&provider.requests()[0].body, "name=\"language\""));
}

#[test]
fn without_a_key_nothing_is_sent_and_refusals_have_their_codes() {
    let (mut model, provider) = open(&transcriber(&["en"]));
    let code = |stt: &mut dyn crate::backend::SttModel| {
        block_on(stt.transcribe(&[0.0; 160], None))
            .unwrap_err()
            .code
    };
    assert_eq!(code(model.as_stt().expect("stt")), "credential-missing");
    assert!(provider.requests().is_empty());

    provider.key("mistral", "mk-test");
    assert_eq!(
        code(model.as_stt().expect("stt")),
        "request-failed",
        "no answer"
    );
    for (status, expected) in [
        (401, "credential-rejected"),
        (402, "provider-quota"),
        (429, "rate-limited"),
        (500, "transcription-failed"),
    ] {
        let (mut model, provider) = open(&transcriber(&["en"]));
        provider.key("mistral", "mk-test");
        provider.answer("https://api.mistral.ai/", status, b"{}");
        assert_eq!(code(model.as_stt().expect("stt")), expected, "{status}");
    }
}

/// `samples` as a WAV file of 32-bit floats, mono, at `rate`.
fn float_wav(samples: &[f32], rate: u32) -> Vec<u8> {
    let data = (samples.len() * 4) as u32;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&3u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

/// Mistral's answer to a speech: the file in base64, in `audio_data`.
fn answer(file: &[u8]) -> Vec<u8> {
    let encoded = base64::engine::general_purpose::STANDARD.encode(file);
    json!({ "audio_data": encoded }).to_string().into_bytes()
}

#[test]
fn speech_is_asked_as_wav_with_a_listed_voice_and_read_in_the_encoding_its_header_states() {
    let (mut model, provider) = open(&speaker());
    provider.key("mistral", "mk-test");
    provider.answer(
        "https://api.mistral.ai/v1/audio/speech",
        200,
        &answer(&wav(&[0.5, -0.5], 24_000)),
    );
    let tts = model.as_tts().expect("text to speech");
    assert_eq!(tts.voices(), ["gb_jane_neutral", "fr_marie"]);
    assert_eq!(tts.sample_rate(), 24_000);
    let samples = block_on(tts.speak("Hola", &voice("fr_marie"), Some("es"), 1.5)).expect("spoken");
    assert_eq!(samples.len(), 2);
    assert!(
        (samples[0] - 0.5).abs() < 1e-3 && (samples[1] + 0.5).abs() < 1e-3,
        "16-bit"
    );

    let requests = provider.requests();
    let body: Value = serde_json::from_slice(&requests[0].body).expect("JSON");
    assert_eq!(
        body,
        json!({
            "model": "voxtral-mini-tts-3-0",
            "input": "Hola",
            "voice_id": "fr_marie",
            "response_format": "wav",
        }),
        "no language and no speed: the spec gives its request neither"
    );
    assert_eq!(
        header(&requests[0], "authorization"),
        Some("Bearer mk-test")
    );
    assert_eq!(
        header(&requests[0], "content-type"),
        Some("application/json")
    );

    provider.answer(
        "https://api.mistral.ai/v1/audio/speech",
        200,
        &answer(&float_wav(&[0.25, -1.0], 24_000)),
    );
    let samples = block_on(tts.speak("Hola", &voice("fr_marie"), None, 1.0));
    assert_eq!(
        samples,
        Ok(vec![0.25, -1.0]),
        "32-bit floats, as the header says"
    );

    let refused = block_on(tts.speak("Hola", &voice("ash"), None, 1.0));
    assert_eq!(refused.map_err(|e| e.code), Err("unknown-voice"));
}

/// An answer that is not the speech expected fails with `speech-failed` and says why, rather than play at the wrong
/// speed or as noise.
#[test]
fn speech_that_is_not_mono_wav_at_24_khz_fails_and_says_why() {
    let stereo = {
        let mut file = wav(&[0.0, 0.0], 24_000);
        file[22] = 2;
        file
    };
    for (body, why) in [
        (
            answer(&wav(&[0.0; 4], 44_100)),
            "speech at 44100 Hz, not 24000",
        ),
        (answer(&stereo), "a WAV file of 2 channels, not one"),
        (answer(b"ID3 an mp3"), "not a WAV file"),
        (
            br#"{"audio_data": "not base64!"}"#.to_vec(),
            "audio_data is not base64",
        ),
    ] {
        let (mut model, provider) = open(&speaker());
        provider.key("mistral", "mk-test");
        provider.answer("https://api.mistral.ai/v1/audio/speech", 200, &body);
        let tts = model.as_tts().expect("text to speech");
        let failed = block_on(tts.speak("Hola", &voice("fr_marie"), None, 1.0)).unwrap_err();
        assert_eq!(
            (failed.code, failed.detail.as_deref()),
            ("speech-failed", Some(why))
        );
    }
    let (mut model, provider) = open(&speaker());
    provider.key("mistral", "mk-test");
    provider.answer("https://api.mistral.ai/v1/audio/speech", 200, b"{}");
    let tts = model.as_tts().expect("text to speech");
    let failed = block_on(tts.speak("Hola", &voice("fr_marie"), None, 1.0));
    assert_eq!(
        failed.map_err(|e| e.code),
        Err("speech-failed"),
        "no audio_data"
    );
}

/// What Mistral answers a refused call with (`{"object": "error", "message", "type", "code"}`, its error glossary; a
/// key it does not know, `{"detail": "Invalid API Key"}`): its `type` decides before the HTTP status, for speech to
/// text, text to speech and a listing alike, and what it said comes with the error.
#[test]
fn a_refusal_is_told_by_the_type_mistral_names() {
    let body = |kind: &str, code: &str| {
        format!(
            r#"{{"object": "error", "message": "m", "type": "{kind}", "param": null, "code": "{code}", "raw_status_code": 0}}"#
        )
    };
    // (http, type, code, stt, tts, listing)
    for (http, kind, code, stt, tts, listing) in [
        (
            429,
            "rate_limited",
            "1300",
            "rate-limited",
            "rate-limited",
            "provider-quota",
        ),
        (
            402,
            "billing_wallet_depleted",
            "2308",
            "provider-quota",
            "provider-quota",
            "provider-quota",
        ),
        (
            402,
            "billing_spend_limit_api_key",
            "2313",
            "provider-quota",
            "provider-quota",
            "provider-quota",
        ),
        (
            403,
            "billing_spend_check_denied",
            "2307",
            "provider-quota",
            "provider-quota",
            "provider-quota",
        ),
        (
            402,
            "billing_no_api_budget_configured",
            "2314",
            "plan-not-allowed",
            "plan-not-allowed",
            "plan-not-allowed",
        ),
        (
            403,
            "billing_organization_inactive",
            "2305",
            "plan-not-allowed",
            "plan-not-allowed",
            "plan-not-allowed",
        ),
        (
            403,
            "billing_api_tier_pending",
            "2306",
            "plan-not-allowed",
            "plan-not-allowed",
            "plan-not-allowed",
        ),
        (
            400,
            "invalid_model",
            "1500",
            "plan-not-allowed",
            "plan-not-allowed",
            "plan-not-allowed",
        ),
        (
            400,
            "invalid_request_invalid_args",
            "3051",
            "transcription-failed",
            "speech-failed",
            "listing-failed",
        ),
        (
            429,
            "backend_out_of_capacity",
            "3505",
            "rate-limited",
            "rate-limited",
            "provider-quota",
        ),
        (
            503,
            "internal_server_error",
            "3505",
            "transcription-failed",
            "speech-failed",
            "provider-unreachable",
        ),
    ] {
        let said = body(kind, code);
        let (mut model, provider) = open(&transcriber(&["en"]));
        provider.key("mistral", "mk-test");
        provider.answer("https://api.mistral.ai/", http, said.as_bytes());
        let heard =
            block_on(model.as_stt().expect("stt").transcribe(&[0.0; 160], None)).unwrap_err();
        assert_eq!(heard.code, stt, "stt {http} {kind}");
        assert_eq!(heard.detail.as_deref(), Some(format!("{kind}: m").as_str()));

        let (mut model, provider) = open(&speaker());
        provider.key("mistral", "mk-test");
        provider.answer("https://api.mistral.ai/", http, said.as_bytes());
        let spoken = block_on(model.as_tts().expect("tts").speak(
            "Hola",
            &voice("fr_marie"),
            None,
            1.0,
        ))
        .unwrap_err()
        .code;
        assert_eq!(spoken, tts, "tts {http} {kind}");

        let (api, provider) = remote_api("mistral");
        provider.key("mistral", "mk-test");
        provider.answer("https://api.mistral.ai/", http, said.as_bytes());
        let listed = block_on(Mistral.models(&api, &facts())).map_err(|e| e.code);
        assert_eq!(listed, Err(listing), "listing {http} {kind}");
    }
    let (mut model, provider) = open(&speaker());
    provider.key("mistral", "mk-test");
    provider.answer(
        "https://api.mistral.ai/",
        404,
        br#"{"object": "error", "message": "Voice 'x' not found.", "type": "invalid_voice", "code": "3051"}"#,
    );
    let refused = block_on(model.as_tts().expect("tts").speak(
        "Hola",
        &voice("fr_marie"),
        None,
        1.0,
    ))
    .unwrap_err();
    assert_eq!(
        (refused.code, refused.detail.as_deref()),
        ("speech-failed", Some("invalid_voice: Voice 'x' not found."))
    );
}

#[test]
fn a_model_of_no_kind_is_unsupported() {
    let (api, _) = remote_api("mistral");
    let unknown = RemoteModelInfo {
        capabilities: Vec::new(),
        ..speaker()
    };
    assert_eq!(
        Mistral
            .open(api, &unknown, &facts())
            .map(drop)
            .unwrap_err()
            .code,
        "unsupported-model"
    );
}
