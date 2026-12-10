//! Deepgram: speech to text with Nova and text to speech with Aura on Deepgram's API, a remote provider. Nothing runs
//! here: a model is the provider's, called through the host's HTTP with the key the host hands over for each call (the
//! `Authorization: Token <key>` header its spec's `ApiKeyAuth` describes).
//!
//! - Its facts, from Deepgram's OpenAPI spec (`developers.deepgram.com/openapi.json`), read at run time. Everything the
//!   adapter relies on must still be there, or the facts fail with `provider-spec-unreadable`:
//!   - `POST /v1/listen` with its `model` and `language` query parameters, and its answer's transcript
//!     (`results.channels[].alternatives[].transcript`). The speech-to-text models it may offer are those the `model`
//!     parameter enumerates ("our public models available to all accounts"): the listing also reports private and
//!     internal ones, which are not. An enumeration the spec gives empty offers none.
//!   - `POST /v1/speak` with its `model` query parameter, a JSON body with `text`, and the format speech is asked in:
//!     `encoding` must still offer `linear16`, `container` `none` and `sample_rate` `24000`. Its `speed` parameter's
//!     range is the speed range, where it has one.
//!   - `GET /v1/models`, whose answer's `stt` entries must still have `canonical_name`, `languages` and `batch`, and
//!     whose `tts` entries `canonical_name`, `name`, `architecture`, `languages` and `metadata.tags`.
//! - Its models: what `GET /v1/models` lists, in its order, speech to text first.
//!   - Speech to text: each `stt` entry the spec's enumeration names (by its `canonical_name`) that works on a whole
//!     recording: `batch` true, or left out. The listing gives one entry per model and language group, so a model is
//!     offered once, with the languages of all its batch entries.
//!   - Text to speech: Deepgram's voices are models (`aura-2-agustina-es`), each a `tts` entry. They are grouped by
//!     their `architecture` (`aura-2`): each architecture is one text-to-speech model, whose voices are its entries and
//!     whose languages are theirs. A voice's id is its `canonical_name`, which speech is asked with as the `model`; its
//!     name is its `name`, its languages its `languages`, and its gender its `metadata.tags` where they say
//!     `feminine` or `masculine`. So the model carries its own voices, and the provider lists no others.
//! - Speech to text: `POST /v1/listen?model=...`, the turn as a 16-bit WAV at 16 kHz in the body (`audio/wav`, which
//!   Deepgram's docs describe for a local file; the spec describes only a JSON body with a URL). The language goes in
//!   the `language` query parameter only for a model whose listing names it: the tag as given when listed, else its
//!   primary subtag when that is listed. The transcript is the first alternative of the first channel.
//! - Text to speech: `POST /v1/speak?model=<voice>&encoding=linear16&container=none&sample_rate=24000`, JSON with the
//!   text, and the speed (within the spec's range) when it is not 1. It answers bare 16-bit mono samples at 24 kHz.
//!   The voice speaks its own language, and the request takes none.
//!
//! Native builds only: a page cannot list Deepgram's models (its `/v1/models` refuses a page's preflight and answers
//! without CORS headers), so the web build does not register it (`provider.rs`). Streaming is not used
//! (sidevoice-engine#35).

use async_trait::async_trait;
use secrecy::{ExposeSecret, SecretString};
use serde_json::{json, Value};

use super::api;
use super::facts::{self, Facts, ModelFacts};
use super::registry::ProviderFactory;
use super::{Adapter, Api, ProviderSpec, RemoteModelInfo};
use crate::backend::{BackendModel, SttModel, TtsModel};
use crate::capability::STT_RATE;
use crate::catalog::{Capability, Gender, Voice};
use crate::host::HttpRequest;
use crate::{Error, Result};

#[cfg(test)]
mod tests;

/// Where Deepgram's API is.
const API: &str = "https://api.deepgram.com";

/// What speech is asked as: bare 16-bit samples, at 24 kHz.
const SPEECH_ENCODING: &str = "linear16";
const SPEECH_CONTAINER: &str = "none";
const SPEECH_RATE: u32 = 24_000;

struct Deepgram;

const SPEC: ProviderSpec = ProviderSpec {
    id: "deepgram",
    name: "Deepgram",
    spec: "https://developers.deepgram.com/openapi.json",
};

inventory::submit! { ProviderFactory(|| Box::new(Deepgram)) }

/// A request with the key.
#[allow(clippy::disallowed_methods, reason = "the key is sent")]
fn request(method: &'static str, url: String, key: &SecretString) -> HttpRequest {
    HttpRequest {
        method,
        url,
        headers: vec![(
            "Authorization".into(),
            format!("Token {}", key.expose_secret()),
        )],
        body: Vec::new(),
    }
}

/// `path` on Deepgram's API with the query `pairs`, each value encoded.
fn url(path: &str, pairs: &[(&str, &str)]) -> String {
    let query: String = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish();
    format!("{API}{path}?{query}")
}

/// The strings of the list `value`.
fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|value| value.as_str().map(str::to_owned))
        .collect()
}

/// The query parameter `name` of the operation `operation`, `None` when it has none.
fn parameter<'a>(spec: &'a Value, operation: &'a Value, name: &str) -> Option<&'a Value> {
    operation["parameters"]
        .as_array()?
        .iter()
        .map(|parameter| facts::resolve(spec, parameter))
        .find(|parameter| parameter["name"] == name && parameter["in"] == "query")
}

/// The schema at the end of `steps` from `value`: each step a property name, or `[]` for a list's items; `null` when
/// one is not there.
fn walk<'a>(spec: &'a Value, value: &'a Value, steps: &[&str]) -> &'a Value {
    steps
        .iter()
        .fold(facts::resolve(spec, value), |value, step| {
            let next = match *step {
                "[]" => &value["items"],
                name => &value["properties"][name],
            };
            facts::resolve(spec, next)
        })
}

/// Whether the object schema at `steps` from `value` has every property in `fields`.
fn has(spec: &Value, value: &Value, steps: &[&str], fields: &[&str]) -> bool {
    let schema = walk(spec, value, steps);
    fields
        .iter()
        .all(|field| schema["properties"].get(field).is_some())
}

/// The values the schema `value` enumerates, through `$ref`, `anyOf` and `oneOf`; `None` when no branch has an `enum`
/// at all (a free string), as opposed to one that enumerates nothing.
fn enumerated(spec: &Value, value: &Value) -> Option<Vec<String>> {
    let value = facts::resolve(spec, value);
    let mut found = value.get("enum").map(strings);
    for key in ["anyOf", "oneOf"] {
        for branch in value[key].as_array().into_iter().flatten() {
            if let Some(more) = enumerated(spec, branch) {
                found.get_or_insert_with(Vec::new).extend(more);
            }
        }
    }
    found
}

#[cfg_attr(native, async_trait)]
#[cfg_attr(web, async_trait(?Send))]
impl Adapter for Deepgram {
    fn spec(&self) -> &ProviderSpec {
        &SPEC
    }

    fn facts(&self, spec: &Value) -> Result<Facts> {
        let listen = &spec["paths"]["/v1/listen"]["post"];
        let speak = &spec["paths"]["/v1/speak"]["post"];
        let models = &spec["paths"]["/v1/models"]["get"];
        let (Some(model), Some(_language)) = (
            parameter(spec, listen, "model"),
            parameter(spec, listen, "language"),
        ) else {
            return Err(facts::unreadable());
        };
        // The public models, which are all it may offer: an enumeration given empty offers none.
        let public = enumerated(spec, &model["schema"]).ok_or_else(facts::unreadable)?;
        let transcript = walk(
            spec,
            &listen["responses"]["200"]["content"]["application/json"]["schema"],
            &[],
        );
        // The answer is one of a transcription and an acknowledgement (for a callback): the transcription must be one.
        let transcribed = transcript["oneOf"]
            .as_array()
            .map_or(std::slice::from_ref(transcript), Vec::as_slice)
            .iter()
            .any(|answer| {
                has(
                    spec,
                    answer,
                    &["results", "channels", "[]", "alternatives", "[]"],
                    &["transcript"],
                )
            });
        // The format speech is asked in.
        let offers = |name: &str, wanted: &str| {
            parameter(spec, speak, name).is_some_and(|parameter| {
                facts::strings(spec, &parameter["schema"])
                    .iter()
                    .any(|value| value == wanted)
            })
        };
        let rate = SPEECH_RATE.to_string();
        let format = offers("encoding", SPEECH_ENCODING)
            && offers("container", SPEECH_CONTAINER)
            && offers("sample_rate", &rate);
        let body = &speak["requestBody"]["content"]["application/json"]["schema"];
        let speech = parameter(spec, speak, "model").is_some() && has(spec, body, &[], &["text"]);
        // What the listing is read by.
        let listing = &models["responses"]["200"]["content"]["application/json"]["schema"];
        let listed = has(spec, listing, &[], &["stt", "tts"])
            && has(
                spec,
                listing,
                &["stt", "[]"],
                &["canonical_name", "languages", "batch"],
            )
            && has(
                spec,
                listing,
                &["tts", "[]"],
                &[
                    "canonical_name",
                    "name",
                    "architecture",
                    "languages",
                    "metadata",
                ],
            )
            && has(spec, listing, &["tts", "[]", "metadata"], &["tags"]);
        if !transcribed || !format || !speech || !listed {
            return Err(facts::unreadable());
        }
        let speed =
            parameter(spec, speak, "speed").and_then(|speed| facts::range(spec, &speed["schema"]));
        Ok(Facts {
            speech_to_text: public
                .iter()
                .map(|id| ModelFacts::new(id, Some("language"), None))
                .collect(),
            text_to_speech: Vec::new(),
            transcription: ModelFacts::new("", Some("language"), None),
            speech: ModelFacts::new("", None, speed),
            voices: Vec::new(),
        })
    }

    /// `GET /v1/models`: the public speech-to-text models it lists that work on a whole recording, then one
    /// text-to-speech model per architecture of the voices it lists, each in its order.
    async fn models(&self, api: &Api, facts: &Facts) -> Result<Vec<RemoteModelInfo>> {
        let key = api.key().await?;
        let answer = api
            .list(request("GET", format!("{API}/v1/models"), &key))
            .await?;
        let listed = api::listed(&answer)?;
        let (Some(stt), Some(tts)) = (listed["stt"].as_array(), listed["tts"].as_array()) else {
            return Err(Error::new("listing-failed"));
        };
        let mut models: Vec<RemoteModelInfo> = Vec::new();
        // One entry per model and language group: a model once, with every language of its batch entries.
        for entry in stt {
            let Some(id) = entry["canonical_name"].as_str() else {
                continue;
            };
            let public = facts.speech_to_text.iter().any(|model| model.model == id);
            if !public || entry["batch"] == false {
                continue;
            }
            let languages = strings(&entry["languages"]);
            let found = models.iter().position(|model| model.id == id);
            let model = match found {
                Some(found) => &mut models[found],
                None => {
                    models.push(RemoteModelInfo {
                        id: id.to_owned(),
                        capabilities: vec![Capability::Stt],
                        languages: Vec::new(),
                        voices: Vec::new(),
                        speed: None,
                    });
                    models.last_mut().expect("just pushed")
                }
            };
            add(&mut model.languages, languages);
        }
        let speakers = models.len();
        for entry in tts {
            let (Some(architecture), Some(voice)) = (entry["architecture"].as_str(), voice(entry))
            else {
                continue;
            };
            let found = models[speakers..]
                .iter()
                .position(|model| model.id == architecture);
            let model = match found {
                Some(found) => &mut models[speakers + found],
                None => {
                    models.push(RemoteModelInfo {
                        id: architecture.to_owned(),
                        capabilities: vec![Capability::Tts],
                        languages: Vec::new(),
                        voices: Vec::new(),
                        speed: facts.of(Capability::Tts, architecture).range(),
                    });
                    models.last_mut().expect("just pushed")
                }
            };
            add(&mut model.languages, voice.languages.clone());
            model.voices.push(voice);
        }
        Ok(models)
    }

    /// None of its own: Deepgram's voices are models, and each text-to-speech model carries its own (`models`).
    async fn voices(&self, _api: &Api, _facts: &Facts) -> Result<Vec<Voice>> {
        Ok(Vec::new())
    }

    fn open(
        &self,
        api: Api,
        model: &RemoteModelInfo,
        facts: &Facts,
    ) -> Result<Box<dyn BackendModel>> {
        let capability = *model
            .capabilities
            .first()
            .ok_or(Error::new("unsupported-model"))?;
        let own = facts.of(capability, &model.id);
        Ok(match capability {
            Capability::Stt
                if facts
                    .speech_to_text
                    .iter()
                    .any(|known| known.model == model.id) =>
            {
                Box::new(Listener {
                    api,
                    facts: own,
                    languages: model.languages.clone(),
                })
            }
            Capability::Tts => Box::new(Speaker {
                api,
                facts: own,
                voices: model.voices.iter().map(|voice| voice.id.clone()).collect(),
            }),
            _ => return Err(Error::new("unsupported-model")),
        })
    }
}

/// `more` added to `known`, each once.
fn add(known: &mut Vec<String>, more: Vec<String>) {
    for tag in more {
        if !known.contains(&tag) {
            known.push(tag);
        }
    }
}

/// A `tts` entry of `/v1/models` as a voice; `None` without a `canonical_name`.
fn voice(listed: &Value) -> Option<Voice> {
    let id = listed["canonical_name"].as_str()?;
    let tags = strings(&listed["metadata"]["tags"]);
    let tagged = |tag: &str| tags.iter().any(|known| known.eq_ignore_ascii_case(tag));
    let gender = match (tagged("feminine"), tagged("masculine")) {
        (true, false) => Some(Gender::Female),
        (false, true) => Some(Gender::Male),
        _ => None,
    };
    Some(Voice {
        id: id.to_owned(),
        name: listed["name"].as_str().map(str::to_owned),
        languages: strings(&listed["languages"]),
        gender,
    })
}

/// A speech-to-text model of Deepgram's, what the spec says of it, and the languages its listing names.
struct Listener {
    api: Api,
    facts: ModelFacts,
    languages: Vec<String>,
}

impl Listener {
    /// What `language` is sent as: the tag itself where the listing names it, else its primary subtag where that is
    /// named; `None` for a language the model's listing does not name.
    fn language(&self, language: &str) -> Option<String> {
        let named = |tag: &str| {
            self.languages
                .iter()
                .find(|known| known.eq_ignore_ascii_case(tag))
                .cloned()
        };
        named(language).or_else(|| named(&api::primary_subtag(language)))
    }
}

impl BackendModel for Listener {
    fn as_stt(&mut self) -> Option<&mut dyn SttModel> {
        Some(self)
    }
}

#[cfg_attr(native, async_trait)]
#[cfg_attr(web, async_trait(?Send))]
impl SttModel for Listener {
    /// Fails with `transcription-failed`, and the remote codes (`credential-missing`, ...).
    async fn transcribe(&mut self, pcm: &[f32], language: Option<&str>) -> Result<String> {
        let key = self.api.key().await?;
        let language = language.and_then(|language| self.language(language));
        let mut pairs = vec![("model", self.facts.model.as_str())];
        if let (Some(field), Some(language)) = (&self.facts.language, &language) {
            pairs.push((field.as_str(), language.as_str()));
        }
        let mut request = request("POST", url("/v1/listen", &pairs), &key);
        request
            .headers
            .push(("Content-Type".into(), "audio/wav".into()));
        request.body = api::wav(pcm, STT_RATE);
        let answer = self.api.call(request, "transcription-failed").await?;
        let answer: Value =
            serde_json::from_slice(&answer).map_err(|_| Error::new("transcription-failed"))?;
        answer["results"]["channels"][0]["alternatives"][0]["transcript"]
            .as_str()
            .map(|text| text.trim().to_owned())
            .ok_or(Error::new("transcription-failed"))
    }
}

/// A text-to-speech model of Deepgram's (an architecture), what the spec says of it, and its voices as listed.
struct Speaker {
    api: Api,
    facts: ModelFacts,
    voices: Vec<String>,
}

impl BackendModel for Speaker {
    fn as_tts(&mut self) -> Option<&mut dyn TtsModel> {
        Some(self)
    }
}

#[cfg_attr(native, async_trait)]
#[cfg_attr(web, async_trait(?Send))]
impl TtsModel for Speaker {
    fn voices(&self) -> Vec<String> {
        self.voices.clone()
    }

    fn sample_rate(&self) -> u32 {
        SPEECH_RATE
    }

    /// Fails with `unknown-voice` for a voice that is not this model's (as listed when it was made), `speech-failed`,
    /// and the remote codes.
    async fn speak(
        &mut self,
        text: &str,
        voice: &Voice,
        _language: Option<&str>,
        speed: f32,
    ) -> Result<Vec<f32>> {
        if !self.voices.contains(&voice.id) {
            return Err(Error::new("unknown-voice"));
        }
        let key = self.api.key().await?;
        let rate = SPEECH_RATE.to_string();
        let speed = self
            .facts
            .speed(speed)
            .filter(|speed| (speed - 1.0).abs() > f32::EPSILON)
            .map(|speed| speed.to_string());
        let mut pairs = vec![
            ("model", voice.id.as_str()),
            ("encoding", SPEECH_ENCODING),
            ("container", SPEECH_CONTAINER),
            ("sample_rate", rate.as_str()),
        ];
        if let Some(speed) = &speed {
            pairs.push(("speed", speed.as_str()));
        }
        let mut request = request("POST", url("/v1/speak", &pairs), &key);
        request
            .headers
            .push(("Content-Type".into(), "application/json".into()));
        request.body = json!({ "text": text }).to_string().into_bytes();
        let answer = self.api.call(request, "speech-failed").await?;
        Ok(api::pcm16(&answer))
    }
}
