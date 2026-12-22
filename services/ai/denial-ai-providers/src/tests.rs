use super::*;
use tempfile::TempDir;
const FILE: &str = r#"version=1
[[provider]]
id='aka'
kind='openai-compatible'
base_url='http://aka.x.ts.net:8000/v1'
reach='devices'
key='secret-service:denial-ai/aka'
offers.speech=['whisper','small']
offers.ocr=['olmocr']
[[provider]]
id='phone-cpu'
kind='on-device'
runtime='cpu'
offers.ocr=['cpu']
[[provider]]
id='cloud'
kind='openai-compatible'
base_url='https://example.org/v1'
offers.ocr=['remote']
[capability.speech]
routes=[{provider='aka',model='whisper'},{provider='phone-cpu',model='local'},{provider='cloud',model='speech'}]
[capability.ocr]
"#;
fn parse(s: &str, d: &TempDir) -> Registry {
    Registry::parse(s, d.path().into()).unwrap()
}
fn request(context: Option<Context>) -> Request {
    Request {
        context,
        interactive: true,
        service: Service::Speech,
    }
}
fn speech(r: &Registry) -> Plan<'_> {
    r.resolve(
        Capability::Speech,
        request(None),
        Network::Online,
        |_| Ok(()),
        |_, _| Access::Ready,
    )
    .unwrap()
}
#[test]
fn defaults_and_order() {
    let d = TempDir::new().unwrap();
    let r = parse(FILE, &d);
    let plan = speech(&r);
    assert_eq!(
        plan.routes().iter().map(|r| r.id()).collect::<Vec<_>>(),
        ["aka/whisper", "phone-cpu/local"]
    );
    assert_eq!(plan.routes()[0].timeout_ms, Some(8000));
    assert_eq!(plan.skipped()[0].1, Skip::NotAllowed);
    assert_eq!(r.order(Capability::Ocr)[0].id(), "phone-cpu/cpu");
    assert_eq!(
        r.limit(Capability::PrivateDetails, None).unwrap(),
        Reach::Phone
    );
    assert!(
        r.limit(Capability::Speech, Some(Context::MarkupRedact))
            .is_err()
    );
}
#[test]
fn stricter_wins_both_ways() {
    let d = TempDir::new().unwrap();
    let r = parse(FILE, &d);
    for (task, context) in [
        (Capability::Speech, Context::PasswordField),
        (Capability::Ocr, Context::MarkupRedact),
    ] {
        let p = r
            .resolve(
                task,
                request(Some(context)),
                Network::Online,
                |_| Ok(()),
                |_, _| panic!(),
            )
            .unwrap();
        assert_eq!(p.routes().len(), 1);
        assert_eq!(p.routes()[0].reach, Reach::Phone);
    }
    let r = parse(&format!("{FILE}contexts={{markup-redact='cloud'}}"), &d);
    assert_eq!(
        r.limit(Capability::Ocr, Some(Context::MarkupRedact))
            .unwrap(),
        Reach::Devices
    );
    let r = parse(
        &format!("{FILE}ceiling='cloud'\ncontexts={{markup-redact='devices'}}"),
        &d,
    );
    assert_eq!(
        r.limit(Capability::Ocr, Some(Context::MarkupRedact))
            .unwrap(),
        Reach::Devices
    );
    assert_eq!(r.limit(Capability::Ocr, None).unwrap(), Reach::Cloud);
}
#[test]
fn policy_errors_never_echo_keys() {
    let d = TempDir::new().unwrap();
    for s in [
        FILE.replace("secret-service:denial-ai/aka", "plaintext"),
        FILE.replace("aka.x.ts.net", "aka.x.ts.net.example.org"),
        FILE.replace("aka.x.ts.net", "100.128.0.1"),
        FILE.replace("devices", "phone"),
        FILE.replace("version=1", "version=2"),
        FILE.replace("phone-cpu", "../bad"),
        FILE.replace("capability.speech", "capability.photo-search"),
        format!("{FILE}contexts={{typo='cloud'}}"),
    ] {
        let e = Registry::parse(&s, d.path().into()).err().unwrap();
        assert!(!format!("{e:?}").contains("plaintext"));
    }
    let r = parse(
        &FILE
            .replace("aka.x.ts.net", "100.64.0.1")
            .replace("denial-ai/aka", "speechd/gpu-host"),
        &d,
    );
    assert_eq!(speech(&r).routes().len(), 2);
}
#[test]
fn no_network_no_key_lookup() {
    let d = TempDir::new().unwrap();
    let r = parse(FILE, &d);
    let p = r
        .resolve(
            Capability::Speech,
            request(None),
            Network::Offline,
            |r| {
                if r.reach == Reach::Phone {
                    Err(Fit::NotInstalled)
                } else {
                    Ok(())
                }
            },
            |_, _| panic!(),
        )
        .unwrap();
    assert!(p.routes().is_empty());
    assert_eq!(p.skipped()[0].1, Skip::Offline);
    assert_eq!(p.skipped()[1].1, Skip::CantRun(Fit::NotInstalled));
}
#[test]
fn metered_is_soft_not_an_override_for_locked_keys() {
    let d = TempDir::new().unwrap();
    let r = parse(&FILE.replace("reach='devices'", "skip_on_metered=true"), &d);
    let plan = r
        .resolve(
            Capability::Speech,
            request(None),
            Network::Metered,
            |_| Ok(()),
            |_, _| panic!(),
        )
        .unwrap();
    assert_eq!(plan.skipped()[0].1, Skip::Metered);
    for ready in [true, false] {
        let p = r
            .resolve(
                Capability::Speech,
                request(None),
                Network::Metered,
                |r| {
                    if r.reach == Reach::Phone {
                        Err(Fit::TooSlow)
                    } else {
                        Ok(())
                    }
                },
                |_, _| if ready { Access::Ready } else { Access::Locked },
            )
            .unwrap();
        assert_eq!(p.routes().len(), usize::from(ready));
    }
}
#[test]
fn decline_shared_until_unlock_background_never_prompts() {
    let d = TempDir::new().unwrap();
    let r = parse(FILE, &d);
    let p = r
        .resolve(
            Capability::Speech,
            request(None),
            Network::Online,
            |_| Ok(()),
            |key, win| {
                assert_eq!(key.account, "aka");
                assert_eq!(win, Some("denial:app=dev.denial.Speech;for=aka"));
                Access::Declined
            },
        )
        .unwrap();
    assert_eq!(p.skipped()[0].1, Skip::KeyringLocked);
    let r = parse(FILE, &d);
    for (interactive, prompt) in [(true, false), (false, false), (true, true)] {
        r.resolve(
            Capability::Speech,
            Request {
                interactive,
                ..request(None)
            },
            Network::Online,
            |_| Ok(()),
            |_, win| {
                assert_eq!(win.is_some(), prompt);
                Access::Locked
            },
        )
        .unwrap();
        r.reset_decline().unwrap();
    }
}
#[test]
fn history_one_record_per_request() {
    let d = TempDir::new().unwrap();
    let r = parse(FILE, &d);
    let mut p = speech(&r);
    p.failed(Failure::Unreachable).unwrap();
    p.report(90).unwrap();
    let r = parse(FILE, &d);
    assert_eq!(speech(&r).skipped()[0].1, Skip::CoolingDown);
    let h = r.history(Capability::Speech).unwrap();
    assert_eq!(h.recent.len(), 1);
    assert_eq!(
        h.recent[0].skipped,
        [("aka/whisper".into(), Skip::Failed(Failure::Unreachable))]
    );
    for n in 0..12 {
        let mut p = speech(&r);
        p.failed(Failure::Engine).unwrap();
        p.report(n).unwrap();
    }
    let h = r.history(Capability::Speech).unwrap();
    assert_eq!(h.recent.len(), 10);
    assert_eq!(h.recent[0].elapsed_ms, 11);
    assert_eq!(h.last_used.unwrap().served.unwrap(), "phone-cpu/local");
    assert!(r.history(Capability::Ocr).unwrap().recent.is_empty());
    let bytes = std::fs::read_to_string(d.path().join("denial-ai/history-Speech.json")).unwrap();
    assert!(!bytes.contains("secret-service") && !bytes.contains("ts.net"));
}
#[test]
fn simultaneous_writers_keep_all_records() {
    let d = TempDir::new().unwrap();
    let r = parse(FILE, &d);
    std::thread::scope(|scope| {
        for n in 0..10 {
            let registry = &r;
            scope.spawn(move || speech(registry).report(n).unwrap());
        }
    });
    let mut elapsed: Vec<_> = r
        .history(Capability::Speech)
        .unwrap()
        .recent
        .iter()
        .map(|x| x.elapsed_ms)
        .collect();
    elapsed.sort();
    assert_eq!(elapsed, (0..10).collect::<Vec<_>>());
}
#[test]
fn shared_rate_limit_skips_ocr_too() {
    let d = TempDir::new().unwrap();
    let r = parse(FILE, &d);
    let mut p = speech(&r);
    p.failed(Failure::RateLimited { retry_at: u64::MAX })
        .unwrap();
    let q = r
        .resolve(
            Capability::Ocr,
            request(None),
            Network::Online,
            |_| Ok(()),
            |_, _| panic!(),
        )
        .unwrap();
    assert_eq!(q.skipped()[0].1, Skip::CoolingDown);
}
#[test]
fn config_loader() {
    use std::{fs, process::Command};
    if let Some(root) = std::env::var_os("DENIAL_AI_TEST_CHILD") {
        let path = std::path::PathBuf::from(root).join("denial/ai-providers.toml");
        assert!(Registry::load().unwrap().is_none());
        fs::create_dir(path.parent().unwrap()).unwrap();
        fs::write(&path, FILE).unwrap();
        let r = Registry::load().unwrap().unwrap();
        assert_eq!(speech(&r).routes().len(), 2);
        fs::write(&path, "version=0").unwrap();
        assert!(Registry::load().is_err());
        return;
    }
    for xdg in [false, true] {
        let d = TempDir::new().unwrap();
        let config = d.path().join(if xdg { "xdg" } else { ".config" });
        fs::create_dir(&config).unwrap();
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.args(["--exact", "tests::config_loader"])
            .env("HOME", d.path())
            .env("XDG_RUNTIME_DIR", d.path())
            .env("DENIAL_AI_TEST_CHILD", &config)
            .env_remove("XDG_CONFIG_HOME");
        if xdg {
            c.env("XDG_CONFIG_HOME", &config);
        }
        assert!(c.status().unwrap().success());
    }
}
#[test]
fn builtins_need_no_provider_record() {
    let d = TempDir::new().unwrap();
    let r = parse(
        "version=1\n[capability.ocr]\nroutes=[{provider='phone-npu',model='paddle'}]",
        &d,
    );
    assert_eq!(r.order(Capability::Ocr)[0].reach, Reach::Phone);
}
