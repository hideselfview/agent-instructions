//! The AWS calls of the cloud boxes, through the AWS CLI that `builds
//! install` puts on the server's Mac (service.rs), with builds' access key
//! alone. A box is a cache volume of the stack (cloud-worker/stack.yaml),
//! tagged with the box's number, plus an instance while it runs, which each
//! launch tags with that number too.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde::Deserialize;

use crate::fail;
use crate::fail::{Context, Result};
use crate::system::{Program, System};

/// The region of the stack and of every call.
const REGION: &str = "us-east-1";

/// The tag of everything the stack's boxes are made of, and its value.
const TAG: &str = "builds";
const TAG_VALUE: &str = "cloud-worker";
/// The tag that names a volume's or an instance's box.
const BOX_TAG: &str = "builds-box";

/// The launch template the stack names (cloud-worker/stack.yaml).
const TEMPLATE: &str = "builds-cloud-worker";

/// Service Quotas' code of "All Standard (A, C, D, H, I, M, R, T, Z) Spot
/// Instance Requests", in vCPUs.
const SPOT_QUOTA_CODE: &str = "L-34B43A08";

/// What AWS answers a launch it has no room for: the zone has no spare
/// capacity of the type or does not offer it, or the account's spot quota has
/// none left for that many vCPUs.
const NO_ROOM: [&str; 3] = [
    "InsufficientInstanceCapacity",
    "Unsupported",
    "MaxSpotInstanceCountExceeded",
];

/// The state reason of an instance that a TerminateInstances call ended.
const ENDED_BY_CALL: &str = "Client.UserInitiatedShutdown";

/// A box's cache volume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Volume {
    pub number: usize,
    pub id: String,
    pub zone: String,
    /// Attached to no instance, so a box's instance can attach it.
    pub available: bool,
}

/// Where an instance is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Life {
    Pending,
    Running,
    /// Shutting down or gone, after a TerminateInstances call.
    Ended,
    /// Shutting down or gone with no such call: AWS took it back.
    Reclaimed,
}

impl Life {
    pub fn is_live(self) -> bool {
        matches!(self, Life::Pending | Life::Running)
    }
}

/// An instance of a box.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instance {
    pub id: String,
    pub number: usize,
    pub life: Life,
    pub kind: String,
    pub zone: String,
    pub ip: Option<String>,
    /// When it was launched, as AWS prints it, which sorts by time.
    pub launched: String,
}

/// The calls the run job and the commands make.
pub trait Cloud {
    fn volumes(&self) -> Result<Vec<Volume>>;
    /// The boxes' instances, those that ended in the last hour included.
    fn instances(&self) -> Result<Vec<Instance>>;
    /// Starts a spot instance of <kind> for box <number> in <zone>, and
    /// returns its id once AWS lists it; None when AWS has no room for it.
    fn launch(&self, number: usize, zone: &str, kind: &str) -> Result<Option<String>>;
    fn attach(&self, volume: &str, instance: &str) -> Result<()>;
    fn terminate(&self, instance: &str) -> Result<()>;
    /// The spot price at <now>, in seconds since 1970, of <kind> in <zone>,
    /// in dollars an hour.
    fn spot_price(&self, kind: &str, zone: &str, now: i64) -> Result<Option<String>>;
}

/// The AWS CLI at <program>, with the access key in the file <credentials>.
pub struct AwsCli {
    program: PathBuf,
    credentials: PathBuf,
}

impl AwsCli {
    /// <installed> is where `builds install` puts the CLI; under a stand-in
    /// system, its `aws` runs instead.
    pub fn new(system: &System, installed: PathBuf, credentials: PathBuf) -> Result<AwsCli> {
        let program = if system.runs_real_programs() {
            installed
        } else {
            system.path(Program::Aws)?
        };
        Ok(AwsCli {
            program,
            credentials,
        })
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(args)
            .args(["--region", REGION, "--output", "json", "--no-cli-pager"])
            .env("AWS_SHARED_CREDENTIALS_FILE", &self.credentials)
            .env("AWS_CONFIG_FILE", "/dev/null")
            .stdin(Stdio::null());
        // These would take the place of the file's key.
        for variable in [
            "AWS_ACCESS_KEY_ID",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_SESSION_TOKEN",
            "AWS_PROFILE",
        ] {
            command.env_remove(variable);
        }
        command
    }

    /// What `aws <args>` printed, or what it said when it failed.
    fn ask(&self, args: &[&str]) -> Result<std::result::Result<String, String>> {
        let output = self
            .command(args)
            .output()
            .context(|| format!("running {}", self.program.display()))?;
        if output.status.success() {
            return Ok(Ok(String::from_utf8_lossy(&output.stdout).into_owned()));
        }
        Ok(Err(format!(
            "aws {} {} failed ({}): {}",
            args[0],
            args[1],
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }

    fn call(&self, args: &[&str]) -> Result<String> {
        self.ask(args)?.map_err(fail::Fail::Message)
    }

    /// The account's spot vCPU quota.
    pub fn spot_quota(&self) -> Result<u64> {
        parse_quota(&self.call(&[
            "service-quotas",
            "get-service-quota",
            "--service-code",
            "ec2",
            "--quota-code",
            SPOT_QUOTA_CODE,
        ])?)
    }

    /// Waits until the instance <instance> runs.
    pub fn wait_running(&self, instance: &str) -> Result<()> {
        self.call(&[
            "ec2",
            "wait",
            "instance-running",
            "--instance-ids",
            instance,
        ])
        .map(drop)
    }
}

impl Cloud for AwsCli {
    fn volumes(&self) -> Result<Vec<Volume>> {
        let filter = format!("Name=tag:{TAG},Values={TAG_VALUE}");
        parse_volumes(&self.call(&["ec2", "describe-volumes", "--filters", &filter])?)
    }

    fn instances(&self) -> Result<Vec<Instance>> {
        let filter = format!("Name=tag:{TAG},Values={TAG_VALUE}");
        parse_instances(&self.call(&["ec2", "describe-instances", "--filters", &filter])?)
    }

    fn launch(&self, number: usize, zone: &str, kind: &str) -> Result<Option<String>> {
        let template = format!("LaunchTemplateName={TEMPLATE},Version=$Latest");
        let placement = format!("AvailabilityZone={zone}");
        let tags = format!(
            "ResourceType=instance,Tags=[{{Key={TAG},Value={TAG_VALUE}}},{{Key={BOX_TAG},Value={number}}}]"
        );
        let answer = self.ask(&[
            "ec2",
            "run-instances",
            "--launch-template",
            &template,
            "--instance-type",
            kind,
            "--placement",
            &placement,
            "--tag-specifications",
            &tags,
            "--count",
            "1",
        ])?;
        let instance = match answer {
            Ok(printed) => parse_launched(&printed)?,
            Err(said) if has_no_room(&said) => return Ok(None),
            Err(said) => fail!("{said}"),
        };
        // DescribeInstances may lag behind a launch: the next look must find
        // the instance, or it would start another for the box.
        self.call(&[
            "ec2",
            "wait",
            "instance-exists",
            "--instance-ids",
            &instance,
        ])?;
        Ok(Some(instance))
    }

    fn attach(&self, volume: &str, instance: &str) -> Result<()> {
        self.call(&[
            "ec2",
            "attach-volume",
            "--volume-id",
            volume,
            "--instance-id",
            instance,
            "--device",
            "/dev/sdf",
        ])
        .map(drop)
    }

    fn terminate(&self, instance: &str) -> Result<()> {
        self.call(&["ec2", "terminate-instances", "--instance-ids", instance])
            .map(drop)
    }

    fn spot_price(&self, kind: &str, zone: &str, now: i64) -> Result<Option<String>> {
        let now = now.to_string();
        parse_price(&self.call(&[
            "ec2",
            "describe-spot-price-history",
            "--instance-types",
            kind,
            "--availability-zone",
            zone,
            "--product-descriptions",
            "Linux/UNIX",
            "--start-time",
            &now,
        ])?)
    }
}

/// Whether <said>, what a failed launch printed, says AWS has no room for it.
fn has_no_room(said: &str) -> bool {
    NO_ROOM
        .iter()
        .any(|code| said.contains(&format!("({code})")))
}

#[derive(Deserialize)]
struct Tag {
    #[serde(rename = "Key")]
    key: String,
    #[serde(rename = "Value")]
    value: String,
}

/// The box that <tags> names, which <what> carries.
fn box_of(tags: &[Tag], what: &str) -> Result<usize> {
    let Some(tag) = tags.iter().find(|tag| tag.key == BOX_TAG) else {
        fail!("{what} has no {BOX_TAG} tag");
    };
    match tag.value.parse() {
        Ok(number) => Ok(number),
        Err(_) => fail!("{what} has the {BOX_TAG} tag {:?}", tag.value),
    }
}

fn parse<'a, T: Deserialize<'a>>(json: &'a str, call: &str) -> Result<T> {
    serde_json::from_str(json).context(|| format!("reading what aws {call} printed"))
}

pub fn parse_volumes(json: &str) -> Result<Vec<Volume>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Answer {
        volumes: Vec<Described>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Described {
        volume_id: String,
        availability_zone: String,
        state: String,
        #[serde(default)]
        tags: Vec<Tag>,
    }
    let answer: Answer = parse(json, "ec2 describe-volumes")?;
    let mut volumes = answer
        .volumes
        .into_iter()
        .map(|volume| {
            Ok(Volume {
                number: box_of(&volume.tags, &volume.volume_id)?,
                available: volume.state == "available",
                id: volume.volume_id,
                zone: volume.availability_zone,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    volumes.sort_by_key(|volume| volume.number);
    Ok(volumes)
}

pub fn parse_instances(json: &str) -> Result<Vec<Instance>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Answer {
        reservations: Vec<Reservation>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Reservation {
        instances: Vec<Described>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Described {
        instance_id: String,
        instance_type: String,
        launch_time: String,
        placement: Placement,
        public_ip_address: Option<String>,
        state: Named,
        state_reason: Option<Reason>,
        #[serde(default)]
        tags: Vec<Tag>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Placement {
        availability_zone: String,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Named {
        name: String,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Reason {
        code: String,
    }
    let answer: Answer = parse(json, "ec2 describe-instances")?;
    answer
        .reservations
        .into_iter()
        .flat_map(|reservation| reservation.instances)
        .map(|instance| {
            let life = match instance.state.name.as_str() {
                "pending" => Life::Pending,
                "running" => Life::Running,
                _ if instance
                    .state_reason
                    .as_ref()
                    .is_some_and(|reason| reason.code == ENDED_BY_CALL) =>
                {
                    Life::Ended
                }
                _ => Life::Reclaimed,
            };
            Ok(Instance {
                number: box_of(&instance.tags, &instance.instance_id)?,
                id: instance.instance_id,
                life,
                kind: instance.instance_type,
                zone: instance.placement.availability_zone,
                ip: instance.public_ip_address,
                launched: instance.launch_time,
            })
        })
        .collect()
}

/// The id of the one instance `ec2 run-instances` printed.
fn parse_launched(json: &str) -> Result<String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Answer {
        instances: Vec<Launched>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Launched {
        instance_id: String,
    }
    let answer: Answer = parse(json, "ec2 run-instances")?;
    match answer.instances.into_iter().next() {
        Some(instance) => Ok(instance.instance_id),
        None => fail!("aws ec2 run-instances printed no instance: {json}"),
    }
}

/// The newest price of `ec2 describe-spot-price-history`.
fn parse_price(json: &str) -> Result<Option<String>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Answer {
        spot_price_history: Vec<Priced>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Priced {
        spot_price: String,
        timestamp: String,
    }
    let answer: Answer = parse(json, "ec2 describe-spot-price-history")?;
    Ok(answer
        .spot_price_history
        .into_iter()
        .max_by(|a, b| a.timestamp.cmp(&b.timestamp))
        .map(|priced| priced.spot_price))
}

fn parse_quota(json: &str) -> Result<u64> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Answer {
        quota: Quota,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Quota {
        value: f64,
    }
    let answer: Answer = parse(json, "service-quotas get-service-quota")?;
    Ok(answer.quota.value as u64)
}

#[cfg(test)]
#[path = "aws_tests.rs"]
mod tests;
