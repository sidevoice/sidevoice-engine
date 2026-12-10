//! The engine's catalogues over a host whose provider side is fake: the local catalogue and each provider listed
//! alike, a provider's status before and after its key, a refresh, and a remote model loaded from its catalogue that
//! transcribes through the same interface as a local one.

#[cfg(native)]
use crate::test_support::ready;
use crate::test_support::{block_on, openai_spec, FakeCatalog, MemoryHost};
use crate::{Cancel, Capability, CatalogSource, Engine, LOCAL_CATALOG};

#[cfg(web)]
use wasm_bindgen_test::wasm_bindgen_test as test;

const OPENAI_SPEC: &str =
    "https://raw.githubusercontent.com/openai/openai-openapi/main/openapi.json";

#[test]
fn the_local_catalogue_comes_first_then_each_provider_and_any_other_id_is_not_found() {
    let engine =
        Engine::new(Box::new(MemoryHost::default()), vec![Box::new(FakeCatalog)]).expect("engine");
    let catalogs = engine.catalogs();
    let ids: Vec<_> = catalogs.iter().map(|catalog| catalog.id()).collect();
    let names: Vec<_> = catalogs.iter().map(|catalog| catalog.name()).collect();
    // Deepgram natively alone: a page cannot list its models.
    if cfg!(native) {
        assert_eq!(ids, [LOCAL_CATALOG, "deepgram", "elevenlabs", "openai"]);
        assert_eq!(
            names,
            [None, Some("Deepgram"), Some("ElevenLabs"), Some("OpenAI")]
        );
    } else {
        assert_eq!(ids, [LOCAL_CATALOG, "elevenlabs", "openai"]);
        assert_eq!(names, [None, Some("ElevenLabs"), Some("OpenAI")]);
    }
    let missing = engine.catalog("nobody").map(drop).map_err(|e| e.code);
    assert_eq!(missing, Err("catalog-not-found"));

    let local = engine.catalog(LOCAL_CATALOG).expect("local");
    let status = block_on(local.status());
    assert_eq!((status.reason, status.stale), (None, false));
    let all = block_on(local.models(None)).expect("models");
    let speakers = block_on(local.models(Some(Capability::Tts))).expect("models");
    // The concrete catalogue hands out the same models with their local specifics.
    let local_models = block_on(engine.local_catalog().models(None)).expect("models");
    let ids = |ids: Vec<&str>| ids.into_iter().map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(
        ids(all.iter().map(|model| model.id()).collect()),
        ids(local_models.iter().map(|model| model.id.as_str()).collect())
    );
    assert!(local_models.iter().all(|model| !model.builds.is_empty()));
    assert!(!speakers.is_empty() && speakers.len() < all.len());
    assert!(speakers
        .iter()
        .all(|model| model.capabilities().contains(&Capability::Tts)));
}

#[test]
fn a_provider_is_a_catalogue_whose_model_transcribes_like_a_local_one() {
    let host = MemoryHost::default();
    let remote = host.remote();
    let engine = Engine::new(Box::new(host), Vec::new()).expect("engine");
    let openai = engine.catalog("openai").expect("openai");

    let status = block_on(openai.status());
    assert_eq!(
        status.reason.map(|reason| reason.code),
        Some("credential-missing")
    );
    assert!(block_on(openai.models(None)).expect("models").is_empty());
    assert!(remote.requests().is_empty(), "no key, no call");
    let missing = block_on(openai.load("gpt-4o-transcribe", &|_| {}, &Cancel::new())).map(drop);
    assert_eq!(missing.map_err(|e| e.code), Err("credential-missing"));

    remote.key("openai", "sk-test");
    remote.answer(OPENAI_SPEC, 200, openai_spec().to_string().as_bytes());
    remote.answer(
        "https://api.openai.com/v1/models",
        200,
        br#"{"data": [{"id": "gpt-4o-transcribe"}]}"#,
    );
    remote.answer(
        "https://api.openai.com/v1/audio/transcriptions",
        200,
        br#"{"text": "hi"}"#,
    );
    let status = block_on(openai.refresh());
    assert_eq!(
        (status.reason, status.stale, status.detail),
        (None, false, None)
    );
    let models = block_on(openai.models(Some(Capability::Stt))).expect("models");
    let ids: Vec<_> = models.iter().map(|model| model.id()).collect();
    assert_eq!(ids, ["gpt-4o-transcribe"]);
    assert!(block_on(openai.models(Some(Capability::Tts)))
        .expect("models")
        .is_empty());

    let model =
        block_on(openai.load("gpt-4o-transcribe", &|_| {}, &Cancel::new())).expect("loaded");
    // The concrete catalogue loads the provider's own type.
    let remote_catalog = engine.remote_catalog("openai").expect("openai");
    let remote_model =
        block_on(remote_catalog.load("gpt-4o-transcribe", &Cancel::new())).expect("loaded");
    assert_eq!(remote_model.provider(), "openai");
    let missing = engine
        .remote_catalog(LOCAL_CATALOG)
        .map(drop)
        .map_err(|e| e.code);
    assert_eq!(
        missing,
        Err("catalog-not-found"),
        "the local catalogue is no provider"
    );
    assert!(model.as_tts().is_none() && model.as_vad().is_none());
    let stt = model.as_stt().expect("speech to text");
    assert_eq!(
        block_on(stt.transcribe(&[0.0; 800], 8_000, Some("en"))).as_deref(),
        Ok("hi")
    );
    let spec_reads = remote
        .requests()
        .iter()
        .filter(|request| request.url == OPENAI_SPEC)
        .count();
    assert_eq!(spec_reads, 1, "the spec read once, with the listing");

    let absent = block_on(openai.load("whisper-1", &|_| {}, &Cancel::new())).map(drop);
    assert_eq!(absent.map_err(|e| e.code), Err("model-not-found"));
}

#[test]
fn a_provider_whose_spec_cannot_be_read_has_no_models_and_says_why() {
    let host = MemoryHost::default();
    let remote = host.remote();
    remote.key("openai", "sk-test");
    remote.answer(OPENAI_SPEC, 503, b"");
    let engine = Engine::new(Box::new(host), Vec::new()).expect("engine");
    let openai = engine.catalog("openai").expect("openai");
    let status = block_on(openai.refresh());
    assert_eq!(
        status.reason.map(|reason| reason.code),
        Some("provider-spec-unreadable")
    );
    assert!(block_on(openai.models(None)).expect("models").is_empty());
}

/// ENG82-02: a remote load cancelled while its listing is out fails with `cancelled`, not with a model.
#[test]
fn a_remote_load_cancelled_while_its_listing_is_read_is_cancelled() {
    let host = MemoryHost::default();
    let remote = host.remote();
    remote.key("openai", "sk-test");
    remote.answer(OPENAI_SPEC, 200, openai_spec().to_string().as_bytes());
    remote.answer(
        "https://api.openai.com/v1/models",
        200,
        br#"{"data": [{"id": "gpt-4o-transcribe"}]}"#,
    );
    let cancel = Cancel::new();
    remote.cancel_during("https://api.openai.com/v1/models", &cancel);
    let engine = Engine::new(Box::new(host), Vec::new()).expect("engine");
    let openai = engine.catalog("openai").expect("openai");
    let loaded = block_on(openai.load("gpt-4o-transcribe", &|_| {}, &cancel)).map(drop);
    assert_eq!(loaded.map_err(|e| e.code), Err("cancelled"));
    let again = block_on(openai.load("gpt-4o-transcribe", &|_| {}, &Cancel::new()));
    assert!(
        again.is_ok(),
        "the listing it read stands for the next load"
    );
}

#[cfg(native)]
const ELEVENLABS_SPEC: &str = "https://api.elevenlabs.io/openapi.json";

/// What an app's first read of a provider gets: no models, from a provider that reads as not reached, while its
/// listing is read in the background; and the listing on a later read.
///
/// Native only: the read runs on the runtime, which the web's single-threaded test harness cannot drive.
#[cfg(native)]
#[test]
fn a_catalogue_read_serves_what_is_kept_and_lists_in_the_background() {
    let host = MemoryHost::default();
    let remote = host.remote();
    remote.key("openai", "sk-test");
    remote.answer(OPENAI_SPEC, 200, openai_spec().to_string().as_bytes());
    remote.answer(
        "https://api.openai.com/v1/models",
        200,
        br#"{"data": [{"id": "gpt-4o-transcribe"}]}"#,
    );
    let engine = Engine::new(Box::new(host), Vec::new()).expect("engine");
    let openai = engine.catalog("openai").expect("openai");

    // The first read answers before anything is read: it is the read that starts it.
    let status = block_on(async { ready(openai.status()) });
    assert_eq!(
        status.reason.map(|reason| reason.code),
        Some("provider-unreachable")
    );

    let mut listed = Vec::new();
    for _ in 0..1_000 {
        listed = block_on(openai.models(None)).expect("models");
        if !listed.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let ids: Vec<_> = listed.iter().map(|model| model.id()).collect();
    assert_eq!(ids, ["gpt-4o-transcribe"], "listed by the read it started");
    let status = block_on(openai.status());
    assert_eq!((status.reason, status.stale), (None, false));
}

/// A provider that never answers: every read of its catalogue returns at once, and it holds up no other provider, not
/// its read, its refresh nor loading its models.
///
/// Native only, as above.
#[cfg(native)]
#[test]
fn a_provider_that_never_answers_holds_up_no_catalogue_read_and_no_other_provider() {
    let host = MemoryHost::default();
    let remote = host.remote();
    remote.key("elevenlabs", "xi-test");
    remote.hang(ELEVENLABS_SPEC);
    remote.key("openai", "sk-test");
    remote.answer(OPENAI_SPEC, 200, openai_spec().to_string().as_bytes());
    remote.answer(
        "https://api.openai.com/v1/models",
        200,
        br#"{"data": [{"id": "gpt-4o-transcribe"}]}"#,
    );
    let engine = Engine::new(Box::new(host), Vec::new()).expect("engine");

    block_on(async {
        // Every catalogue, as an app reads them all: status and models of each, none of which waits.
        for _ in 0..3 {
            for catalog in engine.catalogs() {
                let status = ready(catalog.status());
                let models = ready(catalog.models(None)).expect("models");
                if catalog.id() == "elevenlabs" {
                    assert_eq!(
                        status.reason.map(|reason| reason.code),
                        Some("provider-unreachable")
                    );
                    assert!(models.is_empty());
                }
            }
        }
        // The other provider lists and loads meanwhile (this would never return if it waited for the one that hangs).
        let openai = engine.catalog("openai").expect("openai");
        let status = openai.refresh().await;
        assert_eq!((status.reason, status.stale), (None, false));
        let loaded = ready(openai.load("gpt-4o-transcribe", &|_| {}, &Cancel::new()));
        assert!(loaded.is_ok(), "loaded while the other provider hangs");
    });
}

/// Speed means one thing: the local catalogue declares each text-to-speech family's speeds with their source, a bound
/// only where the source states one (Piper's publishes none), and a model with no `speed` takes none.
#[test]
fn local_models_carry_their_familys_speeds_and_a_model_without_takes_none() {
    let engine = Engine::new(
        Box::new(MemoryHost::default()),
        vec![Box::new(crate::BundledCatalog)],
    )
    .expect("engine");
    let local = engine.local_catalog();
    let models = block_on(crate::Catalog::models(&local, None)).expect("models");
    let speed = |id: &str| {
        let model = models.iter().find(|model| model.id() == id).expect(id);
        model.speed().map(|speed| (speed.min, speed.max))
    };
    assert_eq!(speed("kokoro-82m-v1.0"), Some((0.5, 2.0)));
    assert_eq!(speed("supertonic-3"), Some((0.9, 1.5)));
    assert_eq!(
        speed("piper-en_US-ljspeech-medium"),
        Some((0.5, 2.0)),
        "our choice"
    );
    // Where each range comes from stays in the catalogue: Piper's is ours, and says so.
    let piper = crate::BundledCatalog.load().expect("bundled");
    let piper = piper
        .families
        .iter()
        .find(|family| family.id == "piper")
        .expect("piper");
    let decided = piper
        .speed
        .as_ref()
        .and_then(|speed| speed.decided_by.as_deref());
    assert!(
        decided.is_some_and(|by| by.starts_with("sidevoice")),
        "{decided:?}"
    );
    assert_eq!(speed("whisper-tiny"), None, "speech to text takes no speed");
    let kokoro = models
        .iter()
        .find(|model| model.id() == "kokoro-82m-v1.0")
        .expect("kokoro");
    assert!(kokoro.capabilities().contains(&Capability::Tts));
    let local_models = block_on(local.models(None)).expect("models");
    let kokoro = local_models
        .iter()
        .find(|model| model.id == "kokoro-82m-v1.0")
        .expect("kokoro");
    assert_eq!(
        kokoro.family, "kokoro",
        "its local specifics, from the local catalogue"
    );
}
