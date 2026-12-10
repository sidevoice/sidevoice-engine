//! The providers of each build, and where their specs are: Mistral in native builds only, as a page cannot read its
//! spec.

use super::built_in;

#[cfg(web)]
use wasm_bindgen_test::wasm_bindgen_test as test;

#[test]
fn each_build_has_its_providers_each_with_its_official_spec() {
    let providers = built_in();
    let ids: Vec<_> = providers
        .iter()
        .map(|provider| (provider.spec().id, provider.spec().spec))
        .collect();
    let mut expected = vec![
        ("elevenlabs", "https://api.elevenlabs.io/openapi.json"),
        (
            "openai",
            "https://raw.githubusercontent.com/openai/openai-openapi/main/openapi.json",
        ),
    ];
    if cfg!(native) {
        expected.insert(1, ("mistral", "https://docs.mistral.ai/openapi.yaml"));
    }
    assert_eq!(ids, expected, "by id; Mistral natively alone");
}
