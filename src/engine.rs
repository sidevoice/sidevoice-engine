//! The engine of one place: its host, its catalogue and the backends compiled into it, the remote providers compiled
//! into it, and what an app does with a model. Every place models come from is one of its catalogues
//! ([`Engine::catalogs`], [`Catalog`]: status, models, `refresh`, `load`), whose loaded models hand out the capability
//! interfaces ([`Stt`](crate::Stt), ...). The local catalogue's builds are its own: install and uninstall one, and load
//! one by name ([`Engine::load`]), a [`LocalModel`], unloaded when dropped.
//!
//! Inside: `catalogs` (the catalogue interface), `model` (a local model as its catalogue lists it), `local`
//! ([`LocalModel`]), `providers` (the remote side), `memory` (weak references: one library per backend, one model per
//! build), `last_used` (when each local model was last loaded, kept in the host's storage) and `error` (why an engine
//! cannot be built).

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tracing::{info, instrument, warn, Span};
use web_time::Instant;

use crate::backend::{self, Backend, BackendInfo, BackendModel, Library};
use crate::capability::Resident;
use crate::catalog::{
    BuildEntry, CatalogSource, FamilySpeed, MergedCatalog, ModelEntry, ModelFile,
};
use crate::host::{Accelerator, AcceleratorClass, AcceleratorUse, Capabilities, Host};
use crate::install::{Artifact, Cancel, Installed, Installer, ProgressSink};
use crate::provider::listing::Listings;
use crate::provider::{self, Adapter};
use crate::recommender::{self, Languages, Recommendation};
use crate::resolver::{Reason, Rejection, Resolver};
use crate::{Error, Result};

mod catalog;
mod error;
mod last_used;
mod local;
mod local_info;
mod memory;
mod model;
mod providers;
#[cfg(test)]
mod tests;

pub use catalog::{Catalog, CatalogStatus, LocalCatalog, RemoteCatalog, LOCAL_CATALOG};
pub use error::ConfigError;
pub use local::LocalModel;
pub use local_info::{LocalModelInfo, ModelBuild};
pub use model::{Model, ModelInfo};

use last_used::LastUsed;
use memory::Memory;

/// The engine of one place: what can run here, what is installed, what is loaded, and what the remote providers offer.
///
/// It holds no model itself: a [`LocalModel`] does, and the model stays in memory while one of its build lives.
/// Loading a build that is already in memory returns it again, and a backend's models share its library.
pub struct Engine {
    /// Shared with the remote models it makes, which make their calls through it.
    host: Arc<dyn Host>,
    catalog: MergedCatalog,
    backends: Vec<Box<dyn Backend>>,
    /// Shared with the background reads of their listings.
    providers: Vec<Arc<dyn Adapter>>,
    /// The providers' listings, in memory only.
    listings: Listings,
    resolver: Resolver,
    installer: Installer,
    memory: Mutex<Memory>,
    /// Held while a model is loaded, so that two loads of one build make one model in memory.
    loading: async_lock::Mutex<()>,
    /// The stored files' one lock: held shared by every install and every load (from before it touches its build's
    /// files until its model is in memory), so they run side by side; and alone by an uninstall, which so never removes
    /// a folder or a blob an install or a load is using (one of its own build, or one another build shares). It is the
    /// last lock an install or a load takes before it waits on storage, and an uninstall takes no other while it waits
    /// for it.
    files: async_lock::RwLock<()>,
    /// When each local model was last loaded, kept in the host's storage.
    last_used: LastUsed,
}

impl fmt::Debug for Engine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Engine")
            .field("catalog", &self.catalog)
            .field("backends", &self.backends())
            .finish_non_exhaustive()
    }
}

impl Engine {
    /// Builds nothing heavy: the backends are empty objects until a model is loaded. The catalogue is the merge of
    /// `sources`, in order; the one this repository ships, [`BundledCatalog`](crate::BundledCatalog), is one of them
    /// only when passed.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Source`] if a catalogue source fails to load, [`ConfigError::Catalog`] if the merged catalogue
    /// is inconsistent.
    pub fn new(
        host: Box<dyn Host>,
        sources: Vec<Box<dyn CatalogSource>>,
    ) -> Result<Self, ConfigError> {
        Self::with_backends(host, sources, backend::built_in())
    }

    /// An engine with these backends.
    pub(crate) fn with_backends(
        host: Box<dyn Host>,
        sources: Vec<Box<dyn CatalogSource>>,
        backends: Vec<Box<dyn Backend>>,
    ) -> Result<Self, ConfigError> {
        let catalog = MergedCatalog::merge(&sources).map_err(ConfigError::Source)?;
        let compiled: Vec<_> = backends.iter().map(|backend| backend.spec().id).collect();
        let problems = catalog.check(&|id| backend::is_known(id) || compiled.contains(&id));
        if !problems.is_empty() {
            return Err(ConfigError::Catalog(problems));
        }
        Ok(Self {
            host: Arc::from(host),
            catalog,
            backends,
            providers: provider::built_in().into_iter().map(Arc::from).collect(),
            listings: Listings::default(),
            resolver: Resolver::default(),
            installer: Installer,
            memory: Mutex::default(),
            loading: async_lock::Mutex::new(()),
            files: async_lock::RwLock::new(()),
            last_used: LastUsed::default(),
        })
    }

    /// The backends compiled into this build: each one's id, name, description and upstream.
    #[must_use]
    pub fn backends(&self) -> Vec<BackendInfo> {
        self.backends
            .iter()
            .map(|backend| BackendInfo::of(backend.spec()))
            .collect()
    }

    /// Every model of the local catalogue, in catalogue order, each with its builds ranked (those that run here first,
    /// with the accelerator each would use; the rest with why not), whether it is installed, when it was last loaded
    /// (if it is installed), and the build the engine recommends (`recommender::build`): the best ranked of those that
    /// run here, keep working in the background, need nothing unchecked and fit the memory budget.
    ///
    /// # Errors
    ///
    /// What the host's storage fails with, asked what is installed.
    pub(crate) async fn models(&self) -> Result<Vec<LocalModelInfo>> {
        let caps = self.host.capabilities();
        let budget = recommender::budget_mb(&caps);
        let last_used = self.last_used.read(self.host.storage()).await;
        let mut models = Vec::new();
        let mut entries = Vec::new();
        for family in self.catalog.families() {
            entries.extend(family.models.iter().map(|entry| (family, entry)));
        }
        for (family, entry) in entries {
            let family_speed = &family.speed;
            let mut builds = Vec::new();
            for (build, fit) in self.resolver.builds(entry, &self.backends, &caps) {
                let installed = self.is_installed(build).await?;
                let accelerator = fit.as_ref().ok().copied();
                builds.push(ModelBuild {
                    id: build.id.clone(),
                    backend: build.backend.clone(),
                    accelerator,
                    precision: build.precision.clone(),
                    download_bytes: download_bytes(build),
                    memory_mb: build.memory.mb,
                    available: fit.is_ok(),
                    reasons: fit.err().map(reason).into_iter().collect(),
                    installed,
                    stops_in_background: accelerator
                        .is_some_and(|on| stops_in_background(&caps, on)),
                });
            }
            let installed = builds.iter().any(|build| build.installed);
            models.push(LocalModelInfo {
                id: entry.id.clone(),
                family: family.id.clone(),
                capabilities: entry.capabilities.clone(),
                parameters_m: entry.parameters_m,
                languages: entry.languages.clone(),
                license: entry.license.clone(),
                author: entry.author.as_ref().or(family.author.as_ref()).cloned(),
                source: entry.source.as_ref().unwrap_or(&family.source).clone(),
                voices: entry.voices.clone(),
                speed: family_speed.as_ref().map(FamilySpeed::range),
                installed,
                last_used_at: last_used.get(&entry.id).copied().filter(|_| installed),
                recommended_build: recommender::build(
                    &builds,
                    |build| build.accelerator,
                    |build| {
                        build.stops_in_background
                            || entry
                                .builds
                                .iter()
                                .any(|b| b.id == build.id && unchecked(b))
                    },
                    |build| build.memory_mb,
                    budget,
                )
                .map(|build| build.id.clone()),
                builds,
            });
        }
        Ok(models)
    }

    /// What the engine recommends here for speech to text and text to speech, for a person who speaks `languages`: the
    /// model to start with for each, with its build, and each capability's list as it stands here (`crate::recommender`).
    ///
    /// # Errors
    ///
    /// What the host's storage fails with, asked what is installed.
    pub(crate) async fn recommend(&self, languages: &Languages) -> Result<Recommendation> {
        let models = self.models().await?;
        Ok(recommender::recommend(
            &models,
            self.catalog.recommended(),
            &self.host.capabilities(),
            languages,
            &|id| {
                self.entries()
                    .flat_map(|entry| &entry.builds)
                    .any(|b| b.id == id && unchecked(b))
            },
        ))
    }

    /// Installs `build` of the model `model`, or, with `None`, the build [`Engine::load`] would use: its files and its
    /// backend's for this platform, nothing else. It tells `progress` how far it has got, and stops once `cancel` is
    /// cancelled; cancelled, or with the future dropped, nothing half downloaded is stored.
    ///
    /// # Errors
    ///
    /// `model-not-found`, `build-not-found` (not a build of that model), `no-build-available` (none runs here), the
    /// reason a build asked for does not run here (`backend-not-in-this-build`, `memory`, ...), `cancelled`, and what
    /// installing fails with (`digest-mismatch`, `download-failed`, ...). It waits for an uninstall in progress.
    #[instrument(name = "model_install", skip_all, fields(model, build))]
    pub async fn install(
        &self,
        model: &str,
        build: Option<&str>,
        progress: &dyn ProgressSink,
        cancel: &Cancel,
    ) -> Result<()> {
        let started = Instant::now();
        let installed = self.install_build(model, build, progress, cancel).await;
        match &installed {
            Ok(()) => info!(duration_ms = elapsed_ms(started), "model installed"),
            Err(error) if error.code == "cancelled" => {
                info!("model install cancelled, so the model is not available")
            }
            Err(error) => {
                warn!(error.type = error.code, "model install failed, so the model is not available")
            }
        }
        installed
    }

    /// [`Engine::install`], but for logging how it went.
    async fn install_build(
        &self,
        model: &str,
        build: Option<&str>,
        progress: &dyn ProgressSink,
        cancel: &Cancel,
    ) -> Result<()> {
        let (entry, build, _) = self.choose(model, build).await?;
        let span = Span::current();
        span.record("model", crate::log_safe::id(&entry.id));
        span.record("build", crate::log_safe::id(&build.id));
        let (_, artifacts) = self.artifacts(build)?;
        let _files = self.files.read().await;
        self.installer
            .install(&build.id, &artifacts, &*self.host, progress, cancel)
            .await
            .map(drop)
    }

    /// Removes `build` of the model `model` from storage, or, with `None`, every build of it: each build's folder, then
    /// each of its files no other build's folder links, so a file another build (of this model or another) uses stays.
    /// A build that is not installed is left as it is. Once no build of the model is installed, when it was last loaded
    /// is forgotten too. As [`Engine::install`] takes a model and one of its builds, so
    /// does this; removing one build is what undoes an install that finished before it could be cancelled.
    ///
    /// # Errors
    ///
    /// `model-not-found`, `build-not-found` (not a build of that model), `model-in-use` while a [`LocalModel`] of a
    /// build it would remove lives, and what the host's storage fails with. Nothing is removed when it fails before
    /// storage. It waits for the installs and loads in progress, and holds the engine's files alone while it checks what
    /// is in memory and removes: no install or load starts meanwhile, and none can lose a file it found.
    pub async fn uninstall(&self, model: &str, build: Option<&str>) -> Result<()> {
        let entry = self.entry(model)?;
        let builds: Vec<&BuildEntry> = match build {
            None => entry.builds.iter().collect(),
            Some(wanted) => vec![entry
                .builds
                .iter()
                .find(|build| build.id == wanted)
                .ok_or(Error::new("build-not-found"))?],
        };
        let _files = self.files.write().await;
        let in_use = {
            let memory = lock(&self.memory);
            builds.iter().any(|build| memory.model(&build.id).is_some())
        };
        if in_use {
            return Err(Error::new("model-in-use"));
        }
        for build in builds {
            let artifacts = match self.artifacts(build) {
                Ok((_, artifacts)) => artifacts,
                Err(_) => build.files.iter().map(ModelFile::artifact).collect(),
            };
            self.installer
                .uninstall(&build.id, &artifacts, self.host.storage())
                .await?;
        }
        // When it was last loaded goes with its last build (and stays if it cannot be told that none is left).
        let mut left = false;
        for build in &entry.builds {
            left |= self.is_installed(build).await.unwrap_or(true);
        }
        if !left {
            self.last_used.forget(self.host.storage(), &entry.id).await;
        }
        Ok(())
    }

    /// Whether `build`'s folder is stored, which it only is with every file in it.
    async fn is_installed(&self, build: &BuildEntry) -> Result<bool> {
        Ok(self.host.storage().find_folder(&build.id).await?.is_some())
    }

    /// Loads `build` of the model `model`, or, with `None`, an installed build that runs here, else the recommended
    /// one; it is installed first if it is not (telling `progress`, stopping once `cancel` is cancelled). A build
    /// already in memory is not loaded again: the [`LocalModel`] returned shares it. Only the build's backend is ever
    /// activated, and its library is opened with the first of its models. Each load that succeeds, shared or not,
    /// notes the time in the host's storage, by model ([`LocalModelInfo::last_used_at`]); noting it never fails a load.
    ///
    /// # Errors
    ///
    /// What [`Engine::install`] fails with, and what loading fails with (`model-load-failed`, `file-not-installed`,
    /// `unsupported-model`, `not-implemented`, ...). While it installs and loads, until the model is in memory,
    /// no uninstall removes the build.
    pub async fn load(
        &self,
        model: &str,
        build: Option<&str>,
        progress: &dyn ProgressSink,
        cancel: &Cancel,
    ) -> Result<LocalModel> {
        let loaded = self.load_build(model, build, progress, cancel).await?;
        self.last_used.record(self.host.as_ref(), loaded.id()).await;
        Ok(loaded)
    }

    /// [`Engine::load`], but for noting when the model was loaded.
    #[instrument(
        name = "model_load",
        skip_all,
        fields(model, build, backend, accelerator, duration_ms)
    )]
    async fn load_build(
        &self,
        model: &str,
        build: Option<&str>,
        progress: &dyn ProgressSink,
        cancel: &Cancel,
    ) -> Result<LocalModel> {
        let (entry, build, accelerator) = self.choose(model, build).await?;
        let span = Span::current();
        span.record("model", crate::log_safe::id(&entry.id));
        span.record("build", crate::log_safe::id(&build.id));
        if let Some(resident) = lock(&self.memory).model(&build.id) {
            return Ok(LocalModel::new(&entry.id, &build.id, resident));
        }
        let (backend, artifacts) = self.artifacts(build)?;
        // Held until the model is in memory, so that no uninstall removes its files in between.
        let _files = self.files.read().await;
        let files = self
            .installer
            .install(&build.id, &artifacts, &*self.host, progress, cancel)
            .await?;
        cancel.check()?;
        let _loading = self.loading.lock().await;
        // Another load of this build may have finished while this one waited.
        if let Some(resident) = lock(&self.memory).model(&build.id) {
            return Ok(LocalModel::new(&entry.id, &build.id, resident));
        }
        let started = Instant::now();
        let id = backend.spec().id;
        span.record("backend", id);
        let open = lock(&self.memory).library(id);
        let library = match open {
            Some(library) => library,
            None => Arc::from(backend.open(&files).await?),
        };
        let (model, used) = self
            .load_on(backend, &*library, build, accelerator, &files, cancel)
            .await?;
        span.record("accelerator", tracing::field::debug(used.actual));
        span.record("duration_ms", elapsed_ms(started));
        info!("model loaded");
        let languages = entry.languages.clone();
        let resident = Resident::new(
            model,
            Some(Arc::clone(&library)),
            languages,
            entry.voices.clone(),
            Some(used),
        );
        lock(&self.memory).remember(id, &library, &build.id, &resident);
        Ok(LocalModel::new(&entry.id, &build.id, resident))
    }

    /// Loads `build` on `accelerator`; if that fails with `model-load-failed` (the one code that says the accelerator did
    /// not take the model: a missing file or an unsupported model fails the same on any) and the build can run on a CPU
    /// here, once more on the CPU, unless `cancel` was cancelled meanwhile. Says which accelerator was asked for and which
    /// the model is known to run on ([`AcceleratorUse`]): the backend's word for a GPU it confirms, the CPU for a model
    /// loaded there. The error of the first attempt is the one returned if the fallback fails too.
    async fn load_on(
        &self,
        backend: &dyn Backend,
        library: &dyn Library,
        build: &BuildEntry,
        accelerator: Accelerator,
        files: &Installed,
        cancel: &Cancel,
    ) -> Result<(Box<dyn BackendModel>, AcceleratorUse)> {
        let (model, ran_on) = match library.load(build, accelerator, files).await {
            Ok(model) => (model, accelerator),
            Err(error) if error.code == "model-load-failed" => {
                let caps = self.host.capabilities();
                let Some(cpu) = self.resolver.fallback(build, backend, &caps, accelerator) else {
                    return Err(error);
                };
                cancel.check()?;
                match library.load(build, cpu, files).await {
                    Ok(model) => (model, cpu),
                    Err(_) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        };
        let actual = model
            .confirmed_accelerator()
            .or((ran_on.class() == AcceleratorClass::Cpu).then_some(ran_on));
        Ok((
            model,
            AcceleratorUse {
                requested: accelerator,
                actual,
            },
        ))
    }

    /// Every model of the catalogue, in catalogue order.
    fn entries(&self) -> impl Iterator<Item = &ModelEntry> {
        self.catalog.entries()
    }

    /// The model `model` (`model-not-found` otherwise).
    fn entry(&self, model: &str) -> Result<&ModelEntry> {
        self.entries()
            .find(|entry| entry.id == model)
            .ok_or(Error::new("model-not-found"))
    }

    /// The build to install or load and the accelerator it runs on: `build` if it is one of `model`'s and runs here,
    /// else the best ranked build that runs here and is installed, else the one the engine recommends
    /// (`recommender::build`, as [`LocalModelInfo::recommended_build`] names it).
    async fn choose(
        &self,
        model: &str,
        build: Option<&str>,
    ) -> Result<(&ModelEntry, &BuildEntry, Accelerator)> {
        let entry = self.entry(model)?;
        let caps = self.host.capabilities();
        let ranked = self.resolver.builds(entry, &self.backends, &caps);
        if let Some(wanted) = build {
            let (build, fit) = ranked
                .into_iter()
                .find(|(build, _)| build.id == wanted)
                .ok_or(Error::new("build-not-found"))?;
            let accelerator = fit.map_err(|why| Error::new(reason(why).code))?;
            return Ok((entry, build, accelerator));
        }
        let available: Vec<_> = ranked
            .into_iter()
            .filter_map(|(build, fit)| fit.ok().map(|accelerator| (build, accelerator)))
            .collect();
        for &(build, accelerator) in &available {
            if self.is_installed(build).await? {
                return Ok((entry, build, accelerator));
            }
        }
        let (build, accelerator) = recommender::build(
            available,
            |&(_, accelerator)| Some(accelerator),
            |&(build, accelerator)| stops_in_background(&caps, accelerator) || unchecked(build),
            |&(build, _)| build.memory.mb,
            recommender::budget_mb(&caps),
        )
        .ok_or(Error::new("no-build-available"))?;
        Ok((entry, build, accelerator))
    }

    /// `build`'s backend, and the files it needs: the model's. Backends download nothing of their own: they are linked
    /// for now (sidevoice-engine#33).
    fn artifacts(&self, build: &BuildEntry) -> Result<(&dyn Backend, Vec<Artifact>)> {
        let backend = backend::find(&self.backends, &build.backend)
            .ok_or(Error::new("backend-not-in-this-build"))?;
        let artifacts = build.files.iter().map(ModelFile::artifact).collect();
        Ok((backend, artifacts))
    }
}

/// What installing `build` downloads, in bytes: each distinct download once.
fn download_bytes(build: &BuildEntry) -> u64 {
    let mut seen = Vec::new();
    build
        .files
        .iter()
        .filter(|file| {
            let new = !seen.contains(&&file.url);
            seen.push(&file.url);
            new
        })
        .map(|file| file.bytes)
        .sum()
}

/// Whether a build that runs on `accelerator` here stops working while the app is in the background: it is a GPU, and
/// the system stops serving the GPU to an app in the background ([`Capabilities::gpu_stops_in_background`]).
fn stops_in_background(caps: &Capabilities, accelerator: Accelerator) -> bool {
    caps.gpu_stops_in_background && accelerator.class() == AcceleratorClass::Gpu
}

/// Whether `build` needs what no host reports and so nothing here checks: WebGPU features (`shader-f16`, ...). It may
/// run, and can be chosen; it is not recommended while another build can be.
fn unchecked(build: &BuildEntry) -> bool {
    !build.requires.webgpu_features.is_empty()
}

/// A rejection as the reason a person reads: its stable code and numbers.
fn reason(why: Rejection) -> Reason {
    match why {
        Rejection::BackendNotInThisBuild => Reason::new("backend-not-in-this-build"),
        Rejection::BackendUnavailable(reason) | Rejection::DoesNotFit(reason) => reason,
    }
}

/// A poisoned lock still holds whole values: nothing here is left half done by a panic.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Milliseconds since `started`, for a log field.
fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}
