//! The builds processes that start or resume the project's judge session, in
//! a process of their own that outlives the command that starts them: `builds
//! agent run --role judge` for a project with no judge, and `builds agent
//! resume` with a notice for a judge whose process ended (review/judge.rs).
//!
//! The starting command holds the project's judge lock (`judge_lock`). The
//! process it starts inherits the lock's descriptor, which it names in
//! `HELD_LOCK`, and releases the lock once it has recorded its process
//! (`agent_command.rs`). A process that dies first releases the lock when it
//! ends.

use std::fs::File;
use std::path::{Path, PathBuf};

use crate::fail::{Context, Result};

/// The variable in which the starting command names the descriptor of the
/// judge lock it holds.
pub const HELD_LOCK: &str = "BUILDS_HELD_LOCK_FD";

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
    /// This builds program; None where no command starts a session, such as
    /// the dashboard's server. A test starts no process, so it never reads it.
    #[cfg_attr(test, allow(dead_code))]
    builds: Option<PathBuf>,
    /// The folder of the agents' folders (`Places::agents`).
    agents: PathBuf,
    /// In a test, the file that takes a line for each start in place of a
    /// process: a test never starts a session.
    #[cfg(test)]
    log: PathBuf,
}

impl Starter {
    pub fn new(places: &crate::places::Places) -> Starter {
        Starter {
            builds: None,
            agents: places.agents(),
            #[cfg(test)]
            log: places.root.join("judge-starts.log"),
        }
    }

    /// This starter, starting processes of <program>.
    pub fn of_program(mut self, program: &Path) -> Starter {
        self.builds = Some(program.to_path_buf());
        self
    }

    /// Writes <text> in a file of <session>'s folder, for the resume that
    /// reads it, and returns the file's path.
    pub fn message_file(&self, session: &str, text: &str) -> Result<PathBuf> {
        let folder = self.agents.join(session).join("notices");
        std::fs::create_dir_all(&folder).context(|| format!("creating {}", folder.display()))?;
        let at = crate::job_claim::now_nanos();
        let file = folder.join(format!("{at}-{}.txt", std::process::id()));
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
            let Some(program) = &self.builds else {
                crate::fail!("this program starts no judge session");
            };
            let fd = std::os::fd::AsRawFd::as_raw_fd(lock);
            let mut command = Command::new(program);
            command
                .args(start.arguments())
                .env(HELD_LOCK, fd.to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0);
            unsafe { command.pre_exec(move || crate::flock::inherit(fd)) };
            command
                .spawn()
                .context(|| format!("starting {}", program.display()))?;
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
