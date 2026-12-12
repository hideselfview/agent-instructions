//! When the run job starts, attaches and ends the boxes' instances. Each tick
//! reads the scheduler's queue and workers and AWS's volumes and instances,
//! so a box's state comes from them alone; the control remembers only since
//! when each instance ran no step, the combined wait when it connected, and
//! until when it starts nothing after a launch found no room or failed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::cloud_worker::aws::{Cloud, Instance, Life, Volume};
use crate::cloud_worker::sizes;
use crate::cloud_worker::state::{BoxState, Live, Report};
use crate::cloud_worker::{Call, Waiting, append_start_log, worker_name};
use crate::fail::Result;
use crate::nativelink_queue::Queued;
use crate::nativelink_workers::Worker;

/// The combined wait of the waiting steps at which the job starts a box.
const WAIT_LIMIT_MS: u64 = 15 * 60 * 1000;

/// How long a box runs no step before the job ends its instance, in seconds.
const IDLE_LIMIT: i64 = 10 * 60;

/// How long the job starts nothing after no box had room, or a launch failed,
/// in seconds.
const HOLD: i64 = 10 * 60;

/// Why no box starts when none has room.
pub const NO_ROOM: &str = "no spot room";

/// Why no box starts when the running boxes leave no type's vCPUs of the spot
/// quota.
pub const NO_QUOTA: &str = "no spot quota";

/// What a tick reads.
pub struct Inputs<'a> {
    /// The wall clock, in seconds since 1970.
    pub now: i64,
    pub queued: &'a [Queued],
    pub workers: &'a [Worker],
    pub volumes: &'a [Volume],
    pub instances: &'a [Instance],
    /// The boxes `builds cloud-worker setup` has set up.
    pub set_up: &'a BTreeSet<usize>,
    /// The boxes whose action log got new lines since the last tick.
    pub ran: &'a BTreeSet<usize>,
}

/// What a tick found and did.
#[derive(Debug)]
pub struct Tick {
    /// One for each box, in the order of their numbers.
    pub boxes: Vec<Report>,
    /// The calls that failed, which the job says and tries again.
    pub failed: Vec<String>,
}

/// What the control knows of a live instance.
struct Seen {
    number: usize,
    /// Since when it has run no step.
    idle_since: i64,
    /// The combined wait when its worker connected.
    connected_wait: Option<u64>,
}

#[derive(Default)]
pub struct Control {
    seen: BTreeMap<String, Seen>,
    /// Until when no box starts, and why.
    hold: Option<(i64, String)>,
}

impl Control {
    pub fn tick(&mut self, inputs: &Inputs, cloud: &dyn Cloud, starts_log: &Path) -> Result<Tick> {
        let now = inputs.now;
        let box_runs = inputs
            .instances
            .iter()
            .any(|instance| instance.life.is_live());
        let waiting = Waiting::calling(inputs.queued, now, box_runs);
        let mut failed = Vec::new();
        let log = |number: usize, call: Call, kind: &str| {
            append_start_log(starts_log, now, number, call, kind, Some(waiting))
        };
        self.forget_ended(inputs, &log)?;

        // The instances that run or start, and what each has done.
        let mut live: Vec<&Instance> = inputs
            .instances
            .iter()
            .filter(|instance| instance.life.is_live())
            .collect();
        for instance in &live {
            let worker = connected(inputs.workers, instance);
            let seen = self.seen.entry(instance.id.clone()).or_insert(Seen {
                number: instance.number,
                idle_since: now,
                connected_wait: None,
            });
            if worker.is_some_and(|worker| worker.running_actions > 0)
                || inputs.ran.contains(&instance.number)
            {
                seen.idle_since = now;
            }
            if worker.is_some() && seen.connected_wait.is_none() {
                seen.connected_wait = Some(waiting.wait_ms);
            }
        }

        let mut ended = BTreeSet::new();
        for instance in &live {
            if now - self.seen[&instance.id].idle_since < IDLE_LIMIT {
                continue;
            }
            match cloud.terminate(&instance.id) {
                Ok(()) => {
                    log(instance.number, Call::End, &instance.kind)?;
                    self.seen.remove(&instance.id);
                    ended.insert(instance.id.clone());
                }
                Err(error) => failed.push(error.text()),
            }
        }
        live.retain(|instance| !ended.contains(&instance.id));

        for instance in live
            .iter()
            .filter(|instance| instance.life == Life::Running)
        {
            let volume = inputs
                .volumes
                .iter()
                .find(|volume| volume.number == instance.number && volume.available);
            if let Some(volume) = volume
                && let Err(error) = cloud.attach(&volume.id, &instance.id)
            {
                failed.push(error.text());
            }
        }

        let mut started = None;
        if self.calls_for_a_box(waiting, now) && self.wants_another(&live, waiting.wait_ms) {
            let off = inputs.volumes.iter().filter(|volume| {
                volume.available
                    && inputs.set_up.contains(&volume.number)
                    && !live.iter().any(|instance| instance.number == volume.number)
            });
            match start(cloud, off, sizes::Size::Usual, &log) {
                Ok(Started::Box {
                    number,
                    kind,
                    instance,
                }) => {
                    self.seen.insert(
                        instance.clone(),
                        Seen {
                            number,
                            idle_since: now,
                            connected_wait: None,
                        },
                    );
                    started = Some((number, kind, instance));
                }
                Ok(Started::NoRoom) => self.hold = Some((now + HOLD, NO_ROOM.to_string())),
                Ok(Started::NoQuota) => self.hold = Some((now + HOLD, NO_QUOTA.to_string())),
                Ok(Started::NoBox) => {}
                Err(error) => {
                    let why = error.text();
                    self.hold = Some((now + HOLD, why.clone()));
                    failed.push(why);
                }
            }
        }

        let boxes = inputs
            .volumes
            .iter()
            .map(|volume| {
                let number = volume.number;
                let started = started.as_ref().filter(|(started, ..)| *started == number);
                let live = live.iter().find(|instance| instance.number == number);
                let state = if let Some((_, kind, instance)) = started {
                    BoxState::Starting(Live {
                        kind: kind.clone(),
                        instance: instance.clone(),
                    })
                } else if let Some(instance) = live {
                    let of = Live {
                        kind: instance.kind.clone(),
                        instance: instance.id.clone(),
                    };
                    if instance.life == Life::Running
                        && connected(inputs.workers, instance).is_some()
                    {
                        BoxState::Running(of)
                    } else {
                        BoxState::Starting(of)
                    }
                // A volume stays attached until its instance is gone.
                } else if !volume.available
                    || inputs
                        .instances
                        .iter()
                        .any(|instance| instance.number == number && ended.contains(&instance.id))
                {
                    BoxState::Stopping
                } else if !inputs.set_up.contains(&number) {
                    BoxState::Unavailable {
                        why: "no setup".to_string(),
                    }
                } else if let Some((_, why)) = &self.hold {
                    BoxState::Unavailable { why: why.clone() }
                } else {
                    BoxState::Off
                };
                Report { number, state }
            })
            .collect();
        Ok(Tick { boxes, failed })
    }

    /// Whether the control saw an instance live at the last tick, or started
    /// one since.
    pub fn watches_an_instance(&self) -> bool {
        !self.seen.is_empty()
    }

    /// Whether the combined wait of <waiting> is long enough to start a box,
    /// and no hold keeps one from starting at <now>. Ends a hold that has run
    /// out.
    pub fn calls_for_a_box(&mut self, waiting: Waiting, now: i64) -> bool {
        self.hold.take_if(|(until, _)| *until <= now);
        self.hold.is_none() && waiting.wait_ms >= WAIT_LIMIT_MS
    }

    /// Logs each instance the control saw live that AWS took back, and forgets
    /// each that is no longer live: whoever ends one logs that end.
    fn forget_ended(
        &mut self,
        inputs: &Inputs,
        log: &dyn Fn(usize, Call, &str) -> Result<()>,
    ) -> Result<()> {
        let gone: Vec<String> = self
            .seen
            .keys()
            .filter(|id| {
                !inputs
                    .instances
                    .iter()
                    .any(|instance| instance.id == **id && instance.life.is_live())
            })
            .cloned()
            .collect();
        for id in gone {
            let instance = inputs.instances.iter().find(|instance| instance.id == id);
            if instance.is_none_or(|instance| instance.life == Life::Reclaimed) {
                let kind = instance.map_or("-", |instance| instance.kind.as_str());
                log(self.seen[&id].number, Call::Reclaimed, kind)?;
            }
            self.seen.remove(&id);
        }
        Ok(())
    }

    /// Whether the combined wait, already at its limit, calls for one more box
    /// than <live>, at <wait_ms>: none runs or starts, or the newest has connected and the
    /// wait has grown since.
    fn wants_another(&self, live: &[&Instance], wait_ms: u64) -> bool {
        live.iter()
            .max_by(|a, b| a.launched.cmp(&b.launched))
            .is_none_or(|newest| {
                self.seen[&newest.id]
                    .connected_wait
                    .is_some_and(|then| wait_ms > then)
            })
    }
}

/// The scheduler's worker of <instance>'s box, when it is connected.
fn connected<'a>(workers: &'a [Worker], instance: &Instance) -> Option<&'a Worker> {
    let name = worker_name(instance.number);
    workers.iter().find(|worker| worker.is_of(&name))
}

/// What a start did.
pub enum Started {
    Box {
        number: usize,
        kind: String,
        instance: String,
    },
    /// No box of the ones that are off had room for any type.
    NoRoom,
    /// The running boxes leave no type's vCPUs of the spot quota.
    NoQuota,
    /// No box is off.
    NoBox,
}

/// Starts the first of <off>, in order, that has room: asks for each type of
/// <size> that the spot quota's free vCPUs cover in turn in its zone, then in
/// the next box's.
pub fn start<'a>(
    cloud: &dyn Cloud,
    off: impl Iterator<Item = &'a Volume>,
    size: sizes::Size,
    log: &dyn Fn(usize, Call, &str) -> Result<()>,
) -> Result<Started> {
    let mut off = off.peekable();
    if off.peek().is_none() {
        return Ok(Started::NoBox);
    }
    let instances = cloud.instances()?;
    let running = instances
        .iter()
        .filter(|instance| instance.life.is_live())
        .map(|instance| instance.kind.as_str());
    let kinds = sizes::types_within(size, sizes::free(cloud.spot_quota()?, running)?);
    if kinds.clone().next().is_none() {
        return Ok(Started::NoQuota);
    }
    for volume in off {
        for kind in kinds.clone() {
            if let Some(instance) = cloud.launch(volume.number, &volume.zone, kind)? {
                log(volume.number, Call::Start, kind)?;
                return Ok(Started::Box {
                    number: volume.number,
                    kind: kind.to_string(),
                    instance,
                });
            }
            log(volume.number, Call::NoRoom, kind)?;
        }
    }
    Ok(Started::NoRoom)
}

#[cfg(test)]
#[path = "control_tests.rs"]
mod tests;
