//! Host development runner: drives the initd core with std::process.
//!
//! usage: hostinit <units-dir> [--run-secs N]
//! stdin commands: start NAME | stop NAME | activate ENDPOINT
//!                 | connect CLIENT_NAME ENDPOINT | status
//!
//! `ready = "notify"` services signal readiness by creating the file named in
//! the INITD_NOTIFY environment variable.

use std::collections::HashMap;
use std::io::BufRead;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use std::{env, fs, process, thread};

use initd::platform::{DenyReason, Event, Pid, Platform, SpawnError};
use initd::supervisor::{Health, State, Supervisor};
use initd::unit::{self, Ready, Scope, Unit};

struct Host {
    start: Instant,
    children: HashMap<Pid, Child>,
    ready_dir: PathBuf,
    notify: HashMap<Pid, PathBuf>,
}

impl Platform for Host {
    fn spawn(&mut self, u: &Unit) -> Result<Pid, SpawnError> {
        let mut cmd = Command::new(&u.exec);
        cmd.args(&u.args);
        let mut notify_path = None;
        if u.ready == Ready::Notify {
            let path = self.ready_dir.join(format!("{}.ready", u.name));
            let _ = fs::remove_file(&path);
            cmd.env("INITD_NOTIFY", &path);
            notify_path = Some(path);
        }
        let child = cmd.spawn().map_err(|_| SpawnError { reason: "spawn failed" })?;
        let pid = child.id() as Pid;
        self.children.insert(pid, child);
        if let Some(path) = notify_path {
            self.notify.insert(pid, path);
        }
        Ok(pid)
    }
    fn kill(&mut self, pid: Pid) {
        if let Some(c) = self.children.get_mut(&pid) {
            let _ = c.kill();
        }
    }
    fn now_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
    fn connect(&mut self, client: Pid, endpoint: &str, owner: Pid) {
        println!("  [ipc] granted: pid {} -> {} (served by pid {})", client, endpoint, owner);
    }
    fn refuse(&mut self, client: Pid, endpoint: &str, reason: DenyReason) {
        println!("  [ipc] refused: pid {} -> {} ({:?})", client, endpoint, reason);
    }
}

impl Host {
    fn reap(&mut self) -> Vec<Event> {
        let mut done = Vec::new();
        for (&pid, child) in self.children.iter_mut() {
            if let Ok(Some(status)) = child.try_wait() {
                done.push((pid, status.code().unwrap_or(-1)));
            }
        }
        done.into_iter()
            .map(|(pid, code)| {
                self.children.remove(&pid);
                self.notify.remove(&pid);
                Event::Exited { pid, code }
            })
            .collect()
    }
}

fn print_status(sup: &Supervisor) {
    for i in 0..sup.len() {
        println!("  {:<14} {}", sup.name(i), sup.states()[i]);
    }
    match sup.health() {
        Health::Healthy => println!("  health: healthy"),
        Health::Degraded(v) => println!("  health: DEGRADED ({})", v.join(", ")),
    }
}

fn main() {
    let mut args = env::args().skip(1);
    let dir = args.next().unwrap_or_else(|| {
        eprintln!("usage: hostinit <units-dir> [--run-secs N]");
        process::exit(1);
    });
    let mut run_secs: Option<u64> = None;
    while let Some(a) = args.next() {
        if a == "--run-secs" {
            run_secs = args.next().and_then(|v| v.parse().ok());
        }
    }

    let mut paths: Vec<_> = fs::read_dir(&dir)
        .unwrap_or_else(|e| {
            eprintln!("cannot read {}: {}", dir, e);
            process::exit(1);
        })
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().map_or(false, |x| x == "toml"))
        .collect();
    paths.sort();

    let mut units = Vec::new();
    for p in &paths {
        let src = fs::read_to_string(p).unwrap_or_default();
        match unit::parse(&src) {
            Ok(u) => units.push(u),
            Err(e) => {
                eprintln!("{}: {}", p.display(), e);
                process::exit(2);
            }
        }
    }
    let units = unit::filter_scope(units, Scope::System);
    let mut sup = Supervisor::new(units).unwrap_or_else(|e| {
        eprintln!("invalid unit graph: {:?}", e);
        process::exit(2);
    });

    println!("boot plan:");
    for (i, wave) in sup.graph().waves().iter().enumerate() {
        let names: Vec<&str> = wave.iter().map(|&j| sup.graph().name(j)).collect();
        println!("  wave {}: {}", i, names.join(", "));
    }

    let ready_dir = env::temp_dir().join(format!("initd-{}", process::id()));
    let _ = fs::create_dir_all(&ready_dir);
    let mut host = Host {
        start: Instant::now(),
        children: HashMap::new(),
        ready_dir: ready_dir.clone(),
        notify: HashMap::new(),
    };
    let (tx, rx) = mpsc::channel::<String>();
    thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let mut prev: Vec<State> = sup.states();
    sup.boot(&mut host);
    let deadline = run_secs.map(|s| Instant::now() + Duration::from_secs(s));

    loop {
        for ev in host.reap() {
            sup.handle(ev, &mut host);
        }
        let signalled: Vec<Pid> =
            host.notify.iter().filter(|(_, p)| p.exists()).map(|(&pid, _)| pid).collect();
        for pid in signalled {
            if let Some(path) = host.notify.remove(&pid) {
                let _ = fs::remove_file(path);
            }
            sup.handle(Event::Ready { pid }, &mut host);
        }
        while let Ok(line) = rx.try_recv() {
            let mut parts = line.split_whitespace();
            match (parts.next(), parts.next()) {
                (Some("start"), Some(n)) => sup.handle(Event::Start { name: n.into() }, &mut host),
                (Some("stop"), Some(n)) => sup.handle(Event::Stop { name: n.into() }, &mut host),
                (Some("activate"), Some(e)) => {
                    sup.handle(Event::Activate { endpoint: e.into() }, &mut host)
                }
                (Some("connect"), Some(c)) => {
                    let endpoint = parts.next().unwrap_or("").to_string();
                    let client = sup.pid_of(c).unwrap_or(0);
                    sup.handle(Event::Connect { client, endpoint }, &mut host)
                }
                (Some("status"), _) => print_status(&sup),
                _ => println!("commands: start NAME | stop NAME | activate ENDPOINT | connect CLIENT ENDPOINT | status"),
            }
        }
        sup.tick(&mut host);

        let now = sup.states();
        for i in 0..now.len() {
            if now[i] != prev[i] && now[i].name() != prev[i].name() {
                println!(
                    "[{:>7.3}s] {:<14} {} -> {}",
                    host.start.elapsed().as_secs_f64(),
                    sup.name(i),
                    prev[i].name(),
                    now[i]
                );
            }
        }
        prev = now;

        if deadline.map_or(false, |d| Instant::now() >= d) {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }

    println!("final state:");
    print_status(&sup);
    for (_, c) in host.children.iter_mut() {
        let _ = c.kill();
        let _ = c.wait();
    }
    let _ = fs::remove_dir_all(&ready_dir);
}
