//! The builds processes that start or resume the project's judge session, in
//! a process of their own that outlives the command that starts them: `builds
//! agent run --role judge` for a project with no judge, and `builds agent
//! resume` with a notice for a judge whose process ended (judge.rs).
//!
//! The starting command holds the project's judge lock (`judge::judge_lock`).
//! The process it starts inherits the lock's descriptor, which it names in
//! `HELD_LOCK`, and releases the lock once it has recorded its process
//! (`agent_command.rs`). A process that dies first releases the lock when it
//! ends. The process writes its output, and so any error it fails with before
//! it has an agent log, to the file `LOG` in the agents' folder.
//!
//! A notice that resumes a judge goes in a file beside a second file that
//! lists the matters it tells of. The resumed process marks those matters told
//! once it delivered the notice (`matters_of`), so a resume that fails leaves
//! them untold, and the next delivery sends them again.

use std::fs::File;
use std::path::{Path, PathBuf};

use crate::fail::{Context, Result};
use crate::review::judge_told::Matter;

/// The variable in which the starting command names the descriptor of the
/// judge lock it holds.
pub const HELD_LOCK: &str = "BUILDS_HELD_LOCK_FD";

/// The file in the agents' folder that takes the output of each process a
/// starter starts. A test's starter writes its lines of arguments in this file
/// of the build root instead.
pub const LOG: &str = "judge-starts.log";

/// What builds starts for the judge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start<'a> {
    /// A new judge session of <project>.
    New { project: &'a str },
    /// The recorded judge <session> of <project>, with the words in the file
    /// <message> as its message.
    Resume {
        project: &'a str,
        session: &'a str,
        message: &'a Path,
    },
}

impl Start<'_> {
    /// The arguments of the `builds` process that does it.
    fn arguments(&self) -> Vec<String> {
        let words: Vec<&str> = match self {
            Start::New { project } => vec![
                "agent",
                "run",
                "--role",
                "judge",
                "--project",
                project,
                "--by",
                "builds",
            ],
            Start::Resume {
                project,
                session,
                message,
            } => vec![
                "agent",
                "resume",
                session,
                "--message-file",
                message.to_str().expect("a message file's path is text"),
                "--project",
                project,
                "--by",
                "builds",
            ],
        };
        words.into_iter().map(str::to_string).collect()
    }
}

/// How builds starts those processes.
#[derive(Clone, Debug)]
pub struct Starter {
    /// This builds program.
    #[cfg(not(test))]
    builds: PathBuf,
    /// The folder of the agents' folders (`Places::agents`).
    agents: PathBuf,
    /// In a test, the file that takes a line for each start in place of a
    /// process: a test never starts a session.
    #[cfg(test)]
    log: PathBuf,
}

impl Starter {
    /// A starter in <places> that starts processes of <program>.
    pub fn new(places: &crate::places::Places, program: &Path) -> Starter {
        #[cfg(test)]
        let _ = program;
        Starter {
            #[cfg(not(test))]
            builds: program.to_path_buf(),
            agents: places.agents(),
            #[cfg(test)]
            log: places.root.join(LOG),
        }
    }

    /// Writes <text> in a file of <session>'s folder, for the resume that
    /// reads it, beside the file that lists <matters>, and returns the path of
    /// the first.
    pub fn message_file(
        &self,
        session: &str,
        text: &str,
        matters: &[(i64, Matter)],
    ) -> Result<PathBuf> {
        let folder = self.agents.join(session).join("notices");
        std::fs::create_dir_all(&folder).context(|| format!("creating {}", folder.display()))?;
        let at = crate::job_claim::now_nanos();
        let file = folder.join(format!("{at}-{}.txt", std::process::id()));
        let listed: String = matters
            .iter()
            .map(|(finding, matter)| format!("{finding} {}\n", matter.word()))
            .collect();
        let list = matters_file(&file);
        std::fs::write(&list, listed).context(|| format!("writing {}", list.display()))?;
        std::fs::write(&file, text).context(|| format!("writing {}", file.display()))?;
        Ok(file)
    }

    /// Starts <start> in a process of its own, which inherits <lock>, the
    /// judge lock this process holds.
    pub fn start(&self, start: Start, lock: &File) -> Result<()> {
        #[cfg(test)]
        {
            use std::io::Write;
            let _ = lock;
            let mut log = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.log)
                .context(|| format!("opening {}", self.log.display()))?;
            writeln!(log, "{}", start.arguments().join(" "))
                .context(|| format!("writing {}", self.log.display()))?;
            Ok(())
        }
        #[cfg(not(test))]
        {
            use std::os::unix::process::CommandExt;
            use std::process::{Command, Stdio};
            std::fs::create_dir_all(&self.agents)
                .context(|| format!("creating {}", self.agents.display()))?;
            let log_path = self.agents.join(LOG);
            let log = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)
                .context(|| format!("opening {}", log_path.display()))?;
            let errors = log
                .try_clone()
                .context(|| format!("opening {}", log_path.display()))?;
            let fd = std::os::fd::AsRawFd::as_raw_fd(lock);
            let mut command = Command::new(&self.builds);
            command
                .args(start.arguments())
                .env(HELD_LOCK, fd.to_string())
                .stdin(Stdio::null())
                .stdout(log)
                .stderr(errors)
                .process_group(0);
            unsafe { command.pre_exec(move || crate::flock::inherit(fd)) };
            command
                .spawn()
                .context(|| format!("starting {}", self.builds.display()))?;
            Ok(())
        }
    }

    /// The starts a test's commands made, one line of arguments each.
    #[cfg(test)]
    pub fn started(&self) -> Vec<String> {
        match std::fs::read_to_string(&self.log) {
            Ok(text) => text.lines().map(str::to_string).collect(),
            Err(_) => Vec::new(),
        }
    }
}

/// The file beside the message file <message> that lists the matters the
/// message tells of.
fn matters_file(message: &Path) -> PathBuf {
    let mut name = message.as_os_str().to_os_string();
    name.push(".matters");
    PathBuf::from(name)
}

/// The matters that the message file <message> tells of, None for a message
/// no starter wrote.
pub fn matters_of(message: &Path) -> Result<Option<Vec<(i64, Matter)>>> {
    let list = matters_file(message);
    let text = match std::fs::read_to_string(&list) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => crate::fail!("reading {}: {error}", list.display()),
    };
    let mut matters = Vec::new();
    for line in text.lines() {
        let parsed = line.split_once(' ').and_then(|(finding, word)| {
            Some((finding.parse::<i64>().ok()?, Matter::from_word(word)?))
        });
        match parsed {
            Some(matter) => matters.push(matter),
            None => crate::fail!(
                "{} holds the line {line:?}, which names no matter",
                list.display()
            ),
        }
    }
    Ok(Some(matters))
}
