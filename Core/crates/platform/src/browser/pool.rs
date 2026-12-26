//! Sharing one browser per profile among the sessions that use it (Go `Pool`). A profile
//! directory admits one browser process at a time, which is why the pool is keyed by it and not
//! by the whole spec: another flag on the same profile gets the browser already sitting on it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use super::discover::discover;
use super::endpoint::{EndpointDialer, attach_endpoint};
use super::engine::{Engine, LaunchSpec, launch};
use super::fail::{BrowserError, LaunchCause};

fn lock<T>(guard: &Mutex<T>) -> MutexGuard<'_, T> {
    guard.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One running engine and how many sessions are holding it.
struct Entry {
    engine: Arc<Engine>,
    refs: u32,
}

/// What the pool holds, in one lock.
#[derive(Default)]
struct Pooled {
    engines: HashMap<String, Entry>,
    dialer: Option<Box<dyn EndpointDialer>>,
}

/// Shares one browser per profile. A pool with a host endpoint reaches that browser
/// instead of launching one.
#[derive(Default)]
pub struct Pool {
    inner: Mutex<Pooled>,
}

impl Pool {
    /// An empty pool that launches wherever a browser is installed.
    pub fn new() -> Self {
        Self::default()
    }

    /// Route every later browser start through a host, or with `None` back to launching
    /// (Go `SetEndpoint`). Engines already running keep the browser they have.
    pub fn set_endpoint(&self, dialer: Option<Box<dyn EndpointDialer>>) {
        lock(&self.inner).dialer = dialer;
    }

    /// The engine for this profile, started if no live one is pooled (Go `acquire`).
    /// Every caller that takes one releases it.
    pub fn acquire(&self, spec: &LaunchSpec) -> Result<Arc<Engine>, BrowserError> {
        let mut pooled = lock(&self.inner);
        let profile = spec.profile_dir.clone();
        if let Some(mut held) = pooled.engines.remove(&profile) {
            if held.engine.alive() {
                held.refs += 1;
                let engine = Arc::clone(&held.engine);
                pooled.engines.insert(profile, held);
                return Ok(engine);
            }
            // An engine that died on its own is torn down off the pool's lock, since a
            // wedged child would hold every other profile's session waiting.
            thread::spawn(move || {
                held.engine.kill();
            });
        }
        let engine = pooled.start(spec)?;
        pooled.engines.insert(
            profile,
            Entry {
                engine: Arc::clone(&engine),
                refs: 1,
            },
        );
        Ok(engine)
    }

    /// Drop one reference, and end the engine when none are left or when the pool never
    /// held this one (Go `release`).
    pub fn release(&self, engine: &Arc<Engine>) {
        let mut pooled = lock(&self.inner);
        let profile = engine.spec().profile_dir.clone();
        let mut last = false;
        let mut unheld = true;
        if let Some(held) = pooled.engines.get_mut(&profile) {
            unheld = !Arc::ptr_eq(&held.engine, engine);
            if !unheld {
                held.refs = held.refs.saturating_sub(1);
                last = held.refs == 0;
            }
        }
        if last {
            pooled.engines.remove(&profile);
        }
        drop(pooled);
        if last || unheld {
            engine.close();
        }
    }
}

impl Pooled {
    /// Reach the host's browser when one is attached, and otherwise launch a browser
    /// found on this machine (Go `start`).
    fn start(&mut self, spec: &LaunchSpec) -> Result<Arc<Engine>, BrowserError> {
        let mut spec = spec.clone();
        if let Some(dialer) = &self.dialer {
            match dialer.dial(&spec.profile_dir) {
                Ok(endpoint) => return attach_endpoint(&spec, endpoint),
                Err(BrowserError::NoHost) => {}
                Err(reason) => {
                    return Err(BrowserError::EngineFailed {
                        cause: LaunchCause::HostRefused,
                        detail: format!("the host browser refused a connection: {reason}"),
                    });
                }
            }
        }
        spec.executable = discover(&spec.executable)?;
        launch(&spec)
    }
}
