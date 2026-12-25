use crate::{
    Capability, Context, Endpoint, Failure, Fit, Plan, Registry, Route, SecretRef, Service, Skip,
};
use std::{fs, io};

#[derive(Clone, Copy)]
pub enum Network {
    Offline,
    Metered,
    Online,
}
pub struct Request {
    pub context: Option<Context>,
    pub interactive: bool,
    pub service: Service,
}
/// The Secret Service adapter owns the key. Declined means Cancel or three wrong attempts.
pub enum Access {
    Ready,
    Locked,
    Declined,
    Missing,
}

impl Registry {
    /// Call on screen unlock or an explicit Unlock action, not on screen lock.
    pub fn reset_decline(&self) -> io::Result<()> {
        match fs::remove_file(self.dir.join("declined")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            r => r,
        }
    }
    /// The key adapter must never prompt without a window ID. No key material crosses this boundary.
    pub fn resolve(
        &self,
        task: Capability,
        request: Request,
        network: Network,
        mut fit: impl FnMut(&Route) -> Result<(), Fit>,
        mut access: impl FnMut(&SecretRef, Option<&str>) -> Access,
    ) -> io::Result<Plan<'_>> {
        let limit = self.limit(task, request.context)?;
        let mut plan = Plan {
            registry: self,
            task,
            service: request.service,
            routes: vec![],
            skipped: vec![],
        };
        let mut soft = vec![];
        for route in self.order(task) {
            let remote = matches!(route.endpoint, Endpoint::Remote { .. });
            let skip = if route.reach > limit {
                Some(Skip::NotAllowed)
            } else if remote && task == Capability::NoiseRemoval {
                Some(Skip::CantRun(Fit::Unsupported))
            } else if let Err(f) = fit(route) {
                Some(Skip::CantRun(f))
            } else if remote && matches!(network, Network::Offline) {
                Some(Skip::Offline)
            } else if remote && route.skip_on_metered && matches!(network, Network::Metered) {
                Some(Skip::Metered)
            } else if self.health(&route.provider)?.is_some_and(|h| h.cooling()) {
                Some(Skip::CoolingDown)
            } else {
                self.key_skip(route, &request, &mut access)?
            };
            match skip {
                Some(reason) => {
                    if matches!(reason, Skip::Metered | Skip::CoolingDown) {
                        soft.push((plan.skipped.len(), route));
                    }
                    plan.skipped.push((route.id(), reason));
                }
                None => plan.routes.push(route),
            }
        }
        if plan.routes.is_empty() {
            for (i, r) in soft {
                if let Some(reason) = self.key_skip(r, &request, &mut access)? {
                    plan.skipped[i].1 = reason;
                } else {
                    plan.skipped.remove(i);
                    plan.routes.push(r);
                    break;
                }
            }
        }
        Ok(plan)
    }
    fn key_skip(
        &self,
        route: &Route,
        request: &Request,
        access: &mut impl FnMut(&SecretRef, Option<&str>) -> Access,
    ) -> io::Result<Option<Skip>> {
        let Endpoint::Remote { key: Some(key), .. } = &route.endpoint else {
            return Ok(None);
        };
        let marker = self.dir.join("declined");
        let prompt = request.interactive && !marker.try_exists()?;
        let id =
            prompt.then(|| format!("denial:app={};for={}", request.service.app_id(), route.name));
        Ok(match access(key, id.as_deref()) {
            Access::Ready => None,
            Access::Locked => Some(Skip::KeyringLocked),
            Access::Missing => Some(Skip::Failed(Failure::KeyRefused)),
            Access::Declined => {
                if prompt {
                    self.prepare()?;
                    fs::write(marker, [])?;
                }
                Some(Skip::KeyringLocked)
            }
        })
    }
}
