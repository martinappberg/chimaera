//! Test helper for the Windows agent shim (`runtimes::windows_shims` tests),
//! built beside it by `build.rs`: a stand-in agent that reports what it was
//! started with. Prints `arg:<argument>` per argument (newlines as `\n`),
//! `env:<NAME>=<value>` for each name in `SHIM_ECHO_ENV` (`;`-separated),
//! then exits with `SHIM_ECHO_EXIT` (0 when unset), after sleeping
//! `SHIM_ECHO_SLEEP_MS`.

fn main() {
    let escape = |s: &str| s.replace('\\', "\\\\").replace('\n', "\\n");
    for arg in std::env::args_os().skip(1) {
        println!("arg:{}", escape(&arg.to_string_lossy()));
    }
    let names = std::env::var("SHIM_ECHO_ENV").unwrap_or_default();
    for name in names.split(';').filter(|n| !n.is_empty()) {
        let value = std::env::var(name).unwrap_or_else(|_| "<unset>".to_string());
        println!("env:{name}={}", escape(&value));
    }
    let sleep = std::env::var("SHIM_ECHO_SLEEP_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    std::thread::sleep(std::time::Duration::from_millis(sleep));
    let code = std::env::var("SHIM_ECHO_EXIT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    std::process::exit(code);
}
