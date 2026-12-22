use denial_ai_providers::{
    SecretRef,
    secrets::{Error, SecretService},
};
use zbus::{blocking::Connection, zvariant::OwnedObjectPath as Path};
#[test]
#[ignore = "only on the isolated test bus"]
fn isolated() {
    assert_eq!(
        std::env::var("TEST_BUS_HOME").unwrap(),
        std::env::var("HOME").unwrap()
    );
    let key = |account: &str| SecretRef {
        service: "denial-ai".into(),
        account: account.into(),
    };
    let service = SecretService;
    assert_eq!(service.resolve(&key("absent"), None), Err(Error::Missing));
    let fixture = key("fixture");
    assert!(
        service
            .resolve(&fixture, None)
            .is_ok_and(|s| s == "test-key")
    );
    let bus = Connection::session().unwrap();
    let proxy = zbus::blocking::Proxy::new(
        &bus,
        "org.freedesktop.secrets",
        "/org/freedesktop/secrets",
        "org.freedesktop.Secret.Service",
    )
    .unwrap();
    let collection: Path = proxy.call("ReadAlias", &("default",)).unwrap();
    let _: (Vec<Path>, Path) = proxy.call("Lock", &(vec![collection],)).unwrap();
    assert_eq!(
        service.resolve(&fixture, None).err(),
        Some(Error::KeyringLocked)
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let _spy = zbus::blocking::connection::Builder::session()
        .unwrap()
        .name("org.gnome.keyring.SystemPrompter")
        .unwrap()
        .serve_at("/org/gnome/keyring/Prompter", Dismiss(tx))
        .unwrap()
        .build()
        .unwrap();
    let win = "denial:app=dev.denial.Markup;for=Fixture";
    assert_eq!(
        service.resolve(&fixture, Some(win)).err(),
        Some(Error::Declined)
    );
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap(),
        "" // GNOME Keyring 50.0 does not forward the hint for Unlock.
    );
}

// Only the fixture implements GCR. The production adapter speaks Secret Service.
struct Dismiss(std::sync::mpsc::Sender<String>);
#[zbus::interface(name = "org.gnome.keyring.internal.Prompter")]
impl Dismiss {
    async fn begin_prompting(
        &self,
        callback: Path,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<()> {
        let changes = std::collections::HashMap::<&str, zbus::zvariant::Value>::new();
        let proxy = zbus::Proxy::new(
            conn,
            header.sender().unwrap().to_owned(),
            callback,
            "org.gnome.keyring.internal.Prompter.Callback",
        )
        .await?;
        conn.executor()
            .spawn(
                async move {
                    async_io::Timer::after(std::time::Duration::from_millis(40)).await;
                    proxy
                        .call_noreply(
                            "PromptReady",
                            &("", changes, std::env::var("TEST_EXCHANGE").unwrap()),
                        )
                        .await
                        .unwrap();
                },
                "ready",
            )
            .detach();
        Ok(())
    }
    async fn perform_prompt(
        &self,
        callback: Path,
        _kind: &str,
        changes: std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
        _exchange: &str,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<()> {
        let hint = changes
            .get("caller-window")
            .and_then(|v| <&str>::try_from(v).ok())
            .expect("caller-window string");
        let _ = self.0.send(hint.into());
        let proxy = zbus::Proxy::new(
            conn,
            header.sender().unwrap().to_owned(),
            callback,
            "org.gnome.keyring.internal.Prompter.Callback",
        )
        .await?;
        proxy.call_noreply("PromptDone", &()).await?;
        Ok(())
    }
    fn stop_prompting(&self, _callback: Path) {}
}
