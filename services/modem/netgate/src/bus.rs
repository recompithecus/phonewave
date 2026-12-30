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

pub struct Service {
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
    fn save(&mut self, next: Policy) -> fdo::Result<()> {
        let tmp = self.file.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec(&next).map_err(failure)?).map_err(failure)?;
        self.filter.set_policy(&next).map_err(failure)?;
        if let Err(err) = fs::rename(tmp, &self.file) {
            self.filter.set_policy(&self.policy).map_err(failure)?;
            return Err(failure(err));
        }
        self.policy = next;
        Ok(())
    }
    pub async fn dropped(&mut self, id: u64, emitter: &SignalEmitter<'_>) -> anyhow::Result<()> {
        if let Some(app) = self.filter.apps.registered.get(&id).cloned()
            && !self.policy.notified.contains(&app)
            && self.policy.blocked(&self.filter.apps).contains(&id)
        {
            let mut next = self.policy.clone();
            next.notified.insert(app.clone());
            self.save(next)?;
            Self::background_blocked(emitter, &app).await?;
        }
        Ok(())
    }
    pub fn disconnect(&mut self, name: &str) {
        if self.reporter.as_deref() == Some(name) {
            self.filter.release();
            self.reporter = None;
        }
    }
}

policy_interface! {
impl Service {
    #[zbus(property)]
    fn data_saver(&self) -> bool { self.policy.data_saver }
    #[zbus(property)]
    fn unrestricted(&self) -> Vec<String> { self.policy.unrestricted.iter().cloned().collect() }

    #[zbus(signal)]
    pub async fn background_blocked(emitter: &SignalEmitter<'_>, app_id: &str) -> zbus::Result<()>;

    async fn set_data_saver(&mut self, enabled: bool, #[zbus(header)] header: Header<'_>, #[zbus(connection)] conn: &Connection, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) -> fdo::Result<()> {
        authorize(conn,&header,None).await?;
        if enabled != self.policy.data_saver {
            self.save(Policy { data_saver: enabled, ..self.policy.clone() })?;
            self.data_saver_changed(&emitter).await?;
        }
        Ok(())
    }
    async fn set_unrestricted(&mut self, app_id: String, allowed: bool, #[zbus(header)] header: Header<'_>, #[zbus(connection)] conn: &Connection, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) -> fdo::Result<()> {
        authorize(conn,&header,None).await?;
        if app_id.is_empty() {return Err(Error::InvalidArgs("Empty app ID".into()));}
        let mut next = self.policy.clone();
        next.notified.remove(&app_id);
        let changed = if allowed {next.unrestricted.insert(app_id)} else {next.unrestricted.remove(&app_id)};
        if changed {
            self.save(next)?;
            self.unrestricted_changed(&emitter).await?;
        }
        Ok(())
    }
    /// One snapshot from a persistent connection. The UID selects the user's app.slice.
    async fn report(&mut self, uid:u32, paths: HashMap<String,String>, foreground: String, #[zbus(header)] header: Header<'_>, #[zbus(connection)] conn: &Connection) -> fdo::Result<()> {
        let sender = authorize(conn,&header,Some(uid)).await?;
        if self.reporter.as_ref().is_some_and(|owner| owner != &sender) {
            return Err(Error::AccessDenied("Another shell is reporting".into()));
        }
        let apps = filter::resolve(uid,paths,foreground).map_err(|e| Error::InvalidArgs(e.to_string()))?;
        self.filter.report(uid, apps, &self.policy).map_err(failure)?;
        self.reporter = Some(sender);
        Ok(())
    }
}
}
