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

#[test]
fn the_first_existing_engines_file_wins() {
    let dir = std::env::temp_dir().join(format!("speechd-search-{}", std::process::id()));
    let sys = dir.join("etc/speechd/engines.toml");
    std::fs::create_dir_all(sys.parent().unwrap()).unwrap();
    std::fs::write(&sys, "[[engine]]\ntype = \"moonshine\"\nsize = \"small\"\n").unwrap();
    let user = dir.join("home/speechd/engines.toml");
    let src = Source::EnginesToml(vec![user.clone(), sys.clone()]);
    assert_eq!(
        src.engines().unwrap()[0].name,
        "moonshine-small",
        "the system file serves when the user has none"
    );
    std::fs::create_dir_all(user.parent().unwrap()).unwrap();
    std::fs::write(&user, "[[engine]]\ntype = \"moonshine\"\n").unwrap();
    assert_eq!(
        src.engines().unwrap()[0].name,
        "moonshine-medium",
        "the user's file wins"
    );
    let none = Source::EnginesToml(vec![dir.join("a"), dir.join("b")]);
    assert_eq!(none.engines().unwrap(), default_list());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_model_entry_names_itself_after_its_folder() {
    let list =
        parse("[[engine]]\ntype = \"model\"\nmodel_dir = \"/nix/store/x/parakeet-v3\"").unwrap();
    assert_eq!(list[0].name, "parakeet-v3");
    assert!(
        parse("[[engine]]\ntype = \"model\"")
            .unwrap_err()
            .contains("model_dir")
    );
}
