use super::{parse, BundledCatalog, FAMILIES};
use crate::catalog::{CatalogSource, MergedCatalog};

#[cfg(web)]
use wasm_bindgen_test::wasm_bindgen_test as test;

#[test]
fn every_bundled_family_parses_and_the_merge_has_no_problems() {
    for (name, json) in FAMILIES {
        if let Err(error) = parse(name, json) {
            panic!("{error}");
        }
    }
    let catalog = MergedCatalog::merge(&[Box::new(BundledCatalog) as Box<dyn CatalogSource>]);
    assert_eq!(
        catalog
            .expect("bundled catalogue")
            .check(&crate::backend::is_known),
        []
    );
}

#[test]
fn every_bundled_file_is_pinned_to_a_revision_or_marked_mutable() {
    let fragment = BundledCatalog.load().expect("bundled catalogue");
    let builds = fragment
        .families
        .iter()
        .flat_map(|family| &family.models)
        .flat_map(|model| &model.builds);
    for build in builds {
        for file in &build.files {
            let what = format!("{} {}", build.id, file.key);
            assert!(file.bytes > 0, "{what}: no size");
            // A release asset cannot be pinned by its URL: its digest is all that pins it, and the data says so.
            if file.url.starts_with("https://github.com/")
                && file.url.contains("/releases/download/")
            {
                assert!(file.mutable, "{what}: a release asset not marked mutable");
                continue;
            }
            assert!(
                !file.mutable,
                "{what}: marked mutable, but pinned to a revision"
            );
            let revision = file
                .url
                .strip_prefix("https://huggingface.co/")
                .and_then(|rest| rest.split("/resolve/").nth(1))
                .and_then(|rest| rest.split('/').next());
            let commit = |revision: &str| {
                revision.len() == 40 && revision.bytes().all(|c| c.is_ascii_hexdigit())
            };
            assert!(
                revision.is_some_and(commit),
                "{what}: {} is not pinned; run `cargo xtask pin-catalog`",
                file.url
            );
        }
    }
}

/// The directory and the list agree: a family file that is not compiled in fails here. Native only: the test reads
/// the repository.
#[cfg(native)]
/// `build.rs` lists the directory itself: this checks that list, not a hand-kept one.
#[test]
fn every_file_in_catalog_families_is_bundled() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("catalog/families");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .expect("catalog/families")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .into_string()
                .expect("UTF-8")
        })
        .collect();
    files.sort();
    let bundled: Vec<_> = FAMILIES
        .iter()
        .map(|(name, _)| format!("{name}.json"))
        .collect();
    assert_eq!(files, bundled);
}

/// A family with one model and one build, each with every key, as JSON with `{edit}` applied to it.
fn family_with(edit: impl FnOnce(&mut serde_json::Value)) -> Result<(), String> {
    let mut family = serde_json::json!({
        "id": "f",
        "architecture": "f",
        "author": "F",
        "source": "https://example.com",
        "models": [{
            "id": "m",
            "capabilities": ["stt", "tts"],
            "parameters_m": 1,
            "languages": ["en"],
            "license": "MIT",
            "builds": [{
                "id": "m/b",
                "backend": "sherpa-onnx",
                "precision": "q5_1",
                "requires": {"accelerators": ["cpu"], "webgpu_features": ["shader-f16"], "wasm_max_mb": 2048},
                "memory": {"mb": 1, "source": "measured", "basis": "a test"},
                "files": [{
                    "key": "model",
                    "url": "https://example.com/m.tar.bz2",
                    "sha256": "",
                    "bytes": 1,
                    "archive_path": "m/model.onnx",
                    "mutable": true
                }]
            }]
        }]
    });
    edit(&mut family);
    parse("f", &family.to_string()).map(drop)
}

#[test]
fn a_family_file_is_read_strictly() {
    assert_eq!(family_with(|_| ()), Ok(()));
    // A build's `requires` and a file's `archive_path` and `mutable` are the only optional keys, and the constraints
    // in `requires` are each optional.
    assert_eq!(
        family_with(|family| {
            let build = family["models"][0]["builds"][0].as_object_mut();
            build.expect("a build").remove("requires");
            let file = family["models"][0]["builds"][0]["files"][0].as_object_mut();
            let file = file.expect("a file");
            file.remove("archive_path");
            file.remove("mutable");
        }),
        Ok(())
    );
    assert_eq!(
        family_with(|family| family["models"][0]["builds"][0]["requires"] = serde_json::json!({})),
        Ok(())
    );

    // An author no source states is said to be missing, in the file; a model may have its own, and its own page.
    assert_eq!(
        family_with(|family| {
            family["author"] = serde_json::Value::Null;
            family["models"][0]["author"] = "M".into();
            family["models"][0]["source"] = "https://example.com/m".into();
        }),
        Ok(())
    );

    let fails = |what: &str, edit: &dyn Fn(&mut serde_json::Value)| {
        let error = family_with(edit).expect_err(what);
        assert!(error.starts_with("f.json: "), "{what}: {error}");
    };
    fails("an unknown family key", &|family| {
        family["name"] = "Whisper".into()
    });
    fails("an unknown model key", &|family| {
        family["models"][0]["task"] = "stt".into()
    });
    fails("an unknown build key", &|family| {
        family["models"][0]["builds"][0]["accelerators"] = serde_json::json!(["cpu"]);
    });
    fails("an unknown file key", &|family| {
        family["models"][0]["builds"][0]["files"][0]["name"] = "m".into();
    });
    fails("an unknown constraint", &|family| {
        family["models"][0]["builds"][0]["requires"]["os"] = serde_json::json!(["linux"]);
    });
    fails("an unknown accelerator", &|family| {
        family["models"][0]["builds"][0]["requires"]["accelerators"] = serde_json::json!(["npu"]);
    });
    fails("a missing family key", &|family| {
        family
            .as_object_mut()
            .expect("a family")
            .remove("architecture");
    });
    fails("an author left out", &|family| {
        family.as_object_mut().expect("a family").remove("author");
    });
    fails("a model's author that is null", &|family| {
        family["models"][0]["author"] = serde_json::Value::Null;
    });
    fails("a model's source that is null", &|family| {
        family["models"][0]["source"] = serde_json::Value::Null;
    });
    fails("a missing model key", &|family| {
        family["models"][0]
            .as_object_mut()
            .expect("a model")
            .remove("license");
    });
    fails("a missing build key", &|family| {
        family["models"][0]["builds"][0]
            .as_object_mut()
            .expect("a build")
            .remove("memory");
    });
    fails("a missing file key", &|family| {
        let file = &mut family["models"][0]["builds"][0]["files"][0];
        file.as_object_mut().expect("a file").remove("bytes");
    });
    fails("an unknown capability", &|family| {
        family["models"][0]["capabilities"] = serde_json::json!(["llm"]);
    });
    fails("a precision that is not a name", &|family| {
        family["models"][0]["builds"][0]["precision"] = serde_json::json!({"name": "q5_1"});
    });
    fails("an unknown memory source", &|family| {
        family["models"][0]["builds"][0]["memory"]["source"] = "guessed".into();
    });
    fails("an id that is not the file's name", &|family| {
        family["id"] = "g".into()
    });
}

#[test]
fn each_bundled_familys_id_is_its_files_name() {
    assert!(!FAMILIES.is_empty());
    for (name, json) in FAMILIES {
        let family: serde_json::Value = serde_json::from_str(json).expect("JSON");
        assert_eq!(family["id"], *name, "catalog/families/{name}.json");
    }
}

/// `call_params` is sherpa-onnx's: it says where a call's argument goes in a config only that backend has. Whisper's
/// builds map the language, and Canary's map it to both its source and its target (so that it transcribes).
#[test]
fn only_sherpa_onnx_builds_map_a_calls_arguments_into_their_config() {
    let fragment = BundledCatalog.load().expect("bundled catalogue");
    let builds: Vec<_> = fragment
        .families
        .iter()
        .flat_map(|family| &family.models)
        .flat_map(|model| &model.builds)
        .collect();
    for build in &builds {
        if !build.call_params.is_empty() {
            assert_eq!(build.backend, "sherpa-onnx", "{}", build.id);
        }
    }
    let language = |id: &str| {
        let build = builds.iter().find(|build| build.id == id).expect(id);
        build
            .call_params
            .get("language")
            .cloned()
            .unwrap_or_default()
    };
    assert_eq!(
        language("whisper-small/sherpa-onnx-int8"),
        ["whisper.language"]
    );
    assert_eq!(
        language("canary-180m-flash/sherpa-onnx-int8"),
        ["canary.src_lang", "canary.tgt_lang"]
    );
}

/// A build's `config` is sherpa-onnx's: the numbers its config takes that the engine must know. Silero's sherpa-onnx
/// build says its window and rate there.
#[test]
fn only_sherpa_onnx_builds_set_config_numbers() {
    let fragment = BundledCatalog.load().expect("bundled catalogue");
    let builds: Vec<_> = fragment
        .families
        .iter()
        .flat_map(|family| &family.models)
        .flat_map(|model| &model.builds)
        .collect();
    for build in &builds {
        if !build.config.is_empty() {
            assert_eq!(build.backend, "sherpa-onnx", "{}", build.id);
        }
    }
    let silero = builds
        .iter()
        .find(|build| build.id == "silero-vad/sherpa-onnx-fp32")
        .expect("Silero on sherpa-onnx");
    assert_eq!(silero.config.get("silero_vad.window_size"), Some(&512));
    assert_eq!(silero.config.get("sample_rate"), Some(&16_000));
}

/// A transformers.js build speaks with the voices its `voices/<id>` files are (`transformers_js.rs`). Each is a voice
/// its model declares, so the catalogue describes every voice such a build speaks; and where every build of a model is
/// a transformers.js one (Supertonic 2), each voice the model declares is one of those files, so each can be spoken.
#[test]
fn a_transformers_js_builds_voice_files_are_voices_its_model_declares() {
    use std::collections::BTreeSet;

    let fragment = BundledCatalog.load().expect("bundled catalogue");
    let mut spoken = 0;
    for model in fragment.families.iter().flat_map(|family| &family.models) {
        let declared: BTreeSet<&str> = model.voices.iter().map(|voice| voice.id.as_str()).collect();
        let web = || {
            model
                .builds
                .iter()
                .filter(|build| build.backend == "transformers-js")
        };
        for build in web() {
            let files: BTreeSet<&str> = build
                .files
                .iter()
                .filter_map(|file| file.key.strip_prefix("voices/"))
                .collect();
            let undeclared: Vec<_> = files.difference(&declared).collect();
            assert!(
                undeclared.is_empty(),
                "{}: {undeclared:?} not declared",
                build.id
            );
            if web().count() == model.builds.len() {
                let missing: Vec<_> = declared.difference(&files).collect();
                assert!(missing.is_empty(), "{}: no file for {missing:?}", build.id);
            }
            spoken += files.len();
        }
    }
    assert!(spoken > 0, "some transformers.js build has voice files");
}
