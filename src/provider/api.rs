//! A provider's API as its adapter calls it: through the host's HTTP, with the key the host hands over for each call
//! ([`Api`]); the statuses every provider answers alike; and the request and answer bodies they share (multipart forms,
//! JSON, a WAV file of a turn, 16-bit PCM or a WAV file back); and the provider's OpenAPI spec, read as any page is, as
//! JSON or YAML.

use std::sync::Arc;

use secrecy::SecretString;
use tracing::{debug, instrument, warn, Span};
use web_time::Instant;

use crate::host::{Host, HttpRequest};
use crate::{Error, Result};

use Kind::{Call, Listing};

#[cfg(test)]
mod tests;

/// One provider's API, through the host: its HTTP and its key; and what the provider said when it last refused.
#[derive(Clone)]
pub(crate) struct Api {
    host: Arc<dyn Host>,
    id: &'static str,
}

impl Api {
    /// `id` (`"openai"`) through `host`.
    pub(crate) fn new(host: &Arc<dyn Host>, id: &'static str) -> Self {
        Self {
            host: Arc::clone(host),
            id,
        }
    }

    /// The provider's OpenAPI spec at `url`, read without the key, as JSON or, for a provider that publishes it as YAML
    /// alone (Mistral), YAML: `provider-spec-unreadable` when it cannot be fetched or is neither.
    pub(crate) async fn spec(&self, url: &str) -> Result<serde_json::Value> {
        let request = HttpRequest {
            method: "GET",
            url: url.to_owned(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        let unreadable = || Error::new("provider-spec-unreadable");
        let response = self
            .host
            .http()
            .send(request)
            .await
            .map_err(|_| unreadable())?;
        if !(200..=299).contains(&response.status) {
            return Err(unreadable());
        }
        spec(&response.body).ok_or_else(unreadable)
    }

    /// The provider's key, asked of the host for this call alone: `credential-missing` when it has none.
    pub(crate) async fn key(&self) -> Result<SecretString> {
        self.host
            .credentials()
            .credential(self.id)
            .await?
            .map(SecretString::from)
            .ok_or(Error::new("credential-missing"))
    }

    /// Sends `request` and returns the body of a success. What the provider says of a refusal decides its code first
    /// (see [`Said::named`]); else a refused key (401, 403) is `credential-rejected`, a request to slow down
    /// `rate-limited`, an account out of credit `provider-quota`, any other failure `failure` (`transcription-failed`,
    /// `speech-failed`, ...); no answer is the host's `request-failed`.
    pub(crate) async fn call(
        &self,
        request: HttpRequest,
        failure: &'static str,
    ) -> Result<Vec<u8>> {
        self.send(request, Call(failure)).await
    }

    /// Sends `request`, a listing, and returns the body of a success: as [`Api::call`], but a key the provider
    /// knows and does not let list (403, or a permission the provider says is missing) is `listing-not-permitted`, an
    /// account out of credit or asking to slow down (402, 429) `provider-quota`, a server failing (5xx) or no answer
    /// at all `provider-unreachable`, and any other failure `listing-failed`.
    pub(crate) async fn list(&self, request: HttpRequest) -> Result<Vec<u8>> {
        match self.send(request, Listing).await {
            Err(error) if error.code == "request-failed" => Err(Error::new("provider-unreachable")),
            answer => answer,
        }
    }

    #[instrument(
        name = "provider_request",
        skip_all,
        fields(provider = self.id, kind = kind.name(), http.response.status_code, duration_ms)
    )]
    async fn send(&self, request: HttpRequest, kind: Kind) -> Result<Vec<u8>> {
        let started = Instant::now();
        let sent = self.host.http().send(request).await;
        let span = Span::current();
        span.record("duration_ms", started.elapsed().as_millis() as u64);
        let response = sent.inspect_err(|error| {
            // The code `Api::list` gives a listing that got no answer.
            let code = match kind {
                Listing if error.code == "request-failed" => "provider-unreachable",
                _ => error.code,
            };
            warn!(error.type = code, "the request to the provider failed, so the call fails");
        })?;
        span.record("http.response.status_code", response.status);
        match response.status {
            200..=299 => {
                debug!(result = "ok", "provider answered the call");
                Ok(response.body)
            }
            status => {
                let said = said(&response.body);
                let error = failed(status, &response.body, said.as_ref(), kind);
                warn!(error.type = error.code, "provider refused the call, which fails");
                Err(error)
            }
        }
    }
}

/// A spec's body as JSON values: JSON, else YAML (a superset of it), read within a budget that keeps a body that is
/// not a spec from costing much. The limits are ten times the default nodes and events: Mistral's spec, about 1.6 MB of
/// YAML, is about 105,000 nodes and 130,000 events (December 2026), within the defaults but with little room to grow.
fn spec(body: &[u8]) -> Option<serde_json::Value> {
    if let Ok(spec) = serde_json::from_slice(body) {
        return Some(spec);
    }
    let options = serde_saphyr::options! {
        budget: serde_saphyr::budget! {
            max_nodes: 2_500_000,
            max_events: 10_000_000,
        },
    };
    let spec: serde_json::Value = serde_saphyr::from_slice_with_options(body, options).ok()?;
    spec.is_object().then_some(spec)
}

/// What a request is, for what its failures are called: a call to a model, which fails with its own code, or a listing.
#[derive(Clone, Copy)]
enum Kind {
    Call(&'static str),
    Listing,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Call(_) => "call",
            Listing => "listing",
        }
    }
}

/// What a provider says when it refuses: its own status or code, and its message. ElevenLabs answers
/// `{"detail": {"status" or "code", "message"}}`, OpenAI `{"error": {"code" or "type", "message"}}`, Mistral
/// `{"object": "error", "type", "code", "message"}` at the top (its `type` names the cause, its `code` is a number)
/// and, for a key it does not know, `{"detail": "Invalid API Key"}`, which names nothing.
struct Said {
    status: Option<String>,
    message: Option<String>,
}

impl Said {
    fn text(&self) -> String {
        match (&self.status, &self.message) {
            (Some(status), Some(message)) => format!("{status}: {message}"),
            (Some(said), None) | (None, Some(said)) => said.clone(),
            (None, None) => String::new(),
        }
    }

    /// The code its own status fixes, whatever HTTP status came with it: ElevenLabs answers an account or a key out of
    /// credit, a scoped key without a permission and a plan that does not allow a voice or a model with 401, 402 or
    /// 403 alike, and none of them is a key it does not know (`credential-rejected`). `None` for any other status,
    /// which the HTTP status then decides. The statuses are ElevenLabs' (`detail.status`, `detail.code` in its errors
    /// reference) and OpenAI's (`error.code`, else `error.type`: a spent quota is `insufficient_quota` in both, and
    /// answers 429 like a rate limit does; `rate_limit_exceeded` and `slow_down` are the rate limit, which the HTTP
    /// status already tells). And Mistral's (`type`, its error glossary): every billing hold it answers 402 is a
    /// quota, which the HTTP status already tells, but it answers a spend check that billing denied with 403; and a
    /// plan with no API usage (402), an organization inactive or not yet activated (403) and a model it does not let the
    /// key use (`invalid_model`, 400) are the plan's.
    fn named(&self, kind: Kind) -> Option<&'static str> {
        Some(match (self.status.as_deref()?, kind) {
            (
                "quota_exceeded"
                | "insufficient_credits"
                | "insufficient_quota"
                | "credit_balance_exhausted"
                | "organization_spend_limit_exceeded"
                | "project_spend_limit_exceeded"
                | "organization_usage_limit_exceeded"
                | "billing_spend_check_denied",
                _,
            ) => "provider-quota",
            ("missing_permissions" | "insufficient_permissions", Listing) => {
                "listing-not-permitted"
            }
            ("missing_permissions" | "insufficient_permissions", Call(_)) => "permission-missing",
            (
                "voice_access_denied"
                | "model_access_denied"
                | "feature_not_available"
                | "subscription_required"
                | "detected_unusual_activity"
                | "model_not_found"
                | "unsupported_country_region_territory"
                | "invalid_model"
                | "billing_no_api_budget_configured"
                | "billing_organization_inactive"
                | "billing_api_tier_pending",
                _,
            ) => "plan-not-allowed",
            _ => return None,
        })
    }
}

fn said(body: &[u8]) -> Option<Said> {
    let body: serde_json::Value = serde_json::from_slice(body).ok()?;
    let nested = [&body["detail"], &body["error"]]
        .into_iter()
        .find(|detail| detail.is_object());
    let text = |detail: &serde_json::Value, field: &str| detail[field].as_str().map(str::to_owned);
    let said = match nested {
        Some(detail) => Said {
            status: text(detail, "status")
                .or_else(|| text(detail, "code"))
                .or_else(|| text(detail, "type")),
            message: text(detail, "message"),
        },
        // Mistral's, at the top: its `type` names the cause, where its `code` is a number.
        None if body["object"]
            .as_str()
            .is_some_and(|object| object.eq_ignore_ascii_case("error")) =>
        {
            Said {
                status: text(&body, "type").or_else(|| text(&body, "code")),
                message: text(&body, "message"),
            }
        }
        None => return None,
    };
    (said.status.is_some() || said.message.is_some()).then_some(said)
}

/// The code for an answer of `status` to a request of `kind`, carrying what the provider said (its own code and
/// message, or the start of a body that is not its JSON error); the console on the web gets the status alone.
fn failed(status: u16, body: &[u8], said: Option<&Said>, kind: Kind) -> Error {
    #[cfg(web)]
    web_sys::console::warn_2(
        &"sidevoice-engine: the provider answered".into(),
        &status.into(),
    );
    let detail = match said {
        Some(said) => Some(said.text()),
        None => {
            let text = String::from_utf8_lossy(&body[..body.len().min(300)]);
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_owned())
        }
    };
    let code = said
        .and_then(|said| said.named(kind))
        .unwrap_or(match (status, kind) {
            (401, _) => "credential-rejected",
            (402, _) | (429, Listing) => "provider-quota",
            (403, Call(_)) => "credential-rejected",
            (403, Listing) => "listing-not-permitted",
            (429, Call(_)) => "rate-limited",
            (500..=599, Listing) => "provider-unreachable",
            (_, Listing) => "listing-failed",
            (_, Call(failure)) => failure,
        });
    Error::with_detail(code, detail)
}

/// The JSON of a listing's answer, `listing-failed` when it is not JSON.
pub(crate) fn listed(body: &[u8]) -> Result<serde_json::Value> {
    serde_json::from_slice(body).map_err(|_| Error::new("listing-failed"))
}

/// The primary subtag of the BCP 47 tag `tag`, lowercased: what providers name a language by (`es`).
pub(crate) fn primary_subtag(tag: &str) -> String {
    tag.split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// The text field `field` of the JSON object `body`, `failure` when there is none.
pub(crate) fn text(body: &[u8], field: &str, failure: &'static str) -> Result<String> {
    let value: serde_json::Value = serde_json::from_slice(body).map_err(|_| Error::new(failure))?;
    value[field]
        .as_str()
        .map(|text| text.trim().to_owned())
        .ok_or(Error::new(failure))
}

/// A `multipart/form-data` body, built a part at a time.
pub(crate) struct Form {
    boundary: String,
    body: Vec<u8>,
}

impl Form {
    pub(crate) fn new() -> Self {
        Self {
            // Any string the parts cannot hold: they are text fields and a WAV file, which never has this line.
            boundary: "sidevoice-engine-form-7d1b4e9a3f2c".to_owned(),
            body: Vec::new(),
        }
    }

    /// A text field.
    pub(crate) fn text(mut self, name: &str, value: &str) -> Self {
        self.head(&format!(
            "Content-Disposition: form-data; name=\"{name}\"\r\n"
        ));
        self.body.extend_from_slice(value.as_bytes());
        self.body.extend_from_slice(b"\r\n");
        self
    }

    /// A file field.
    pub(crate) fn file(
        mut self,
        name: &str,
        file_name: &str,
        content_type: &str,
        bytes: &[u8],
    ) -> Self {
        self.head(&format!(
            "Content-Disposition: form-data; name=\"{name}\"; filename=\"{file_name}\"\r\nContent-Type: \
             {content_type}\r\n"
        ));
        self.body.extend_from_slice(bytes);
        self.body.extend_from_slice(b"\r\n");
        self
    }

    /// Its `Content-Type`, and the body.
    pub(crate) fn finish(mut self) -> (String, Vec<u8>) {
        self.body
            .extend_from_slice(format!("--{}--\r\n", self.boundary).as_bytes());
        (
            format!("multipart/form-data; boundary={}", self.boundary),
            self.body,
        )
    }

    fn head(&mut self, headers: &str) {
        self.body
            .extend_from_slice(format!("--{}\r\n{headers}\r\n", self.boundary).as_bytes());
    }
}

/// `pcm` (mono, in [-1, 1]) at `rate`, as a 16-bit WAV file: what a turn is sent as.
pub(crate) fn wav(pcm: &[f32], rate: u32) -> Vec<u8> {
    let data = u32::try_from(pcm.len() * 2).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(44 + pcm.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for sample in pcm {
        let sample = (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

/// Little-endian 16-bit PCM as samples in [-1, 1]; an odd last byte is dropped.
pub(crate) fn pcm16(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|sample| f32::from(i16::from_le_bytes(*sample)) / 32_768.0)
        .collect()
}

/// A WAV file's samples, mono in [-1, 1], and their rate: what a provider that answers speech as a WAV file sent, in
/// the encoding its header states (integer PCM of 16, 24 or 32 bits, or floats of 32 or 64), so that nothing about the
/// samples is assumed. Fails with why, for a developer, on a file that is not one, has more than one channel or holds
/// another encoding. A data chunk whose size runs past the file (a header written before the length was known) is read
/// to the end of the file.
///
/// Native builds only, as the one provider that asks for it (Mistral) is.
#[cfg(native)]
pub(crate) fn wav_samples(bytes: &[u8]) -> std::result::Result<(u32, Vec<f32>), String> {
    let le16 = |at: &[u8]| u16::from_le_bytes([at[0], at[1]]);
    let le32 = |at: &[u8]| u32::from_le_bytes([at[0], at[1], at[2], at[3]]);
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a WAV file".to_owned());
    }
    // (encoding, channels, rate, bits), from `fmt `.
    let mut format = None;
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = le32(&bytes[at + 4..]) as usize;
        let body = &bytes[at + 8..];
        if id == b"fmt " {
            if size < 16 || body.len() < 16 {
                return Err("a WAV file with a short format chunk".to_owned());
            }
            let mut encoding = le16(body);
            // WAVE_FORMAT_EXTENSIBLE: the encoding is the first two bytes of its sub-format GUID.
            if encoding == 0xFFFE && size >= 40 && body.len() >= 26 {
                encoding = le16(&body[24..]);
            }
            format = Some((
                encoding,
                le16(&body[2..]),
                le32(&body[4..]),
                le16(&body[14..]),
            ));
        } else if id == b"data" {
            let (encoding, channels, rate, bits) =
                format.ok_or("a WAV file with its data before its format")?;
            if channels != 1 {
                return Err(format!("a WAV file of {channels} channels, not one"));
            }
            let data = &body[..size.min(body.len())];
            let samples = match (encoding, bits) {
                (1, 16) => pcm16(data),
                (1, 24) => data
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|s| (i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8) as f32 / 8_388_608.0)
                    .collect(),
                (1, 32) => data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|s| i32::from_le_bytes(*s) as f32 / 2_147_483_648.0)
                    .collect(),
                (3, 32) => data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|s| f32::from_le_bytes(*s))
                    .collect(),
                (3, 64) => data
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|s| f64::from_le_bytes(*s) as f32)
                    .collect(),
                (encoding, bits) => {
                    return Err(format!("a WAV file of encoding {encoding} at {bits} bits"))
                }
            };
            return Ok((rate, samples));
        }
        // Chunks are padded to an even size.
        at = at
            .saturating_add(8)
            .saturating_add(size)
            .saturating_add(size % 2);
    }
    Err("a WAV file with no data".to_owned())
}
