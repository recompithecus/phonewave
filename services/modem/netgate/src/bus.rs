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
#[derive(Default)]
pub struct Published {
    rows: Vec<Row>,
    saver: bool,
    last: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Source {
    Event,
    Tick,
}

impl Published {
    fn update(
        &mut self,
        rows: Vec<Row>,
        saver: bool,
        source: Source,
        online: bool,
        now: Instant,
    ) -> bool {
        let immediate = self.saver != saver
            || self.rows.len() != rows.len()
            || self
                .rows
                .iter()
                .zip(&rows)
                .any(|(a, b)| (&a.0, a.1, a.2, a.3, a.6) != (&b.0, b.1, b.2, b.3, b.6));
        let bytes = source == Source::Tick
            && online
            && rows != self.rows
            && self
                .last
                .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(3));
        if !immediate && !bytes {
            return false;
        }
        self.rows = rows;
        self.saver = saver;
        self.last = Some(now);
        true
    }
}

pub struct Service {
    pub published: Published,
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
        source: Source,
        flush: bool,
    ) -> anyhow::Result<()> {
        let now = clock::now();
        let cycle = now.cycle(self.hint);
        let counts =
            self.filter
                .collect(&mut self.policy, &now, now.uptime.saturating_sub(self.last))?;
        self.last = now.uptime;
        let reconcile = source == Source::Event || self.cycle != cycle;
        let pruned = reconcile && self.policy.prune(&self.filter.apps, cycle);
        let update = reconcile || counts;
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
            || pruned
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
        if self.published.update(
            self.rows(),
            self.policy.data_saver,
            source,
            self.online,
            Instant::now(),
        ) || pruned
        {
            Self::apps_changed(e).await?;
        }
        Ok(())
    }
    pub async fn disconnect(&mut self, name: &str, e: &SignalEmitter<'_>) -> anyhow::Result<()> {
        if self.reporter.as_deref() == Some(name) {
            self.filter.release();
            self.reporter = None;
            self.refresh(e, Source::Event, true).await?;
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
        // Reads never collect counters or publish changes, even when called from AppsChanged.
        fn list_apps(&self) -> Vec<Row> {
            self.rows()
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
                self.refresh(&e, Source::Event, true).await.map_err(failure)?;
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
            self.refresh(&e, Source::Event, true).await.map_err(failure)
        }
        async fn override_app(
            &mut self,
            id: String,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] conn: &Connection,
            #[zbus(signal_emitter)] e: SignalEmitter<'_>,
        ) -> fdo::Result<()> {
            authorize(conn, &header, None).await?;
            self.refresh(&e, Source::Event, false).await.map_err(failure)?;
            let app = self.policy.apps.get_mut(&id)
                .ok_or_else(|| Error::InvalidArgs("Unknown app".into()))?;
            let [front, back] = app.history.counts(self.cycle);
            if !app.lift(self.cycle.0, front.saturating_add(back)) {
                return Err(Error::InvalidArgs("App has not reached its limit".into()));
            }
            self.refresh(&e, Source::Event, true).await.map_err(failure)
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
            self.refresh(&e, Source::Event, old != self.policy.apps.len())
                .await
                .map_err(failure)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_are_silent_and_only_online_ticks_announce_bytes() {
        // No mutable receiver, signal emitter or async work in the D-Bus read path.
        let _: fn(&Service) -> Vec<Row> = Service::list_apps;
        let mut published = Published::default();
        let now = Instant::now();
        let rows = |bytes, state| vec![("mail".into(), true, 0, 100, bytes, 0, state)];
        assert!(published.update(rows(0, 0), false, Source::Event, true, now));
        let later = now + Duration::from_secs(4);
        assert!(!published.update(rows(5, 0), false, Source::Event, true, later));
        assert!(!published.update(rows(5, 0), false, Source::Tick, false, later));
        assert!(published.update(rows(5, 0), false, Source::Tick, true, later));
        assert!(!published.update(rows(6, 0), false, Source::Tick, true, later));
        assert!(published.update(rows(100, 3), false, Source::Event, true, later));
        assert!(!published.update(rows(100, 3), false, Source::Event, true, later));
        assert!(published.update(rows(100, 3), true, Source::Event, true, later));
    }
}
