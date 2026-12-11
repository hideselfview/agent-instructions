//! `builds cloud-worker run`, the job of the server's Mac (service.rs): every
//! `PERIOD` it reads the scheduler and AWS, has the control start, attach and
//! end instances (control.rs), keeps a tunnel up to each running box, copies
//! each connected box's new action log lines to this Mac, and writes the
//! boxes' state (state.rs).

use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;
use std::process::Child;
use std::time::Duration;

use crate::cloud_worker::aws::{AwsCli, Cloud, Instance, Life, Volume};
use crate::cloud_worker::box_ssh;
use crate::cloud_worker::control::{Control, Inputs};
use crate::cloud_worker::state::{BoxState, Report, Seen, State};
use crate::cloud_worker::{Files, Waiting, append, cloud, queue, worker_name};
use crate::fail;
use crate::fail::{Context, Result};
use crate::output::note;
use crate::tool::Tool;

/// How often the job looks.
const PERIOD: Duration = Duration::from_secs(5);

/// How often the job reads AWS while no box has an instance and the wait
/// calls for none.
const IDLE_AWS_PERIOD: i64 = 60;

/// How long a spot price is shown before the job reads it again, in seconds.
const PRICE_PERIOD: i64 = 10 * 60;

/// The box's own log of the actions its worker ran (cloud-worker/setup.sh).
const BOX_LOG: &str = "/var/lib/builds/logs/actions.log";

#[derive(Default)]
struct Job {
    control: Control,
    /// When AWS was last read, and what it answered.
    aws: Option<(i64, Vec<Volume>, Vec<Instance>)>,
    /// Each box's tunnel, with the address it reaches.
    tunnels: BTreeMap<usize, (String, Child)>,
    /// The boxes whose action log got new lines at the last copy.
    ran: BTreeSet<usize>,
    /// When the spot price was last read.
    priced: Option<i64>,
    /// What failed at the last look, so each thing is said once until it
    /// changes.
    said: Vec<String>,
}

pub fn run(tool: &Tool) -> Result<()> {
    let files = Files::of(&tool.places);
    let mut job = Job::default();
    loop {
        let written = job
            .look(tool, &files)
            .or_else(|error| State::after_failure(&files.state(), error.text()))
            .and_then(|state| {
                state.write(&files.state())?;
                Ok(state.failed)
            });
        let failed = written.unwrap_or_else(|error| vec![error.text()]);
        for message in failed.iter().filter(|message| !job.said.contains(message)) {
            note(message);
        }
        job.said = failed;
        std::thread::sleep(PERIOD);
    }
}

impl Job {
    /// One round; returns the boxes' state with what failed in it.
    fn look(&mut self, tool: &Tool, files: &Files) -> Result<State> {
        let now = crate::clock::now();
        let before = State::read(&files.state())?;
        let month = crate::text::local_second(now)[..7].to_string();
        let missing = if !files.credentials().is_file() {
            Some("no credentials")
        } else if !files.key().is_file() {
            Some("no key")
        } else {
            None
        };
        if let Some(why) = missing {
            return Ok(State::after(
                before.as_ref(),
                Seen {
                    now,
                    month: &month,
                    unavailable: Some(why),
                    boxes: &[],
                    spot_price: None,
                },
            ));
        }

        let cloud = cloud(tool, files)?;
        let queued = queue()?;
        let workers = crate::nativelink_workers::read(
            Ipv4Addr::LOCALHOST,
            crate::nativelink_service::WORKER_PORT,
        )?;
        let (tick, volumes, instances, set_up) = {
            let _lock = files.lock()?;
            let (volumes, instances) = self.read_aws(
                &cloud,
                now,
                Waiting::calling(&queued, now, self.control.watches_an_instance()),
            )?;
            let mut set_up = BTreeSet::new();
            for volume in &volumes {
                if files.is_set_up(volume)? {
                    set_up.insert(volume.number);
                }
            }
            let tick = self.control.tick(
                &Inputs {
                    now,
                    queued: &queued,
                    workers: &workers,
                    volumes: &volumes,
                    instances: &instances,
                    set_up: &set_up,
                    ran: &self.ran,
                },
                &cloud,
                &files.starts_log(),
            )?;
            (tick, volumes, instances, set_up)
        };
        let mut failed = tick.failed;

        let spot_price = match self.price(&cloud, now, &tick.boxes, &volumes) {
            Ok(price) => price,
            Err(error) => {
                failed.push(error.text());
                None
            }
        };
        if let Err(error) = self.keep_tunnels(tool, files, &tick.boxes, &instances, &set_up) {
            failed.push(error.text());
        }
        self.ran.clear();
        for report in &tick.boxes {
            if !matches!(report.state, BoxState::Running(_)) {
                continue;
            }
            match copy_log(tool, files, report.number, &instances) {
                Ok(true) => {
                    self.ran.insert(report.number);
                }
                Ok(false) => {}
                Err(error) => failed.push(error.text()),
            }
        }
        let mut state = State::after(
            before.as_ref(),
            Seen {
                now,
                month: &month,
                unavailable: None,
                boxes: &tick.boxes,
                spot_price,
            },
        );
        state.failed = failed;
        Ok(state)
    }

    /// AWS's volumes and instances: read again, unless the control watches no
    /// instance, no wait calls for one and the last read is recent.
    fn read_aws(
        &mut self,
        cloud: &AwsCli,
        now: i64,
        waiting: Waiting,
    ) -> Result<(Vec<Volume>, Vec<Instance>)> {
        if let Some((read, volumes, instances)) = &self.aws
            && now - read < IDLE_AWS_PERIOD
            && !self.control.watches_an_instance()
            && !self.control.calls_for_a_box(waiting, now)
        {
            return Ok((volumes.clone(), instances.clone()));
        }
        let (volumes, instances) = (cloud.volumes()?, cloud.instances()?);
        self.aws = Some((now, volumes.clone(), instances.clone()));
        Ok((volumes, instances))
    }

    /// The spot price of the first running or starting box's type, when it is
    /// time to read it.
    fn price(
        &mut self,
        cloud: &AwsCli,
        now: i64,
        boxes: &[Report],
        volumes: &[Volume],
    ) -> Result<Option<String>> {
        if self.priced.is_some_and(|read| now - read < PRICE_PERIOD) {
            return Ok(None);
        }
        let live = boxes.iter().find_map(|report| {
            let kind = &report.state.live()?.kind;
            let volume = volumes
                .iter()
                .find(|volume| volume.number == report.number)?;
            Some((kind, &volume.zone))
        });
        let Some((kind, zone)) = live else {
            return Ok(None);
        };
        let price = cloud.spot_price(kind, zone, now)?;
        self.priced = Some(now);
        Ok(price)
    }

    /// Runs one tunnel to each box whose instance runs and is set up, starts
    /// again each that ended, and ends the others.
    fn keep_tunnels(
        &mut self,
        tool: &Tool,
        files: &Files,
        boxes: &[Report],
        instances: &[Instance],
        set_up: &BTreeSet<usize>,
    ) -> Result<()> {
        let wanted: BTreeMap<usize, &str> = boxes
            .iter()
            .filter(|report| report.state.live().is_some() && set_up.contains(&report.number))
            .filter_map(|report| Some((report.number, address(instances, report.number)?)))
            .collect();
        let mut stale = Vec::new();
        for (number, (ip, child)) in &mut self.tunnels {
            let exited = child
                .try_wait()
                .context(|| format!("checking the tunnel to {}", worker_name(*number)))?;
            if exited.is_some() || wanted.get(number) != Some(&ip.as_str()) {
                stale.push(*number);
            }
        }
        for number in stale {
            let (_, mut child) = self.tunnels.remove(&number).expect("it was just seen");
            // Killing a child that already exited does nothing.
            child
                .kill()
                .and_then(|()| child.wait())
                .context(|| format!("ending the tunnel to {}", worker_name(number)))?;
        }
        for (number, ip) in wanted {
            if self.tunnels.contains_key(&number) {
                continue;
            }
            // The socket of a tunnel that was killed stays, and ssh shares no
            // connection over a socket that is there already.
            files.make_sockets()?;
            crate::whole_file::remove_if_present(&files.socket(number))?;
            let child = box_ssh::tunnel(&tool.system, files, number, ip)?
                .spawn()
                .context(|| format!("starting the tunnel to {}", worker_name(number)))?;
            self.tunnels.insert(number, (ip.to_string(), child));
        }
        Ok(())
    }
}

/// The public address of box <number>'s running instance.
fn address(instances: &[Instance], number: usize) -> Option<&str> {
    instances
        .iter()
        .find(|instance| instance.number == number && instance.life == Life::Running)
        .and_then(|instance| instance.ip.as_deref())
}

/// Appends the lines that box <number>'s action log has and its copy on this
/// Mac lacks to the copy; returns whether there were any. The copy's length
/// is how much of the box's log it holds.
fn copy_log(tool: &Tool, files: &Files, number: usize, instances: &[Instance]) -> Result<bool> {
    let name = worker_name(number);
    let Some(ip) = address(instances, number) else {
        fail!("{name} runs with no public address");
    };
    let copy = files.actions_log(number);
    let have = crate::whole_file::stat(&copy)?.map_or(0, |meta| meta.len());
    let script = format!("[ ! -e {BOX_LOG} ] || tail -c +{} {BOX_LOG}", have + 1);
    let output = box_ssh::over_tunnel(&tool.system, files, number, ip, &script)?
        .output()
        .context(|| format!("copying {name}'s action log"))?;
    if !output.status.success() {
        fail!(
            "copying {name}'s action log failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    // Whole lines only: a line the worker is writing comes with the next copy.
    let Some(end) = output.stdout.iter().rposition(|byte| *byte == b'\n') else {
        return Ok(false);
    };
    append(&copy, &output.stdout[..=end])?;
    Ok(true)
}
