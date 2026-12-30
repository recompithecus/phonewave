use std::{collections::BTreeSet, fs};
use zbus::{Connection, Proxy, zvariant::OwnedObjectPath};

pub const NM: &str = "org.freedesktop.NetworkManager";
pub const DMAIL: &str = "org.dmail";
const ROOT: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";

fn include(indices: &mut BTreeSet<u32>, name: &str) {
    if name.is_empty() || name.contains('/') {
        return;
    }
    if let Ok(text) = fs::read_to_string(format!("/sys/class/net/{name}/ifindex"))
        && let Ok(index) = text.trim().parse()
    {
        indices.insert(index);
    }
}

pub async fn read(conn: &Connection) -> BTreeSet<u32> {
    let mut indices = BTreeSet::new();
    if let Ok(proxy) = Proxy::new(conn, DMAIL, "/org/dmail", "org.dmail.Data1").await
        && proxy.get_property::<String>("State").await.ok().as_deref() == Some("connected")
        && let Ok(name) = proxy.get_property::<String>("Interface").await
    {
        include(&mut indices, &name);
    }
    if let Ok(proxy) = Proxy::new(conn, NM, ROOT, NM).await
        && let Ok(paths) = proxy
            .call::<_, _, Vec<OwnedObjectPath>>("GetDevices", &())
            .await
    {
        for path in paths {
            if let Ok(device) = Proxy::new(conn, NM, path, DEVICE).await
                && matches!(device.get_property::<u32>("State").await, Ok(100))
                && matches!(device.get_property::<u32>("Metered").await, Ok(1 | 3))
            {
                let mut name = device
                    .get_property::<String>("IpInterface")
                    .await
                    .unwrap_or_default();
                if name.is_empty() {
                    name = device.get_property("Interface").await.unwrap_or_default();
                }
                include(&mut indices, &name);
            }
        }
    }
    indices
}
pub const USAGE: &str = "org.divergence";
pub async fn cycle(conn: &Connection) -> Option<(i64, i64)> {
    let p = Proxy::new(conn, USAGE, "/org/divergence", "org.divergence.Usage1")
        .await
        .ok()?;
    Some((
        p.get_property("CycleStart").await.ok()?,
        p.get_property("CycleEnd").await.ok()?,
    ))
}
