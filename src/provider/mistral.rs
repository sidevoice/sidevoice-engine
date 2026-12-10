//! Mistral: speech to text and text to speech with Voxtral on Mistral's API, a remote provider. Nothing runs here: a
//! model is the provider's, called through the host's HTTP with the key the host hands over for each call (a bearer
//! token).
//!
//! - Its facts, from Mistral's OpenAPI spec (`docs.mistral.ai/openapi.yaml`, published as YAML alone), read at run
//!   time. The spec enumerates no audio model: the listing says which models transcribe and which speak, in the fields
//!   the spec's `ModelCapabilities` must still have (`audio_transcription`, `audio_speech`). From the spec too: a
//!   speech-to-text model's language field is `AudioTranscriptionRequest`'s `language`, while it has one; the speech
//!   request (`SpeechRequest`) must still take `voice_id` and offer `wav` among its formats, and `/v1/audio/speech`
//!   must still answer the audio in `audio_data`; the speech request takes a speed or a language only where the spec
//!   gives it one (it gives neither today); and the voices are listed at `/v2/audio/voices`, which the spec must still
//!   have.
//! - Its models: what `GET /v1/models` lists for the key, in its order, speech to text first. A model is speech to
//!   text where its `capabilities.audio_transcription` is true and text to speech where its `capabilities.audio_speech`
//!   is, each only if it works on a whole recording: its `audio_transcription_capabilities` or
//!   `audio_speech_capabilities`, when the listing gives them, must name the `offline` mode among their `modes` (a
//!   realtime-only model is never offered, as streaming is not used), and a speaker's `response_formats`, when listed,
//!   must offer `wav`. A speech-to-text model's languages are the ISO 639-1 codes its
//!   `audio_transcription_capabilities.languages` lists; a speaker has none (its voices do). Every id is offered as
//!   listed, aliases included.
//! - Its voices: `GET /v2/audio/voices`, the presets and the account's own, a page of 100 at a time following
//!   `next_page_token`. A voice's id is its `slug` where it has one (a preset's, as the speech request takes it), else
//!   its `id` (a saved voice's); its name is its `name`, its languages its `languages`, and its gender its `gender`
//!   where that says female or male. Every voice is offered on every speaker, and the provider decides.
//! - Speech to text: `POST /v1/audio/transcriptions`, a multipart form with the model and the turn as a 16-bit WAV at
//!   16 kHz; the language goes in the field the spec gives the request (`language`), as its primary subtag, only for a
//!   model whose listing names that language (an empty list is a model whose language cannot be set). The transcript is
//!   the answer's `text`.
//! - Text to speech: `POST /v1/audio/speech`, JSON with the model, the text and the voice, asked as `wav`. The answer
//!   is JSON whose `audio_data` is the file in base64: its header says the samples' encoding, which is read from it
//!   rather than assumed (Mistral documents no encoding for `pcm`), and its rate must be the 24 kHz Mistral documents
//!   for all generated speech ("mono at 24 kHz", its audio formats page); a file at any other rate or of more than one
//!   channel fails rather than play at the wrong speed.
//!
//! Streaming is not used (sidevoice-engine#35).

use async_trait::async_trait;
use base64::Engine as _;
use secrecy::{ExposeSecret, SecretString};
use serde_json::{json, Value};

use super::api::{self, Form};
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

/// Where Mistral's API is.
const API: &str = "https://api.mistral.ai";

/// The format speech is asked in: a file whose header says how its samples are encoded.
const SPEECH_FORMAT: &str = "wav";

/// The rate of all the speech Mistral generates, as its audio formats page documents it ("mono at 24 kHz"); the spec
/// gives none. A file answered at another rate fails.
const SPEECH_RATE: u32 = 24_000;

/// Where the voices are listed, which the spec must still have.
const VOICES: &str = "/v2/audio/voices";

/// How many voices a page of the listing asks for: the most `page_size` allows.
const VOICES_PAGE: u32 = 100;

/// How many pages of voices are read at most: a listing that never ends is cut there.
const VOICES_PAGES: usize = 20;

/// The mode a model must name to be offered: it works on a whole recording, in one request.
const OFFLINE: &str = "offline";

struct Mistral;

const SPEC: ProviderSpec = ProviderSpec {
    id: "mistral",
    name: "Mistral AI",
    spec: "https://docs.mistral.ai/openapi.yaml",
};

inventory::submit! { ProviderFactory(|| Box::new(Mistral)) }

/// A request with the key.
#[allow(clippy::disallowed_methods, reason = "the key is sent")]
fn request(method: &'static str, url: String, key: &SecretString) -> HttpRequest {
    HttpRequest {
        method,
        url,
        headers: vec![(
            "Authorization".into(),
            format!("Bearer {}", key.expose_secret()),
        )],
        body: Vec::new(),
    }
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

/// Whether a listed model's `capabilities` (its `audio_transcription_capabilities` or `audio_speech_capabilities`)
/// let it be offered: it works offline, and offers the speech format where it lists formats (`formats`, the field
/// that lists them, for a speaker). A field the listing leaves out (or null) restricts nothing; a list it gives, even
/// an empty one, is what the model supports, so an empty list supports nothing.
fn usable(capabilities: &Value, formats: Option<&str>) -> bool {
    let named = |field: &str, wanted: &str| match &capabilities[field] {
        Value::Null => true,
        listed => strings(listed).iter().any(|value| value == wanted),
    };
    named("modes", OFFLINE) && formats.is_none_or(|field| named(field, SPEECH_FORMAT))
}

#[cfg_attr(native, async_trait)]
#[cfg_attr(web, async_trait(?Send))]
impl Adapter for Mistral {
    fn spec(&self) -> &ProviderSpec {
        &SPEC
    }

    fn facts(&self, spec: &Value) -> Result<Facts> {
        let transcription = facts::schema(spec, "AudioTranscriptionRequest")?;
        let speech = facts::schema(spec, "SpeechRequest")?;
        // What the listing is read by: the flags its models are told apart by, the details each audio model has, and
        // in them the fields a model is offered by (`usable`) and its languages are read from.
        let fields = |name: &str, fields: &[&str]| -> Result<bool> {
            let schema = facts::schema(spec, name)?;
            Ok(fields
                .iter()
                .all(|field| schema["properties"].get(field).is_some()))
        };
        let listing = fields(
            "ModelCapabilities",
            &["audio_transcription", "audio_speech"],
        )? && fields(
            "BaseModelCard",
            &[
                "capabilities",
                "audio_transcription_capabilities",
                "audio_speech_capabilities",
            ],
        )? && fields("AudioTranscriptionCapabilities", &["modes", "languages"])?
            && fields("AudioSpeechCapabilities", &["modes", "response_formats"])?;
        // The two calls themselves.
        let calls = spec["paths"]["/v1/audio/transcriptions"]
            .get("post")
            .is_some();
        let formats = facts::strings(spec, &speech["properties"]["response_format"]);
        let path = &spec["paths"]["/v1/audio/speech"]["post"];
        let answer = facts::object(
            spec,
            &path["responses"]["200"]["content"]["application/json"]["schema"],
        );
        let voices = spec["paths"][VOICES].get("get").is_some();
        if !listing
            || !calls
            || !formats.iter().any(|format| format == SPEECH_FORMAT)
            || speech["properties"].get("voice_id").is_none()
            || answer["properties"].get("audio_data").is_none()
            || !voices
        {
            return Err(facts::unreadable());
        }
        // What a request takes: the field its language goes in, and its speed range, where it takes either.
        let rules = |request: &Value| {
            let language = request["properties"].get("language").map(|_| "language");
            let speed = facts::range(spec, &request["properties"]["speed"]);
            ModelFacts::new("", language, speed)
        };
        Ok(Facts {
            speech_to_text: Vec::new(),
            text_to_speech: Vec::new(),
            transcription: rules(transcription),
            speech: rules(speech),
            voices: Vec::new(),
        })
    }

    /// `GET /v1/models`: the models whose listing says they transcribe, then those it says speak, each in its order and
    /// only if it works on a whole recording.
    async fn models(&self, api: &Api, facts: &Facts) -> Result<Vec<RemoteModelInfo>> {
        let key = api.key().await?;
        let answer = api
            .list(request("GET", format!("{API}/v1/models"), &key))
            .await?;
        let listed = api::listed(&answer)?;
        let listed = listed["data"]
            .as_array()
            .ok_or(Error::new("listing-failed"))?;
        let model = |capability, listed: &Value| {
            let id = listed["id"].as_str()?;
            let (flag, details, formats) = match capability {
                Capability::Stt => (
                    "audio_transcription",
                    "audio_transcription_capabilities",
                    None,
                ),
                _ => (
                    "audio_speech",
                    "audio_speech_capabilities",
                    Some("response_formats"),
                ),
            };
            let details = &listed[details];
            (listed["capabilities"][flag] == true && usable(details, formats)).then(|| {
                RemoteModelInfo {
                    id: id.to_owned(),
                    capabilities: vec![capability],
                    languages: strings(&details["languages"]),
                    voices: Vec::new(),
                    speed: facts.of(capability, id).range(),
                }
            })
        };
        let of = |capability| {
            listed
                .iter()
                .filter_map(move |listed| model(capability, listed))
        };
        Ok(of(Capability::Stt).chain(of(Capability::Tts)).collect())
    }

    /// `GET /v2/audio/voices`, every page: the presets and the account's voices.
    async fn voices(&self, api: &Api, _facts: &Facts) -> Result<Vec<Voice>> {
        let key = api.key().await?;
        let mut voices = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..VOICES_PAGES {
            let mut url = format!("{API}{VOICES}?page_size={VOICES_PAGE}");
            if let Some(token) = &token {
                url.push_str("&page_token=");
                url.push_str(
                    &url::form_urlencoded::byte_serialize(token.as_bytes()).collect::<String>(),
                );
            }
            let answer = api.list(request("GET", url, &key)).await?;
            let page = api::listed(&answer)?;
            let listed = page["data"]
                .as_array()
                .ok_or(Error::new("listing-failed"))?;
            voices.extend(listed.iter().filter_map(voice));
            token = page["next_page_token"]
                .as_str()
                .filter(|token| !token.is_empty())
                .map(str::to_owned);
            if token.is_none() {
                break;
            }
        }
        Ok(voices)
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
        let facts = facts.of(capability, &model.id);
        Ok(match capability {
            Capability::Stt => Box::new(Transcriber {
                api,
                facts,
                languages: model.languages.clone(),
            }),
            _ => Box::new(Speaker {
                api,
                facts,
                voices: model.voices.iter().map(|voice| voice.id.clone()).collect(),
            }),
        })
    }
}

/// A voice of `/v2/audio/voices`, as the engine describes it; `None` without an id.
fn voice(listed: &Value) -> Option<Voice> {
    let id = listed["slug"]
        .as_str()
        .filter(|slug| !slug.is_empty())
        .or_else(|| listed["id"].as_str())?;
    let gender = match listed["gender"].as_str() {
        Some("female") => Some(Gender::Female),
        Some("male") => Some(Gender::Male),
        _ => None,
    };
    Some(Voice {
        id: id.to_owned(),
        name: listed["name"].as_str().map(str::to_owned),
        languages: strings(&listed["languages"]),
        gender,
    })
}

/// A speech-to-text model of Mistral's, what its spec says of it, and the languages its listing names.
struct Transcriber {
    api: Api,
    facts: ModelFacts,
    languages: Vec<String>,
}

impl BackendModel for Transcriber {
    fn as_stt(&mut self) -> Option<&mut dyn SttModel> {
        Some(self)
    }
}

#[cfg_attr(native, async_trait)]
#[cfg_attr(web, async_trait(?Send))]
impl SttModel for Transcriber {
    /// Fails with `transcription-failed`, and the remote codes (`credential-missing`, ...).
    async fn transcribe(&mut self, pcm: &[f32], language: Option<&str>) -> Result<String> {
        let key = self.api.key().await?;
        let mut form = Form::new().text("model", &self.facts.model).file(
            "file",
            "turn.wav",
            "audio/wav",
            &api::wav(pcm, STT_RATE),
        );
        if let (Some(field), Some(language)) = (&self.facts.language, language) {
            let language = api::primary_subtag(language);
            if self.languages.contains(&language) {
                form = form.text(field, &language);
            }
        }
        let (content_type, body) = form.finish();
        let mut request = request("POST", format!("{API}/v1/audio/transcriptions"), &key);
        request.headers.push(("Content-Type".into(), content_type));
        request.body = body;
        let answer = self.api.call(request, "transcription-failed").await?;
        api::text(&answer, "text", "transcription-failed")
    }
}

/// A text-to-speech model of Mistral's, what its spec says of it, and the voices as listed.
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

    /// Fails with `unknown-voice` for a voice not listed when the model was made, `speech-failed` (with why, for an
    /// answer that is not the audio expected), and the remote codes.
    async fn speak(
        &mut self,
        text: &str,
        voice: &Voice,
        language: Option<&str>,
        speed: f32,
    ) -> Result<Vec<f32>> {
        if !self.voices.contains(&voice.id) {
            return Err(Error::new("unknown-voice"));
        }
        let key = self.api.key().await?;
        let mut body = json!({
            "model": self.facts.model,
            "input": text,
            "voice_id": voice.id,
            "response_format": SPEECH_FORMAT,
        });
        if let Some(speed) = self.facts.speed(speed) {
            body["speed"] = speed.into();
        }
        if let (Some(field), Some(language)) = (&self.facts.language, language) {
            body[field] = api::primary_subtag(language).into();
        }
        let mut request = request("POST", format!("{API}/v1/audio/speech"), &key);
        request
            .headers
            .push(("Content-Type".into(), "application/json".into()));
        request.body = body.to_string().into_bytes();
        let answer = self.api.call(request, "speech-failed").await?;
        let failed = |why: String| Error::with_detail("speech-failed", Some(why));
        let encoded = api::text(&answer, "audio_data", "speech-failed")?;
        let file = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| failed("audio_data is not base64".to_owned()))?;
        let (rate, samples) = api::wav_samples(&file).map_err(failed)?;
        if rate != SPEECH_RATE {
            return Err(failed(format!("speech at {rate} Hz, not {SPEECH_RATE}")));
        }
        Ok(samples)
    }
}
