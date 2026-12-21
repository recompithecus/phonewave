use super::*;

#[test]
fn a_missing_file_gives_on_device_medium() {
    let list = load(Path::new("/nonexistent/engines.toml")).unwrap();
    assert_eq!(list, default_list());
}

#[test]
fn a_stack_keeps_its_order_and_allows_one_type_twice() {
    let list = parse(
        r#"
        [[engine]]
        name = "gpu-host"
        type = "remote"
        url = "http://a:8000/v1/audio/transcriptions"
        key = "secret-service:speechd/gpu-host"

        [[engine]]
        name = "second"
        type = "remote"
        url = "https://b/v1/audio/transcriptions"
        model = "whisper-1"
        timeout_ms = 3000

        [[engine]]
        type = "moonshine"
        size = "small"
        "#,
    )
    .unwrap();
    let names: Vec<_> = list.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["gpu-host", "second", "moonshine-small"]);
    assert_eq!(
        list[0].spec,
        EngineSpec::Remote {
            url: "http://a:8000/v1/audio/transcriptions".into(),
            model: None,
            key: Some(SecretRef::SecretService {
                service: "speechd".into(),
                account: "gpu-host".into()
            }),
            timeout_ms: DEFAULT_REMOTE_TIMEOUT_MS,
        }
    );
    assert!(matches!(
        list[1].spec,
        EngineSpec::Remote {
            timeout_ms: 3000,
            ..
        }
    ));
}

#[test]
fn a_literal_key_is_refused() {
    let err = parse(
        r#"
        [[engine]]
        type = "remote"
        url = "http://a/v1/audio/transcriptions"
        key = "sk-live-123"
        "#,
    )
    .unwrap_err();
    assert!(err.contains("secret-service"), "{err}");
}

#[test]
fn bad_lists_are_refused() {
    for (text, needle) in [
        ("", "no [[engine]]"),
        ("[[engine]]\ntype = \"kaldi\"", "unknown type"),
        ("[[engine]]\ntype = \"whisper\"", "needs model_path"),
        ("[[engine]]\ntype = \"remote\"", "needs url"),
        ("[[engine]]\ntype = \"remote\"\nurl = \"ftp://x\"", "http"),
        (
            "[[engine]]\ntype = \"moonshine\"\nsize = \"huge\"",
            "medium or small",
        ),
        (
            "[[engine]]\ntype = \"moonshine\"\n[[engine]]\ntype = \"moonshine\"",
            "twice",
        ),
        (
            "[[engine]]\ntype = \"moonshine\"\napi_key = \"x\"",
            "unknown field",
        ),
    ] {
        let err = parse(text).unwrap_err();
        assert!(err.contains(needle), "{text:?}: {err}");
    }
}

#[test]
fn a_whisper_entry_names_itself_after_its_file() {
    let list = parse(
        "[[engine]]\ntype = \"whisper\"\nmodel_path = \"/m/ggml-base.bin\"\nlanguages = [\"de\"]",
    )
    .unwrap();
    assert_eq!(list[0].name, "whisper-base");
    assert_eq!(
        list[0].spec,
        EngineSpec::Whisper {
            model_path: "/m/ggml-base.bin".into(),
            languages: vec!["de".into()]
        }
    );
}
