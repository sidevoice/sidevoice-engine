//! OpenAI: speech to text on OpenAI's API, a remote provider. Nothing runs here: a model is the provider's, called
//! through the host's HTTP with the key the host hands over for each call. Its text-to-speech models are not offered:
//! OpenAI shuts them down on 2027-01-06 (developers.openai.com/api/docs/deprecations).
//!
//! - Its facts, from OpenAI's OpenAPI spec (github.com/openai/openai-openapi, `openapi.json` at `main`), read at run
//!   time: the speech-to-text models are the ids `CreateTranscriptionRequest.model` enumerates; a model's language field
//!   is that request's `language`, when it has one.
//! - Its models: what `GET /v1/models` lists for the key decides which exist. It lists ids alone, with no kind, so of
//!   those the ones offered are the ids the spec names as speech to text (any other cannot be told apart from a chat
//!   model). OpenAI publishes no languages for them: they have none here.
//! - Speech to text: `POST /v1/audio/transcriptions`, a multipart form with the turn as a 16-bit WAV at 16 kHz, the
//!   model and `response_format: json`; the language goes in the field the spec gives its request (`language`), as its
//!   primary subtag; for a model the spec's `chunking_strategy` names as taking it (`gpt-4o-transcribe-diarize`, which
//!   requires it past 30 seconds), a turn longer than 30 seconds asks the provider to cut it, `chunking_strategy:
//!   auto`; no other model is sent it. The transcript is the answer's `text`.
//!
//! Streaming is not used (sidevoice-engine#35).

use async_trait::async_trait;
use secrecy::{ExposeSecret, SecretString};
use serde_json::Value;

use super::api::{self, Form};
use super::facts::{self, Facts, ModelFacts};
use super::registry::ProviderFactory;
use super::{Adapter, Api, ProviderSpec, RemoteModelInfo};
use crate::backend::{BackendModel, SttModel};
use crate::capability::STT_RATE;
use crate::catalog::{Capability, Voice};
use crate::host::HttpRequest;
use crate::{Error, Result};

#[cfg(test)]
mod tests;

/// Where OpenAI's API is.
const API: &str = "https://api.openai.com/v1";

/// How long a turn is, in seconds, past which a transcription asks the provider to cut it (its `chunking_strategy`):
/// the spec's own description of that field makes it required past 30 seconds for `gpt-4o-transcribe-diarize`, and a
/// shorter turn is transcribed as one block, as before.
const LONG_TURN_S: u32 = 30;

struct OpenAi;

const SPEC: ProviderSpec = ProviderSpec {
    id: "openai",
    name: "OpenAI",
    spec: "https://raw.githubusercontent.com/openai/openai-openapi/main/openapi.json",
};

inventory::submit! { ProviderFactory(|| Box::new(OpenAi)) }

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

#[cfg_attr(native, async_trait)]
#[cfg_attr(web, async_trait(?Send))]
impl Adapter for OpenAi {
    fn spec(&self) -> &ProviderSpec {
        &SPEC
    }

    fn facts(&self, spec: &Value) -> Result<Facts> {
        let transcription = facts::schema(spec, "CreateTranscriptionRequest")?;
        // The models the spec's `chunking_strategy` says take it (by name, in its description: the diarization model,
        // which requires it past 30 seconds), and the value that lets the provider cut a turn itself (`auto`). No other
        // model is sent it: `whisper-1` is not said to take it.
        let chunking = &transcription["properties"]["chunking_strategy"];
        let auto = facts::strings(spec, chunking)
            .into_iter()
            .find(|value| value == "auto");
        let chunked: Vec<String> = facts::descriptions(spec, chunking)
            .iter()
            .flat_map(|description| {
                description
                    .split('`')
                    .skip(1)
                    .step_by(2)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .collect();
        let ids = facts::strings(spec, &transcription["properties"]["model"]);
        if ids.is_empty() {
            return Err(facts::unreadable());
        }
        let language = transcription["properties"]
            .get("language")
            .map(|_| "language");
        Ok(Facts {
            speech_to_text: ids
                .iter()
                .map(|id| ModelFacts {
                    chunking: auto.clone().filter(|_| chunked.contains(id)),
                    ..ModelFacts::new(id, language, None)
                })
                .collect(),
            text_to_speech: Vec::new(),
            transcription: ModelFacts::new("", language, None),
            speech: ModelFacts::new("", None, None),
        })
    }

    /// `GET /v1/models`, kept to the ids the spec describes, in the spec's order.
    async fn models(&self, api: &Api, facts: &Facts) -> Result<Vec<RemoteModelInfo>> {
        let key = api.key().await?;
        let answer = api
            .list(request("GET", format!("{API}/models"), &key))
            .await?;
        let listed = api::listed(&answer)?;
        let ids: Vec<&str> = listed["data"]
            .as_array()
            .ok_or(Error::new("listing-failed"))?
            .iter()
            .filter_map(|model| model["id"].as_str())
            .collect();
        Ok(facts
            .models()
            .filter(|(_, facts)| ids.contains(&facts.model.as_str()))
            .map(|(capability, facts)| RemoteModelInfo {
                id: facts.model.clone(),
                capabilities: vec![capability],
                languages: Vec::new(),
                voices: Vec::new(),
                speed: facts.range(),
            })
            .collect())
    }

    /// None: no model of its speaks.
    async fn voices(&self, _api: &Api, _facts: &Facts) -> Result<Vec<Voice>> {
        Ok(Vec::new())
    }

    fn open(
        &self,
        api: Api,
        model: &RemoteModelInfo,
        facts: &Facts,
    ) -> Result<Box<dyn BackendModel>> {
        if !model.capabilities.contains(&Capability::Stt) {
            return Err(Error::new("unsupported-model"));
        }
        let facts = facts.of(Capability::Stt, &model.id);
        Ok(Box::new(Transcriber { api, facts }))
    }
}

/// A speech-to-text model of OpenAI's, and what its spec says of it.
struct Transcriber {
    api: Api,
    facts: ModelFacts,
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
        let mut form = Form::new()
            .file("file", "turn.wav", "audio/wav", &api::wav(pcm, STT_RATE))
            .text("model", &self.facts.model)
            .text("response_format", "json");
        if let (Some(field), Some(language)) = (&self.facts.language, language) {
            form = form.text(field, &api::primary_subtag(language));
        }
        if let Some(chunking) = &self.facts.chunking {
            if pcm.len() > (LONG_TURN_S * STT_RATE) as usize {
                form = form.text("chunking_strategy", chunking);
            }
        }
        let (content_type, body) = form.finish();
        let mut request = request("POST", format!("{API}/audio/transcriptions"), &key);
        request.headers.push(("Content-Type".into(), content_type));
        request.body = body;
        let answer = self.api.call(request, "transcription-failed").await?;
        api::text(&answer, "text", "transcription-failed")
    }
}
