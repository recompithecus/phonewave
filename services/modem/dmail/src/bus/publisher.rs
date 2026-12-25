use super::*;
use async_channel::Receiver;

/// The publisher: applies the core's changes one by one.
pub(super) async fn publish(conn: Connection, changes: Receiver<Out>) {
    while let Ok(out) = changes.recv().await {
        if let Err(e) = apply(&conn, out).await {
            eprintln!("dmail: publishing: {e}");
        }
    }
}

async fn apply(conn: &Connection, out: Out) -> zbus::Result<()> {
    let server = conn.object_server();
    match out {
        Out::Modem(p) => apply_modem(conn, p).await?,
        Out::Data(p) => {
            let iface = server.interface::<_, Data>(PATH).await?;
            let mut d = iface.get_mut().await;
            let old = std::mem::replace(&mut d.props, p.clone());
            let e = iface.signal_emitter();
            if old.enabled != p.enabled {
                d.enabled_changed(e).await?;
            }
            if old.state != p.state {
                d.state_changed(e).await?;
            }
            if old.interface != p.interface {
                d.interface_changed(e).await?;
            }
            if old.apn != p.apn {
                d.apn_changed(e).await?;
            }
            if old.address != p.address {
                d.address_changed(e).await?;
            }
            if old.address6 != p.address6 {
                d.address6_changed(e).await?;
            }
            if old.dns != p.dns {
                d.dns_changed(e).await?;
            }
            if old.mtu != p.mtu {
                d.mtu_changed(e).await?;
            }
            if old.since != p.since {
                d.since_changed(e).await?;
            }
            if old.retry_at != p.retry_at {
                d.retry_at_changed(e).await?;
            }
            if old.drops != p.drops {
                d.drops_changed(e).await?;
            }
            if old.last_failure != p.last_failure {
                d.last_failure_changed(e).await?;
            }
        }
        Out::Calls(calls) => {
            let iface = server.interface::<_, Voice>(PATH).await?;
            let mut v = iface.get_mut().await;
            if v.calls != calls {
                v.calls = calls;
                v.calls_changed(iface.signal_emitter()).await?;
            }
        }
        Out::DeliveryReports(enabled) => {
            let iface = server.interface::<_, Messages>(PATH).await?;
            let mut m = iface.get_mut().await;
            if m.delivery_reports != enabled {
                m.delivery_reports = enabled;
                m.delivery_reports_changed(iface.signal_emitter()).await?;
            }
        }
        Out::MessageReceived(id, peer) => {
            let e = SignalEmitter::new(conn, PATH)?;
            Messages::message_received(&e, id, &peer).await?;
        }
        Out::MessageChanged(id, state) => {
            let e = SignalEmitter::new(conn, PATH)?;
            Messages::message_changed(&e, id, &state).await?;
        }
        Out::MmsNoticeChanged(id, peer, state) => {
            let e = SignalEmitter::new(conn, PATH)?;
            Messages::mms_notice_changed(&e, &id, &peer, state).await?;
        }
        Out::CallEnded(c) => {
            let e = SignalEmitter::new(conn, PATH)?;
            Voice::call_ended(&e, c.0, &c.1, &c.2, c.4).await?;
        }
        Out::CallLogged(id) => {
            let e = SignalEmitter::new(conn, PATH)?;
            Voice::call_logged(&e, id).await?;
        }
        Out::ContactsChanged => {
            let e = SignalEmitter::new(conn, PATH)?;
            Contacts::changed(&e).await?;
        }
        Out::Location(p) => {
            let iface = server.interface::<_, Location>(PATH).await?;
            let mut l = iface.get_mut().await;
            let old = std::mem::replace(&mut l.props, p.clone());
            let e = iface.signal_emitter();
            if old.state != p.state {
                l.state_changed(e).await?;
            }
            // Accuracies first: a client that keeps them has the fix's own
            // when Position changes.
            if old.fix != p.fix {
                l.accuracies_changed(e).await?;
                l.position_changed(e).await?;
            }
            if old.satellites != p.satellites {
                l.satellites_changed(e).await?;
            }
            if old.satellites_used != p.satellites_used {
                l.satellites_used_changed(e).await?;
            }
            if old.satellites_tracked != p.satellites_tracked {
                l.satellites_tracked_changed(e).await?;
            }
        }
    }
    Ok(())
}

async fn apply_modem(conn: &Connection, p: ModemProps) -> zbus::Result<()> {
    let server = conn.object_server();
    let iface = server.interface::<_, Modem>(PATH).await?;
    let mut m = iface.get_mut().await;
    let old = std::mem::replace(&mut m.props, p.clone());
    let e = iface.signal_emitter();
    if old.state != p.state {
        m.state_changed(e).await?;
    }
    if old.technology != p.technology {
        m.technology_changed(e).await?;
    }
    if old.signal != p.signal {
        m.signal_changed(e).await?;
    }
    if old.operator != p.operator {
        m.operator_changed(e).await?;
    }
    if old.roaming != p.roaming {
        m.roaming_changed(e).await?;
    }
    if old.pin_retries != p.pin_retries {
        m.pin_retries_changed(e).await?;
    }
    if old.sim_slot != p.sim_slot {
        m.sim_slot_changed(e).await?;
    }
    if old.number != p.number {
        m.number_changed(e).await?;
    }
    if old.attached != p.attached {
        m.attached_changed(e).await?;
    }
    if old.ims != p.ims {
        m.ims_changed(e).await?;
    }
    if old.radio_powered != p.radio_powered {
        m.radio_powered_changed(e).await?;
    }
    if old.last_reject != p.last_reject {
        m.last_reject_changed(e).await?;
    }
    Ok(())
}
