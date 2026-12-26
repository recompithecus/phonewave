use denial_ai_providers::{
    Capability::*,
    Context, Reach,
    doc::{Doc, Provider},
};
use std::{fs, os::unix::fs::PermissionsExt};
#[test]
fn policy_edits_survive_private_atomic_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().to_owned();
    let path = runtime.join("config/ai-providers.toml");
    let mut doc = Doc::load(&path).unwrap();
    let remote = Provider {
        id: "server".into(),
        kind: "openai-compatible".into(),
        base_url: Some("https://example.org".into()),
        key: Some("secret-service:test/server".into()),
        ..Default::default()
    };
    doc.add(
        remote,
        Reach::Cloud,
        &[(Ocr, "boxes".into())],
        &doc.registry(runtime.clone()).unwrap(),
    );
    doc.set_context(Ocr, Context::MarkupRedact, Reach::Devices);
    doc.capability
        .get_mut("ocr")
        .unwrap()
        .routes
        .as_mut()
        .unwrap()[0]
        .timeout_ms = Some(956);
    doc.set_order(
        Ocr,
        &[
            ("phone-cpu".into(), "ocr".into()),
            ("server".into(), "boxes".into()),
        ],
        &doc.registry(runtime.clone()).unwrap(),
    );
    doc.save(&path, runtime.clone()).unwrap();
    let read = Doc::load(&path).unwrap();
    assert_eq!(read, doc);
    let registry = read.registry(runtime.clone()).unwrap();
    assert_eq!(registry.order(Ocr)[1].timeout_ms, Some(956));
    assert_eq!(
        registry.limit(Ocr, Some(Context::MarkupRedact)).unwrap(),
        Reach::Devices
    );
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let original = fs::read(&path).unwrap();
    let link = runtime.join("before");
    fs::hard_link(&path, &link).unwrap();
    doc.provider_mut("server").unwrap().key = Some("not-a-reference".into());
    assert!(doc.save(&path, runtime.clone()).is_err());
    assert_eq!(fs::read(&path).unwrap(), original);
    doc.remove("server");
    doc.save(&path, runtime).unwrap();
    assert_eq!(fs::read(link).unwrap(), original);
    assert_ne!(fs::read(path).unwrap(), original);
}
#[test]
fn no_edit_preserves_comments_and_unknown_policy_is_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file");
    let runtime = dir.path().to_owned();
    let text = "# policy\nversion=1\n[capability.speech]\nroutes=[]\n";
    fs::write(&path, text).unwrap();
    let mut doc = Doc::load(&path).unwrap();
    doc.save(&path, runtime.clone()).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
    assert_eq!(doc.capability["speech"].routes, Some(vec![]));
    doc.reset_order(Speech);
    assert_eq!(doc.capability["speech"].routes, None);
    let newer = format!("{text}future=true\n");
    fs::write(&path, &newer).unwrap();
    assert!(Doc::load(&path).is_err());
    assert!(doc.save(&path, runtime).is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), newer);
}
