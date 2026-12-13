use super::*;

const DAY: Duration = Duration::from_secs(24 * 3600);

/// A stand-in executable with `bytes` at `path`.
fn exe(path: &Path, bytes: &[u8]) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
    path.to_path_buf()
}

/// A daemon's handle on its own executable at `path`, as at start.
fn own(path: &Path) -> OwnExe {
    OwnExe::from_file(File::open(path).unwrap(), path).unwrap()
}

/// The check that a placed copy runs: here, that it is there.
fn runs(path: &Path) -> bool {
    path.is_file()
}

fn bytes(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap()
}

/// A deploy's replacement: the new file staged beside the old, renamed over.
fn replace(path: &Path, bytes: &[u8]) {
    let staged = path.with_extension("new");
    std::fs::write(&staged, bytes).unwrap();
    std::fs::rename(&staged, path).unwrap();
}

fn set_mtime(path: &Path, at: SystemTime) {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .unwrap()
        .set_modified(at)
        .unwrap();
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// A hard-linked hook can change the path macOS attributes to the running
/// app, even before any agent starts. Never probe an old linked pin.
#[cfg(target_os = "macos")]
#[test]
fn macos_hooks_keep_the_app_identity_and_the_signed_bundle() {
    use std::os::unix::fs::MetadataExt;
    let home = chimaera_core::test_support::temp_path("chimaera-pin-macos");
    let app = home.join("Chimaera Test.app");
    let live = exe(&app.join("Contents/MacOS/chimaera"), b"this build");
    exe(&app.join("Contents/Info.plist"), b"original metadata");
    exe(&app.join("Contents/_CodeSignature/CodeResources"), b"seal");
    let own = own(&live);
    let root = home.join("builds");
    let check = |path: &Path| {
        let meta = std::fs::metadata(path).unwrap();
        let source = own.file.metadata().unwrap();
        assert_ne!((meta.dev(), meta.ino()), (source.dev(), source.ino()));
        let path = chimaera_core::paths::canonicalize(path).unwrap();
        let contents = path.parent().unwrap().parent().unwrap();
        assert_eq!(bytes(&contents.join("Info.plist")), b"original metadata");
        assert_eq!(
            bytes(&contents.join("_CodeSignature/CodeResources")),
            b"seal"
        );
        bytes(&path) == b"this build"
    };
    let legacy = root.join("old/chimaera");
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    std::fs::hard_link(&live, &legacy).unwrap();
    assert_eq!(pin(&root, "old", &own, &check).unwrap(), legacy);
    assert_eq!(std::fs::metadata(&live).unwrap().nlink(), 1);
    // Multiple app daemons can stage a snapshot before the first publishes it.
    let fresh = root.join("new/chimaera");
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| assert_eq!(pin(&root, "new", &own, &check).unwrap(), fresh));
        }
    });
    assert_eq!(names(&root.join("new")), [".hook.app", "chimaera", STAMP]);
    assert_eq!(std::fs::metadata(&live).unwrap().nlink(), 1);
    let inode = std::fs::metadata(&fresh).unwrap().ino();
    pin(&root, "new", &own, &check).unwrap();
    assert_eq!(std::fs::metadata(&fresh).unwrap().ino(), inode);
    // A damaged snapshot must be replaceable even though its bundle is a
    // nonempty directory, and its temporary directory must be cleaned up.
    replace(
        &chimaera_core::paths::canonicalize(&fresh).unwrap(),
        b"damaged",
    );
    pin(&root, "new", &own, &check).unwrap();
    assert_eq!(names(&root.join("new")), [".hook.app", "chimaera", STAMP]);
    replace(&live, b"next build");
    replace(&app.join("Contents/Info.plist"), b"next metadata");
    std::fs::remove_file(&fresh).unwrap();
    keep(&root, "new", &own, &check, SystemTime::now()).unwrap();
    assert!(check(&legacy) && check(&fresh));
}

#[cfg(target_os = "macos")]
#[test]
fn macos_recovery_checks_the_bundle_before_publishing_it() {
    let home = chimaera_core::test_support::temp_path("chimaera-pin-recovery");
    let contents = home.join("Test.app/Contents");
    let live = exe(&contents.join("MacOS/chimaera"), b"this build");
    let plist = exe(&contents.join("Info.plist"), b"original");
    let own = own(&live);
    let root = home.join("builds");
    let check = |path: &Path| {
        let path = chimaera_core::paths::canonicalize(path).unwrap();
        let info = path.parent().unwrap().parent().unwrap().join("Info.plist");
        std::fs::read(info).is_ok_and(|data| data == b"original")
    };
    let hook = pin(&root, "b", &own, &check).unwrap();
    // The executable still matches by size and mtime, but no longer runs.
    std::fs::remove_file(&hook).unwrap();
    std::fs::remove_file(root.join("b/.hook.app/Contents/Info.plist")).unwrap();
    keep(&root, "b", &own, &check, SystemTime::now()).unwrap();
    assert!(check(&hook));

    // A failed probe at startup must not let a bad replacement break a
    // working hook already used by sessions in another daemon.
    std::fs::remove_file(plist).unwrap();
    assert!(pin(&root, "b", &own, &|p| p != hook && check(p)).is_err());
    assert!(check(&hook));
    assert_eq!(names(&root.join("b")), [".hook.app", "chimaera", STAMP]);
}

/// A connect from another version replaces the shared binary; the copy the
/// sessions' commands name stays this build, and comes back from the
/// handle held since start if something removes it.
#[test]
fn the_pinned_copy_survives_replacing_the_shared_binary() {
    let home = chimaera_core::test_support::temp_path("chimaera-pin-replace");
    let shared = exe(&home.join("bin/chimaera"), b"this build");
    let own = own(&shared);
    let root = home.join("builds");

    let pinned = pin(&root, "abc1234.1", &own, &runs).unwrap();
    assert_eq!(pinned, root.join("abc1234.1").join("chimaera"));
    assert_eq!(bytes(&pinned), b"this build");
    assert!(root.join("abc1234.1").join(STAMP).is_file());
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(std::fs::metadata(&shared).unwrap().nlink(), 1);
    }

    replace(&shared, b"an older build, longer");
    assert_eq!(bytes(&pinned), b"this build");
    assert_eq!(bytes(&shared), b"an older build, longer");

    // Gone (a sweep raced the daemon, a user's cleanup): put back from the
    // handle, never linked to the replaced path.
    std::fs::remove_dir_all(root.join("abc1234.1")).unwrap();
    let back = keep(&root, "abc1234.1", &own, &runs, SystemTime::now()).unwrap();
    assert_eq!(back, pinned);
    assert_eq!(bytes(&back), b"this build");
    assert_eq!(names(&root.join("abc1234.1")), ["chimaera", STAMP]);
}

/// Where no link can be made (another volume, NFS, a file someone else
/// owns), the bytes are copied with the original's mtime and permissions,
/// so a later start of the same build knows the copy and keeps it.
#[test]
fn a_copy_stands_in_where_no_link_can_be_made() {
    let home = chimaera_core::test_support::temp_path("chimaera-pin-copy");
    let shared = exe(&home.join("bin/chimaera.exe"), &vec![7u8; 3 << 20]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    // The handle is this file, its path names nothing: a link can't be made.
    let own = OwnExe::from_file(
        File::open(&shared).unwrap(),
        &home.join("elsewhere/chimaera.exe"),
    )
    .unwrap();
    let root = home.join("builds");

    let pinned = pin(&root, "b.1", &own, &runs).unwrap();
    assert_eq!(pinned, root.join("b.1").join("chimaera.exe"));
    assert_eq!(bytes(&pinned), bytes(&shared));
    assert!(own.is_at(&pinned));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&pinned).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }

    // A second start of this build keeps the copy as it is.
    let marker = SystemTime::now() - DAY;
    set_mtime(&root.join("b.1").join(STAMP), marker);
    let again = pin(&root, "b.1", &own, &runs).unwrap();
    assert_eq!(again, pinned);
    assert_eq!(names(&root.join("b.1")), ["chimaera.exe", STAMP]);
    assert!(modified(&root.join("b.1").join(STAMP)).unwrap() > marker);
}

/// A file under the build's name that is some other file is replaced; a
/// copy that does not run as this build is never named.
#[test]
fn only_a_copy_that_runs_as_this_build_is_named() {
    let home = chimaera_core::test_support::temp_path("chimaera-pin-check");
    let shared = exe(&home.join("bin/chimaera"), b"this build");
    let own = own(&shared);
    let root = home.join("builds");
    exe(&root.join("dev.1/chimaera"), b"another build, same id");

    let pinned = pin(&root, "dev.1", &own, &runs).unwrap();
    assert_eq!(bytes(&pinned), b"this build");

    let refused = pin(&root, "dev.2", &own, &|_| false);
    assert!(refused.is_err());
    // No temporary file is left behind. The refused copy itself stays under
    // the build's name, which no command names: a later start replaces it,
    // or a sweep takes the build.
    assert_eq!(names(&root.join("dev.2")), ["chimaera", STAMP]);
}

/// A debug build, or an executable cargo left in its target folder (found
/// by the `CACHEDIR.TAG` cargo writes there, whatever the folder's name), is
/// never pinned; an installed release build is.
#[test]
fn development_builds_are_not_pinned() {
    let home = chimaera_core::test_support::temp_path("chimaera-pin-dev");
    let installed = exe(&home.join("app/bin/chimaera"), b"release");
    assert!(pinnable(&installed, false));
    assert!(!pinnable(&installed, true));

    let target = home.join("worktree/target-x");
    let built = exe(&target.join("release/chimaera"), b"built");
    assert!(pinnable(&built, false));
    std::fs::write(
        target.join("CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n\
         # This file is a cache directory tag created by cargo.\n",
    )
    .unwrap();
    assert!(!pinnable(&built, false));
    assert!(under_cargo_target(&built));
    // Another tool's cache tag is not cargo's.
    let other = home.join("cache");
    let cached = exe(&other.join("bin/chimaera"), b"cached");
    std::fs::write(
        other.join("CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n",
    )
    .unwrap();
    assert!(pinnable(&cached, false));
}

/// The sweep removes a build no daemon has used for [`UNUSED_FOR`] and what
/// crashed pins and sweeps left, and keeps this daemon's build, a build
/// another daemon uses, and anything it can't tell.
#[test]
fn the_sweep_keeps_anything_in_use() {
    let root = chimaera_core::test_support::temp_path("chimaera-pin-sweep");
    let now = SystemTime::now();
    let old = now - UNUSED_FOR - DAY;
    let build = |name: &str, used: Option<SystemTime>| {
        exe(&root.join(name).join("chimaera"), name.as_bytes());
        if let Some(at) = used {
            set_mtime(&root.join(name).join(STAMP), at);
        }
    };
    build("own.1", Some(old));
    build("other-daemon.1", Some(now - DAY));
    build("nobody.1", Some(old));
    build("no-stamp.1", None);
    std::fs::create_dir_all(root.join(".gone-left.1.4242")).unwrap();
    exe(&root.join(".gone-left.1.4242/chimaera"), b"x");
    exe(&root.join("stray-file"), b"not a build");
    let crashed = root.join("other-daemon.1/.pin-1-1");
    exe(&crashed, b"half");
    set_mtime(&crashed, now - 2 * DAY);
    let pinning = root.join("other-daemon.1/.pin-2-2");
    exe(&pinning, b"in flight");

    let removed = sweep(&root, "own.1", now);
    assert_eq!(removed, ["nobody.1"]);
    assert_eq!(
        names(&root),
        ["no-stamp.1", "other-daemon.1", "own.1", "stray-file"]
    );
    assert_eq!(
        names(&root.join("other-daemon.1")),
        [".pin-2-2", "chimaera", STAMP]
    );
    assert_eq!(bytes(&root.join("own.1/chimaera")), b"own.1");
}

/// Windows: a build whose executable is in use (a hook running it holds it
/// without delete sharing, as a running image does) can't be set aside, so
/// the sweep leaves it, whatever its stamp says.
#[cfg(windows)]
#[test]
fn the_sweep_leaves_a_build_windows_holds() {
    use std::os::windows::fs::OpenOptionsExt;
    let root = chimaera_core::test_support::temp_path("chimaera-pin-held");
    let now = SystemTime::now();
    let held = exe(&root.join("busy.1/chimaera.exe"), b"running");
    set_mtime(&root.join("busy.1").join(STAMP), now - UNUSED_FOR - DAY);
    // FILE_SHARE_READ only.
    let running = OpenOptions::new()
        .read(true)
        .share_mode(0x1)
        .open(&held)
        .unwrap();
    assert!(sweep(&root, "own.1", now).is_empty());
    assert_eq!(names(&root), ["busy.1"]);
    drop(running);
    assert_eq!(sweep(&root, "own.1", now), ["busy.1"]);
}

/// Daemons of several builds on one home (a laptop's, cluster jobs): each
/// keeps its own build in use and the others' sweeps leave it; daemons of
/// one build pinning at once all land on the one copy; and a daemon whose
/// build was swept while it slept puts it back.
#[test]
fn daemons_on_one_home_do_not_fight() {
    let home = chimaera_core::test_support::temp_path("chimaera-pin-shared");
    let root = home.join("builds");
    let a = own(&exe(&home.join("a/chimaera"), b"build a"));
    let b = own(&exe(&home.join("b/chimaera"), b"build b, newer"));
    let pinned_a = pin(&root, "a.1", &a, &runs).unwrap();
    let pinned_b = pin(&root, "b.1", &b, &runs).unwrap();

    let now = SystemTime::now();
    assert!(sweep(&root, "a.1", now).is_empty());
    assert!(sweep(&root, "b.1", now).is_empty());
    assert_eq!(bytes(&pinned_a), b"build a");
    assert_eq!(bytes(&pinned_b), b"build b, newer");

    // Eight daemons of build c start together.
    let c = home.join("c/chimaera");
    exe(&c, &vec![3u8; 1 << 20]);
    let placed: Vec<PathBuf> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| pin(&root, "c.1", &own(&c), &runs).unwrap()))
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert!(placed
        .iter()
        .all(|p| *p == root.join("c.1").join("chimaera")));
    assert_eq!(bytes(&placed[0]), bytes(&c));
    assert_eq!(names(&root.join("c.1")), ["chimaera", STAMP]);

    // a's daemon slept past the grace: b's sweep takes its build, and a's
    // next check puts it back from its own handle, though a's shared path
    // now holds b's bytes.
    set_mtime(&root.join("a.1").join(STAMP), now - UNUSED_FOR - DAY);
    assert_eq!(sweep(&root, "b.1", now), ["a.1"]);
    replace(&home.join("a/chimaera"), b"build b, newer");
    let back = keep(&root, "a.1", &a, &runs, SystemTime::now()).unwrap();
    assert_eq!(back, pinned_a);
    assert_eq!(bytes(&back), b"build a");
}

/// A live daemon moves its stamp at most hourly, so a shared filesystem
/// sees a write an hour per daemon, not one per check.
#[test]
fn a_live_daemon_moves_its_stamp_hourly() {
    let home = chimaera_core::test_support::temp_path("chimaera-pin-touch");
    let own = own(&exe(&home.join("bin/chimaera"), b"x"));
    let root = home.join("builds");
    pin(&root, "t.1", &own, &runs).unwrap();
    let stamp = root.join("t.1").join(STAMP);

    let recent = SystemTime::now() - Duration::from_secs(600);
    set_mtime(&stamp, recent);
    keep(&root, "t.1", &own, &runs, SystemTime::now()).unwrap();
    let after = modified(&stamp).unwrap();
    assert!(apart(after, recent) <= MTIME_SLACK, "{after:?}");

    set_mtime(&stamp, SystemTime::now() - 2 * TOUCH_AFTER);
    keep(&root, "t.1", &own, &runs, SystemTime::now()).unwrap();
    assert!(apart(SystemTime::now(), modified(&stamp).unwrap()) < Duration::from_secs(60));
}

/// The restore's wait for the first pin attempt: none where no pin was
/// started, over as soon as the attempt ends (either way), and never longer
/// than its limit.
#[tokio::test]
async fn the_restore_waits_for_the_first_pin_attempt_within_its_limit() {
    let long = Duration::from_secs(60);
    let began = Instant::now();
    wait_ended(None, long).await;

    let ended = tokio::sync::watch::channel(true).0;
    wait_ended(Some(&ended), long).await;

    let pending = Arc::new(tokio::sync::watch::channel(false).0);
    let later = pending.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        later.send_replace(true);
    });
    wait_ended(Some(&pending), long).await;
    assert!(*pending.borrow());
    assert!(began.elapsed() < Duration::from_secs(30));

    // An attempt that never ends holds the restore for the limit only.
    let never = tokio::sync::watch::channel(false).0;
    let began = Instant::now();
    wait_ended(Some(&never), Duration::from_millis(100)).await;
    assert!(began.elapsed() >= Duration::from_millis(100));
}
