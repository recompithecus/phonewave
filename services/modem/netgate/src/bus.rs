use crate::{
    filter::{self, Filter},
    policy::Policy,
    polkit,
};
use std::{collections::HashMap, fs, path::PathBuf};
use zbus::{
    Connection,
    fdo::{self, DBusProxy, Error},
    message::Header,
    object_server::SignalEmitter,
};

use crate::{clock, policy::Settings};
use std::time::{Duration, Instant};
type Row = (String, bool, u8, u64, u64, u64, u8);
pub struct Service {
    pub hint: Option<(i64, i64)>,
    pub cycle: (i64, i64),
    pub last: u64,
    pub saved: Instant,
    pub dirty: bool,
    pub online: bool,
    pub filter: Filter,
    pub reporter: Option<String>,
    pub policy: Policy,
    pub file: PathBuf,
}

fn failure(e: impl std::fmt::Display) -> Error {
    Error::Failed(format!("{e:#}"))
}

async fn authorize(
    conn: &Connection,
    header: &Header<'_>,
    target: Option<u32>,
) -> fdo::Result<String> {
    let denied = || Error::AccessDenied("Requires the active session".into());
    let sender = header.sender().ok_or_else(denied)?;
    if !polkit::may_configure(conn, sender).await? {
        return Err(denied());
    }
    if let Some(target) = target {
        let uid = DBusProxy::new(conn)
            .await?
            .get_connection_unix_user(sender.to_owned().into())
            .await?;
        if uid != 0 && uid != target {
            return Err(denied());
        }
    }
    Ok(sender.to_string())
}

impl Service {
    fn save(&mut self) -> anyhow::Result<()> {
        let tmp = self.file.with_extension("tmp");
        let mut f = fs::File::create(&tmp)?;
        serde_json::to_writer(&mut f, &self.policy)?;
        f.sync_all()?;
        fs::rename(tmp, &self.file)?;
        fs::File::open(self.file.parent().unwrap())?.sync_all()?;
        self.saved = Instant::now();
        self.dirty = false;
        Ok(())
    }
    fn rows(&self) -> Vec<Row> {
        self.policy
            .apps
            .iter()
            .map(|(id, a)| {
                let s = &a.settings;
                let [f, b] = a.history.counts(self.cycle);
                let active = self.reporter.is_some()
                    && self.online
                    && self.filter.apps.registered.values().any(|v| v == id);
                let state = a.state(
                    self.cycle.0,
                    !active || self.filter.apps.visible.contains(id),
                    self.policy.data_saver,
                    f.saturating_add(b),
                );
                (
                    id.clone(),
                    s.mobile,
                    s.background,
                    s.limit,
                    f,
                    b,
                    state as u8,
                )
            })
            .collect()
    }
    pub async fn refresh(
        &mut self,
        e: &SignalEmitter<'_>,
        changed: bool,
        flush: bool,
    ) -> anyhow::Result<()> {
        let now = clock::now();
        let cycle = now.cycle(self.hint);
        let counts =
            self.filter
                .collect(&mut self.policy, &now, now.uptime.saturating_sub(self.last))?;
        self.last = now.uptime;
        let update = changed || counts || self.cycle != cycle;
        self.cycle = cycle;
        let mut reached = Vec::new();
        for (id, app) in &mut self.policy.apps {
            let [f, b] = app.history.counts(cycle);
            if app.reached(cycle.0, f.saturating_add(b)) {
                reached.push(id.clone());
            }
        }
        self.dirty |= counts || !reached.is_empty();
        if flush
            || !reached.is_empty()
            || (self.dirty && self.saved.elapsed() >= Duration::from_secs(300))
        {
            self.save()?;
        }
        if update {
            self.filter.apply(&self.policy, cycle)?;
        }
        for id in reached {
            Self::limit_reached(e, &id).await?;
        }
        if update {
            Self::apps_changed(e).await?;
        }
        Ok(())
    }
    pub async fn disconnect(&mut self, name: &str, e: &SignalEmitter<'_>) -> anyhow::Result<()> {
        if self.reporter.as_deref() == Some(name) {
            self.filter.release();
            self.reporter = None;
            self.refresh(e, true, true).await?;
        }
        Ok(())
    }
}
policy_interface! {
    impl Service {
        #[zbus(property)]
        fn data_saver(&self) -> bool {
            self.policy.data_saver
        }
        #[zbus(signal)]
        pub async fn apps_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
        #[zbus(signal)]
        pub async fn limit_reached(emitter: &SignalEmitter<'_>, app_id: &str) -> zbus::Result<()>;
        async fn list_apps(
            &mut self,
            #[zbus(signal_emitter)] e: SignalEmitter<'_>,
        ) -> fdo::Result<Vec<Row>> {
            self.refresh(&e, false, false).await.map_err(failure)?;
            Ok(self.rows())
        }
        async fn set_data_saver(
            &mut self,
            enabled: bool,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] conn: &Connection,
            #[zbus(signal_emitter)] e: SignalEmitter<'_>,
        ) -> fdo::Result<()> {
            authorize(conn, &header, None).await?;
            if enabled != self.policy.data_saver {
                self.policy.data_saver = enabled;
                self.refresh(&e, true, true).await.map_err(failure)?;
                self.data_saver_changed(&e).await?;
            }
            Ok(())
        }
        async fn set_app(
            &mut self,
            app_id: String,
            mobile: bool,
            background: u8,
            limit: u64,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] conn: &Connection,
            #[zbus(signal_emitter)] e: SignalEmitter<'_>,
        ) -> fdo::Result<()> {
            authorize(conn, &header, None).await?;
            if app_id.is_empty() || background > 2 {
                return Err(Error::InvalidArgs(
                    "Expected app ID and background 0, 1 or 2".into(),
                ));
            }
            self.policy.apps.entry(app_id).or_default().set(Settings {
                mobile,
                background,
                limit,
            });
            self.refresh(&e, true, true).await.map_err(failure)
        }
        async fn override_app(
            &mut self,
            id: String,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] conn: &Connection,
            #[zbus(signal_emitter)] e: SignalEmitter<'_>,
        ) -> fdo::Result<()> {
            authorize(conn, &header, None).await?;
            self.refresh(&e, false, false).await.map_err(failure)?;
            let app = self.policy.apps.get_mut(&id)
                .ok_or_else(|| Error::InvalidArgs("Unknown app".into()))?;
            let [front, back] = app.history.counts(self.cycle);
            if !app.lift(self.cycle.0, front.saturating_add(back)) {
                return Err(Error::InvalidArgs("App has not reached its limit".into()));
            }
            self.refresh(&e, true, true).await.map_err(failure)
        }
        async fn report(
            &mut self,
            uid: u32,
            apps: HashMap<String, String>,
            visible: Vec<String>,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] conn: &Connection,
            #[zbus(signal_emitter)] e: SignalEmitter<'_>,
        ) -> fdo::Result<()> {
            let sender = authorize(conn, &header, Some(uid)).await?;
            if self.reporter.as_ref().is_some_and(|owner| owner != &sender) {
                return Err(Error::AccessDenied("Another shell is reporting".into()));
            }
            let apps =
                filter::resolve(uid, apps, visible).map_err(|e| Error::InvalidArgs(e.to_string()))?;
            let old = self.policy.apps.len();
            self.filter.report(uid, apps).map_err(failure)?;
            for id in self.filter.apps.registered.values() {
                self.policy.apps.entry(id.clone()).or_default();
            }
            self.reporter = Some(sender);
            self.refresh(&e, true, old != self.policy.apps.len())
                .await
                .map_err(failure)
        }
    }
}
