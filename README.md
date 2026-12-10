<!-- Header: .github/assets/readme-header*.svg, from the Sidevoice brand's banner. Badges: shieldcn
     (https://shieldcn.dev), each a light/dark pair so the row follows the reader's GitHub theme. -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/readme-header-on-dark.svg" />
  <img alt="Sidevoice — Give your coding agent a voice. Keep the conversation." src=".github/assets/readme-header.svg" width="750" />
</picture>

<p>
  <a href="https://github.com/sidevoice/sidevoice-engine/actions/workflows/release.yml"><picture><source media="(prefers-color-scheme: dark)" srcset="https://shieldcn.dev/github/ci/sidevoice/sidevoice-engine.svg?variant=secondary&size=sm&workflow=release.yml&branch=main&mode=dark" /><img alt="release status" src="https://shieldcn.dev/github/ci/sidevoice/sidevoice-engine.svg?variant=secondary&size=sm&workflow=release.yml&branch=main&mode=light" /></picture></a>
  <a href="LICENSE"><picture><source media="(prefers-color-scheme: dark)" srcset="https://shieldcn.dev/github/license/sidevoice/sidevoice-engine.svg?variant=secondary&size=sm&mode=dark" /><img alt="licence" src="https://shieldcn.dev/github/license/sidevoice/sidevoice-engine.svg?variant=secondary&size=sm&mode=light" /></picture></a>
  <picture><source media="(prefers-color-scheme: dark)" srcset="https://shieldcn.dev/badge/status-skeleton.svg?variant=secondary&size=sm&mode=dark" /><img alt="status: skeleton" src="https://shieldcn.dev/badge/status-skeleton.svg?variant=secondary&size=sm&mode=light" /></picture>
</p>

# sidevoice-engine

Reading your coding agent's plans, diffs and summaries all day is tiring. **Sidevoice** turns the conversation you
already have with your agent into a voice call. The agent keeps its context and keeps writing as usual; it also
speaks its replies, and you answer by voice and can interrupt it — from the sofa or on a walk, not only at your desk.

**sidevoice-engine** is what runs voice models for Sidevoice: on the device itself, or on a provider's servers. Two
siblings give it models: a catalogue of local ones, of which it works out which build fits on this machine and takes
it from absent to ready (installing, loading, and saying why when it cannot), and the remote providers (OpenAI,
ElevenLabs, Deepgram), which say live which of their models the app's key may use. Either kind is used through the same
capability interfaces; the app supplies the keys, the engine never stores one.

## How it fits

| Piece | Role |
|---|---|
| **sidevoice-engine** (this repository) | Models, local and remote: the catalogue, which build fits here and its lifecycle; the providers' live listings. |
| [sidevoice-core](https://github.com/sidevoice/sidevoice-core) | The conversations, next to the agents. The voice pipeline is leaving it for sidevoice-voice, built on this engine (sidevoice-core#89). |
| [sidevoice-connector](https://github.com/sidevoice/sidevoice-connector) | What you install on the machine where your agents run. It gives them their voice tools and runs the core. |
| [sidevoice-desktop](https://github.com/sidevoice/sidevoice-desktop) | The app you call from. |
| [sidevoice-web](https://github.com/sidevoice/sidevoice-web) | The call interface the app bundles; it can also be served as a static site. |

One Rust repository, one version. Native consumers (the desktop app, later the core as a provider for its own
machine) depend on the crate at a release's git tag and compile it themselves. The web gets a WebAssembly build,
staged on npm as `@sidevoice/engine` for every release, on npm once the operator approves it; every push to `main` also publishes a `nightly`
pre-release on GitHub, never on npm ([`RELEASING.md`](RELEASING.md)). To try a pull request's engine before it
merges, its CI keeps the npm package it built for 7 days, as the Actions artifact `engine-npm-<head sha>`
([`RELEASING.md`](RELEASING.md#a-pull-requests-package)).

The platform is injected: a `Host` gives the engine the machine's capabilities, its storage, a way to fetch files,
its HTTP for API calls, the keys of remote providers, and the time (`Host::now_ms`, the platform's clock by default). The engine ships the host of each kind of build, chosen like the backends at compile time: `NativeHost` in
every native build, and in the web build the page's, built by `WebEngine.create(host)` from what the page reports,
with the engine's own storage (OPFS, the browser's private file system), downloads and API calls (`fetch`). The
`Host` interface stays open, so tests and other platforms bring their own. The backends that run models are internal
to the engine and optional: which exist in a build is decided when it is compiled, whether they work on this machine
when it runs. Models are downloaded when they are needed, never bundled. Engine libraries are meant to be too; for
now, two backends are the exception: native builds link sherpa-onnx statically, through the official crate, and
whisper.cpp, through `whisper-rs` (sidevoice-engine#33 is loading them on demand).

## What a host must report

`Host::capabilities()` (`Capabilities`, in `src/host/capabilities.rs`) is what the host can see without trying
anything, gathered once when the host is built:

| Field | What to report | When it cannot tell |
|---|---|---|
| `runs` | `Native` in a process, `Page` in the wasm32 build | always known |
| `os`, `arch` | `std::env::consts::OS` and `ARCH` values. A page with nothing better: `"web"` and `"wasm32"` | always given |
| `accelerators` | what is present: `Cpu` natively, `Wasm` in a page, `Metal` and `CoreMl` on Apple, `Cuda` with an NVIDIA GPU, `Vulkan` with a GPU ggml's Vulkan backend lists (Windows and Linux on x86_64), `WebGpu` when the page exposes `navigator.gpu`. Order does not matter | leave it out |
| `memory_mb` | memory available to models, in MiB (2^20 bytes; every `_mb` in the engine) | `None` |
| `cores` | CPU cores | `None` |
| `accelerator_memory` | an explicit map accelerator to MiB, for the GPUs and neural engines the host lists; one left out has no memory, so no model runs on it (`Capabilities::memory_for`; a CPU always takes `memory_mb`). Natively: Metal's `recommendedMaxWorkingSetSize` and Core ML's share of the machine's memory on macOS and iOS, the own memory of the first Vulkan GPU on Windows and Linux (none for an integrated one), none elsewhere yet; in a page, WebGPU takes `memoryMb` | leave it out (no GPU or neural engine runs) |
| `gpu_stops_in_background` | whether the system stops serving the GPU to the app in the background: `true` on iOS (the native host's platform says so), `false` elsewhere and in a page | `false` |

- **The host reports, the backend confirms.** Whether a backend can actually use an accelerator (a CUDA driver, a
  granted WebGPU adapter, a Core ML model that loads) is found out by the backend's probe, never by the host. The
  probe can only narrow what the host reported: an accelerator the host left out is absent.
- **Memory is one observation, in MiB.** In a native build, `MemoryObservation::now()` gives `total_mb` (physical memory, or
  its cgroup's limit if lower: what `memory_mb` above is, read once, except on iOS, where it is `process_mb`, the app's
  own budget when the host is built), `process_mb` (that budget, where the OS keeps one) and `available_mb` (what this process may still
  allocate: the process's own budget on iOS, `os_proc_available_memory()`; the system's figure elsewhere, the kernel's
  memory-pressure estimate on macOS; `/proc/meminfo`'s `MemAvailable` on Android). It changes from call to call; `Some(0)`
  is an answer, `None` a gap.
- **Unknown passes.** A requirement on memory or cores the host cannot tell is met: the engine does not reject a build
  on a guess; loading is what finds out. A host that is unsure of a number says `None` rather than guessing low.
- **The accelerator list is fixed.** `Accelerator` is an enum of the engine (adding one is a change here, since it
  needs backend code anyway), marked `#[non_exhaustive]`.
- **Each accelerator has a class**, the kind of hardware it is: `Accelerator::class()` gives an `AcceleratorClass`,
  `Gpu` (`metal`, `cuda`, `vulkan`, `webgpu`), `NeuralEngine` (`coreml`) or `Cpu` (`cpu`, `wasm`), whose stable ids are `gpu`,
  `neural-engine` and `cpu` (`AcceleratorClass::id`). The mapping lives there alone, matched exhaustively, so a new
  accelerator does not compile without its class; an app shows the class the engine gives and never derives it.
- **A JavaScript host** resolves `capabilities()` to `{ os, arch, accelerators: string[], memoryMb?, cores? }`, the
  accelerators by their stable ids: `cpu`, `cuda`, `coreml`, `metal`, `vulkan`, `webgpu`, `wasm`. It is checked strictly: a
  missing or malformed field, an unknown id, or a `memoryMb` or `cores` that is not a positive whole number fails with
  `host-capabilities-<field>`. Leaving `memoryMb` or `cores` out (or `null`) is how a page says it cannot tell.

A build is offered on the first accelerator in its backend's order of preference that the host reports, the probe
confirms, the build allows and whose memory takes it (`Capabilities::memory_for`: an accelerator with no memory listed takes nothing, and a build too large for Metal's working
set runs on the CPU when the machine's memory takes it; when none does, it does not run here, `memory`): which accelerators a build runs on is its backend's to know, unless the build cannot
take some of them, which it says as a hard constraint (`"requires": {"accelerators": ["cpu"]}`).

The builds of a model that run here are ranked by the class of the accelerator each would run on (sidevoice-engine#4):
a GPU first, then a neural engine, then a CPU, the order of `AcceleratorClass`. Within a class
they keep catalogue order, the documented fallback until measured speed and quality rank them (sidevoice-engine#16).
The recommended build is the first of them that keeps working in the background (not one on a GPU where the system
stops serving it to an app in the background: iOS), needs nothing unchecked (WebGPU features, which no host reports)
and fits the memory budget on its own (60 % of the host's memory); failing that, the first of them that keeps working
and needs nothing unchecked; failing that, the first. So on Apple silicon whisper.cpp on Metal is
recommended for every Whisper model, ahead of sherpa-onnx on the CPU; on an iPhone sherpa-onnx is, since Metal stops in
the background; on Linux and Windows, where whisper.cpp runs on the CPU too, catalogue order keeps sherpa-onnx.

### The models the engine recommends

`LocalCatalog::recommend(&Languages { stt, tts })` (`localCatalog().recommend(sttLanguage?, ttsLanguage?)` on the web)
says which model to start with for speech to text and for text to speech, each with its build, and each capability's
list as it stands here (sidevoice-engine#124, sidevoice-core#33). The app passes the person's language for each (what
transcription hears: the one set for it, else the system's; what the voice says: the system's); the engine picks none.
It is a pure function of what the local catalogue lists here (`src/recommender.rs`, table-tested over example devices
in `src/recommender/tests.rs`):

- **The lists are data.** `catalog/recommended.json` names, best first, the models to recommend for each capability,
  hand-written with the evidence they rest on (`basis`); an entry may ask for its build to run on a class of hardware
  (`"on": "gpu"`: Whisper large-v3 turbo is comfortable on a GPU only). Measuring each kind of machine
  (sidevoice-engine#155) is to re-order the lists, not the code. A model the lists leave out can still be chosen.
- **Hard filters** (never recommended): the model's recommended build must run here (its `available`, the resolver's
  one "runs here" check), keep working in the background, need nothing unchecked (WebGPU features such as
  `shader-f16`: no host reports them), run on the class its entry asks for, and fit the memory budget on its own.
- **Language**: of those, only the models that speak the person's language (one of the model's or its voices'
  languages has the same primary subtag) are recommended. A model that does not is still selectable; when none does,
  nothing is recommended for that capability. A model named twice (two sources' lists) counts at its first place.
- **The pair** is the (speech to text i, text to speech j) closest to the top of both lists whose memory, with the
  end-of-turn model's, fits the budget together: least i + j, the better speech to text on a tie. The models of a call
  are loaded together, so the budget (60 % of the memory the host reports; none when it cannot tell) is the whole
  set's. When no pair fits, the lightest.
- `ranked` is each list as it stands here: a family's first entry in it is that family's best for this device.

## Using a model, and what stays in memory

A native app builds its host on a directory of its own and hands it to the engine. The native engine's futures expect a
**Tokio runtime** (the app's own, as sidevoice-core and the desktop app have): downloads go through `reqwest`, and
archives are unpacked on Tokio's blocking threads.

```rust
let host = NativeHost::new(app_data_dir.join("engine"))?;
let engine = Engine::new(Box::new(host), vec![Box::new(BundledCatalog)])?;
let models = engine.catalog(LOCAL_CATALOG)?.models(None).await?; // every local model, its builds ranked, installed or not
let cancel = Cancel::new(); // `cancel.cancel()` from anywhere stops the install
let whisper = engine.load("whisper-small", None, &|progress: Progress| report(progress), &cancel).await?;
let text = whisper.as_stt().expect("speech to text").transcribe(&samples, 48_000, Some("es")).await?;
let kokoro = engine.load("kokoro-82m-v1.0", None, &|_| {}, &cancel).await?;
let tts = kokoro.as_tts().expect("text to speech");
let voices = tts.voices().await; // Voice { id, languages, gender? }
let audio = tts.speak("Hola", "ef_dora", Some("es"), None).await?; // Audio { samples, sample_rate }
let silero = engine.load("silero-vad", None, &|_| {}, &cancel).await?;
let mut mic = silero.as_vad().expect("voice activity").stream(VadOptions::default()).await?;
let heard = mic.accept(&pcm_at_16_khz).await?; // VadOutput { frames, events: [SpeechStart { at }, SpeechEnd { start, end }] }
let smart_turn = engine.load("smart-turn-v3.2", None, &|_| {}, &cancel).await?;
let p = smart_turn.as_end_of_turn().expect("end of turn").probability(&turn_so_far, 48_000).await?; // P(complete)
```

- **The local catalogue's `models`** (`Engine::local_catalog().models()`, each a `LocalModelInfo`) lists every model of the catalogue with its catalogue data, whether it is installed, when it was last loaded,
  every build ranked (those that run here first; each with its backend, the accelerator it would use and that
  accelerator's class (`ModelBuild::accelerator_class()`; `acceleratorClass` on the web: `"gpu"`, `"neural-engine"`,
  `"cpu"`), its precision, what it downloads, its memory, whether it runs here and why not, whether it is
  installed, and whether it stops working in the background (`stops_in_background`, `stopsInBackground` on the web: it
  runs here on a GPU the system stops serving to an app in the background, iOS, so a build on the CPU is the one that
  keeps working; sidevoice-web#572, until sidevoice-engine#154)) and the build the engine recommends. `Engine::install` and `Engine::uninstall` take a model id and a build id or `None`; uninstalling
  removes that build's folder (with `None`, each of the model's), keeps any file another build's folder links, and
  refuses a build that is loaded (`model-in-use`). When a model was last loaded (`last_used_at`; `lastUsedAt` on the
  web) is in milliseconds since the Unix epoch, by the host's clock (`Host::now_ms`): every load that succeeds notes it
  by model, whatever the build and whether it was already in memory, in one small record in the host's storage (the
  file `last-used` beside the blobs; noting it never fails a load, a malformed record counts as none, and one the
  storage fails to read is kept as it is, that change skipped), so it outlives the app. Changes are serialised within
  one engine; two engines over one storage may each overwrite the other's latest. It is forgotten once no build of
  the model is installed, and is `None` for a model that is not installed. The app can so remove what has not been
  used for a while. Removing one build is what undoes an
  install that finished before its cancel landed. One engine-wide lock keeps uninstalls apart from installs and loads: these hold it shared, so they
  run side by side (a first voice call loads its four models at once), and an uninstall alone, waiting for them; so no
  install or load loses a file it found, its own or one another build shares.
- **`Engine::load`** installs the build if it is not (with `None`: an installed build that runs here, else the
  recommended one) and returns a `LocalModel`: `as_stt()`, `as_tts()`, `as_vad()` and `as_end_of_turn()` hand out
  what it can do, the capability interfaces (`Stt`, `Tts`, `Vad`, `EndOfTurn`) a `RemoteModel` hands out too. Speech to
  text takes audio at any rate (the engine resamples it); text to speech returns `Audio` at the model's own rate. A
  model's voices are `Voice { id, languages, gender? }`, as the catalogue declares them where their source does.
- **Voice activity is a stream.** `Vad::stream(options)` opens a `VadStream` with a state of its own (several can run
  at once): it takes mono samples at the model's rate (`sample_rate()`, 16 kHz for Silero; it is not resampled) in
  pieces of any length, runs the model on each whole window (`window()`, 512 samples) and answers with a `VadFrame`
  per window (where it ends, whether the stream is in speech, and the model's probability where the backend tells it:
  transformers.js does, sherpa-onnx 1.13.8 segments inside its library and does not) and the `VadEvent`s:
  `SpeechStart { at }` when speech is confirmed, `SpeechEnd { start, end }` when it is over, in samples. `VadOptions`
  holds the threshold, `min_silence_ms` and `min_speech_ms` (sherpa-onnx's defaults: 0.5, 500, 250); every backend
  segments by sherpa-onnx's rules, so the events mean the same on each. `finish()` ends the speech in progress and
  starts over; `reset()` forgets it. A stream keeps its model in memory while it lives.
- **End of turn is a probability.** `EndOfTurn::probability(audio, sample_rate)` takes the turn so far (typically at a
  pause the voice activity detector found), keeps the last `seconds()` the model hears (8 for smart-turn) and brings
  them to 16 kHz, and returns the probability, from 0 to 1, that the speaker has finished. The model's input (Whisper's
  log-mel features, as smart-turn's own inference makes them) is made by the engine, the same on every backend.
- **Memory follows the `LocalModel`s.** Loading a build that is already in memory returns it again; calls on one
  model wait for one another; the model is unloaded when the last `LocalModel` of its build is dropped, and a
  backend's library is opened with the first of its models and closed after the last one. The engine keeps only weak
  references: no idle unloading.
- **`NativeHost`** (`src/host/native.rs`) takes one parameter, the data directory, which it creates. It reports `os`
  and `arch` from `std::env::consts`, `cores` from `available_parallelism`, the machine's memory (or its cgroup's
  limit) from `sysinfo`, and its accelerators from the OS (`src/platform/accelerators.rs`, one implementation per OS):
  `Cpu`, plus `Metal` and `CoreMl` on macOS and `Cuda` where an NVIDIA driver lists a device (`/proc/driver/nvidia` on
  Linux, the adapters DXGI lists on Windows). These are candidates, not proof: each backend's `probe` and `load` find out what works. A
  loaded model says which accelerator it was asked to run on and which it is known to run on
  (`LocalModel::accelerator()`, an `AcceleratorUse`; `acceleratorUse` on the web): a model that did not load on a GPU is
  loaded on the CPU and says so, and a GPU is reported as running only when the backend confirmed it. It downloads over HTTPS with `reqwest` and rustls, the HTTP client sidevoice-core and the desktop app
  use, streaming each body as it arrives.
- **The installer does not know what a file is.** A build's files (catalogue) are one list of artifacts, checked as each
  arrives and only stored whole once it matches its SHA-256; `key` is only the name the backend finds it by.
- **Storage is laid out as Hugging Face's hub cache.** Each file is a blob, `blobs/<sha256>`, stored once whichever
  builds or versions use it, so it is never downloaded twice. Each build has its folder, `models/<build id>/`, where
  every file sits under its original name: its path in its Hugging Face repository (`onnx/model_q8.onnx`, as the
  hub's own snapshot folders keep it), a release asset's name, or its path inside its archive. So a backend whose
  engine expects a model directory, or looks at names, extensions and subfolders, finds what it expects; `load`
  gets those paths. Natively a folder's files are hard links to the blobs (no privilege needed, and on one volume,
  since everything is under the data directory); where the file system refuses a link, the file is copied, which
  costs the space twice and works the same. The browser's OPFS has no links: there each folder holds a copy of each
  file, made in `partial/` and moved into `models/` when the folder is committed, and `folders.json` lists which
  blobs each stored folder holds (writing it is what commits a folder, and it says whether a blob is still needed). A
  build is installed when its folder is stored, which happens only once every file is in it; its files stay when its
  model leaves memory. Uninstalling (`Engine::uninstall`) removes the folder, then each of its blobs no other folder
  links (natively, a blob whose link count is back to 1, on Windows too; on the web, a blob no folder in
  `folders.json` lists).
- **Archives.** A file entry may carry an `archive_path`: it is then a member of the archive at its `url` and
  `sha256` (a tar, bzip2-compressed or not, told apart by its bytes), a file or a directory. Several keys may share
  one archive (Kokoro: `kokoro.model` and `kokoro.data_dir`, espeak-ng's data, from one tarball). Each distinct
  archive is downloaded once, checked against its digest, and only then unpacked, once, into a blob tree,
  `blobs/<sha256>-unpacked`, whose members are linked into the build's folder at their paths; the archive itself is
  then removed. Unpacking takes directories and regular files only (no links of any kind), refuses any path that
  leaves the tree, and bounds the total size and the number of entries. The tar format is read by the `tar` crate,
  from storage, on a blocking thread. Archives come only with native-only builds (sherpa-onnx's release assets): the
  web build refuses them before downloading, with `archive-unsupported`.
- **Progress is a callback** (any `Fn(Progress)`): files done of all, and the bytes of the file being downloaded.
  **Cancelling** is a `Cancel` handle; dropping the future stops the install too. Neither leaves a partial file.

## Catalogues: local and remote

Every place models come from is a catalogue, behind one interface (`Engine::catalogs`, `Engine::catalog(id)`):
`"local"`, the local catalogue, and one per remote provider (`"openai"`, `"elevenlabs"`, and natively `"deepgram"`),
which says, live, which of its models the app's key may use. A remote model has no builds, no install and no accelerator.

```rust
for catalog in engine.catalogs() { // "local", "deepgram" (natively), "elevenlabs", "openai"
    let status = catalog.status().await; // CatalogStatus { reason?, stale, detail? }
    let speakers = catalog.models(Some(Capability::Tts)).await?; // Vec<Box<dyn ModelInfo>>: id, voices, speed, ...
}
let elevenlabs = engine.catalog("elevenlabs")?;
elevenlabs.refresh().await; // read again now: the settings' refresh button, or a new key
let scribe = elevenlabs.load("scribe_v2", &|_| {}, &cancel).await?; // Box<dyn Model>
let own = engine.remote_catalog("elevenlabs")?.load("scribe_v2", &cancel).await?; // RemoteModel, as itself
let text = scribe.as_stt().expect("speech to text").transcribe(&pcm, 48_000, Some("es")).await?;
```

- **Interfaces.** `Catalog` is a trait, implemented by `LocalCatalog` and by each provider's `RemoteCatalog`: an id, a
  status, its models (all, or those of one capability), `refresh` and `load`. A listed model is a `ModelInfo` (id,
  capabilities, languages, voices, speed), implemented by `LocalModelInfo` (builds, install state) and
  `RemoteModelInfo`; a loaded one is a `Model` (id, capabilities, `as_stt`, `as_tts`, `as_vad`, `as_end_of_turn`),
  implemented by `LocalModel` and `RemoteModel`. The traits hold only what is common and know none of their types:
  code that needs a type's specifics asks its concrete catalogue (`Engine::local_catalog()`,
  `Engine::remote_catalog(id)`), whose `models` and `load` hand out its own types.
- **Speed means one thing.** A model's `speed` is a `SpeedRange { min, max }`; `None` means only that it takes no
  speed. A remote model's comes from its provider's spec; a local one's from its family in the catalogue: Kokoro's 0.5
  to 2 and Supertonic's 0.9 to 1.5 from their publishers, and Piper's 0.5 to 2 our own choice (it takes a speed, and
  publishes no range), which its catalogue entry says. Where a range comes from stays in the catalogue; apps get the
  range alone. An app that wants one picker merges the catalogues' lists itself.
- **Listed live, kept in memory only.** A provider's status is `None` when its listing is current, else why not, as a
  stable code. Its spec and models are read when there are none (so the first call after the app starts reads every
  provider with a key), when they are a day old (its voices, an hour), and on `refresh`. Nothing is written anywhere.
- **Nobody waits for a provider.** `status` and `models` answer from what is kept, with no call to the provider: what
  is missing or old is read in the background, one read at a time for each provider, and shows on a later call. Until
  a provider's first listing lands it has no models and reads as not reached (`provider-unreachable`, not `stale`: there
  is nothing kept), so an app asks again, as it does after a `refresh`. A read that fails is tried again a minute
  later, not on every call. `refresh` is the call that waits, for its own provider alone, and so does `load` of a model
  of a provider with no listing yet (a model is made from the listing); a provider that does not answer holds up no
  other. Reading in the background needs the Tokio runtime the native engine already expects (the page's event loop on
  the web).
- **No key, no listing.** Without a key (`credential-missing`) nothing is asked. A key the provider refuses
  (`credential-rejected`), or one it does not let list (`listing-not-permitted`: a 403, or ElevenLabs' 401 for a scoped
  key that lacks a permission), leaves the provider with no models: there is no fallback, the key must be allowed to
  list. A provider that could not be asked (`provider-unreachable`, `provider-quota`, `plan-not-allowed`,
  `listing-failed`) keeps its last listing, `stale`. The status's `detail` is what the provider said (its own status
  and message, such as the missing permission), for a developer to read.
- **The listing decides for what it reports; the spec, read at run time, for what it never does, and enriches the
  rest.** Every model ElevenLabs' `/v1/models` says speaks is offered, with its languages; that listing never reports
  speech to text (it lists no Scribe), so ElevenLabs' speech-to-text models are its spec's. OpenAI's lists ids alone,
  so of those the ones its spec names as speech to text or text to speech are. Deepgram's lists each speech-to-text
  model once per language group, with whether it works on a whole recording (`batch`): the public ones its spec
  enumerates are offered once each, with the languages of their batch groups (a language only a multilingual group
  names is asked for as `language=multi`), and its voices are models, those its spec enumerates for `/v1/speak`,
  grouped into one text-to-speech model per architecture (`aura-2`). What the APIs do not say (which models transcribe, where the language goes in a
  request, the speed range, OpenAI's voices) is read from each provider's official OpenAPI spec (OpenAI's
  `openai-openapi` repository at `main`, about 4.8 MB; ElevenLabs' `api.elevenlabs.io/openapi.json`, about 2.3 MB;
  both readable from a page; Deepgram's `developers.deepgram.com/openapi.json`, about 160 kB), through the host, and kept with the listing. A model the spec has no request of its own
  for follows its kind's general request: a parameter is offered only where that request takes it. A spec that cannot
  be read keeps the last facts and says so (`provider-spec-unreadable`); with none yet, the provider has no models.
- **ElevenLabs' voices are the account's** (`/v1/voices`: the defaults, and those cloned, designed or added), never
  the shared library: each with its `name`, its languages (its own language label first, then those ElevenLabs
  verified it in) and its gender where its labels state one.
- **Deepgram's voices are its models** (`aura-2-agustina-es`, from `/v1/models`): each on the text-to-speech model of
  its architecture, with its `name`, its languages and its gender where its tags say feminine or masculine; speech is
  asked with the voice as the model. Deepgram is **native only**: its `/v1/models` refuses a page's preflight and
  answers without CORS headers, so a page cannot list it (its spec, `/v1/listen` and `/v1/speak` do allow a page),
  and the web build does not register the provider at all.
- **Keys are the app's.** The engine asks the host for a provider's key each time it needs one (`Host::credentials`,
  the `Credentials` trait) and keeps it only for that call. A native app passes where its keys are:
  `NativeHost::new(dir)?.with_credentials(keychain)`, any `Credentials` (the OS keychain on desktop); without, the host
  has none. A page's host may have `credential(provider)`, returning (or resolving to) the key, or `null`, from the
  browser's storage.
- **Calls go through the host's HTTP** (`Host::http`, the `HttpClient` trait): `reqwest` natively, `fetch` on the web.
  Loading a remote model makes no call. Speech comes back as 16-bit PCM at 24 kHz; a turn is sent as a 16-bit WAV at
  16 kHz (to Deepgram as the request's body, with the model and the language in the query). Streaming is not used (sidevoice-engine#35).
- **What a call fails with** has its codes: `credential-missing`, `credential-rejected` (a key the provider does not
  know), `provider-quota` (an account or key out of credit: a 402, or the provider saying `quota_exceeded`, or
  OpenAI `insufficient_quota`, which it answers with a 429),
  `permission-missing` (a scoped key without the permission the call needs), `plan-not-allowed` (the plan does not
  allow the voice or the model, or has the free tier blocked), `rate-limited` (429), the shared
  `transcription-failed`, `speech-failed`, `unknown-voice`, and the host's `request-failed` (no answer) and
  `credentials-failed` (the keys could not be read). What the provider says of a refusal (ElevenLabs' `detail.status`
  or `detail.code`, OpenAI's `error.code`, Deepgram's `err_code` or `category`) decides among them before the HTTP status does: ElevenLabs answers a spent
  quota, a missing permission and a blocked free tier with a 401, which is not a key it rejects. An error the provider
  caused also carries what it said, its own code and message (`Error::detail`; `detail` on the npm package's errors),
  for the app to show as it is (a toast).
- **The provider decides what it takes.** Every voice OpenAI's spec lists is offered on each of its text-to-speech
  models; a voice the provider refuses for a model fails with `speech-failed` and the provider's own words.
- **Real calls in CI** are `remote-live.yml`, by hand and before each release, never on a pull request: per provider,
  that its spec is still read, the listing, one short speech, one short transcription (the voice loop's LibriSpeech
  clip, within its word error rate, with the language sent) and an invalid key. A provider whose key secret is absent
  is skipped.

## Status

The catalogue, the installer, the lifecycle and the native host work, and so do four backends:

| Backend | Runs | On | Linked through |
|---|---|---|---|
| `sherpa-onnx` | speech to text with Whisper and NeMo transducers; text to speech with Kokoro, Piper and Supertonic; voice activity with Silero | the CPU, natively | the official `sherpa-onnx` crate (static ONNX Runtime) |
| `whisper-cpp` | speech to text with Whisper's ggml builds | Metal on Apple silicon and iOS, Vulkan on Windows and Linux on x86_64 (NVIDIA, AMD and Intel GPUs, the CPU when there is no Vulkan device), the CPU elsewhere, natively; not on Android | `whisper-rs` (whisper.cpp and ggml, built from source) |
| `onnxruntime` | end of turn with smart-turn v3 | the CPU, natively | `ort` (safe API, no runtime of its own) over the ONNX Runtime sherpa-onnx already links (on iOS, the shared `onnxruntime.framework` it loads) |
| `transformers-js` | speech to text with Whisper; text to speech with Kokoro (Spanish included, through eSpeak NG) and Supertonic 2; voice activity with Silero (its ONNX Runtime Web, run window by window); end of turn with smart-turn | WebGPU or WebAssembly, in the browser | the npm package's `@huggingface/transformers`, imported when a model loads |

And three remote providers, through the host's HTTP with the app's key: OpenAI (speech to text and text to speech,
`/v1/audio/transcriptions` and `/v1/audio/speech`) and ElevenLabs (Scribe, and text to speech with the account's
voices, `/v1/speech-to-text` and `/v1/text-to-speech`), natively and in the browser; and Deepgram (Nova speech to text
and Aura text to speech, `/v1/listen` and `/v1/speak`), natively only: a page cannot list its models, so the web build
does not have it.

In the browser the page's host stores files in OPFS and downloads them with `fetch`. MLX is a stub: its builds are listed
as not running here (`not-implemented`), so none is recommended or downloaded.

## Layout

```
src/            the crate sidevoice-engine, one package per concept (`x.rs` is the package, `x/` its parts):
  lib.rs          the front door: declares the packages, exports the public API
  host.rs         Host: the platform contract; host/: capabilities (what a host reports, and
                  capabilities/accelerator.rs), storage (Storage, StorageWriter, FolderWriter: blobs and build folders),
                  fetcher (Fetcher, Download), http (HttpClient: API calls), credentials (Credentials: the keys of
                  remote providers), native (NativeHost, native builds only: native/directory.rs, its storage, and
                  native/http.rs, its downloads and API calls)
  platform.rs     the only place that touches the OS, native builds only: platform/accelerators (what accelerators
                  the OS shows) and platform/links (hard-link counts), each with its implementation per OS
  catalog.rs      CatalogSource, the merged catalogue and its check; catalog/: family, model (with model/build.rs
                  and model/capability.rs), bundled (the families compiled in)
  backend.rs      Backend and BackendSpec: the contract every backend implements, the ids a catalogue may name
                  (KNOWN) and BackendInfo (what Engine::backends lists); backend/: requirement, registry, library
                  (what open returns, which loads models), loaded_model (what load returns: SttModel, TtsModel,
                  VadModel and its streams), segmenter (speech from per-window probabilities, by sherpa-onnx's
                  rules), smart_turn (smart-turn's input, Whisper's log-mel features), implementations/ (one file
                  per backend)
  provider.rs     the remote providers, one catalogue each: Adapter (what each provider implements), RemoteModelInfo (a
                  model as listed); provider/: api (the provider's API through the host, forms, PCM, its spec), facts
                  (what its spec says, and the readers of a spec), listing (spec facts and listing in memory, their
                  ages), registry, remote_model (RemoteModel), openai, elevenlabs, deepgram (each with its spec's
                  derivation)
  capability.rs   the capability interfaces every catalogue's models hand out: Stt, Tts, and the model in memory behind them;
                  capability/: vad (Vad, VadStream and their values), end_of_turn (EndOfTurn), audio (Audio,
                  resampling)
  resolver.rs     the funnel, every build of a model ranked; resolver/rejection.rs, why one does not run (Rejection, Reason)
  install.rs      the installer (Artifact), which runs its steps; install/: plan (what is wanted, checked first),
                  download (one file fetched, verified and committed), archive (unpacking), progress (Progress,
                  ProgressSink), cancel (Cancel), digest (SHA-256)
  engine.rs       Engine: catalogs, install, uninstall, load; engine/: catalog (Catalog, CatalogStatus, LocalCatalog,
                  RemoteCatalog), model (ModelInfo, Model), local_info (LocalModelInfo, ModelBuild: a local model as
                  listed), local (LocalModel), providers (a
                  provider's listing and remote models, behind its catalogue), memory (weak references: one library per
                  backend, one model per build), last_used (when each local model was last loaded, a record in the
                  host's storage), error (ConfigError)
  web.rs          the bridge to JavaScript, only in the wasm32 build (the npm package): WebEngine, Catalog, LocalModel, RemoteModel, Stt,
                  Tts, Vad, VadStream, EndOfTurn; web/values.rs, the engine's values as JavaScript objects; web/opfs.rs, the browser's private
                  file system; web/host.rs, the JavaScript host (JsHost) as the engine sees it; web/host/:
                  capabilities (reading what it reports), storage (WebStorage, in OPFS), fetcher (WebFetcher, `fetch`, for
                  downloads and API calls)
  maybe_send.rs   Send/Sync in native builds only
catalog/        families/<family>.json, the bundled catalogue; pins written by `cargo xtask pin-catalog`
tests/          the voice loop (voice_loop.rs) and the remote providers' real calls (remote_live.rs), both ignored
                unless CI asks
build.rs        the two cfg aliases: web, native
npm/            the npm package's package.json and README, filled in by `cargo xtask npm`
xtask/          build tooling (`cargo xtask`), a package of its own
```

## Build and test

You need Rust 1.98.1 (the version `.github/actions/setup` installs), and a C compiler for the native build (rustls'
crypto, `ring`). A native build links two backends' engines statically; there is no build without them. A third, `onnxruntime`,
links none: it runs on the ONNX Runtime inside sherpa-onnx's libraries, through `ort` built with no runtime of its own.

- **whisper.cpp** is compiled, with ggml, from the sources `whisper-rs-sys` bundles, so the build needs CMake, a C++
  compiler and libclang (for `bindgen`, which writes the bindings). whisper.cpp tunes ggml for the building machine's
  CPU unless `GGML_NATIVE=OFF` is set in the build's environment, which an app that ships its binary to other machines
  should set. This repository sets it in `.cargo/config.toml` for local builds and CI.
- **sherpa-onnx** comes as prebuilt static libraries, which need the C++ standard library the platform's C++ toolchain
  provides (libstdc++ on Linux). On Linux x86_64 they use libstdc++'s old string ABI, so whisper.cpp must be compiled
  with it too, or the two copies of `std::regex`'s internals the linker merges disagree and ONNX Runtime aborts
  (`free(): invalid pointer`): this repository's `.cargo/config.toml` sets
  `CXXFLAGS_x86_64_unknown_linux_gnu = "-D_GLIBCXX_USE_CXX11_ABI=0"`, and an app that links both backends there needs
  the same in its own. On Windows they use the static C runtime (`/MT`), so everything links it too: this repository's
  `.cargo/config.toml` sets `-C target-feature=+crt-static` for the MSVC targets, and an app needs the same, plus
  `CMAKE_POLICY_DEFAULT_CMP0091=NEW` and `CMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded` in the build's environment, for
  whisper.cpp's CMake. All three are set in this repository's `.cargo/config.toml`. Consumers (including core and
  desktop) do not inherit dependency Cargo configuration: set `GGML_NATIVE="OFF"`,
  `CMAKE_POLICY_DEFAULT_CMP0091="NEW"` and `CMAKE_MSVC_RUNTIME_LIBRARY="MultiThreaded"` in their own `[env]`, and
  `rustflags = ["-C", "target-feature=+crt-static"]` under each supported MSVC target table.
- **Vulkan** (Windows and Linux on x86_64): whisper.cpp is built with ggml's Vulkan backend (whisper-rs's `vulkan` feature, set in Cargo.toml for these targets; Linux on aarch64 builds none, so it compiles no shaders). The build needs the Vulkan headers and `glslc`, the shader compiler, which compiles ggml's compute shaders to SPIR-V into the binary: on Linux `libvulkan-dev` and `glslc` (Ubuntu 24.04 packages them), on Windows the LunarG Vulkan SDK with `VULKAN_SDK` set. Nothing is shipped but the binary, and the binary does not need the loader to start: ggml takes three symbols from it (`vkGetInstanceProcAddr` and two core commands it calls by name), and `platform::vulkan` defines them, opening the loader (`libvulkan.so.1`; `vulkan-1.dll` from System32 only) the first time it is called. An app links nothing and adds no link argument, and no package has to declare `libvulkan1`. Without a loader ggml's backend registration (the first device query, any whisper.cpp load, on the CPU too) fails inside ggml's own `try` and registers no Vulkan device, so whisper.cpp runs on the CPU. CI checks that the Linux test binary has no `libvulkan` in its `NEEDED` entries. The ONNX models stay on the CPU. The accelerator list and the GPU's memory both come from ggml's device list (`platform::vulkan`): `Vulkan` is a candidate only when ggml lists a GPU (discrete or integrated; a software rasterizer or a DXGI adapter with no Vulkan driver is not one), the memory is that of the first such GPU, the one whisper.cpp takes, and an integrated GPU has none (it shares the system's memory, so its model stays on the CPU). When whisper.cpp runs on the CPU although Vulkan was asked for, the model's `AcceleratorUse.actual` says `cpu`. On Windows, ggml's shader generator is built by a nested CMake project that needs two things of the build's environment: `CMAKE_GENERATOR=Ninja` (the Visual Studio generator, CMake's default there, runs the nested project's configure and install steps at once, and MSBuild's file tracker fails on its files), and a short target directory, under about 40 characters (`CARGO_TARGET_DIR=D:\t`: CMake's compiler check there runs `cl.exe` on a path about 220 characters below it, which fails past 260 with `C1083`; a CI runner's `D:\a\<repo>\<repo>\target` is too long). This repository's setup action sets both; an app's own CI must too.
- **On Windows, the executable must declare UTF-8 as its ANSI code page.** espeak-ng (Kokoro and Piper, through sherpa-onnx)
  takes its data directory as a narrow `char *`, which Windows reads in the ANSI code page: under a model directory with
  non-ASCII characters (a profile named `C:\Users\Iñaki`) it cannot open its data and aborts the whole process. The
  engine fails such a load with `model-load-failed` when the code page is not UTF-8 and the path is not ASCII, but it
  can only work when the app's manifest has `<activeCodePage>UTF-8</activeCodePage>` (Windows 10 1903 and later;
  `tests/windows-utf8.manifest` is an example, which `build.rs` links into this repository's tests when CI sets `SIDEVOICE_TEST_MANIFEST`).

Where sherpa-onnx's libraries come from: `cargo xtask sherpa-libs` downloads the archive the `sherpa-onnx-sys` build
script would fetch for this machine (about 21 MB on Linux and macOS), checks it against the digest pinned in
`xtask/sherpa-onnx-libs.json`, unpacks its `lib/` into `~/.cache/sidevoice-engine/sherpa-onnx/` (or the directory
given) and prints that directory; `SHERPA_ONNX_LIB_DIR` makes the build link it and download nothing. CI does exactly
this (`.github/actions/setup`), so the build cache never holds the libraries. Without `SHERPA_ONNX_LIB_DIR`, the build
script downloads them itself, unchecked, into `target/sherpa-onnx-prebuilt/`.

The same command keeps the sherpa-onnx config fields a build's files may fill
(`src/backend/implementations/sherpa_onnx/config/fields.rs`): generated from the source of the crate version
Cargo.lock pins, every field that takes a file, by its path (`whisper.encoder`, `kokoro.data_dir`). Never edited by
hand; after bumping the crate, `--pin` writes it again, and `--check` fails until it is.

```sh
export SHERPA_ONNX_LIB_DIR="$(cargo xtask sherpa-libs)"
cargo xtask sherpa-libs --pin     # after changing the crate's version: the archives' digests (GitHub's) and the config fields
cargo xtask sherpa-libs --check   # what link-size.yml runs when the dependencies, the pins or the fields change
```

### Android

The engine builds for `aarch64-linux-android`, `armv7-linux-androideabi` (32-bit phones, `armeabi-v7a`) and `x86_64-linux-android` (the emulator), with the backends a phone can
run: `sherpa-onnx` (Silero voice activity, and the models sherpa-onnx runs) and `onnxruntime` (smart-turn), plus the
remote providers. `whisper-cpp` is not in an Android build: its dependency is in Cargo.toml's table for the builds that
are not Android's, and a catalogue build that needs it is rejected as `backend-not-in-this-build`. You need the Android
NDK (r28 or later, whose libraries are 16 KB page aligned; `ANDROID_NDK_HOME`), the three Rust targets and
[cargo-ndk](https://github.com/bbqsrc/cargo-ndk).

```sh
cargo xtask android-build [DIR]   # cargo ndk build --release for every ABI, minSdk 26; the libraries to package, in DIR/<abi>/
cargo xtask mobile-libs android [DIR]   # only the libraries, same files and layout, without building the engine
```

- **The libraries a shell packages.** sherpa-onnx is shared on Android: the `static` feature resolves to the shared
  libraries, and `sherpa-onnx-sys`'s build script links `libsherpa-onnx-c-api.so` and `libonnxruntime.so` (the one that
  also resolves `OrtGetApiBase` for the `onnxruntime` backend). `android-build` takes them from the archive
  `xtask/sherpa-onnx-libs.json` pins (checked against its digest, then handed to the build script through
  `SHERPA_ONNX_ARCHIVE_DIR`), and leaves them in `DIR/<abi>/` (default `target/android/<abi>/`), `arm64-v8a`, `armeabi-v7a` and
  `x86_64`: they go to the app's `jniLibs/<abi>/`, beside the app's own library. They need no `libc++_shared.so`. (The
  build script also tries to copy them into a Tauri project's `gen/android/app/src/main/jniLibs` when it finds one.)
  `SHERPA_ONNX_LIB_DIR`, the desktop's libraries, must not be set for this build; the command removes it.
- **TLS needs the app's help.** `reqwest` verifies certificates with the system's verifier
  (`rustls-platform-verifier`), which calls into the JVM. Before the engine's first HTTPS call, the app must
  - add the verifier's Kotlin component to its Gradle build (a `maven` repository pointing at the
    `rustls-platform-verifier-android` crate that `cargo metadata --filter-platform aarch64-linux-android` finds, and
    `implementation "rustls:rustls-platform-verifier:latest.release"`: the crate's README, "Android"), and
  - call `rustls_platform_verifier::android::init_with_env(env, context)` once, from the JNI entry point that has the
    `Activity`'s `Context` (or `init_hosted`), before any request. The engine does not do it: it has no `JNIEnv`.

  Without either, the first request fails. The remote providers and the model downloads both go through it.
- **`ndk_context`.** The engine itself needs none; `cpal` (the call's audio, `sidevoice-voice`) does, and Tauri 2.11 and
  later initialises it.
- **Limits.** The CPU is the only accelerator the Android host reports (NNAPI is deprecated since Android 15); the
  engine's runtime on a device is not covered by CI, which builds and links only.

### iOS

The engine builds for `aarch64-apple-ios` (devices) and `aarch64-apple-ios-sim` (the simulator on Apple silicon), on a
Mac with Xcode, with the backends an iPhone can run: `whisper-cpp` (Whisper's ggml builds on Metal, the iPhone's GPU),
`sherpa-onnx` (Silero voice activity, and the models sherpa-onnx runs, on the CPU), `onnxruntime` (smart-turn, the end
of turn: `ort` resolves `OrtGetApiBase` from the same shared ONNX Runtime framework sherpa-onnx loads, so there is one
runtime, as on every other system) and the remote providers. The host reports `Metal` and `CoreMl` besides the CPU, as
on macOS; only whisper.cpp uses one (Metal), so a Whisper model's ggml build is ranked first and sherpa-onnx's int8
build stays its CPU fallback, as on a Mac.

```sh
cargo xtask ios-build [DIR]   # cargo build --release for both targets; the xcframeworks to embed, in DIR (default target/ios)
cargo xtask mobile-libs ios [DIR]   # only the xcframeworks, same files and layout, without building the engine
```

A shell whose CI only needs the libraries (to package them, not to build the engine) runs `mobile-libs`: it downloads,
checks the digests and unpacks exactly what the matching build command leaves in `DIR`, and builds nothing (it needs no
NDK, cargo-ndk, Xcode or macOS).

- **The frameworks an app embeds and signs.** Two shared xcframeworks, each with a device slice (`ios-arm64`) and a
  simulator one (`ios-arm64_x86_64-simulator`): `sherpa-onnx.xcframework` (`SherpaOnnxC.framework`, sherpa-onnx's library)
  and `onnxruntime.xcframework` (`onnxruntime.framework`, the ONNX Runtime 1.28.2 that library loads as
  `@rpath/onnxruntime.framework`). Both go in the app's `Frameworks`, signed with the app, with `@executable_path/Frameworks`
  on the rpath; the engine itself is linked into the app's own library. `ios-build` takes them from the archives
  `xtask/sherpa-onnx-libs.json` pins (`ios` and `ios-onnxruntime`, checked against their digests), unpacks them into
  `DIR`, builds the engine for each target against that target's slices and leaves both xcframeworks in `DIR`.
  sherpa-onnx's library is passed through `SHERPA_ONNX_LIB_DIR` (a directory with the slice's binary as
  `libsherpa-onnx-c-api.dylib`, the name the build script links), and the ONNX Runtime through
  `ONNXRUNTIME_FRAMEWORK_DIR` (a directory with `onnxruntime.framework/onnxruntime` of the slice, which `build.rs` links
  on iOS: `ort-sys` links none). An app building the engine sets both for each target. Without them, `sherpa-onnx-sys`
  1.13.8 downloads its own copy unchecked (the variant with the runtime inside, which exports no `OrtGetApiBase`) and
  loses one slice's libraries when it builds the other (fixed in sherpa-onnx 2.0, which the engine does not use yet).
- **whisper.cpp** is compiled for each target from the sources `whisper-rs-sys` bundles, with ggml's Metal backend and
  its shaders embedded in the library (`GGML_METAL_EMBED_LIBRARY`): nothing more to embed, and the app links Metal,
  MetalKit, Foundation and Accelerate, which the build script names. It needs CMake and libclang on the Mac, as on
  macOS. `GGML_NATIVE` is off by itself when cross-compiling; an app sets `GGML_NATIVE="OFF"` anyway ("Build and
  test"). The build sets `IPHONEOS_DEPLOYMENT_TARGET` to the app's oldest iOS, 13 or later (whisper.cpp uses
  `std::filesystem`), so that the C the build scripts compile and the Rust are built for the same iOS: without it they
  disagree and the link fails (`___chkstk_darwin`), and availability checks are compiled for the SDK's version.
  `ios-build` uses 15.0.
- **Limits.** CI builds and links for both targets; running on a device or the simulator is the app's gate. The
  simulator's GPU may not run ggml's Metal kernels; whisper.cpp then says so in its log and runs on the CPU.

The native tests build and check this platform's backends; the one that downloads a real file through `NativeHost` is
ignored unless asked for, and CI asks:

```sh
cargo test --locked
cargo test --locked -- --include-ignored --skip sherpa_onnx::inference_tests --skip the_voice_loop   # with the network, as CI
```

The sherpa-onnx backend's tests that run real models download them first (about 250 MB, cached by digest in
`target/test-models/`, or in `SIDEVOICE_TEST_MODELS`), so plain `cargo test` skips them; CI runs them on each
native platform:

```sh
cargo test --locked --lib sherpa_onnx::inference_tests -- --ignored --nocapture
```

The whole voice loop is an integration test, `tests/voice_loop.rs`, and uses only the public API, as an app does:
`NativeHost`, the bundled catalogue, the local catalogue's models (the builds the plan names), `Engine::load`, then the loaded
model's `as_tts` (`voices`, `speak`) and `as_stt` (`transcribe`). Each text-to-speech build of the plan
(`tests/voice_loop.json`) says a sentence in English or Spanish, each speech-to-text build of that language
transcribes it (Whisper base on sherpa-onnx and on whisper.cpp among them), real recorded clips are transcribed too,
and every transcript must stay within the plan's one word error rate, a loose 50%: the loop checks that the circuit
works and catches a wrong configuration, it does not measure quality. Each voice activity detector of the plan (Silero
on sherpa-onnx) then hears each recorded clip set between two seconds of silence, fed 20 ms at a time: every segment it
reports must lie in the clip, give or take 0.3 s, be ended by the silence after it, and together cover half the clip
(`tests/voice_loop/vad.rs`). Each end-of-turn model (smart-turn) hears each clip whole and cut mid-phrase (the middle of its longest stretch of speech without a pause), each followed by a
0.2 s pause, the moment silence alone would end the turn: it must call the whole clip complete (P ≥ 0.5) and the
cut one not, which each build is required to do in English; the Spanish clip, read speech the model calls complete
wherever it is cut, is reported, until conversational clips come (sidevoice-engine#74; `tests/voice_loop/end_of_turn.rs`). It downloads about 1.5 GB the first time (kept by
digest in `$SIDEVOICE_VOICE_LOOP`), so it is ignored unless asked for; the `e2e` workflow runs it on Linux x86_64 and
arm64 and on macOS arm64 through `cargo xtask e2e`, which puts its table, and the accelerator each build was loaded
on, in the job's summary:

```sh
cargo test --locked --test voice_loop -- --ignored --nocapture
cargo xtask e2e [DIR]   # the same, keeping its files in DIR (target/voice-loop by default), as CI
```

The wasm32 tests run in Node and need the wasm32 target, Node.js and npm, and the wasm-bindgen CLI at the version of
`wasm-bindgen` in `Cargo.lock` on the `PATH` (`wasm-bindgen` and `wasm-bindgen-test-runner`, e.g.
`cargo install wasm-bindgen-cli --version <that version>`). The npm package is built and installed as a consumer
would, then run in Node, by the two `cargo xtask` commands:

```sh
cargo test --locked --target wasm32-unknown-unknown --lib
cargo xtask npm        # target/npm/sidevoice-engine-X.Y.Z.tgz
cargo xtask npm-smoke
cargo test --locked --manifest-path xtask/Cargo.toml   # the build tooling's own tests
```

The tests that need a page (OPFS, an HTTP server) are ignored in Node and run in a headless Chrome, through
ChromeDriver (`CHROMEDRIVER`, or `chromedriver` on the `PATH`, and `CHROME` for the Chrome it starts, of the same
version). The voice loop runs in Chrome too, through the npm package as a page uses it: Whisper base transcribes the
loop's recorded clips and hears Kokoro (Spanish) and Supertonic 2 back, and Silero finds the speech of each clip, and smart-turn tells each whole clip from a cut mid-phrase, by the
native loop's rules, on WebAssembly (`xtask/web-e2e.json`; a few
hundred MB downloaded on every run, into a profile that is thrown away; `CHROME`, else `google-chrome`):

```sh
cargo xtask test-browser
cargo xtask web-e2e [DIR]
```

The catalogue of models is data too: one file per family in `catalog/families/<family>.json`, compiled in
(`BundledCatalog`), three levels deep. A family has its `id`, the `architecture` its loader runs and its `source`, and,
for text to speech, the `speed` its models take (`min` and `max`, both required, with the pinned `source` that states
them, or, where no source publishes a range, `decided_by` who chose it and why, with the `source` that the model takes a
speed at all; a family with none takes no speed); a
model, its `id`, `capabilities` (`stt`, `tts`, `vad`, `end-of-turn`), `parameters_m`, `languages` (none for a model that hears no
language in particular, as a voice activity detector) and `license`; a build, its `id`, the
`backend` that runs it, its `precision` (the format's own name for it, as the backend uses it: informational),
`requires` (hard constraints only, and optional: the only `accelerators` it
can take, WebGPU features, the WebAssembly cap), its `memory` (`mb`, with the `source` of the figure, `estimated`,
`declared` or `measured`, and its `basis`), and its `files`. Each file has the `key` the backend finds it by (for
sherpa-onnx, the path of the config field that receives it: `whisper.encoder`, `tokens`, `kokoro.data_dir`, ...,
checked by the backend's tests), a `url`, its `sha256` and its `bytes`; when the url is an archive, `archive_path` names the file or directory inside it, and
keys that name parts of one archive repeat its url, digest and size (it is downloaded and unpacked once). A
sherpa-onnx build may also have `call_params`: where each argument of a call goes in a config sherpa-onnx fixes when
the model is created, as the paths of the fields that take it (`{"language": "whisper.language"}`; Canary's
`["canary.src_lang", "canary.tgt_lang"]`). Its keys are checked against the calls' arguments when the catalogue is,
and its paths against the generated fields by the backend's tests; when a call's value changes, the model's
recognizer is made again, and the last two are kept. A sherpa-onnx build may also have `config`: numbers its config takes that the
engine must know, by path, checked against the numbers the crate has (`{"silero_vad.window_size": 512, "sample_rate":
16000}`, Silero's window and rate, which its streams are fed by). sherpa-onnx has its own defaults for them, but does not
tell them back, so they are data, never constants in code. A url is
pinned to a revision (a Hugging Face commit); a GitHub release asset cannot be, so it is marked `mutable` and only its
digest pins it. A model lists every build that exists for it, for every backend the engine knows (`KNOWN`,
in `src/backend.rs`), whether or not this build of the engine implements that backend (the resolver rejects those with
`backend-not-in-this-build`). Each build lists exactly the files its format's reference implementation loads, no
more and no less (transformers.js for the web ONNX builds, mlx-audio for MLX, whisper.cpp for ggml, sherpa-onnx for
its exports), so a backend that lands later needs no catalogue change; a file that lives outside the model's
repository is pinned from its real source. Builds carry no order: ranking them is the resolver's. Reading is strict
(an unknown or a missing key fails the tests) and the merge of every source is checked by `Catalog::check`. Sizes,
digests and pinned revisions come from the Hugging Face and GitHub APIs, never by hand: a new file is written with its
`key` and a `url` (on Hugging Face at any revision, `…/resolve/main/…`), and then

```sh
cargo xtask pin-catalog            # pin every url, write sizes, digests and estimated memory
cargo xtask pin-catalog --check    # what CI runs when the catalogue changes
```

Estimated memory is the weights plus 30% (an archive counts once, at its size); a `declared` or `measured` figure is
never overwritten.

## How to add a backend

A backend is a record, an optional `probe` and an `open` whose library loads models; the engine does the rest for
every backend alike. The contract, with what each part must and must not do, is the documentation of
`src/backend.rs`. Which models it runs, and what they download, is the catalogue's to say (each build names its
backend). Backends are crate-private: nothing here touches the public API, except that `Engine::backends` lists the
new one. As an example, a Vosk backend (whisper.cpp's, `whisper_cpp.rs`, is a real one to compare with; it is linked
for now, see sidevoice-engine#33):

1. **Its file**, `src/backend/implementations/vosk.rs`. If its code cannot compile everywhere, the file
   starts with one `#![cfg(<alias>)]` from `build.rs` (`web`, `native`), with a comment saying why,
   and does not exist elsewhere. If it links a library, that dependency goes under the same platform in `Cargo.toml`:
   the two must agree, or the file does not compile. Whatever else decides whether it runs (OS, GPU, drivers) is decided at run time.

   ```rust
   // Vosk's library is native here: its web build would be another backend.
   #![cfg(native)]
   ```

2. **Its `mod` line** in `src/backend/implementations.rs`: `mod vosk;`. Nothing else lists backends.

3. **Its record**, a `const` `BackendSpec`, and its registration. The `id` is what catalogue builds call it, never
   changes, and is in `KNOWN` (`src/backend.rs`), where an id goes as soon as the catalogue names it, code or not.
   Its `name`, `description` (one sentence, in English: not UI) and `upstream` say
   what it is. Accelerators go best first; requirements hold for any model (a build's memory is the catalogue's).
   The engine ships `MinMemoryMb` and `MinCores`; a check of its own is a `Requirement` next to its file.

   ```rust
   struct Vosk;

   const SPEC: BackendSpec = BackendSpec {
       id: "vosk",
       name: "Vosk",
       description: "Kaldi speech recognition, offline.",
       upstream: "https://github.com/alphacep/vosk-api",
       accelerators: &[Accelerator::Cuda, Accelerator::Cpu],
       requirements: &[],
   };

   inventory::submit! { BackendFactory(|| Box::new(Vosk)) }
   ```

4. **Its `probe`, only if needed.** The host reports what is present; the default keeps the declared accelerators
   it reports, which is enough for most backends. Override it only when trying is the only way to know whether the
   backend can use one (here, whether a CUDA driver loads): it narrows the declared accelerators the host reported,
   best first, quickly, without its library or a model, and answers "no" instead of failing. The engine caches the
   answer.

5. **Its `open` and its library's `load`**: called only for the chosen build, once its files are installed. `open`
   opens the backend's library at run time (natively, its C API declared in Rust and the library opened with
   `libloading`; on the web, its JavaScript module, with a dynamic import) and returns it as a `Library`. Where a
   downloaded library's files are declared is sidevoice-engine#33: today every backend's library comes with the
   engine. The engine keeps one per backend while any of its models is in memory: it calls `open` for the first model
   of the backend, and drops the library once the app has dropped the last one. The library's `load` loads the
   model's files on the accelerator it is given, and returns a `BackendModel` that transcribes, speaks, or both.
   Neither downloads anything, reads anything outside `files` or keeps state in the backend, and both fail with a
   stable error code, never a sentence. Speech comes back as one buffer with its sample rate.

   ```rust
   #[cfg_attr(native, async_trait)]
   #[cfg_attr(web, async_trait(?Send))]
   impl Backend for Vosk {
       fn spec(&self) -> &BackendSpec {
           &SPEC
       }

       async fn open(&self, files: &Installed) -> Result<Box<dyn Library>> {
           // Open the library with libloading.
       }
   }

   #[cfg_attr(native, async_trait)]
   #[cfg_attr(web, async_trait(?Send))]
   impl Library for VoskLibrary {
       async fn load(
           &self,
           build: &BuildEntry,
           accelerator: Accelerator,
           files: &Installed,
       ) -> Result<Box<dyn BackendModel>> {
           // The model's files from `files`, on `accelerator`.
       }
   }
   ```

6. **Its place in the tests**: add its id to the expected lists of `src/backend/tests.rs`, for the platforms where
   it is compiled in. The tests there also check that it probes on the fake host without loading anything, and that
   every backend of the build is in `KNOWN` and describes itself.

## Contributing

Issues and pull requests are welcome. Read [`AGENTS.md`](AGENTS.md) first: it holds the rules for code, texts and
tests, for people and coding agents alike. Pull request titles follow
[Conventional Commits](https://www.conventionalcommits.org) (CI checks them) and become the squashed commit, from
which release notes are written ([`RELEASING.md`](RELEASING.md)).

## Licence

[Apache-2.0](LICENSE). The Sidevoice name and logo are trademarks: forks are welcome under their own name — see
[`TRADEMARKS.md`](TRADEMARKS.md).
