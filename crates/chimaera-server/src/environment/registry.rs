//! The user's persistent environment, followed while the daemon runs
//! (Windows).
//!
//! A Windows process gets its environment once, from whoever started it:
//! Explorer for the app's daemon, a terminal for `chimaera serve`. A variable
//! the user sets afterwards in Settings (or with `setx`, or an installer
//! adding itself to PATH) lands in the registry, and Explorer re-reads it,
//! but a daemon that has been running for a week never would, so every
//! terminal and agent it starts would miss it until the daemon restarts.
//!
//! So a thread waits on change notifications for the two keys the user's
//! environment is built from (`HKCU\Environment`, and the machine's
//! `HKLM\…\Session Manager\Environment`) and, on a change, lays what changed
//! there over the daemon's own environment: every spawn after it (terminals,
//! agents, probes, prelude captures, whose key includes the daemon's
//! environment) and every PATH lookup of the daemon's own (which PowerShell a
//! terminal gets, where an agent is installed) see it.
//!
//! Only what changed in the registry since the daemon started is applied,
//! so a value the daemon's launcher set on purpose (a terminal's
//! `$env:FOO = 'x'` before `chimaera serve`) stays unless the user changes
//! that same variable in the registry: [`merge`]. PATH is a list: entries
//! added in the registry join the end of the daemon's PATH, removed ones
//! leave it, and what the launcher put in front stays in front.
//!
//! Values may be secrets: never logged, only how many changed.

use std::collections::HashMap;

use super::powershell::same_dir;

/// Variables as composed from the registry, expanded.
type Vars = Vec<(String, String)>;

/// One value as the registry stores it: `expand` for `REG_EXPAND_SZ`,
/// whose `%NAME%` references are resolved when it is read.
#[derive(Clone, Debug, PartialEq)]
struct Raw {
    name: String,
    value: String,
    expand: bool,
}

fn upper(name: &str) -> String {
    name.to_ascii_uppercase()
}

/// `value` with each `%NAME%` replaced by `lookup(NAME)`, as
/// `ExpandEnvironmentStringsW` does: an unknown or empty name is left as
/// written and the scan goes on at its closing `%`, a lone `%` stays.
fn expand_with(value: &str, mut lookup: impl FnMut(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(open) = rest.find('%') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('%') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let name = &after[..close];
        let found = if name.is_empty() { None } else { lookup(name) };
        match found {
            Some(found) => {
                out.push_str(&found);
                rest = &after[close + 1..];
            }
            None => {
                out.push('%');
                out.push_str(name);
                rest = &after[close..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The user's environment as Explorer composes it from the machine's and
/// the user's variables, expanded: the user's win, except PATH, which is
/// the machine's followed by the user's.
///
/// References resolve against the registry's own new values first, then
/// `base` (the daemon's environment), never `base` alone: an installer that
/// adds `JAVA_HOME` and a `%JAVA_HOME%\bin` PATH entry in one change gets
/// the entry resolved, in whatever order the values are stored. A value
/// that names itself, or a loop of them, takes `base`'s value for the name
/// being resolved. PATH is resolved last, against all of them.
fn resolve(base: &[(String, String)], system: Vec<Raw>, user: Vec<Raw>) -> Vars {
    let mut vars: Vec<Raw> = Vec::new();
    let mut path: Vec<Raw> = Vec::new();
    let mut path_name: Option<String> = None;
    let mut path_at: Option<usize> = None;
    let mut at: HashMap<String, usize> = HashMap::new();
    for raw in system.into_iter().chain(user) {
        let key = upper(&raw.name);
        if key == "PATH" {
            path_name.get_or_insert_with(|| raw.name.clone());
            path_at.get_or_insert(vars.len());
            path.push(raw);
            continue;
        }
        match at.get(&key) {
            Some(&i) => vars[i] = raw,
            None => {
                at.insert(key, vars.len());
                vars.push(raw);
            }
        }
    }
    let mut resolver = Resolver {
        base: base.iter().map(|(k, v)| (upper(k), v.clone())).collect(),
        at,
        done: vec![None; vars.len()],
        busy: vec![false; vars.len()],
        vars: &vars,
    };
    let values: Vec<String> = (0..vars.len()).map(|i| resolver.value(i)).collect();
    let joined = path
        .iter()
        .map(|p| {
            if p.expand {
                expand_with(&p.value, |name| resolver.lookup(name))
            } else {
                p.value.clone()
            }
        })
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(";");
    let mut out: Vars = vars.iter().map(|r| r.name.clone()).zip(values).collect();
    if let (Some(name), Some(i)) = (path_name, path_at) {
        out.insert(i, (name, joined));
    }
    out
}

/// [`resolve`]'s values, each expanded once, on demand.
struct Resolver<'a> {
    vars: &'a [Raw],
    /// Upper-cased name → index in `vars`.
    at: HashMap<String, usize>,
    /// The daemon's environment, by upper-cased name.
    base: HashMap<String, String>,
    done: Vec<Option<String>>,
    /// Being expanded now: a reference back to it takes `base`'s value.
    busy: Vec<bool>,
}

impl Resolver<'_> {
    fn value(&mut self, i: usize) -> String {
        if let Some(done) = &self.done[i] {
            return done.clone();
        }
        let vars = self.vars;
        let raw = &vars[i];
        let value = if raw.expand {
            self.busy[i] = true;
            let value = expand_with(&raw.value, |name| self.lookup(name));
            self.busy[i] = false;
            value
        } else {
            raw.value.clone()
        };
        self.done[i] = Some(value.clone());
        value
    }

    fn lookup(&mut self, name: &str) -> Option<String> {
        let key = upper(name);
        match self.at.get(&key) {
            Some(&i) if !self.busy[i] => Some(self.value(i)),
            _ => self.base.get(&key).cloned(),
        }
    }
}

/// What to do to the daemon's environment.
#[derive(Debug, Default, PartialEq)]
struct Changes {
    set: Vec<(String, String)>,
    remove: Vec<String>,
}

/// What changed in the registry from `old` to `new`, laid over the daemon's
/// environment `current`: a variable the registry changed or added is set,
/// unless the daemon holds a value of its own for it (one the registry never
/// had: its launcher set it); a variable the registry dropped goes, if the
/// daemon still holds the registry's old value. PATH entries the registry
/// added join the end of the daemon's PATH, entries it removed leave it.
fn merge(
    current: &[(String, String)],
    old: &[(String, String)],
    new: &[(String, String)],
) -> Changes {
    let index = |vars: &[(String, String)]| -> HashMap<String, (String, String)> {
        vars.iter()
            .map(|(k, v)| (upper(k), (k.clone(), v.clone())))
            .collect()
    };
    let (current, old, new) = (index(current), index(old), index(new));
    let mut changes = Changes::default();
    for (key, (name, value)) in &new {
        let was = old.get(key).map(|(_, v)| v);
        if was == Some(value) {
            continue;
        }
        let now = current.get(key).map(|(_, v)| v);
        if key == "PATH" {
            let old_entries: Vec<&str> = was.map_or(Vec::new(), |p| p.split(';').collect());
            let new_entries: Vec<&str> = value.split(';').filter(|e| !e.is_empty()).collect();
            let removed = |e: &str| {
                old_entries.iter().any(|o| same_dir(o, e))
                    && !new_entries.iter().any(|n| same_dir(n, e))
            };
            let mut entries: Vec<&str> = now
                .map_or(Vec::new(), |p| p.split(';').collect())
                .into_iter()
                .filter(|e| !e.is_empty() && !removed(e))
                .collect();
            for entry in &new_entries {
                if !entries.iter().any(|e| same_dir(e, entry)) {
                    entries.push(entry);
                }
            }
            let joined = entries.join(";");
            if now != Some(&joined) {
                let name = current.get(key).map_or(name, |(n, _)| n);
                changes.set.push((name.clone(), joined));
            }
            continue;
        }
        // The daemon's own value (its launcher's) stays.
        if now.is_some() && now != was {
            continue;
        }
        changes.set.push((name.clone(), value.clone()));
    }
    for (key, (_, value)) in &old {
        if key == "PATH" || new.contains_key(key) {
            continue;
        }
        if let Some((name, now)) = current.get(key) {
            if now == value {
                changes.remove.push(name.clone());
            }
        }
    }
    changes.set.sort();
    changes.remove.sort();
    changes
}

#[cfg(windows)]
mod win {
    use super::{Raw, Vars};
    use chimaera_core::win::wide;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HANDLE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumValueW, RegNotifyChangeKeyValue, RegOpenKeyExW, HKEY,
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_NOTIFY, KEY_READ, REG_EXPAND_SZ,
        REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME, REG_SZ,
    };
    use windows_sys::Win32::System::Threading::{
        CreateEventW, WaitForMultipleObjects, WaitForSingleObject, INFINITE,
    };

    /// The largest value read. Windows caps one environment variable at
    /// 32,767 characters, so a larger value can never be one; it is skipped,
    /// and the values after it are still read.
    const DATA_MAX: usize = 1024 * 1024;

    const USER: &str = "Environment";
    const SYSTEM: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";

    /// An open registry key, closed on drop.
    pub(super) struct Key(HKEY);

    impl Key {
        fn open(root: HKEY, path: &str) -> Option<Self> {
            let path = wide(path);
            let mut key: HKEY = std::ptr::null_mut();
            // SAFETY: `path` is NUL-terminated and outlives the call; `key`
            // is written only on success.
            let rc =
                unsafe { RegOpenKeyExW(root, path.as_ptr(), 0, KEY_READ | KEY_NOTIFY, &mut key) };
            (rc == ERROR_SUCCESS).then_some(Key(key))
        }

        /// Every string value as stored (`REG_EXPAND_SZ` unexpanded: the
        /// caller resolves them, [`super::resolve`]). None when the list
        /// could not be read to its end: a partial list would make the
        /// values after the failure look removed.
        fn values(&self) -> Option<Vec<Raw>> {
            let mut out = Vec::new();
            // The longest value name is 16,383 characters.
            let mut name = vec![0u16; 16_384];
            let mut data = vec![0u8; 64 * 1024];
            let mut index = 0u32;
            loop {
                let mut name_len = name.len() as u32;
                let mut kind = 0u32;
                let mut data_len = data.len() as u32;
                // SAFETY: every buffer is as long as the length passed with it.
                let rc = unsafe {
                    RegEnumValueW(
                        self.0,
                        index,
                        name.as_mut_ptr(),
                        &mut name_len,
                        std::ptr::null(),
                        &mut kind,
                        data.as_mut_ptr(),
                        &mut data_len,
                    )
                };
                if rc == ERROR_NO_MORE_ITEMS {
                    return Some(out);
                }
                if rc == ERROR_MORE_DATA {
                    // `data_len` now holds the size the value needs: read the
                    // same index again with room for it, or past
                    // [`DATA_MAX`] skip it and go on with the next.
                    let need = data_len as usize;
                    if need > data.len() && need <= DATA_MAX {
                        data.resize(need, 0);
                    } else {
                        index += 1;
                    }
                    continue;
                }
                if rc != ERROR_SUCCESS {
                    return None;
                }
                index += 1;
                if kind != REG_SZ && kind != REG_EXPAND_SZ {
                    continue;
                }
                let name = String::from_utf16_lossy(&name[..name_len as usize]);
                let units: Vec<u16> = data[..data_len as usize]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_le_bytes(*c))
                    .take_while(|&u| u != 0)
                    .collect();
                if !name.is_empty() {
                    out.push(Raw {
                        name,
                        value: String::from_utf16_lossy(&units),
                        expand: kind == REG_EXPAND_SZ,
                    });
                }
            }
        }

        /// Ask for `event` to be set at the key's next change (one-shot).
        fn notify(&self, event: HANDLE) -> bool {
            // SAFETY: the key and event are open for the call; the
            // notification is tied to this thread, which never exits.
            let rc = unsafe {
                RegNotifyChangeKeyValue(
                    self.0,
                    0,
                    REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_CHANGE_NAME,
                    event,
                    1,
                )
            };
            rc == ERROR_SUCCESS
        }
    }

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: opened by RegOpenKeyExW, closed once.
            unsafe { RegCloseKey(self.0) };
        }
    }

    pub(super) struct Keys {
        system: Option<Key>,
        user: Option<Key>,
    }

    impl Keys {
        pub(super) fn open() -> Self {
            Keys {
                system: Key::open(HKEY_LOCAL_MACHINE, SYSTEM),
                user: Key::open(HKEY_CURRENT_USER, USER),
            }
        }

        /// The user's environment as the registry composes it now, its
        /// references resolved over `base` (the daemon's environment). None
        /// when a key could not be read to its end. A key that could not be
        /// opened adds nothing.
        pub(super) fn read(&self, base: &[(String, String)]) -> Option<Vars> {
            let read = |k: &Option<Key>| k.as_ref().map_or(Some(Vec::new()), Key::values);
            Some(super::resolve(base, read(&self.system)?, read(&self.user)?))
        }

        /// Arm the one-shot change notification of each key `which` names
        /// (system, user), setting its event; which ones are armed now.
        pub(super) fn arm(&self, events: &[HANDLE; 2], which: [bool; 2]) -> [bool; 2] {
            let mut armed = [false; 2];
            for (i, key) in [&self.system, &self.user].into_iter().enumerate() {
                if let Some(key) = key.as_ref().filter(|_| which[i]) {
                    armed[i] = key.notify(events[i]);
                }
            }
            armed
        }
    }

    /// Block until an armed key changes; which ones did. None when nothing
    /// is armed or the wait fails (then the caller stops watching).
    pub(super) fn wait(events: &[HANDLE; 2], armed: [bool; 2]) -> Option<[bool; 2]> {
        let handles: Vec<HANDLE> = (0..2).filter(|&i| armed[i]).map(|i| events[i]).collect();
        if handles.is_empty() {
            return None;
        }
        // SAFETY: every handle in `handles` is an open event.
        let rc =
            unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, INFINITE) };
        let signalled = rc.checked_sub(WAIT_OBJECT_0).map(|i| i as usize)?;
        let first = *handles.get(signalled)?;
        let mut fired = [false; 2];
        for i in (0..2).filter(|&i| armed[i]) {
            // The other event may be set too; a zero wait takes (and resets)
            // it, so both keys are re-armed.
            // SAFETY: `events[i]` is an open event.
            fired[i] =
                events[i] == first || unsafe { WaitForSingleObject(events[i], 0) } == WAIT_OBJECT_0;
        }
        Some(fired)
    }

    /// Two auto-reset events, one per key; never closed (the watch lasts the
    /// daemon's life) unless creating the second fails.
    pub(super) fn events() -> Option<[HANDLE; 2]> {
        // SAFETY: plain unnamed auto-reset events.
        let a = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if a.is_null() {
            return None;
        }
        let b = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if b.is_null() {
            // SAFETY: `a` was created above and is closed once.
            unsafe { CloseHandle(a) };
            return None;
        }
        Some([a, b])
    }
}

/// Start following the registry (once per process; a no-op in tests, which
/// must not have their environment changed under them).
#[cfg(windows)]
pub(crate) fn start() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    if cfg!(test) {
        return;
    }
    STARTED.call_once(|| {
        let spawned = std::thread::Builder::new()
            .name("registry-env".into())
            .spawn(watch);
        if let Err(err) = spawned {
            tracing::warn!(%err, "cannot follow environment changes in the registry");
        }
    });
}

#[cfg(windows)]
fn watch() {
    let keys = win::Keys::open();
    let Some(events) = win::events() else {
        tracing::warn!("cannot follow environment changes in the registry");
        return;
    };
    // Each key is armed before it is read: a write that lands after a read
    // sets its event and is read at the next turn, never missed.
    let mut armed = keys.arm(&events, [true, true]);
    let mut old = read_at_start(&keys);
    while let Some(fired) = win::wait(&events, armed) {
        // One change in Settings writes several values; let it finish.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let rearmed = keys.arm(&events, fired);
        for i in 0..2 {
            if fired[i] {
                armed[i] = rearmed[i];
            }
        }
        let current = daemon_env();
        let Some(new) = keys.read(&current) else {
            tracing::debug!("the environment in the registry could not be read; trying again at its next change");
            continue;
        };
        let before = baseline(&mut old, new);
        let new = old.as_deref().unwrap_or_default();
        let changes = merge(&current, &before, new);
        let (set, skipped) = settable(changes.set);
        if !set.is_empty() || !changes.remove.is_empty() {
            for (name, value) in &set {
                std::env::set_var(name, value);
            }
            for name in &changes.remove {
                std::env::remove_var(name);
            }
            tracing::info!(
                set = set.len(),
                removed = changes.remove.len(),
                "environment variables changed in Windows settings; new sessions get them"
            );
        }
        if skipped > 0 {
            tracing::warn!(
                skipped,
                "registry environment values no process environment can hold were left out"
            );
        }
    }
    tracing::warn!("stopped following environment changes in the registry");
}

/// The registry's environment at start, read again a few times: a read
/// fails while a key is being written, and the first change after it would
/// then have no baseline ([`baseline`]).
#[cfg(windows)]
fn read_at_start(keys: &win::Keys) -> Option<Vars> {
    for _ in 0..4 {
        if let Some(vars) = keys.read(&daemon_env()) {
            return Some(vars);
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    keys.read(&daemon_env())
}

/// The registry environment a change is measured from, `new` kept as the
/// next one. With none (no read at start succeeded) it is empty, so the first
/// change is applied, not taken as the baseline and lost: it can then only
/// add, as [`merge`] keeps a value the daemon holds and removes nothing the
/// registry never had.
fn baseline(old: &mut Option<Vars>, new: Vars) -> Vars {
    old.replace(new).unwrap_or_default()
}

/// The environment saved in Windows' settings as it reads now: the user's
/// values over the machine's, `REG_EXPAND_SZ` expanded over `base` (the
/// daemon's environment) as [`resolve`] does. Empty when it can't be read.
///
/// Read at each call, not once per daemon: [`watch`] lays a change the user
/// makes in Settings over the daemon's environment, and a copy taken at start
/// would then differ from the daemon's new value. A read is two registry key
/// enumerations, no process and no file.
pub(crate) fn saved(base: &[(String, String)]) -> Vec<(String, String)> {
    win::Keys::open().read(base).unwrap_or_default()
}

/// The daemon's own environment, the names and values that are text.
#[cfg(windows)]
fn daemon_env() -> Vec<(String, String)> {
    std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect()
}

/// The longest value a Windows environment variable holds, in UTF-16 units.
const VALUE_MAX: usize = 32_767;

/// The variables of `set` a process environment can hold, and how many it
/// can't (a name with `=` or a value past [`VALUE_MAX`]): `set_var` would
/// panic on them, or Windows refuse them.
fn settable(set: Vec<(String, String)>) -> (Vec<(String, String)>, usize) {
    let (ok, refused): (Vec<_>, Vec<_>) = set.into_iter().partition(|(name, value)| {
        !name.is_empty()
            && !name.contains(['=', '\0'])
            && !value.contains('\0')
            && value.encode_utf16().count() <= VALUE_MAX
    });
    (ok, refused.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(list: &[(&str, &str)]) -> Vars {
        list.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// Plain (`REG_SZ`) values.
    fn plain(list: &[(&str, &str)]) -> Vec<Raw> {
        list.iter()
            .map(|(k, v)| Raw {
                name: k.to_string(),
                value: v.to_string(),
                expand: false,
            })
            .collect()
    }

    /// Expandable (`REG_EXPAND_SZ`) values.
    fn expandable(list: &[(&str, &str)]) -> Vec<Raw> {
        plain(list)
            .into_iter()
            .map(|r| Raw { expand: true, ..r })
            .collect()
    }

    #[test]
    fn the_user_path_follows_the_system_path_and_user_values_win() {
        let env = resolve(
            &[],
            plain(&[
                ("Path", r"C:\Windows;C:\sys"),
                ("TEMP", r"C:\Windows\Temp"),
                ("OS", "Windows_NT"),
            ]),
            plain(&[("PATH", r"C:\Users\me\bin"), ("TEMP", r"C:\Users\me\Temp")]),
        );
        assert_eq!(
            env,
            vars(&[
                ("Path", r"C:\Windows;C:\sys;C:\Users\me\bin"),
                ("TEMP", r"C:\Users\me\Temp"),
                ("OS", "Windows_NT"),
            ])
        );
    }

    /// An installer adds `JAVA_HOME` and a PATH entry that uses it in one
    /// change: the entry is resolved against the new value, never left as
    /// a literal `%JAVA_HOME%\bin` because the daemon had no `JAVA_HOME`
    /// yet; a changed `JAVA_HOME` wins over the daemon's old one.
    #[test]
    fn a_path_entry_resolves_a_variable_added_in_the_same_change() {
        let base = vars(&[
            ("SystemRoot", r"C:\Windows"),
            ("USERPROFILE", r"C:\Users\me"),
        ]);
        let mut user = expandable(&[("Path", r"%USERPROFILE%\bin;%JAVA_HOME%\bin")]);
        user.extend(plain(&[("JAVA_HOME", r"C:\jdk21")]));
        let env = resolve(
            &base,
            expandable(&[("Path", r"%SystemRoot%\system32")]),
            user.clone(),
        );
        assert_eq!(
            env,
            vars(&[
                ("Path", r"C:\Windows\system32;C:\Users\me\bin;C:\jdk21\bin"),
                ("JAVA_HOME", r"C:\jdk21"),
            ])
        );
        // The daemon still holds the old JAVA_HOME: the registry's new one
        // is what the entry names.
        let mut stale = base.clone();
        stale.push(("JAVA_HOME".into(), r"C:\jdk17".into()));
        let env = resolve(&stale, Vec::new(), user);
        assert_eq!(env[0].1, r"C:\Users\me\bin;C:\jdk21\bin");
    }

    /// Expandable values may name each other in any order; a value that
    /// names itself takes the daemon's value; an unknown name stays as
    /// written, as `ExpandEnvironmentStringsW` leaves it.
    #[test]
    fn expandable_values_name_each_other_in_any_order() {
        let base = vars(&[("PYTHONPATH", r"C:\old")]);
        let env = resolve(
            &base,
            Vec::new(),
            expandable(&[
                ("TOOLS", r"%ROOT%\tools"),
                ("ROOT", r"C:\sdk"),
                ("PYTHONPATH", r"%PYTHONPATH%;%ROOT%\py"),
                ("A", "%B%"),
                ("B", "%A%"),
                ("ODD", "100% %NO_SUCH% %root%"),
            ]),
        );
        let get = |n: &str| env.iter().find(|(k, _)| k == n).map(|(_, v)| v.as_str());
        assert_eq!(get("TOOLS"), Some(r"C:\sdk\tools"));
        assert_eq!(get("PYTHONPATH"), Some(r"C:\old;C:\sdk\py"));
        // A loop ends at the first name revisited, left as written.
        assert_eq!(get("A"), Some("%A%"));
        assert_eq!(get("ODD"), Some(r"100% %NO_SUCH% C:\sdk"));
    }

    /// The expansion matches `ExpandEnvironmentStringsW`'s handling of `%`
    /// (observed: `%NOPE%CHB%` with CHB=bee gives `%NOPEbee`).
    #[test]
    fn percent_signs_follow_expand_environment_strings() {
        let lookup = |name: &str| name.eq_ignore_ascii_case("chb").then(|| "bee".to_string());
        assert_eq!(expand_with("%NOPE_X%CHB%", lookup), "%NOPE_Xbee");
        assert_eq!(expand_with("%%|%CHB|a%chb%z", lookup), "%%|%CHB|abeez");
        assert_eq!(expand_with("50%", lookup), "50%");
        assert_eq!(expand_with("", lookup), "");
    }

    #[test]
    fn values_no_environment_can_hold_are_left_out() {
        let long = "x".repeat(VALUE_MAX + 1);
        let (ok, skipped) = settable(vec![
            ("A".into(), "1".into()),
            ("B=C".into(), "1".into()),
            ("LONG".into(), long),
            ("FITS".into(), "y".repeat(VALUE_MAX)),
        ]);
        assert_eq!(skipped, 2);
        assert_eq!(
            ok.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(),
            ["A", "FITS"]
        );
    }

    /// The real registry reads to its end: `HKCU\Environment` names at
    /// least `TEMP` on every Windows profile. (The machine-value reads are
    /// `chimaera_core::win`'s, tested there.)
    #[test]
    fn reads_the_registry_to_its_end() {
        let keys = win::Keys::open();
        let env = keys.read(&[]).expect("read to the end");
        assert!(env.iter().any(|(k, _)| k.eq_ignore_ascii_case("PATH")));
    }

    /// [`saved`] reads the real registry without writing to it: the machine
    /// saves `ComSpec` (`%SystemRoot%\system32\cmd.exe`, an expandable value)
    /// on every Windows, expanded here over the base's `SystemRoot`.
    #[test]
    fn saved_reads_the_machines_comspec_expanded() {
        let saved = saved(&vars(&[("SystemRoot", r"X:\Win")]));
        let comspec = saved
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("ComSpec"))
            .map(|(_, v)| v.to_ascii_lowercase());
        assert_eq!(comspec.as_deref(), Some(r"x:\win\system32\cmd.exe"));
    }

    #[test]
    fn a_path_entry_added_in_settings_joins_the_end_and_a_removed_one_leaves() {
        let old = vars(&[("Path", r"C:\Windows;C:\old-tool")]);
        let new = vars(&[("Path", r"C:\Windows;C:\new-tool\")]);
        // The launcher put its own entry in front: it stays there.
        let current = vars(&[("Path", r"C:\launcher;C:\Windows;C:\old-tool\")]);
        assert_eq!(
            merge(&current, &old, &new),
            Changes {
                set: vars(&[("Path", r"C:\launcher;C:\Windows;C:\new-tool\")]),
                remove: vec![],
            }
        );
        // Nothing changed in the registry: nothing to do, whatever the
        // daemon holds.
        assert_eq!(merge(&current, &old, &old), Changes::default());
    }

    /// No read at start: the first change is still applied (it only adds),
    /// and the next one is measured from it.
    #[test]
    fn the_first_change_without_a_baseline_is_applied_not_lost() {
        let mut old = None;
        let current = vars(&[("Path", r"C:\Windows"), ("MINE", "launcher")]);
        let new = vars(&[
            ("Path", r"C:\Windows;C:\new-tool"),
            ("ADDED", "1"),
            ("MINE", "reg"),
        ]);
        let before = baseline(&mut old, new.clone());
        assert_eq!(
            merge(&current, &before, &new),
            Changes {
                set: vars(&[("ADDED", "1"), ("Path", r"C:\Windows;C:\new-tool")]),
                remove: vec![],
            }
        );
        assert_eq!(old.as_ref(), Some(&new));
        let next = vars(&[("Path", r"C:\Windows;C:\new-tool")]);
        assert_eq!(baseline(&mut old, next.clone()), new);
        assert_eq!(old, Some(next));
    }

    #[test]
    fn a_launchers_own_value_stays_and_registry_values_follow() {
        let old = vars(&[("JAVA_HOME", r"C:\jdk17"), ("GONE", "x"), ("MINE", "reg")]);
        let new = vars(&[("JAVA_HOME", r"C:\jdk21"), ("ADDED", "1"), ("MINE", "reg2")]);
        let current = vars(&[
            ("JAVA_HOME", r"C:\jdk17"),
            ("GONE", "x"),
            ("MINE", "launcher"),
        ]);
        assert_eq!(
            merge(&current, &old, &new),
            Changes {
                set: vars(&[("ADDED", "1"), ("JAVA_HOME", r"C:\jdk21")]),
                remove: vec!["GONE".to_string()],
            }
        );
        // A removed variable the launcher had set its own way stays.
        let current = vars(&[("GONE", "launcher")]);
        assert!(merge(&current, &old, &new).remove.is_empty());
    }
}
