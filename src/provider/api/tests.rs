//! What every provider's API shares: how its answers' statuses read, forms, audio in and out, language tags, JSON
//! answers.

#[cfg(native)]
use super::wav_samples;
use super::{pcm16, primary_subtag, text, wav, Form};
use crate::host::HttpRequest;
use crate::test_support::{block_on, logged, remote_api};

#[cfg(web)]
use wasm_bindgen_test::wasm_bindgen_test as test;

#[test]
fn a_form_is_its_parts_between_boundaries() {
    let (content_type, body) = Form::new()
        .text("model", "m")
        .file("file", "a.wav", "audio/wav", b"RIFF")
        .finish();
    let boundary = content_type
        .strip_prefix("multipart/form-data; boundary=")
        .expect("a multipart type");
    let expected = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nm\r\n--{boundary}\r\n\
         Content-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\nContent-Type: audio/wav\r\n\r\n\
         RIFF\r\n--{boundary}--\r\n"
    );
    assert_eq!(String::from_utf8(body).expect("text"), expected);
}

#[test]
fn a_turn_is_a_16_bit_mono_wav_and_speech_comes_back_from_16_bit_pcm() {
    let file = wav(&[0.0, 1.0, -1.0, 2.0], 16_000);
    assert_eq!(&file[..4], b"RIFF");
    assert_eq!(&file[8..16], b"WAVEfmt ");
    assert_eq!(u32::from_le_bytes(file[24..28].try_into().unwrap()), 16_000);
    assert_eq!(u16::from_le_bytes([file[34], file[35]]), 16, "bits");
    assert_eq!(
        u32::from_le_bytes(file[40..44].try_into().unwrap()),
        8,
        "data bytes"
    );
    let samples = pcm16(&file[44..]);
    assert_eq!(samples.len(), 4);
    assert!(
        (samples[1] - 1.0).abs() < 1e-3 && (samples[3] - 1.0).abs() < 1e-3,
        "clamped"
    );
    assert_eq!(
        pcm16(&[0x00, 0x40, 0x00, 0xC0, 0x7F]),
        [0.5, -0.5],
        "an odd byte is dropped"
    );
}

#[test]
fn a_language_is_sent_as_its_primary_subtag() {
    assert_eq!(primary_subtag("es-ES"), "es");
    assert_eq!(primary_subtag("PT_br"), "pt");
}

#[test]
fn a_call_and_a_listing_read_the_same_statuses_their_own_way() {
    let request = || HttpRequest {
        method: "GET",
        url: "https://api.example/v1/x".into(),
        headers: Vec::new(),
        body: Vec::new(),
    };
    for (status, call, listing) in [
        (401, "credential-rejected", "credential-rejected"),
        (402, "provider-quota", "provider-quota"),
        (403, "credential-rejected", "listing-not-permitted"),
        (429, "rate-limited", "provider-quota"),
        (500, "speech-failed", "provider-unreachable"),
        (400, "speech-failed", "listing-failed"),
    ] {
        let (api, provider) = remote_api("example");
        provider.answer("https://api.example/", status, b"{}");
        let called = block_on(api.call(request(), "speech-failed")).map_err(|e| e.code);
        let listed = block_on(api.list(request())).map_err(|e| e.code);
        assert_eq!((called, listed), (Err(call), Err(listing)), "{status}");
    }
    let (api, provider) = remote_api("example");
    provider.answer("https://api.example/", 200, b"ok");
    assert_eq!(block_on(api.list(request())).as_deref(), Ok(&b"ok"[..]));
}

#[test]
fn an_answers_text_is_trimmed_and_its_absence_fails() {
    assert_eq!(
        text(br#"{"text": " hola "}"#, "text", "x").as_deref(),
        Ok("hola")
    );
    assert_eq!(text(b"{}", "text", "x").map_err(|e| e.code), Err("x"));
    assert_eq!(text(b"nope", "text", "x").map_err(|e| e.code), Err("x"));
}

/// ElevenLabs answers a key whose credit is spent, a scoped key without a permission and a plan that does not allow a
/// voice or a model with a 401, 402 or 403 that names what it is in `detail.status`; the engine tells a call and a
/// listing by that, and only an answer that names nothing it knows is told by its HTTP status.
#[test]
fn a_provider_that_names_a_refusal_is_read_by_what_it_names_on_a_call_and_on_a_listing() {
    let request = || HttpRequest {
        method: "GET",
        url: "https://api.example/v1/x".into(),
        headers: Vec::new(),
        body: Vec::new(),
    };
    let named = |status: &str| format!(r#"{{"detail": {{"status": "{status}", "message": "m"}}}}"#);
    for (http, said, call, listing) in [
        (
            401,
            "invalid_api_key",
            "credential-rejected",
            "credential-rejected",
        ),
        (401, "quota_exceeded", "provider-quota", "provider-quota"),
        (
            401,
            "missing_permissions",
            "permission-missing",
            "listing-not-permitted",
        ),
        (
            403,
            "insufficient_permissions",
            "permission-missing",
            "listing-not-permitted",
        ),
        (
            402,
            "insufficient_credits",
            "provider-quota",
            "provider-quota",
        ),
        (
            401,
            "detected_unusual_activity",
            "plan-not-allowed",
            "plan-not-allowed",
        ),
        (
            403,
            "voice_access_denied",
            "plan-not-allowed",
            "plan-not-allowed",
        ),
        (
            403,
            "model_access_denied",
            "plan-not-allowed",
            "plan-not-allowed",
        ),
        (
            403,
            "feature_not_available",
            "plan-not-allowed",
            "plan-not-allowed",
        ),
        (
            403,
            "subscription_required",
            "plan-not-allowed",
            "plan-not-allowed",
        ),
        (
            429,
            "too_many_concurrent_requests",
            "rate-limited",
            "provider-quota",
        ),
        (429, "system_busy", "rate-limited", "provider-quota"),
        (400, "invalid_voice_id", "speech-failed", "listing-failed"),
        (
            403,
            "something_new",
            "credential-rejected",
            "listing-not-permitted",
        ),
    ] {
        let (api, provider) = remote_api("example");
        provider.answer("https://api.example/", http, named(said).as_bytes());
        let called = block_on(api.call(request(), "speech-failed")).map_err(|e| e.code);
        let listed = block_on(api.list(request())).map_err(|e| e.code);
        assert_eq!((called, listed), (Err(call), Err(listing)), "{http} {said}");
    }
}

/// What a refused call leaves in the log: its span and event, and nothing of the key, the provider's words or the
/// request's query (the Sidevoice logging guideline, sidevoice/.github-private docs/logging.md).
#[test]
fn a_refused_call_logs_its_error_type_and_none_of_what_it_carried() {
    let (api, provider) = remote_api("example");
    provider.key("example", "canary-secret-7f3a");
    provider.answer(
        "https://api.example/",
        401,
        br#"{"error":{"message":"Incorrect API key provided: canary-secret-7f3a"}}"#,
    );
    let request = HttpRequest {
        method: "GET",
        url: "https://api.example/v1/x?key=canary-secret-7f3a".into(),
        headers: vec![("Authorization".into(), "Bearer canary-secret-7f3a".into())],
        body: Vec::new(),
    };
    let (error, log) = logged(|| {
        let key = block_on(api.key()).expect("a key");
        assert!(!format!("{key:?}").contains("canary"));
        block_on(api.list(request)).expect_err("refused")
    });
    assert_eq!(error.code, "credential-rejected");
    for expected in [
        "provider_request",
        "provider=\"example\"",
        "http.response.status_code=401",
        "provider refused the call, which fails",
        "error.type=\"credential-rejected\"",
    ] {
        assert!(log.contains(expected), "{expected} in {log}");
    }
    for canary in ["canary-secret", "Incorrect API key", "key="] {
        assert!(!log.contains(canary), "{canary} in {log}");
    }
    assert!(!format!("{error:?}").contains("canary"));
}

/// A spec is read as JSON, or as YAML where the provider publishes it so (Mistral), into the same values; anything else,
/// or a request that fails, is `provider-spec-unreadable`.
#[test]
fn a_spec_is_read_as_json_or_yaml() {
    let (api, provider) = remote_api("example");
    let read = |url: &str| block_on(api.spec(url)).map_err(|e| e.code);
    provider.answer(
        "https://spec.example/a.json",
        200,
        br#"{"openapi": "3.1.0", "paths": {}}"#,
    );
    provider.answer(
        "https://spec.example/a.yaml",
        200,
        b"openapi: 3.1.0\npaths:\n  /v1/audio/speech:\n    post:\n      responses:\n        '200':\n          description: ok\n",
    );
    provider.answer("https://spec.example/scalar.yaml", 200, b"just words");
    provider.answer("https://spec.example/broken.yaml", 200, b"a: [unclosed\n");
    provider.answer("https://spec.example/gone", 404, b"{}");
    assert_eq!(
        read("https://spec.example/a.json"),
        Ok(serde_json::json!({"openapi": "3.1.0", "paths": {}}))
    );
    let yaml = read("https://spec.example/a.yaml").expect("YAML");
    assert_eq!(yaml["openapi"], "3.1.0");
    assert_eq!(
        yaml["paths"]["/v1/audio/speech"]["post"]["responses"]["200"]["description"],
        "ok"
    );
    for url in [
        "https://spec.example/scalar.yaml",
        "https://spec.example/broken.yaml",
        "https://spec.example/gone",
        "https://spec.example/nothing-answers",
    ] {
        assert_eq!(read(url), Err("provider-spec-unreadable"), "{url}");
    }
}

/// Mistral's refusals carry their cause at the top of the body (`type`, with a numeric `code`), or, for a key it does
/// not know, a bare `detail` string: the first names what the engine reads it by, the second leaves it to the HTTP
/// status, and both come back with the error as what the provider said.
#[test]
fn a_refusal_named_at_the_top_of_the_body_is_read_by_its_type() {
    let request = || HttpRequest {
        method: "GET",
        url: "https://api.example/v1/x".into(),
        headers: Vec::new(),
        body: Vec::new(),
    };
    let (api, provider) = remote_api("example");
    provider.answer(
        "https://api.example/",
        400,
        br#"{"object": "error", "message": "Invalid model: x", "type": "invalid_model", "param": null, "code": "1500"}"#,
    );
    let refused = block_on(api.call(request(), "speech-failed")).unwrap_err();
    assert_eq!(
        (refused.code, refused.detail.as_deref()),
        ("plan-not-allowed", Some("invalid_model: Invalid model: x"))
    );
    let (api, provider) = remote_api("example");
    provider.answer(
        "https://api.example/",
        401,
        br#"{"detail": "Invalid API Key"}"#,
    );
    let refused = block_on(api.list(request())).unwrap_err();
    assert_eq!(
        (refused.code, refused.detail.as_deref()),
        (
            "credential-rejected",
            Some(r#"{"detail": "Invalid API Key"}"#)
        )
    );
}

/// A WAV file is read in the encoding its header states, mono only. Native only, as the reader is.
#[cfg(native)]
#[test]
fn a_wav_file_is_read_by_its_header() {
    // `fmt ` then `data`, with a `LIST` chunk of odd size (padded) between them.
    let file = |encoding: u16, channels: u16, bits: u16, data: &[u8]| {
        let mut out = b"RIFF\0\0\0\0WAVE".to_vec();
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&encoding.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&24_000u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out.extend_from_slice(b"LIST");
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(b"abc\0");
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        out
    };
    assert_eq!(
        wav_samples(&wav(&[0.5, -0.5], 16_000)),
        Ok((16_000, vec![0.5, -0.5])),
        "16-bit"
    );
    assert_eq!(
        wav_samples(&file(1, 1, 24, &[0x00, 0x00, 0x40, 0x00, 0x00, 0xC0])),
        Ok((24_000, vec![0.5, -0.5])),
        "24-bit"
    );
    assert_eq!(
        wav_samples(&file(1, 1, 32, &0x4000_0000i32.to_le_bytes())),
        Ok((24_000, vec![0.5])),
        "32-bit integers"
    );
    assert_eq!(
        wav_samples(&file(3, 1, 32, &0.25f32.to_le_bytes())),
        Ok((24_000, vec![0.25])),
        "32-bit floats"
    );
    assert_eq!(
        wav_samples(&file(3, 1, 64, &(-0.75f64).to_le_bytes())),
        Ok((24_000, vec![-0.75])),
        "64-bit floats"
    );
    // A data chunk whose size was never written (0xFFFFFFFF) is read to the end of the file.
    let mut streamed = wav(&[0.5], 24_000);
    streamed[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(wav_samples(&streamed), Ok((24_000, vec![0.5])));
    for (bytes, why) in [
        (file(1, 2, 16, &[0; 4]), "a WAV file of 2 channels, not one"),
        (file(6, 1, 8, &[0; 2]), "a WAV file of encoding 6 at 8 bits"),
        (
            b"RIFF\0\0\0\0WAVEdata\0\0\0\0".to_vec(),
            "a WAV file with its data before its format",
        ),
        (b"RIFF\0\0\0\0WAVE".to_vec(), "a WAV file with no data"),
        (b"ID3\x04".to_vec(), "not a WAV file"),
    ] {
        assert_eq!(wav_samples(&bytes), Err(why.to_owned()));
    }
}
