use std::time::Duration;

use anyhow::Context;
use chimaera_core::Manifest;
#[cfg(unix)]
use nix::sys::signal::{kill, Signal};
#[cfg(unix)]
use nix::unistd::Pid;

pub async fn run() -> anyhow::Result<()> {
    let Some(manifest) = Manifest::load()? else {
        println!("not running");
        return Ok(());
    };
    // A home shared across nodes (HPC login nodes) shows every node the same
    // manifest, but its pid names a process on the node that wrote it: here
    // it is an unrelated process (or none), so neither signal it nor call the
    // record stale.
    if !manifest.written_here() {
        println!(
            "the daemon is registered on {} (pid {}), not this node — stop it there, \
             or remove {} if that node is gone for good",
            manifest.hostname,
            manifest.pid,
            Manifest::path().display()
        );
        return Ok(());
    }
    // Every removal below is of this record only: a daemon started on the
    // same home meanwhile (the app restarting its own, a second `serve`) has
    // written its own, which must stay.
    if !manifest.is_alive() {
        let what = remove_record(&manifest)?;
        println!("stale manifest (pid {} dead){}", manifest.pid, what.told());
        return Ok(());
    }
    // Windows recycles pids fast: after a daemon died without removing its
    // manifest, the pid may be some other process of this user's, which the
    // fallback below would end. Only a process created when the manifest
    // says the daemon started is the daemon.
    #[cfg(windows)]
    if !daemon_alive(&manifest) {
        let what = remove_record(&manifest)?;
        println!(
            "stale manifest (pid {} is now another process, left running){}",
            manifest.pid,
            what.told()
        );
        return Ok(());
    }

    request_stop(&manifest).await?;
    let died = wait_for_exit(&manifest, Duration::from_secs(5)).await;
    #[cfg(windows)]
    let died = died || force_stop(&manifest).await;

    // Only clean up the manifest once the daemon is confirmed dead. Removing it
    // while the daemon is still running (ignored/slow SIGTERM) would make every
    // other client read "not running" while the daemon is alive and still
    // holding its port — and a fresh start could then collide on that port. The
    // manifest is the single source of truth for "is a local daemon running";
    // never remove it out from under a live daemon.
    if died {
        let what = remove_record(&manifest)?;
        match what {
            Record::Kept => println!("stopped: pid {}{}", manifest.pid, what.told()),
            _ => println!("stopped: pid {}", manifest.pid),
        }
    } else {
        #[cfg(unix)]
        println!(
            "pid {} still running 5s after SIGTERM; leaving its manifest in place",
            manifest.pid
        );
        #[cfg(windows)]
        println!(
            "pid {} still running after it was ended; leaving its manifest in place",
            manifest.pid
        );
    }
    Ok(())
}

/// What became of the manifest file once kill was done with its record.
#[derive(Debug, PartialEq)]
enum Record {
    /// Kill's record, or a file no daemon wrote, was removed.
    Removed,
    /// Another daemon's record (a newer start on the same home) is there and
    /// stays.
    Kept,
    /// The file was already gone.
    Gone,
    /// The file is there but does not read as a manifest.
    Unreadable,
}

impl Record {
    /// The tail of kill's message about the file.
    fn told(&self) -> &'static str {
        match self {
            Record::Removed | Record::Unreadable => ", removed",
            Record::Kept => "; a newer daemon's manifest is in its place and stays",
            Record::Gone => ", already removed",
        }
    }
}

/// Remove `manifest`'s record, never another daemon's. A file that does
/// not read as a manifest is no daemon's record (each is written whole and
/// renamed into place), so it goes too, as it did before records were
/// checked.
fn remove_record(manifest: &Manifest) -> anyhow::Result<Record> {
    let removed = manifest.remove_if_owned()?;
    match after_removal(removed, Manifest::load()) {
        Record::Unreadable => {
            Manifest::remove()?;
            Ok(Record::Removed)
        }
        what => Ok(what),
    }
}

/// [`remove_record`]'s reading of what `remove_if_owned` answered and what
/// the file holds after it.
fn after_removal(removed: bool, now: anyhow::Result<Option<Manifest>>) -> Record {
    match (removed, now) {
        (true, _) => Record::Removed,
        (false, Ok(Some(_))) => Record::Kept,
        (false, Ok(None)) => Record::Gone,
        (false, Err(_)) => Record::Unreadable,
    }
}

/// Whether the manifest's daemon is still running. Unix: its pid is alive
/// (see [`Manifest::is_alive`]). Windows: its pid is alive and that process
/// was created within [`Manifest::start_window`] — a process that can't be
/// shown to be the daemon is not treated as it.
fn daemon_alive(manifest: &Manifest) -> bool {
    #[cfg(unix)]
    {
        manifest.is_alive()
    }
    #[cfg(windows)]
    {
        manifest.is_this_daemon()
    }
}

/// `TerminateProcess` the manifest's pid, only while it is still the daemon
/// (checked on the handle that ends it).
#[cfg(windows)]
fn end_daemon(manifest: &Manifest) {
    manifest.end_this_daemon();
}

async fn wait_for_exit(manifest: &Manifest, grace: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + grace;
    while tokio::time::Instant::now() < deadline {
        if !daemon_alive(manifest) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

#[cfg(unix)]
async fn request_stop(manifest: &Manifest) -> anyhow::Result<()> {
    kill(Pid::from_raw(manifest.pid as i32), Signal::SIGTERM)
        .with_context(|| format!("failed to signal pid {}", manifest.pid))
}

/// Windows has no SIGTERM: the daemon's own stop route takes the same
/// graceful, session-preserving path. A daemon that can't take it (an older
/// build without the route, a wedged listener) is ended at once rather than
/// after a grace it will never use.
#[cfg(windows)]
async fn request_stop(manifest: &Manifest) -> anyhow::Result<()> {
    if let Err(e) = post_stop(manifest.port, &manifest.token).await {
        println!(
            "the daemon did not take the stop request ({e:#}); ending pid {}",
            manifest.pid
        );
        end_daemon(manifest);
    }
    Ok(())
}

/// The fallback once the grace has passed: `TerminateProcess`, which hands
/// nothing off, so its sessions don't come back on the next start.
#[cfg(windows)]
async fn force_stop(manifest: &Manifest) -> bool {
    println!(
        "pid {} still running 5s after the stop request; ending it (its sessions are lost)",
        manifest.pid
    );
    end_daemon(manifest);
    wait_for_exit(manifest, Duration::from_secs(2)).await
}

/// `POST /api/v1/stop` on the local daemon, answered 2xx. Plain HTTP/1.1 over
/// loopback: one bodiless request needs no client library, and the token
/// travels in a header, never argv.
#[cfg(any(windows, test))]
async fn post_stop(port: u16, token: &str) -> anyhow::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let exchange = async {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
        let request = format!(
            "POST /api/v1/stop HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
             Authorization: Bearer {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await?;
        // The status line is all that matters; cap the read so a misbehaving
        // listener can't make it unbounded.
        let mut head = Vec::new();
        stream.take(1024).read_to_end(&mut head).await?;
        anyhow::Ok(head)
    };
    let head = tokio::time::timeout(Duration::from_secs(5), exchange)
        .await
        .context("no answer within 5s")??;
    let head = String::from_utf8_lossy(&head);
    let code = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .context("not an HTTP answer")?;
    if !(200..300).contains(&code) {
        anyhow::bail!("the daemon answered {code}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A daemon that outlives SIGTERM must keep its manifest — removing it while
    /// the daemon is alive would make every other client read "not running"
    /// while it still holds its port. And a manifest another node wrote (a
    /// home shared across login nodes) is neither signalled nor removed: its
    /// pid names a process there, not here. One test: both cases relocate
    /// `CHIMAERA_HOME`, which is process-global.
    #[cfg(unix)]
    #[tokio::test]
    async fn kill_leaves_the_manifest_when_the_daemon_survives() {
        // Isolate all per-user state under a tmp CHIMAERA_HOME.
        let home = chimaera_core::test_support::temp_path(format!(
            "chimaera-kill-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&home).unwrap();
        // `home` is removed when this test ends. Put the variable back then,
        // pass or panic: a later test in this process that resolves a
        // per-user dir would make the folder again.
        struct Restore(Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(home) => std::env::set_var("CHIMAERA_HOME", home),
                    None => std::env::remove_var("CHIMAERA_HOME"),
                }
            }
        }
        let _restore = Restore(std::env::var_os("CHIMAERA_HOME"));
        std::env::set_var("CHIMAERA_HOME", &home);
        let manifest_for = |pid: u32, hostname: String| Manifest {
            hostname,
            port: 59999,
            token: "t".into(),
            pid,
            version: "0.0.0".into(),
            started_at: 0,
            build: None,
            slurm_job_id: None,
            runtime_leases: false,
        };

        // Another node's record whose pid happens to be a live process here
        // that SIGTERM would end.
        let mut bystander = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .expect("spawn sleep");
        manifest_for(bystander.id(), "chimaera-other-login-node".into())
            .write()
            .expect("write manifest");
        run().await.expect("kill run");
        // A signal would end it asynchronously: give it time to show.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            bystander.try_wait().unwrap().is_none(),
            "another node's pid must never be signalled here"
        );
        assert!(
            Manifest::load().unwrap().is_some(),
            "another node's manifest must never be removed here"
        );
        let _ = bystander.kill();
        let _ = bystander.wait();

        // A "daemon" that ignores SIGTERM (trap), so its pid stays alive.
        let mut child = std::process::Command::new("sh")
            .args(["-c", "trap '' TERM; sleep 60"])
            .spawn()
            .expect("spawn sh");

        let here = chimaera_core::this_node().expect("the test host has a name");
        let manifest = manifest_for(child.id(), here.clone());
        manifest.write().expect("write manifest");
        assert!(Manifest::load().unwrap().is_some());

        // kill SIGTERMs the (ignoring) pid, waits ~5s, and must LEAVE the
        // manifest because the daemon never died.
        run().await.expect("kill run");
        assert!(
            Manifest::load().unwrap().is_some(),
            "manifest must survive when the daemon ignores SIGTERM"
        );

        let _ = child.kill();
        let _ = child.wait();

        // A daemon that stops on SIGTERM, and a newer daemon's record
        // written on the same home before kill sees it gone (the app
        // restarting its own): that record stays.
        manifest_for(std::process::id(), here.clone())
            .write()
            .expect("write the newer manifest");
        let newer = home.join("newer-manifest.json");
        std::fs::copy(Manifest::path(), &newer).unwrap();
        let ready = home.join("stopping-ready");
        let stopping = std::process::Command::new("sh")
            .args([
                "-c",
                "trap 'cp \"$1\" \"$2\"; kill $! 2>/dev/null; exit 0' TERM; \
                 : > \"$3\"; sleep 60 & wait",
                "sh",
            ])
            .arg(&newer)
            .arg(Manifest::path())
            .arg(&ready)
            .spawn()
            .expect("spawn sh");
        manifest_for(stopping.id(), here)
            .write()
            .expect("write manifest");
        // SIGTERM only once the trap is set, or it ends sh before it copies.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !ready.exists() {
            assert!(std::time::Instant::now() < deadline, "sh never got ready");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        // Reaped as it exits: a zombie's pid still answers `kill -0`, and
        // kill would wait out its grace instead of seeing the stop.
        let reaper = std::thread::spawn(move || {
            let mut stopping = stopping;
            let _ = stopping.wait();
        });
        run().await.expect("kill run");
        reaper.join().expect("reap sh");
        assert_eq!(
            Manifest::load().unwrap().map(|m| m.pid),
            Some(std::process::id()),
            "kill removed a newer daemon's manifest"
        );
        Manifest::remove().ok();
    }

    /// Kill says "removed" only when the file went: another daemon's record
    /// stays and is reported as kept, a file already gone is reported so,
    /// and a file that does not parse is marked for removal.
    #[test]
    fn the_message_follows_what_happened_to_the_manifest() {
        let record = Manifest {
            hostname: "h".into(),
            port: 1,
            token: "t".into(),
            pid: 1,
            version: "0.0.0".into(),
            started_at: 0,
            build: None,
            slurm_job_id: None,
            runtime_leases: false,
        };
        assert_eq!(after_removal(true, Ok(None)), Record::Removed);
        assert_eq!(after_removal(false, Ok(Some(record))), Record::Kept);
        assert_eq!(after_removal(false, Ok(None)), Record::Gone);
        assert_eq!(
            after_removal(false, Err(anyhow::anyhow!("expected value"))),
            Record::Unreadable
        );
        assert_eq!(Record::Removed.told(), ", removed");
        assert!(Record::Kept.told().contains("stays"));
        assert!(!Record::Gone.told().contains(", removed"));
    }

    /// A one-shot loopback daemon stand-in: answers the first request with
    /// `status` and hands back what it was sent.
    async fn stub(status: &str) -> (u16, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let reply = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let served = tokio::spawn(async move {
            let (mut conn, _) = listener.accept().await.unwrap();
            let mut seen = Vec::new();
            let mut buf = [0u8; 512];
            while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = conn.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                seen.extend_from_slice(&buf[..n]);
            }
            conn.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8(seen).unwrap()
        });
        (port, served)
    }

    #[tokio::test]
    async fn post_stop_sends_the_bearer_and_takes_a_2xx() {
        let (port, served) = stub("200 OK").await;
        post_stop(port, "tok").await.expect("a 200 is a stop");
        let request = served.await.unwrap();
        assert!(
            request.starts_with("POST /api/v1/stop HTTP/1.1\r\n"),
            "{request}"
        );
        assert!(
            request.contains("\r\nAuthorization: Bearer tok\r\n"),
            "{request}"
        );

        let (port, _served) = stub("401 Unauthorized").await;
        let err = post_stop(port, "wrong")
            .await
            .expect_err("a 401 is no stop");
        assert!(err.to_string().contains("401"), "{err:#}");
    }

    /// Windows: the stop request goes to the daemon's route; a daemon that
    /// takes it but doesn't exit is ended after the grace and its manifest
    /// removed, and one that refuses it is ended at once. Another node's
    /// record is never touched, and neither is a live process whose pid a
    /// stale manifest names but which started after it (a recycled pid): the
    /// manifest goes, the process keeps running. One test: all cases
    /// relocate `CHIMAERA_HOME`.
    #[cfg(windows)]
    #[tokio::test]
    async fn kill_stops_through_the_route_then_ends_the_pid() {
        // Puts `CHIMAERA_HOME` back when the test ends, pass or panic: `home`
        // is removed then, and a later test in this process that resolves a
        // per-user dir would make the folder again.
        struct Restore(Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(home) => std::env::set_var("CHIMAERA_HOME", home),
                    None => std::env::remove_var("CHIMAERA_HOME"),
                }
            }
        }
        // A stand-in process, ended when dropped so a failed assertion
        // leaves no `ping` running.
        struct Reap(std::process::Child);
        impl Drop for Reap {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        let home = chimaera_core::test_support::temp_path(format!(
            "chimaera-kill-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&home).unwrap();
        let _restore = Restore(std::env::var_os("CHIMAERA_HOME"));
        std::env::set_var("CHIMAERA_HOME", &home);
        let now = || {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
        };
        let manifest_for = |pid: u32, port: u16, hostname: String, started_at: u64| Manifest {
            hostname,
            port,
            token: "t".into(),
            pid,
            version: "0.0.0".into(),
            started_at,
            build: None,
            slurm_job_id: None,
            runtime_leases: false,
        };
        let sleeper = || {
            Reap(
                std::process::Command::new("ping")
                    .args(["-n", "60", "127.0.0.1"])
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .expect("spawn ping"),
            )
        };
        let here = chimaera_core::this_node().expect("the test host has a name");

        let mut bystander = sleeper();
        manifest_for(
            bystander.0.id(),
            1,
            "chimaera-other-login-node".into(),
            now(),
        )
        .write()
        .unwrap();
        run().await.expect("kill run");
        assert!(
            bystander.0.try_wait().unwrap().is_none(),
            "another node's pid ended"
        );
        assert!(
            Manifest::load().unwrap().is_some(),
            "another node's manifest removed"
        );
        drop(bystander);

        // A daemon that died an hour ago without removing its manifest, whose
        // pid now names an unrelated live process: nothing is asked or ended,
        // and the stale record goes.
        let mut recycled = sleeper();
        let (port, served) = stub("200 OK").await;
        manifest_for(recycled.0.id(), port, here.clone(), now() - 3600)
            .write()
            .unwrap();
        run().await.expect("kill run");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            recycled.0.try_wait().unwrap().is_none(),
            "a recycled pid's process was ended"
        );
        assert!(
            Manifest::load().unwrap().is_none(),
            "a stale manifest stayed"
        );
        assert!(!served.is_finished(), "a stale manifest's port was asked");
        served.abort();
        drop(recycled);

        // Takes the request, never exits: ended after the grace.
        let mut daemon = sleeper();
        let (port, served) = stub("200 OK").await;
        manifest_for(daemon.0.id(), port, here.clone(), now())
            .write()
            .unwrap();
        let started = std::time::Instant::now();
        run().await.expect("kill run");
        assert!(served.await.unwrap().starts_with("POST /api/v1/stop "));
        assert!(
            started.elapsed() >= Duration::from_secs(5),
            "ended before the grace"
        );
        assert!(daemon.0.wait().is_ok());
        assert!(
            Manifest::load().unwrap().is_none(),
            "a dead daemon's manifest stays"
        );
        drop(daemon);

        // Takes the request and exits, and a newer daemon's record lands on
        // the same home before kill sees it gone (the app restarting its
        // own): that record stays.
        let mut daemon = sleeper();
        let (port, served) = stub("200 OK").await;
        manifest_for(daemon.0.id(), port, here.clone(), now())
            .write()
            .unwrap();
        let newer = manifest_for(std::process::id(), 1, here.clone(), now());
        let (stopped, ()) = tokio::join!(run(), async {
            assert!(served.await.unwrap().starts_with("POST /api/v1/stop "));
            newer.write().unwrap();
            let _ = daemon.0.kill();
            let _ = daemon.0.wait();
        });
        stopped.expect("kill run");
        assert_eq!(
            Manifest::load().unwrap().map(|m| m.pid),
            Some(std::process::id()),
            "kill removed a newer daemon's manifest"
        );
        drop(daemon);

        // Refuses the request: ended at once.
        let mut daemon = sleeper();
        let (port, _served) = stub("404 Not Found").await;
        manifest_for(daemon.0.id(), port, here, now())
            .write()
            .unwrap();
        let started = std::time::Instant::now();
        run().await.expect("kill run");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "waited out a refused stop"
        );
        assert!(daemon.0.wait().is_ok());
        assert!(Manifest::load().unwrap().is_none());
    }
}
