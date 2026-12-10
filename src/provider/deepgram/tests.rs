//! Deepgram's adapter against a fake provider: what it reads from its spec and each way the spec can stop saying it,
//! what its listing keeps (public batch models once each, voices grouped into a model per architecture), what a
//! transcription and a speech send and what comes back, and what Deepgram's refusals read as; no key, no network.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{json, Value};

use super::Deepgram;
use crate::backend::BackendModel;
use crate::provider::{Adapter, Facts, RemoteModelInfo};
use crate::test_support::{block_on, header, remote_api, FakeProvider};
use crate::{Capability, Gender, SpeedRange, Voice};

#[cfg(web)]
use wasm_bindgen_test::wasm_bindgen_test as test;

const MODELS_URL: &str = "https://api.deepgram.com/v1/models";
const LISTEN_URL: &str = "https://api.deepgram.com/v1/listen";
const SPEAK_URL: &str = "https://api.deepgram.com/v1/speak";

/// `/v1/models` as Deepgram shapes it: a public model in two batch language groups and one streaming-only group, a
/// public model left without `batch`, a public model whose only entry is streaming, a model the spec does not name
/// (private), a public one with its languages given empty, multilingual entries (a batch one naming languages a
/// single-language entry also names and one it does not, and a streaming-only one); and voices of two architectures,
/// tagged feminine, masculine, both and neither, and one the spec's `/v1/speak` does not enumerate.
const MODELS: &[u8] = br#"{
  "stt": [
    {"name": "general", "canonical_name": "nova-3-general", "architecture": "nova-3", "languages": ["en", "en-US"],
     "batch": true, "streaming": true},
    {"name": "general", "canonical_name": "nova-3-general", "architecture": "nova-3", "languages": ["tl"],
     "batch": false, "streaming": true},
    {"name": "general", "canonical_name": "nova-3-general", "architecture": "nova-3", "languages": ["es", "es-419", "en"],
     "batch": true, "streaming": false},
    {"name": "medical", "canonical_name": "nova-3-medical", "architecture": "nova-3", "languages": ["en"]},
    {"name": "general", "canonical_name": "nova-2-general", "architecture": "nova-2", "languages": ["fr"],
     "batch": false, "streaming": true},
    {"name": "general", "canonical_name": "general-dQw4w9WgXcQ", "architecture": "base", "languages": ["en"],
     "batch": true, "streaming": true},
    {"name": "phonecall", "canonical_name": "phonecall", "architecture": "base", "languages": [],
     "batch": true, "streaming": true},
    {"name": "nameless", "architecture": "base", "languages": ["en"], "batch": true},
    {"name": "medical", "canonical_name": "nova-3-medical", "architecture": "nova-3", "languages": ["en", "es", "fr"],
     "batch": true, "streaming": false, "multilingual": true},
    {"name": "general", "canonical_name": "nova-3-general", "architecture": "nova-3", "languages": ["en", "es", "de"],
     "batch": true, "streaming": false, "multilingual": true},
    {"name": "medical", "canonical_name": "nova-3-medical", "architecture": "nova-3", "languages": ["it"],
     "batch": false, "streaming": true, "multilingual": true}
  ],
  "tts": [
    {"name": "thalia", "canonical_name": "aura-2-thalia-en", "architecture": "aura-2", "languages": ["en", "en-US"],
     "metadata": {"tags": ["feminine", "clear"]}},
    {"name": "asteria", "canonical_name": "aura-asteria-en", "architecture": "aura", "languages": ["en"],
     "metadata": {"tags": ["masculine"]}},
    {"name": "agustina", "canonical_name": "aura-2-agustina-es", "architecture": "aura-2", "languages": ["es", "es-ES"],
     "metadata": {"tags": ["Feminine", "calm"]}},
    {"name": "javier", "canonical_name": "aura-2-javier-es", "architecture": "aura-2", "languages": ["es"],
     "metadata": {"tags": ["feminine", "masculine"]}},
    {"name": "plain", "canonical_name": "aura-2-plain-en", "architecture": "aura-2", "languages": []},
    {"name": "nameless", "architecture": "aura-2", "languages": ["en"]},
    {"name": "loose", "canonical_name": "loose-voice", "languages": ["en"]},
    {"name": "leon", "canonical_name": "aura-2-leon-es", "architecture": "aura-2", "languages": ["es"],
     "metadata": {"tags": ["masculine"]}}
  ]
}"#;

/// The parts of Deepgram's spec its facts come from, shaped as the spec shapes them (`$ref`s and `oneOf`s included),
/// each operation keyed with `ApiKeyAuth`.
fn spec() -> Value {
    let mut spec = unkeyed();
    spec["components"]["securitySchemes"] = json!({
        "ApiKeyAuth": { "type": "apiKey", "in": "header", "name": "Authorization",
                        "description": "Use `Authorization: Token <API_KEY>`" },
        "JwtAuth": { "type": "http", "scheme": "bearer" },
    });
    for (path, method) in [
        ("/v1/listen", "post"),
        ("/v1/speak", "post"),
        ("/v1/models", "get"),
    ] {
        spec["paths"][path][method]["security"] = json!([{ "ApiKeyAuth": [] }]);
    }
    spec
}

fn unkeyed() -> Value {
    let query = |name: &str, schema: Value| json!({ "name": name, "in": "query", "required": false, "schema": schema });
    json!({
        "paths": {
            "/v1/listen": { "post": {
                "parameters": [
                    query("callback", json!({ "type": "string" })),
                    query("language", json!({ "type": "string", "default": "en" })),
                    { "name": "language_hint", "in": "query", "required": false,
                      "description": "Biases language detection on Nova-3 multilingual (`model=nova-3&language=multi`).",
                      "schema": { "type": "string" } },
                    query("model", json!({ "$ref": "#/components/schemas/ListenModel", "default": "base-general" })),
                ],
                "requestBody": { "content": { "application/json": {
                    "schema": { "type": "object", "properties": { "url": { "type": "string" } } },
                }}},
                "responses": { "200": { "content": { "application/json": {
                    "schema": { "$ref": "#/components/schemas/ListenAnswer" },
                }}}},
            }},
            "/v1/speak": { "post": {
                "parameters": [
                    query("container", json!({ "oneOf": [
                        { "type": "string", "enum": ["none"] }, { "type": "string", "enum": ["wav"] },
                    ]})),
                    query("encoding", json!({ "$ref": "#/components/schemas/SpeakEncoding" })),
                    query("model", json!({ "$ref": "#/components/schemas/SpeakModel" })),
                    query("sample_rate", json!({ "oneOf": [
                        { "type": "string", "enum": ["8000", "16000", "24000"] }, { "type": "string", "enum": ["8000"] },
                    ]})),
                    query("speed", json!({ "type": "number", "minimum": 0.7, "maximum": 1.5, "default": 1 })),
                ],
                "requestBody": { "content": { "application/json": {
                    "schema": { "$ref": "#/components/schemas/SpeakRequest" },
                }}},
            }},
            "/v1/models": { "get": { "responses": { "200": { "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/Models" },
            }}}}}},
        },
        "components": { "schemas": {
            "ListenModel": { "oneOf": [{ "$ref": "#/components/schemas/ListenModel0" }, { "type": "string" }] },
            "ListenModel0": { "type": "string", "enum": ["nova-3", "nova-3-general", "nova-3-medical", "nova-2-general", "phonecall"] },
            "ListenAnswer": { "oneOf": [
                { "$ref": "#/components/schemas/Transcription" },
                { "type": "object", "properties": { "request_id": { "type": "string" } } },
            ]},
            "Transcription": { "type": "object", "properties": {
                "results": { "type": "object", "properties": {
                    "channels": { "type": "array", "items": { "type": "object", "properties": {
                        "alternatives": { "type": "array", "items": { "$ref": "#/components/schemas/Alternative" } },
                    }}},
                }},
            }},
            "Alternative": { "type": "object", "properties": { "transcript": { "type": "string" } } },
            "SpeakEncoding": { "oneOf": [
                { "type": "string", "enum": ["linear16"] }, { "type": "string", "enum": ["mp3"] },
            ]},
            "SpeakModel": { "type": "string", "enum": [
                "aura-asteria-en", "aura-2-thalia-en", "aura-2-agustina-es", "aura-2-javier-es", "aura-2-plain-en",
            ]},
            "SpeakRequest": { "type": "object", "properties": { "text": { "type": "string" } } },
            "Models": { "type": "object", "properties": {
                "stt": { "type": "array", "items": { "$ref": "#/components/schemas/SttModel" } },
                "tts": { "type": "array", "items": { "$ref": "#/components/schemas/TtsModel" } },
            }},
            "SttModel": { "type": "object", "properties": {
                "name": {}, "canonical_name": {}, "architecture": {}, "languages": {}, "batch": {}, "streaming": {},
            }},
            "TtsModel": { "type": "object", "properties": {
                "name": {}, "canonical_name": {}, "architecture": {}, "languages": {},
                "metadata": { "$ref": "#/components/schemas/TtsMetadata" },
            }},
            "TtsMetadata": { "type": "object", "properties": { "accent": {}, "tags": {} } },
        }},
    })
}

fn facts() -> Facts {
    Deepgram::default().facts(&spec()).expect("facts")
}

/// What `spec`, changed by `change`, reads as.
fn reads(change: impl FnOnce(&mut Value)) -> Result<Facts, &'static str> {
    let mut changed = spec();
    change(&mut changed);
    Deepgram::default().facts(&changed).map_err(|e| e.code)
}

/// The index of the query parameter `name` of the operation at `path`.
fn at(spec: &Value, path: &str, method: &str, name: &str) -> usize {
    spec["paths"][path][method]["parameters"]
        .as_array()
        .expect("parameters")
        .iter()
        .position(|parameter| parameter["name"] == name)
        .expect("the parameter")
}

/// `spec` without the query parameter `name` of the operation at `path`.
fn without(spec: &mut Value, path: &str, method: &str, name: &str) {
    let index = at(spec, path, method, name);
    spec["paths"][path][method]["parameters"]
        .as_array_mut()
        .expect("parameters")
        .remove(index);
}

/// `object` without its field `field`.
fn drop_field(object: &mut Value, field: &str) {
    object.as_object_mut().expect("an object").remove(field);
}

#[test]
fn its_facts_are_the_public_models_the_language_parameter_and_the_speed_range() {
    let facts = facts();
    let models: Vec<_> = facts
        .speech_to_text
        .iter()
        .map(|model| (model.model.as_str(), model.language.as_deref()))
        .collect();
    assert_eq!(
        models,
        [
            ("nova-3", Some("language")),
            ("nova-3-general", Some("language")),
            ("nova-3-medical", Some("language")),
            ("nova-2-general", Some("language")),
            ("phonecall", Some("language")),
        ],
        "the enumerated public models, not the free string"
    );
    assert!(facts.text_to_speech.is_empty());
    assert_eq!(
        facts.voices,
        [
            "aura-asteria-en",
            "aura-2-thalia-en",
            "aura-2-agustina-es",
            "aura-2-javier-es",
            "aura-2-plain-en"
        ],
        "the voices /v1/speak takes"
    );
    assert_eq!(facts.transcription.language.as_deref(), Some("language"));
    assert_eq!(
        facts.speech.language, None,
        "a voice speaks its own language"
    );
    assert_eq!(facts.speech.speed, Some([0.7, 1.5]));

    let slow = reads(|spec| without(spec, "/v1/speak", "post", "speed")).expect("facts");
    assert_eq!(slow.speech.speed, None, "no speed parameter: no speed sent");
}

#[test]
fn a_spec_that_no_longer_says_what_the_adapter_relies_on_is_unreadable() {
    type Change = Box<dyn FnOnce(&mut Value)>;
    let cases: Vec<(&str, Change)> = vec![
        (
            "no /v1/listen",
            Box::new(|spec| drop_field(&mut spec["paths"], "/v1/listen")),
        ),
        (
            "no model parameter",
            Box::new(|spec| without(spec, "/v1/listen", "post", "model")),
        ),
        (
            "no language parameter",
            Box::new(|spec| without(spec, "/v1/listen", "post", "language")),
        ),
        (
            "the model a free string",
            Box::new(|spec| {
                spec["components"]["schemas"]["ListenModel"] = json!({ "type": "string" })
            }),
        ),
        (
            "no transcript",
            Box::new(|spec| {
                drop_field(
                    &mut spec["components"]["schemas"]["Alternative"]["properties"],
                    "transcript",
                )
            }),
        ),
        (
            "no channels",
            Box::new(|spec| {
                drop_field(
                    &mut spec["components"]["schemas"]["Transcription"]["properties"]["results"]
                        ["properties"],
                    "channels",
                )
            }),
        ),
        (
            "no /v1/speak",
            Box::new(|spec| drop_field(&mut spec["paths"], "/v1/speak")),
        ),
        (
            "no speak model",
            Box::new(|spec| without(spec, "/v1/speak", "post", "model")),
        ),
        (
            "no linear16",
            Box::new(|spec| {
                spec["components"]["schemas"]["SpeakEncoding"] =
                    json!({ "type": "string", "enum": ["mp3"] })
            }),
        ),
        (
            "no encoding",
            Box::new(|spec| without(spec, "/v1/speak", "post", "encoding")),
        ),
        (
            "no bare container",
            Box::new(|spec| {
                let index = at(spec, "/v1/speak", "post", "container");
                spec["paths"]["/v1/speak"]["post"]["parameters"][index]["schema"] =
                    json!({ "type": "string", "enum": ["wav"] });
            }),
        ),
        (
            "no 24 kHz",
            Box::new(|spec| {
                let index = at(spec, "/v1/speak", "post", "sample_rate");
                spec["paths"]["/v1/speak"]["post"]["parameters"][index]["schema"] =
                    json!({ "type": "string", "enum": ["16000"] });
            }),
        ),
        (
            "no text",
            Box::new(|spec| {
                drop_field(
                    &mut spec["components"]["schemas"]["SpeakRequest"]["properties"],
                    "text",
                )
            }),
        ),
        (
            "no /v1/models",
            Box::new(|spec| drop_field(&mut spec["paths"], "/v1/models")),
        ),
        (
            "no stt",
            Box::new(|spec| {
                drop_field(
                    &mut spec["components"]["schemas"]["Models"]["properties"],
                    "stt",
                )
            }),
        ),
        (
            "no tts",
            Box::new(|spec| {
                drop_field(
                    &mut spec["components"]["schemas"]["Models"]["properties"],
                    "tts",
                )
            }),
        ),
        (
            "no tags",
            Box::new(|spec| {
                drop_field(
                    &mut spec["components"]["schemas"]["TtsMetadata"]["properties"],
                    "tags",
                )
            }),
        ),
        (
            "no metadata",
            Box::new(|spec| {
                drop_field(
                    &mut spec["components"]["schemas"]["TtsModel"]["properties"],
                    "metadata",
                )
            }),
        ),
        (
            "no language hint",
            Box::new(|spec| without(spec, "/v1/listen", "post", "language_hint")),
        ),
        (
            "multi no longer named",
            Box::new(|spec| {
                let index = at(spec, "/v1/listen", "post", "language_hint");
                spec["paths"]["/v1/listen"]["post"]["parameters"][index]["description"] =
                    json!("Biases language detection.");
            }),
        ),
        (
            "no listen body",
            Box::new(|spec| drop_field(&mut spec["paths"]["/v1/listen"]["post"], "requestBody")),
        ),
        (
            "an empty listen body",
            Box::new(|spec| {
                spec["paths"]["/v1/listen"]["post"]["requestBody"]["content"] = json!({})
            }),
        ),
        (
            "no ApiKeyAuth",
            Box::new(|spec| drop_field(&mut spec["components"]["securitySchemes"], "ApiKeyAuth")),
        ),
        (
            "the key in the query",
            Box::new(|spec| {
                spec["components"]["securitySchemes"]["ApiKeyAuth"]["in"] = json!("query")
            }),
        ),
        (
            "another header",
            Box::new(|spec| {
                spec["components"]["securitySchemes"]["ApiKeyAuth"]["name"] = json!("X-Api-Key")
            }),
        ),
        (
            "no Token",
            Box::new(|spec| {
                spec["components"]["securitySchemes"]["ApiKeyAuth"]["description"] =
                    json!("Use `Authorization: Bearer <KEY>`")
            }),
        ),
        (
            "listen not keyed",
            Box::new(|spec| drop_field(&mut spec["paths"]["/v1/listen"]["post"], "security")),
        ),
        (
            "speak keyed otherwise",
            Box::new(|spec| {
                spec["paths"]["/v1/speak"]["post"]["security"] = json!([{ "JwtAuth": [] }])
            }),
        ),
        (
            "models not keyed",
            Box::new(|spec| drop_field(&mut spec["paths"]["/v1/models"]["get"], "security")),
        ),
        (
            "the speak model a free string",
            Box::new(|spec| {
                spec["components"]["schemas"]["SpeakModel"] = json!({ "type": "string" })
            }),
        ),
    ];
    for (what, change) in cases {
        assert_eq!(
            reads(change).map(drop),
            Err("provider-spec-unreadable"),
            "{what}"
        );
    }
    for field in ["canonical_name", "languages", "batch"] {
        let read = reads(|spec| {
            drop_field(
                &mut spec["components"]["schemas"]["SttModel"]["properties"],
                field,
            )
        });
        assert_eq!(
            read.map(drop),
            Err("provider-spec-unreadable"),
            "stt without {field}"
        );
    }
    for field in ["canonical_name", "name", "architecture", "languages"] {
        let read = reads(|spec| {
            drop_field(
                &mut spec["components"]["schemas"]["TtsModel"]["properties"],
                field,
            )
        });
        assert_eq!(
            read.map(drop),
            Err("provider-spec-unreadable"),
            "tts without {field}"
        );
    }
    assert_eq!(
        Deepgram::default()
            .facts(&json!("not a spec"))
            .map(drop)
            .map_err(|e| e.code),
        Err("provider-spec-unreadable")
    );
}

#[test]
fn public_batch_models_are_offered_once_each_and_voices_make_a_model_per_architecture() {
    let (api, provider) = remote_api("deepgram");
    provider.key("deepgram", "dg-test");
    provider.answer(MODELS_URL, 200, MODELS);
    let deepgram = Deepgram::default();
    let models = block_on(deepgram.models(&api, &facts())).expect("listed");
    let listed: Vec<_> = models
        .iter()
        .map(|model| {
            (
                model.id.as_str(),
                model.capabilities[0],
                model
                    .languages
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                model
                    .voices
                    .iter()
                    .map(|voice| voice.id.as_str())
                    .collect::<Vec<_>>(),
                model.speed,
            )
        })
        .collect();
    let speed = Some(SpeedRange { min: 0.7, max: 1.5 });
    assert_eq!(
        listed,
        [
            (
                "nova-3-general",
                Capability::Stt,
                vec!["en", "en-US", "es", "es-419", "de"],
                vec![],
                None
            ),
            ("nova-3-medical", Capability::Stt, vec!["en", "es", "fr"], vec![], None),
            ("phonecall", Capability::Stt, vec![], vec![], None),
            (
                "aura-2",
                Capability::Tts,
                vec!["en", "en-US", "es", "es-ES"],
                vec!["aura-2-thalia-en", "aura-2-agustina-es", "aura-2-javier-es", "aura-2-plain-en"],
                speed
            ),
            ("aura", Capability::Tts, vec!["en"], vec!["aura-asteria-en"], speed),
        ],
        "batch entries of public models, once each with every batch group's languages, multilingual ones included \
         (not the streaming groups' Tagalog and Italian); a model left without `batch` is offered; streaming-only, \
         private and nameless entries are not; then one model per architecture, in the order first listed, with the \
         voices the spec's /v1/speak takes (not León)"
    );
    let multilingual = deepgram.multilingual.lock().expect("unpoisoned").clone();
    assert_eq!(
        multilingual,
        BTreeMap::from([
            ("nova-3-general".to_owned(), vec!["de".to_owned()]),
            (
                "nova-3-medical".to_owned(),
                vec!["es".to_owned(), "fr".to_owned()]
            ),
            ("phonecall".to_owned(), vec![]),
        ]),
        "the languages only a multilingual entry names, kept apart by the adapter"
    );
    let aura_2 = &models[3];
    assert_eq!(
        aura_2.voices[..2],
        [
            Voice {
                id: "aura-2-thalia-en".into(),
                name: Some("thalia".into()),
                languages: vec!["en".into(), "en-US".into()],
                gender: Some(Gender::Female),
            },
            Voice {
                id: "aura-2-agustina-es".into(),
                name: Some("agustina".into()),
                languages: vec!["es".into(), "es-ES".into()],
                gender: Some(Gender::Female),
            },
        ]
    );
    assert_eq!(aura_2.voices[2].gender, None, "tagged both ways: not said");
    assert_eq!(aura_2.voices[3].gender, None, "untagged");
    assert_eq!(models[4].voices[0].gender, Some(Gender::Male));
    let request = &provider.requests()[0];
    assert_eq!(
        (
            request.method,
            request.url.as_str(),
            header(request, "Authorization")
        ),
        ("GET", MODELS_URL, Some("Token dg-test"))
    );
    assert!(
        block_on(Deepgram::default().voices(&api, &facts()))
            .expect("voices")
            .is_empty(),
        "no voices apart from the models'"
    );
    assert_eq!(provider.requests().len(), 1, "voices ask nothing");
}

#[test]
fn a_spec_whose_public_models_are_given_empty_offers_no_speech_to_text() {
    let empty = reads(|spec| spec["components"]["schemas"]["ListenModel0"]["enum"] = json!([]))
        .expect("facts");
    assert!(empty.speech_to_text.is_empty());
    let (api, provider) = remote_api("deepgram");
    provider.key("deepgram", "dg-test");
    provider.answer(MODELS_URL, 200, MODELS);
    let models = block_on(Deepgram::default().models(&api, &empty)).expect("listed");
    assert!(
        models
            .iter()
            .all(|model| model.capabilities == [Capability::Tts]),
        "an enumeration given empty names no public model"
    );
}

#[test]
fn a_spec_whose_speak_voices_are_given_empty_offers_no_text_to_speech() {
    let empty = reads(|spec| spec["components"]["schemas"]["SpeakModel"]["enum"] = json!([]))
        .expect("facts");
    assert!(empty.voices.is_empty());
    let (api, provider) = remote_api("deepgram");
    provider.key("deepgram", "dg-test");
    provider.answer(MODELS_URL, 200, MODELS);
    let models = block_on(Deepgram::default().models(&api, &empty)).expect("listed");
    assert!(
        models
            .iter()
            .all(|model| model.capabilities == [Capability::Stt]),
        "an enumeration given empty takes no voice"
    );
}

#[test]
fn a_language_only_a_multilingual_entry_names_is_asked_for_as_multi() {
    let (api, provider) = remote_api("deepgram");
    provider.key("deepgram", "dg-test");
    provider.answer(MODELS_URL, 200, MODELS);
    let deepgram = Deepgram::default();
    let models = block_on(deepgram.models(&api, &facts())).expect("listed");
    let medical = models
        .iter()
        .find(|model| model.id == "nova-3-medical")
        .expect("listed");
    assert_eq!(medical.languages, ["en", "es", "fr"]);
    for (language, url) in [
        (
            Some("es-ES"),
            "/v1/listen?model=nova-3-medical&language=multi",
        ),
        (Some("fr"), "/v1/listen?model=nova-3-medical&language=multi"),
        (Some("en-GB"), "/v1/listen?model=nova-3-medical&language=en"),
        (Some("de"), "/v1/listen?model=nova-3-medical&language=de"),
    ] {
        let (api, provider) = remote_api("deepgram");
        provider.key("deepgram", "dg-test");
        let mut model = deepgram.open(api, medical, &facts()).expect("opened");
        provider.answer(LISTEN_URL, 200, HEARD);
        let stt = model.as_stt().expect("speech to text");
        block_on(stt.transcribe(&[0.0; 160], language)).expect("heard");
        assert_eq!(
            provider.requests()[0].url,
            format!("https://api.deepgram.com{url}"),
            "{language:?}"
        );
    }
}

#[test]
fn without_a_key_nothing_is_asked() {
    let (api, provider) = remote_api("deepgram");
    let listed = block_on(Deepgram::default().models(&api, &facts())).map_err(|e| e.code);
    assert_eq!(listed, Err("credential-missing"));
    assert!(provider.requests().is_empty());
}

#[test]
fn a_listing_refused_or_unreadable_says_why() {
    for (status, body, expected) in [
        (
            401,
            &br#"{"err_code": "INVALID_AUTH", "err_msg": "Invalid credentials.", "request_id": "r"}"#[..],
            "credential-rejected",
        ),
        (
            401,
            br#"{"err_code": "INSUFFICIENT_PERMISSIONS", "err_msg": "User does not have sufficient permissions."}"#,
            "listing-not-permitted",
        ),
        (200, b"not json", "listing-failed"),
        (200, br#"{"stt": []}"#, "listing-failed"),
        (200, br#"[]"#, "listing-failed"),
        (503, b"Service Unavailable", "provider-unreachable"),
    ] {
        let (api, provider) = remote_api("deepgram");
        provider.key("deepgram", "dg-test");
        provider.answer(MODELS_URL, status, body);
        let listed = block_on(Deepgram::default().models(&api, &facts())).map(drop).map_err(|e| e.code);
        assert_eq!(listed, Err(expected), "{status} {}", String::from_utf8_lossy(body));
    }
}

fn voice(id: &str) -> Voice {
    Voice {
        id: id.to_owned(),
        name: None,
        languages: Vec::new(),
        gender: None,
    }
}

fn listener(id: &str, languages: &[&str]) -> RemoteModelInfo {
    RemoteModelInfo {
        id: id.to_owned(),
        capabilities: vec![Capability::Stt],
        languages: languages.iter().map(|tag| (*tag).to_owned()).collect(),
        voices: Vec::new(),
        speed: None,
    }
}

fn speaker() -> RemoteModelInfo {
    RemoteModelInfo {
        id: "aura-2".to_owned(),
        capabilities: vec![Capability::Tts],
        languages: Vec::new(),
        voices: vec![voice("aura-2-thalia-en"), voice("aura-2-agustina-es")],
        speed: Some(SpeedRange { min: 0.7, max: 1.5 }),
    }
}

fn open(model: &RemoteModelInfo) -> (Box<dyn BackendModel>, Arc<FakeProvider>) {
    let (api, provider) = remote_api("deepgram");
    provider.key("deepgram", "dg-test");
    (
        Deepgram::default()
            .open(api, model, &facts())
            .expect("opened"),
        provider,
    )
}

const HEARD: &[u8] = br#"{"metadata": {}, "results": {"channels": [{"alternatives": [
    {"transcript": " Hoy hace sol. ", "confidence": 0.98}
]}]}}"#;

#[test]
fn a_turn_goes_as_a_wav_body_with_the_model_and_its_language() {
    let general = listener("nova-3-general", &["en", "en-US", "es", "es-419"]);
    for (language, url) in [
        (
            Some("es-419"),
            "/v1/listen?model=nova-3-general&language=es-419",
        ),
        (Some("es-ES"), "/v1/listen?model=nova-3-general&language=es"),
        (
            Some("EN-us"),
            "/v1/listen?model=nova-3-general&language=en-US",
        ),
        (Some("fr"), "/v1/listen?model=nova-3-general&language=fr"),
        (None, "/v1/listen?model=nova-3-general"),
    ] {
        let (mut model, provider) = open(&general);
        provider.answer(LISTEN_URL, 200, HEARD);
        let stt = model.as_stt().expect("speech to text");
        let text = block_on(stt.transcribe(&[0.0; 1_600], language));
        assert_eq!(text.as_deref(), Ok("Hoy hace sol."), "{language:?}");
        let request = &provider.requests()[0];
        assert_eq!(request.method, "POST");
        assert_eq!(
            request.url,
            format!("https://api.deepgram.com{url}"),
            "{language:?}"
        );
        assert_eq!(header(request, "Authorization"), Some("Token dg-test"));
        assert_eq!(header(request, "Content-Type"), Some("audio/wav"));
        assert_eq!(&request.body[..4], b"RIFF");
        assert_eq!(
            request.body.len(),
            44 + 1_600 * 2,
            "16-bit samples at 16 kHz"
        );
    }
    let (mut model, provider) = open(&listener("phonecall", &[]));
    provider.answer(LISTEN_URL, 200, HEARD);
    block_on(
        model
            .as_stt()
            .expect("stt")
            .transcribe(&[0.0; 160], Some("en")),
    )
    .expect("heard");
    assert_eq!(
        provider.requests()[0].url,
        "https://api.deepgram.com/v1/listen?model=phonecall&language=en",
        "a language the model's listing does not name goes as given, for Deepgram to answer for"
    );
}

#[test]
fn an_answer_without_a_transcript_fails() {
    for body in [
        &br#"{"request_id": "r"}"#[..],
        br#"{"results": {"channels": []}}"#,
        br#"{"results": {"channels": [{"alternatives": [{"confidence": 1}]}]}}"#,
        b"not json",
    ] {
        let (mut model, provider) = open(&listener("nova-3-general", &["en"]));
        provider.answer(LISTEN_URL, 200, body);
        let stt = model.as_stt().expect("speech to text");
        let heard = block_on(stt.transcribe(&[0.0; 160], None)).map_err(|e| e.code);
        assert_eq!(
            heard,
            Err("transcription-failed"),
            "{}",
            String::from_utf8_lossy(body)
        );
    }
    let (mut model, provider) = open(&listener("nova-3-general", &["en"]));
    provider.answer(
        LISTEN_URL,
        200,
        br#"{"results": {"channels": [{"alternatives": [{"transcript": ""}]}]}}"#,
    );
    let stt = model.as_stt().expect("speech to text");
    assert_eq!(
        block_on(stt.transcribe(&[0.0; 160], None)).as_deref(),
        Ok(""),
        "silence"
    );
}

#[test]
fn speech_asks_for_bare_pcm_at_24_khz_with_the_voice_as_the_model_and_a_speed_in_range() {
    let (mut model, provider) = open(&speaker());
    provider.answer(SPEAK_URL, 200, &[0x00, 0x40, 0x00, 0xC0, 0x01]);
    let tts = model.as_tts().expect("text to speech");
    assert_eq!(tts.voices(), ["aura-2-thalia-en", "aura-2-agustina-es"]);
    assert_eq!(tts.sample_rate(), 24_000);
    let agustina = voice("aura-2-agustina-es");
    assert_eq!(
        block_on(tts.speak("Hola", &agustina, Some("es"), 1.0)),
        Ok(vec![0.5, -0.5]),
        "s16le, an odd last byte dropped"
    );
    block_on(tts.speak("Hola", &agustina, None, 1.2)).expect("spoken");
    block_on(tts.speak("Hola", &agustina, None, 3.0)).expect("spoken");
    let requests = provider.requests();
    let base = "https://api.deepgram.com/v1/speak?model=aura-2-agustina-es&encoding=linear16&container=none&sample_rate=24000";
    let urls: Vec<_> = requests
        .iter()
        .map(|request| request.url.as_str())
        .collect();
    assert_eq!(
        urls,
        [
            base.to_owned(),
            format!("{base}&speed=1.2"),
            format!("{base}&speed=1.5")
        ],
        "no speed at 1, and kept within the spec's range"
    );
    let speech = &requests[0];
    assert_eq!(speech.method, "POST");
    assert_eq!(header(speech, "Authorization"), Some("Token dg-test"));
    assert_eq!(header(speech, "Content-Type"), Some("application/json"));
    let body: Value = serde_json::from_slice(&speech.body).expect("JSON");
    assert_eq!(
        body,
        json!({ "text": "Hola" }),
        "no language: the voice speaks its own"
    );

    assert_eq!(
        block_on(tts.speak("Hola", &voice("aura-asteria-en"), None, 1.0)).map_err(|e| e.code),
        Err("unknown-voice"),
        "another architecture's voice"
    );
    assert_eq!(
        provider.requests().len(),
        3,
        "an unknown voice asks nothing"
    );
}

#[test]
fn a_spec_with_no_speed_sends_none() {
    let facts = reads(|spec| without(spec, "/v1/speak", "post", "speed")).expect("facts");
    let (api, provider) = remote_api("deepgram");
    provider.key("deepgram", "dg-test");
    provider.answer(SPEAK_URL, 200, &[]);
    let mut model = Deepgram::default()
        .open(api, &speaker(), &facts)
        .expect("opened");
    let tts = model.as_tts().expect("text to speech");
    block_on(tts.speak("Hi", &voice("aura-2-thalia-en"), None, 1.3)).expect("spoken");
    assert!(!provider.requests()[0].url.contains("speed"));
}

#[test]
fn a_model_its_facts_do_not_describe_is_not_opened() {
    let (api, _) = remote_api("deepgram");
    let private = listener("general-dQw4w9WgXcQ", &["en"]);
    let opened = Deepgram::default()
        .open(api, &private, &facts())
        .map(drop)
        .map_err(|e| e.code);
    assert_eq!(opened, Err("unsupported-model"));
    let (api, _) = remote_api("deepgram");
    let mut nothing = listener("nova-3-general", &[]);
    nothing.capabilities.clear();
    let opened = Deepgram::default()
        .open(api, &nothing, &facts())
        .map(drop)
        .map_err(|e| e.code);
    assert_eq!(opened, Err("unsupported-model"));
}

/// What Deepgram answers a refused call with, as its errors reference has it (`err_code` and `err_msg`, or `category`
/// and `message`): a key without a permission or a project without the model is not "the provider did not accept the
/// key"; and what it said stays with the error.
#[test]
fn a_refused_call_is_told_by_what_deepgram_says() {
    let invalid =
        r#"{"err_code": "INVALID_AUTH", "err_msg": "Invalid credentials.", "request_id": "r"}"#;
    let scope = r#"{"err_code": "INSUFFICIENT_PERMISSIONS", "err_msg": "User does not have sufficient permissions.", "request_id": "r"}"#;
    let model = r#"{"err_code": "INSUFFICIENT_PERMISSIONS", "err_msg": "Project does not have access to the requested model.", "request_id": "r"}"#;
    let credits = r#"{"err_code": "ASR_PAYMENT_REQUIRED", "err_msg": "Project does not have enough credits for an ASR request and does not have an overage agreement.", "request_id": "r"}"#;
    let busy =
        r#"{"err_code": "TOO_MANY_REQUESTS", "err_msg": "Too many requests.", "request_id": "r"}"#;
    let modern = r#"{"category": "INVALID_JSON", "message": "Invalid JSON submitted.", "details": "Json deserialize error", "request_id": "r"}"#;
    let unavailable = r#"{"error_code": "Service Unavailable", "err_msg": "Please try again later", "request_id": "r"}"#;
    for (status, body, expected, said) in [
        (401, invalid, "credential-rejected", "INVALID_AUTH: Invalid credentials."),
        (401, scope, "permission-missing", "INSUFFICIENT_PERMISSIONS: User does not have sufficient permissions."),
        (403, model, "permission-missing", "INSUFFICIENT_PERMISSIONS: Project does not have access to the requested model."),
        (402, credits, "provider-quota", "ASR_PAYMENT_REQUIRED: Project does not have enough credits for an ASR request and does not have an overage agreement."),
        (429, busy, "rate-limited", "TOO_MANY_REQUESTS: Too many requests."),
        (400, modern, "transcription-failed", "INVALID_JSON: Invalid JSON submitted."),
        (503, unavailable, "transcription-failed", "Service Unavailable: Please try again later"),
    ] {
        let (mut listening, provider) = open(&listener("nova-3-general", &["en"]));
        provider.answer(LISTEN_URL, status, body.as_bytes());
        let stt = listening.as_stt().expect("speech to text");
        let refused = block_on(stt.transcribe(&[0.0; 160], None)).expect_err("refused");
        assert_eq!((refused.code, refused.detail.as_deref()), (expected, Some(said)), "{status} {body}");
    }
    let (mut speaking, provider) = open(&speaker());
    provider.answer(SPEAK_URL, 401, scope.as_bytes());
    let tts = speaking.as_tts().expect("text to speech");
    let refused =
        block_on(tts.speak("Hi", &voice("aura-2-thalia-en"), None, 1.0)).expect_err("refused");
    assert_eq!(refused.code, "permission-missing");
    let (mut speaking, provider) = open(&speaker());
    provider.answer(
        SPEAK_URL,
        400,
        br#"{"err_code": "Bad Request", "err_msg": "Text too long."}"#,
    );
    let tts = speaking.as_tts().expect("text to speech");
    let refused =
        block_on(tts.speak("Hi", &voice("aura-2-thalia-en"), None, 1.0)).expect_err("refused");
    assert_eq!(
        (refused.code, refused.detail.as_deref()),
        ("speech-failed", Some("Bad Request: Text too long."))
    );
}
