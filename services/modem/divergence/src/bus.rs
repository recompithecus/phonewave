//! `org.divergence.Usage1` on `/org/divergence`: the SIM's cycle and its
//! use, read live, with PropertiesChanged when they change. Sizes are bytes,
//! times Unix seconds; a cycle runs from `CycleStart` up to `CycleEnd`.
//!
//! The warning and the limit are the SIM's: `WarningBytes`, `LimitBytes`,
//! `State`, their setters, `AddToLimit`, `OverrideCycle` and signals
//! for the notifier. The daemon acts on them (`daemon.rs`).

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, interface};

use crate::book::{Book, CycleUse, Daily, KEEP_CYCLES};
use crate::calendar::{SystemZone, Zone};
use crate::cycle::CycleDay;
use crate::dmail::Link;
use crate::guard::{Guard, Limits, State};
use crate::names::{BUS_NAME, PATH};
use crate::{polkit, store, sysfs};

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.divergence.Error")]
pub enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    InvalidArgs(String),
    /// No SIM is known: nothing to set.
    NoSim(String),
    NotAuthorized(String),
    Failed(String),
}

/// What the daemon and the bus share: the book and what dmail says.
pub struct Shared {
    pub book: Book,
    pub link: Link,
    /// The book changed since the last save.
    pub dirty: bool,
    /// The fastest the link went, bytes per second, since the start.
    pub peak: u64,
    dir: PathBuf,
    published: Option<Snapshot>,
}

pub type Handle = Arc<Mutex<Shared>>;

/// The properties' values at one moment.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Snapshot {
    interface: String,
    sim: String,
    cycle_start: i64,
    cycle_end: i64,
    cycle_day: u8,
    used: (u64, u64),
    total: u64,
    daily: Daily,
    limits: Limits,
    state: &'static str,
}

impl Shared {
    pub fn new(book: Book, dir: PathBuf) -> Self {
        Self {
            book,
            link: Link::default(),
            dirty: false,
            peak: 0,
            dir,
            published: None,
        }
    }

    /// The current SIM's cycle now.
    pub fn usage(&self) -> CycleUse {
        self.book
            .usage(&self.link.sim, sysfs::wall_clock(), &SystemZone)
    }

    /// The current SIM's state against its warning and limit.
    pub fn state(&self) -> State {
        self.book
            .state(&self.link.sim, sysfs::wall_clock(), &SystemZone)
    }

    fn daily(&self) -> Daily {
        self.book.daily(&self.link.sim, &sysfs::now(), &SystemZone)
    }

    fn snapshot(&self) -> Snapshot {
        let u = self.usage();
        Snapshot {
            interface: self.link.interface.clone(),
            sim: self.link.sim.clone(),
            cycle_start: SystemZone.start_of(u.cycle.start),
            cycle_end: SystemZone.start_of(u.cycle.end),
            cycle_day: self.book.cycle_day(&self.link.sim).get(),
            used: (u.counted.rx, u.counted.tx),
            total: u.total,
            daily: self.daily(),
            limits: self.book.limits(&self.link.sim),
            state: self.state().as_str(),
        }
    }

    /// The properties that changed since the last call.
    fn take_changes(&mut self) -> Changes {
        let now = self.snapshot();
        let changes = Changes::between(self.published.as_ref(), &now);
        self.published = Some(now);
        changes
    }

    pub fn save(&mut self) -> io::Result<()> {
        store::save(&self.dir, &self.book)?;
        self.dirty = false;
        Ok(())
    }
}

/// Which properties to announce.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Changes {
    interface: bool,
    sim: bool,
    cycle: bool,
    cycle_day: bool,
    used: bool,
    day_used: bool,
    day_allowance: bool,
    has_day_allowance: bool,
    warning: bool,
    limit: bool,
    state: bool,
}

impl Changes {
    fn between(old: Option<&Snapshot>, new: &Snapshot) -> Self {
        let Some(old) = old else {
            return Self::default();
        };
        Self {
            interface: old.interface != new.interface,
            sim: old.sim != new.sim,
            cycle: (old.cycle_start, old.cycle_end) != (new.cycle_start, new.cycle_end),
            cycle_day: old.cycle_day != new.cycle_day,
            used: (old.used, old.total) != (new.used, new.total),
            day_used: old.daily.used != new.daily.used,
            day_allowance: old.daily.allowance.unwrap_or_default()
                != new.daily.allowance.unwrap_or_default(),
            has_day_allowance: old.daily.allowance.is_some() != new.daily.allowance.is_some(),
            warning: old.limits.warning != new.limits.warning,
            limit: old.limits.limit != new.limits.limit,
            state: old.state != new.state,
        }
    }
}

pub struct Usage {
    shared: Handle,
    /// Tells the daemon a setting changed, so it acts on it.
    wake: async_channel::Sender<()>,
}

impl Usage {
    fn lock(&self) -> MutexGuard<'_, Shared> {
        lock(&self.shared)
    }

    /// The caller may change a setting of the SIM in use; its key.
    async fn may_change(&self, conn: &Connection, header: &Header<'_>) -> Result<String, Error> {
        let sender = header
            .sender()
            .ok_or_else(|| Error::NotAuthorized("no sender".into()))?;
        if !polkit::may_configure(conn, sender).await? {
            return Err(Error::NotAuthorized(
                "only the active user changes data usage settings".into(),
            ));
        }
        let sim = self.lock().link.sim.clone();
        if sim.is_empty() {
            return Err(Error::NoSim("no SIM is known".into()));
        }
        Ok(sim)
    }

    /// Saves the book after a change of setting, and announces it.
    async fn changed(&self, emitter: &SignalEmitter<'_>) -> Result<(), Error> {
        let changes = {
            let mut s = self.lock();
            s.save()
                .map_err(|e| Error::Failed(format!("saving: {e}")))?;
            s.take_changes()
        };
        Ok(emit(self, emitter, changes).await?)
    }

    /// Changes the guard of the SIM in use, if the caller may.
    async fn set_guard(
        &self,
        conn: &Connection,
        header: &Header<'_>,
        emitter: &SignalEmitter<'_>,
        what: &str,
        change: impl FnOnce(&mut Guard, &mut Limits, u64) + Send,
    ) -> Result<(), Error> {
        let sim = self.may_change(conn, header).await?;
        {
            let mut s = self.lock();
            s.book.guard(&sim, sysfs::wall_clock(), &SystemZone, change);
            let l = s.book.limits(&sim);
            eprintln!(
                "{}: {what}: warning {}, limit {}",
                crate::names::DAEMON,
                l.warning,
                l.limit
            );
        }
        self.changed(emitter).await?;
        // Full only while the daemon has a wake-up waiting already.
        let _ = self.wake.try_send(());
        Ok(())
    }
}

/// The shared state, also after a panic elsewhere: it holds only counts.
pub fn lock(shared: &Handle) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

fn row(u: &CycleUse) -> (i64, i64, u64, u64, u64) {
    (
        SystemZone.start_of(u.cycle.start),
        SystemZone.start_of(u.cycle.end),
        u.counted.rx,
        u.counted.tx,
        u.total,
    )
}

#[interface(name = "org.divergence.Usage1")]
impl Usage {
    /// The link counted, dmail's `Data1.Interface`; empty while no data
    /// session is up.
    #[zbus(property)]
    fn interface(&self) -> String {
        self.lock().link.interface.clone()
    }

    /// The SIM counted: dmail's `Modem1.SimId` once it has one, until then
    /// `msisdn:` and the SIM's number, or `slot:` and its slot. Empty while
    /// the SIM is not known.
    #[zbus(property)]
    fn sim(&self) -> String {
        self.lock().link.sim.clone()
    }

    /// The open cycle's first moment, local midnight.
    #[zbus(property)]
    fn cycle_start(&self) -> i64 {
        self.lock().snapshot().cycle_start
    }

    /// The next cycle's first moment.
    #[zbus(property)]
    fn cycle_end(&self) -> i64 {
        self.lock().snapshot().cycle_end
    }

    /// The day of the month cycles start on, 1-31; in a shorter month, its
    /// last day.
    #[zbus(property)]
    fn cycle_day(&self) -> u8 {
        let s = self.lock();
        s.book.cycle_day(&s.link.sim).get()
    }

    /// Received and sent this cycle, as counted by the phone.
    #[zbus(property)]
    fn used(&self) -> (u64, u64) {
        let u = self.lock().usage();
        (u.counted.rx, u.counted.tx)
    }

    /// This cycle's total with the carrier's correction (`CorrectUsed`):
    /// what a limit counts.
    #[zbus(property)]
    fn total(&self) -> u64 {
        self.lock().usage().total
    }

    /// Bytes since local midnight, without carrier corrections.
    #[zbus(property)]
    fn day_used(&self) -> u64 {
        self.lock().daily().used
    }

    /// The full day's share, or zero when HasDayAllowance is false.
    #[zbus(property)]
    fn day_allowance(&self) -> u64 {
        self.lock().daily().allowance.unwrap_or_default()
    }

    #[zbus(property)]
    fn has_day_allowance(&self) -> bool {
        self.lock().daily().allowance.is_some()
    }

    /// Saved for this SIM. Cycles are sums of days, so the open cycle and
    /// the earlier ones are counted from the new day at once.
    async fn set_cycle_day(
        &self,
        day: u8,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), Error> {
        let Some(day) = CycleDay::new(day) else {
            return Err(Error::InvalidArgs(format!(
                "a cycle day is 1 to 31, not {day}"
            )));
        };
        let sim = self.may_change(conn, &header).await?;
        if self.lock().book.set_cycle_day(&sim, day) {
            self.changed(&emitter).await?;
            let _ = self.wake.try_send(());
        }
        Ok(())
    }

    /// Sets this cycle's total to the carrier's figure; bytes counted from
    /// now on add to it. Ends with the cycle.
    async fn correct_used(
        &self,
        bytes: u64,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), Error> {
        let sim = self.may_change(conn, &header).await?;
        self.lock()
            .book
            .correct(&sim, bytes, sysfs::wall_clock(), &SystemZone);
        self.changed(&emitter).await?;
        // The new total may reach the warning or the limit.
        let _ = self.wake.try_send(());
        Ok(())
    }

    /// The warning of the SIM in use, in bytes of `Total`; 0 for none.
    #[zbus(property)]
    fn warning_bytes(&self) -> u64 {
        let s = self.lock();
        s.book.limits(&s.link.sim).warning
    }

    /// The limit of the SIM in use, in bytes of `Total`; 0 for none. At the
    /// limit mobile data goes off once per cycle. Kept while `State` is
    /// `overridden`, for a client to show.
    #[zbus(property)]
    fn limit_bytes(&self) -> u64 {
        let s = self.lock();
        s.book.limits(&s.link.sim).limit
    }

    /// `ok`; `warning`: at or past the warning; `cut`: the limit took
    /// mobile data down; `reached`: the limit was reached and mobile data
    /// is still on; `overridden`: turned on after the limit, no limit until
    /// the cycle ends.
    #[zbus(property)]
    fn state(&self) -> String {
        self.lock().state().as_str().into()
    }

    /// Saved for this SIM. A warning above the total warns again.
    async fn set_warning_bytes(
        &self,
        bytes: u64,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), Error> {
        self.set_guard(conn, &header, &emitter, "warning set", |g, l, total| {
            g.set_warning(l, bytes, total)
        })
        .await
    }

    /// Saved for this SIM. A limit at or below the total cuts off at once;
    /// one above it, or none, re-arms the cut-off and turns data back on if
    /// the limit had turned it off.
    async fn set_limit_bytes(
        &self,
        bytes: u64,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), Error> {
        self.set_guard(conn, &header, &emitter, "limit set", |g, l, total| {
            g.set_limit(l, bytes, total)
        })
        .await
    }

    /// "Add 1 GB": the limit becomes `bytes` above the total (or above the
    /// old limit, if higher), the cut-off is armed again, and data comes back
    /// on if the limit had turned it off.
    async fn add_to_limit(
        &self,
        bytes: u64,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), Error> {
        if bytes == 0 {
            return Err(Error::InvalidArgs("add more than 0 bytes".into()));
        }
        self.set_guard(conn, &header, &emitter, "limit raised", |g, l, total| {
            g.add_to_limit(l, bytes, total)
        })
        .await
    }

    /// "Turn on anyway": no limit until the cycle ends, and data back on if
    /// the limit had turned it off. `LimitBytes` stays.
    async fn override_cycle(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), Error> {
        self.set_guard(
            conn,
            &header,
            &emitter,
            "no limit until the cycle ends",
            |g, _, _| g.override_cycle(),
        )
        .await
    }

    #[zbus(signal)]
    pub async fn day_passed(e: &SignalEmitter<'_>, allowance: u64, used: u64) -> zbus::Result<()>;

    /// The total reached the warning, once per cycle.
    #[zbus(signal)]
    pub async fn warning_reached(e: &SignalEmitter<'_>, used: u64) -> zbus::Result<()>;

    /// The total reached the limit. `cut`: mobile data went down within 10
    /// seconds; false if dmail refused or the session stayed up.
    #[zbus(signal)]
    pub async fn limit_reached(e: &SignalEmitter<'_>, used: u64, cut: bool) -> zbus::Result<()>;

    /// The open cycle's days with traffic, oldest first: the day's first
    /// moment, received, sent. Bytes that wait for the clock are in `Used`
    /// but on no day yet.
    fn list_days(&self) -> Vec<(i64, u64, u64)> {
        let s = self.lock();
        s.book
            .days(&s.link.sim, sysfs::wall_clock(), &SystemZone)
            .into_iter()
            .map(|(day, b)| (SystemZone.start_of(day), b.rx, b.tx))
            .collect()
    }

    /// A SIM's cycles, newest first, the open one included: start, end,
    /// received, sent, total. `sim` empty: the SIM in use; `limit` 0: all
    /// kept (13).
    fn list_cycles(&self, sim: String, limit: u32) -> Vec<(i64, i64, u64, u64, u64)> {
        let s = self.lock();
        let sim = if sim.is_empty() {
            s.link.sim.clone()
        } else {
            sim
        };
        let limit = if limit == 0 {
            KEEP_CYCLES
        } else {
            limit as usize
        };
        s.book
            .cycles(&sim, limit, sysfs::wall_clock(), &SystemZone)
            .iter()
            .map(row)
            .collect()
    }
}

async fn emit(iface: &Usage, e: &SignalEmitter<'_>, c: Changes) -> zbus::Result<()> {
    if c.interface {
        iface.interface_changed(e).await?;
    }
    if c.sim {
        iface.sim_changed(e).await?;
    }
    if c.cycle {
        iface.cycle_start_changed(e).await?;
        iface.cycle_end_changed(e).await?;
    }
    if c.cycle_day {
        iface.cycle_day_changed(e).await?;
    }
    if c.used {
        iface.used_changed(e).await?;
        iface.total_changed(e).await?;
    }
    if c.day_used {
        iface.day_used_changed(e).await?;
    }
    if c.day_allowance {
        iface.day_allowance_changed(e).await?;
    }
    if c.has_day_allowance {
        iface.has_day_allowance_changed(e).await?;
    }
    if c.warning {
        iface.warning_bytes_changed(e).await?;
    }
    if c.limit {
        iface.limit_bytes_changed(e).await?;
    }
    if c.state {
        iface.state_changed(e).await?;
    }
    Ok(())
}

pub async fn day_passed(conn: &Connection, allowance: u64, used: u64) -> zbus::Result<()> {
    Usage::day_passed(&SignalEmitter::new(conn, PATH)?, allowance, used).await
}

/// Emits `WarningReached`.
pub async fn warning_reached(conn: &Connection, used: u64) -> zbus::Result<()> {
    Usage::warning_reached(&SignalEmitter::new(conn, PATH)?, used).await
}

/// Emits `LimitReached`.
pub async fn limit_reached(conn: &Connection, used: u64, cut: bool) -> zbus::Result<()> {
    Usage::limit_reached(&SignalEmitter::new(conn, PATH)?, used, cut).await
}

/// Serves `Usage1` and takes the bus name. A change of setting sends on
/// `wake`.
pub async fn serve(shared: Handle, wake: async_channel::Sender<()>) -> zbus::Result<Connection> {
    lock(&shared).take_changes();
    zbus::connection::Builder::system()?
        .serve_at(PATH, Usage { shared, wake })?
        .name(BUS_NAME)?
        .build()
        .await
}

/// Announces what changed since the last time.
pub async fn publish(conn: &Connection, shared: &Handle) -> zbus::Result<()> {
    let changes = lock(shared).take_changes();
    if changes == Changes::default() {
        return Ok(());
    }
    let iface = conn.object_server().interface::<_, Usage>(PATH).await?;
    emit(&*iface.get().await, iface.signal_emitter(), changes).await
}

#[cfg(test)]
mod tests {
    use zbus::object_server::Interface;

    use super::*;
    use crate::names;

    #[test]
    fn the_names_zbus_needs_as_literals_match_names_rs() {
        assert_eq!(Usage::name().as_str(), names::INTERFACE);
        let e = Error::NoSim("x".into());
        let name = zbus::DBusError::name(&e);
        assert_eq!(name.as_str(), format!("{}.NoSim", names::ERROR_PREFIX));
    }

    #[test]
    fn the_packaging_uses_the_names() {
        let unit = include_str!("../packaging/divergence.service");
        assert!(unit.contains(&format!("BusName={}", names::BUS_NAME)));
        assert!(unit.contains(&format!("StateDirectory={}", names::DAEMON)));
        let policy = include_str!("../packaging/org.divergence.conf");
        assert!(policy.contains(&format!("own=\"{}\"", names::BUS_NAME)));
        assert!(policy.contains(&format!("send_destination=\"{}\"", names::BUS_NAME)));
        let actions = include_str!("../packaging/org.divergence.policy");
        assert!(actions.contains(&format!("<action id=\"{}\">", names::CONFIGURE_ACTION)));
        assert!(names::STATE_DIR.ends_with(names::DAEMON));
    }

    #[test]
    fn only_changed_properties_are_announced() {
        let a = Snapshot {
            interface: "cell0".into(),
            sim: "s".into(),
            cycle_start: 1,
            cycle_end: 2,
            cycle_day: 1,
            used: (10, 5),
            total: 15,
            daily: Daily::default(),
            limits: Limits::default(),
            state: "ok",
        };
        assert_eq!(Changes::between(None, &a), Changes::default());
        assert_eq!(Changes::between(Some(&a), &a), Changes::default());
        let more = Snapshot {
            used: (20, 5),
            total: 25,
            ..a.clone()
        };
        assert_eq!(
            Changes::between(Some(&a), &more),
            Changes {
                used: true,
                ..Changes::default()
            }
        );
        let down = Snapshot {
            interface: String::new(),
            ..a.clone()
        };
        assert!(Changes::between(Some(&a), &down).interface);
        let cut = Snapshot {
            state: "cut",
            ..a.clone()
        };
        assert_eq!(
            Changes::between(Some(&a), &cut),
            Changes {
                state: true,
                ..Changes::default()
            }
        );
    }
}
