//! Removes what this program made, also after Ctrl+C.
//!
//! Rust's `Drop` does not run when a program is interrupted, so everything that must go is also kept in a list
//! that the Ctrl+C handler can reach. Whoever cleans up holds the lock on that list until it is done,
//! so the program can never end halfway through.
use std::io;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

static TASKS: Mutex<Vec<(u64, Task)>> = Mutex::new(vec![]);
static NEXT: AtomicU64 = AtomicU64::new(0);
static KEEP: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone)]
pub enum Task {
    /// The name of a container. It is registered before Docker makes it.
    Container(String),
    Worktree { repo: PathBuf, path: PathBuf },
    /// A temporary folder with nothing but our own files.
    Folder(PathBuf),
    /// A running command and everything it started.
    Process(u32),
}

/// Runs its task when dropped.
#[derive(Debug)]
pub struct Guard(u64);

fn tasks() -> MutexGuard<'static, Vec<(u64, Task)>> {
    TASKS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn add(list: &mut Vec<(u64, Task)>, task: Task) -> Guard {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    list.push((id, task));
    Guard(id)
}

pub fn later(task: Task) -> Guard {
    add(&mut tasks(), task)
}

/// `--keep`: leave containers and copies in place for debugging.
pub fn keep_everything() {
    KEEP.store(true, Ordering::Relaxed);
}

impl Drop for Guard {
    fn drop(&mut self) {
        let mut list = tasks();
        if let Some(i) = list.iter().position(|t| t.0 == self.0) {
            run(&list.remove(i).1, false);
        }
    }
}

/// Starts a command and waits for it with `wait`. Ctrl+C stops the command first, then cleans up.
pub fn run_command<T>(command: &mut Command, wait: impl FnOnce(Child) -> io::Result<T>) -> io::Result<T> {
    own_group(command);
    let (child, guard) = {
        let mut list = tasks(); // so Ctrl+C cannot come between starting and registering
        let child = command.spawn()?;
        let guard = add(&mut list, Task::Process(child.id()));
        (child, guard)
    };
    let result = wait(child);
    tasks().retain(|t| t.0 != guard.0); // it has ended, so there is nothing to stop
    result
}

pub fn on_ctrl_c() -> anyhow::Result<()> {
    ctrlc::set_handler(|| {
        let list = tasks();
        eprintln!("\nStopping. Removing what this run made...");
        list.iter().rev().for_each(|t| run(&t.1, true));
        std::process::exit(130);
    })?;
    Ok(())
}

fn run(task: &Task, interrupted: bool) {
    let keep = KEEP.load(Ordering::Relaxed);
    match task {
        Task::Process(id) => stop_process(*id),
        Task::Folder(path) if keep => eprintln!("Kept {}", path.display()),
        Task::Folder(path) => {
            let _ = std::fs::remove_dir_all(path);
        }
        Task::Container(name) if keep => eprintln!("Kept container {name}. Remove it with: docker rm -f -v {name}"),
        Task::Worktree { path, .. } if keep => eprintln!("Kept the old release in {}. Remove it with: git worktree remove --force \"{}\"", path.display(), path.display()),
        Task::Container(name) => {
            // After an interruption, Docker may still be busy making the container.
            let start = Instant::now();
            while !remove_container(name) && interrupted && start.elapsed() < Duration::from_secs(4) {
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        Task::Worktree { repo, path } => {
            let start = Instant::now();
            loop {
                quiet(Command::new("git").arg("-C").arg(repo).args(["worktree", "remove", "--force"]).arg(path));
                let _ = std::fs::remove_dir_all(path);
                // Windows refuses to delete files until the programs that used them are really gone.
                if !path.exists() || start.elapsed() > Duration::from_secs(5) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            quiet(Command::new("git").arg("-C").arg(repo).args(["worktree", "prune"]));
            if path.exists() {
                eprintln!("Could not remove {}. Please delete it yourself.", path.display());
            }
        }
    }
}

/// True if there was a container to remove.
fn remove_container(name: &str) -> bool {
    let mut c = Command::new("docker");
    c.args(["rm", "-f", "-v", name]).stdin(Stdio::null());
    own_group(&mut c);
    c.output().is_ok_and(|o| o.status.success() && !o.stdout.is_empty())
}

fn quiet(c: &mut Command) -> bool {
    own_group(c); // a second Ctrl+C must not stop the cleaning
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

#[cfg(unix)]
fn own_group(c: &mut Command) {
    std::os::unix::process::CommandExt::process_group(c, 0);
}

#[cfg(windows)]
fn own_group(c: &mut Command) {
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
    std::os::windows::process::CommandExt::creation_flags(c, CREATE_NEW_PROCESS_GROUP);
}

#[cfg(unix)]
fn stop_process(id: u32) {
    let signal = |s: &str| quiet(Command::new("sh").args(["-c", &format!("kill -s {s} -- -{id}")]));
    signal("TERM");
    let start = Instant::now();
    while signal("0") {
        if start.elapsed() > Duration::from_secs(5) {
            signal("KILL");
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(windows)]
fn stop_process(id: u32) {
    quiet(Command::new("taskkill").args(["/T", "/F", "/PID", &id.to_string()]));
}
