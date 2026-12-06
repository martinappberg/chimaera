//! Why a public-key sign-in may have failed on Windows, in words the user can
//! act on. The ssh Windows ships gets agent keys from the OpenSSH
//! Authentication Agent service (`ssh-agent`), which is disabled on a fresh
//! install, and it never reads Pageant unless the user's ssh config points
//! `IdentityAgent` at Pageant's named pipe. Either way ssh just says
//! `Permission denied (publickey)`.
//!
//! Read-only by design: the registry value and the pipe listing need no
//! administrator, and nothing here starts a service or edits a config — that
//! stays the user's call.

/// How the `ssh-agent` service starts (its registry `Start` value).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentStart {
    Automatic,
    Manual,
    Disabled,
    Other,
}

impl AgentStart {
    /// The `Start` DWORD under the service's registry key.
    fn from_registry(start: u32) -> Self {
        match start {
            2 => Self::Automatic,
            3 => Self::Manual,
            4 => Self::Disabled,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AgentService {
    pub start: AgentStart,
    /// Its pipe (`\\.\pipe\openssh-ssh-agent`) exists.
    pub running: bool,
}

/// What decides which agent keys an ssh on this machine could offer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct KeyAgents {
    /// The `ssh-agent` service; `None` when it is not installed.
    pub service: Option<AgentService>,
    /// This user's Pageant pipe, when Pageant runs.
    pub pageant_pipe: Option<String>,
    /// The agent ssh is pointed at instead of the service: the host's
    /// `IdentityAgent` (from `ssh -G`), else `SSH_AUTH_SOCK`.
    pub identity_agent: Option<String>,
}

/// The pipe the `ssh-agent` service listens on.
const AGENT_PIPE: &str = "openssh-ssh-agent";

/// The hint for a sign-in refused with `publickey` among its methods, or
/// `None` when nothing here explains it (the agent runs and holds no
/// accepted key, ssh is pointed at an agent of the user's choosing, or
/// `IdentityAgent none` turns agents off).
pub(crate) fn publickey_hint(agents: &KeyAgents) -> Option<String> {
    let chosen = agents
        .identity_agent
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty());
    if chosen.is_some_and(|a| a.eq_ignore_ascii_case("none")) {
        return None;
    }
    if let Some(pipe) = &agents.pageant_pipe {
        if chosen.is_some_and(|a| a.to_ascii_lowercase().contains("pageant")) {
            return None;
        }
        return Some(format!(
            "Pageant is running, but Windows' OpenSSH can't use its keys until Pageant's \
             OpenSSH support is on: start Pageant with --openssh-config \
             \"%USERPROFILE%\\.ssh\\pageant.conf\" and put \"Include pageant.conf\" at the top \
             of ~/.ssh/config, or add IdentityAgent \"{pipe}\" there yourself."
        ));
    }
    if chosen.is_some() {
        return None;
    }
    let service = agents.service?;
    if service.running {
        return None;
    }
    Some(match service.start {
        AgentStart::Disabled => "If your key is in ssh-agent: the OpenSSH Authentication Agent \
             service is disabled, so ssh can't get it. In an administrator PowerShell run \
             \"Set-Service ssh-agent -StartupType Automatic; Start-Service ssh-agent\", then \
             ssh-add your key."
            .to_string(),
        _ => "If your key is in ssh-agent: the OpenSSH Authentication Agent service is \
              stopped, so ssh can't get it. Run \"Start-Service ssh-agent\" (set its startup \
              type to Automatic to keep it on), then ssh-add your key."
            .to_string(),
    })
}

/// From the names under `\\.\pipe\`: whether the agent service's pipe is
/// there, and `user`'s Pageant pipe (`pageant.<user>.<hash>`; a shared
/// machine lists every user's). With no user name, any Pageant pipe.
fn read_pipes<'a>(
    pipes: impl IntoIterator<Item = &'a str>,
    user: Option<&str>,
) -> (bool, Option<String>) {
    let prefix = match user {
        Some(user) => format!("pageant.{}.", user.to_ascii_lowercase()),
        None => "pageant.".to_string(),
    };
    let mut agent = false;
    let mut pageant = None;
    for name in pipes {
        if name.eq_ignore_ascii_case(AGENT_PIPE) {
            agent = true;
        } else if pageant.is_none() && name.to_ascii_lowercase().starts_with(&prefix) {
            pageant = Some(format!(r"\\.\pipe\{name}"));
        }
    }
    (agent, pageant)
}

/// This machine's agents now. `identity_agent` is the host's learned
/// `IdentityAgent`, if its ssh config sets one.
#[cfg(windows)]
pub(crate) fn detect(identity_agent: Option<String>) -> KeyAgents {
    let names: Vec<String> = pipe_names();
    let user = std::env::var("USERNAME").ok();
    let (running, pageant_pipe) = read_pipes(names.iter().map(String::as_str), user.as_deref());
    KeyAgents {
        service: service_start().map(|start| AgentService { start, running }),
        pageant_pipe,
        identity_agent: identity_agent
            .or_else(|| std::env::var("SSH_AUTH_SOCK").ok())
            .filter(|a| !a.trim().is_empty()),
    }
}

/// Every named pipe on the machine; empty when the listing fails.
#[cfg(windows)]
fn pipe_names() -> Vec<String> {
    std::fs::read_dir(r"\\.\pipe\")
        .map(|dir| {
            dir.filter_map(|e| e.ok()?.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default()
}

/// The `ssh-agent` service's start type, read from its registry key (any
/// user may read it); `None` when the service is not installed.
#[cfg(windows)]
fn service_start() -> Option<AgentStart> {
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD,
    };
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (key, name) = (
        wide(r"SYSTEM\CurrentControlSet\Services\ssh-agent"),
        wide("Start"),
    );
    let mut value = 0u32;
    let mut len = std::mem::size_of::<u32>() as u32;
    // SAFETY: NUL-terminated strings; `value` holds the `len` bytes a DWORD
    // read may write.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut value as *mut u32).cast(),
            &mut len,
        )
    };
    (status == 0).then(|| AgentStart::from_registry(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGEANT: &str = r"\\.\pipe\pageant.jane.0123abcd";

    fn service(start: AgentStart, running: bool) -> Option<AgentService> {
        Some(AgentService { start, running })
    }

    #[test]
    fn a_disabled_or_stopped_agent_service_says_how_to_start_it() {
        let disabled = publickey_hint(&KeyAgents {
            service: service(AgentStart::Disabled, false),
            ..KeyAgents::default()
        })
        .unwrap();
        assert!(disabled.contains("service is disabled"), "{disabled}");
        assert!(disabled.contains("administrator"), "{disabled}");
        assert!(disabled.contains("-StartupType Automatic"), "{disabled}");
        for start in [AgentStart::Manual, AgentStart::Automatic, AgentStart::Other] {
            let stopped = publickey_hint(&KeyAgents {
                service: service(start, false),
                ..KeyAgents::default()
            })
            .unwrap();
            assert!(stopped.contains("service is stopped"), "{stopped}");
            assert!(stopped.contains("Start-Service ssh-agent"), "{stopped}");
        }
    }

    #[test]
    fn a_running_agent_or_a_chosen_agent_needs_no_hint() {
        let running = KeyAgents {
            service: service(AgentStart::Automatic, true),
            ..KeyAgents::default()
        };
        assert_eq!(publickey_hint(&running), None);
        // No service installed, no Pageant: nothing to say.
        assert_eq!(publickey_hint(&KeyAgents::default()), None);
        // The user's own agent (a 1Password or Git Bash socket) replaces the
        // service, so its state says nothing about this failure.
        let chosen = KeyAgents {
            service: service(AgentStart::Disabled, false),
            identity_agent: Some(r"\\.\pipe\openssh-ssh-agent-1password".into()),
            ..KeyAgents::default()
        };
        assert_eq!(publickey_hint(&chosen), None);
        // `IdentityAgent none` turns agents off: neither the service nor
        // Pageant matters any more. A blank value is no choice at all.
        for (agent, hinted) in [("none", false), ("NONE", false), (" ", true)] {
            for pageant_pipe in [None, Some(PAGEANT.to_string())] {
                let off = KeyAgents {
                    service: service(AgentStart::Disabled, false),
                    identity_agent: Some(agent.into()),
                    pageant_pipe,
                };
                let hint = publickey_hint(&off);
                assert_eq!(hint.is_some(), hinted, "{agent:?}: {hint:?}");
            }
        }
    }

    #[test]
    fn a_running_pageant_without_openssh_support_names_its_pipe() {
        for service in [
            None,
            service(AgentStart::Disabled, false),
            service(AgentStart::Automatic, true),
        ] {
            let hint = publickey_hint(&KeyAgents {
                service,
                pageant_pipe: Some(PAGEANT.into()),
                identity_agent: None,
            })
            .unwrap();
            assert!(hint.starts_with("Pageant is running"), "{hint}");
            assert!(hint.contains("--openssh-config"), "{hint}");
            assert!(
                hint.contains(&format!("IdentityAgent \"{PAGEANT}\"")),
                "{hint}"
            );
            assert!(!hint.contains("Authentication Agent"), "{hint}");
        }
        // ssh pointed elsewhere still can't read Pageant.
        let elsewhere = publickey_hint(&KeyAgents {
            pageant_pipe: Some(PAGEANT.into()),
            identity_agent: Some(r"\\.\pipe\openssh-ssh-agent".into()),
            ..KeyAgents::default()
        });
        assert!(elsewhere.is_some_and(|h| h.starts_with("Pageant is running")));
    }

    #[test]
    fn pageant_already_wired_up_leaves_the_plain_refusal() {
        for agent in [PAGEANT, r"\\.\PIPE\Pageant.jane.0123abcd"] {
            let wired = KeyAgents {
                service: service(AgentStart::Disabled, false),
                pageant_pipe: Some(PAGEANT.into()),
                identity_agent: Some(agent.into()),
            };
            assert_eq!(publickey_hint(&wired), None, "{agent}");
        }
    }

    #[test]
    fn pipes_name_the_agent_service_and_this_users_pageant() {
        let pipes = [
            "InitShutdown",
            "pageant.bob.ffff",
            "OpenSSH-SSH-Agent",
            "pageant.Jane.0123abcd",
        ];
        assert_eq!(
            read_pipes(pipes, Some("jane")),
            (true, Some(r"\\.\pipe\pageant.Jane.0123abcd".into()))
        );
        assert_eq!(read_pipes(pipes, Some("carol")), (true, None));
        assert_eq!(
            read_pipes(pipes, None),
            (true, Some(r"\\.\pipe\pageant.bob.ffff".into()))
        );
        // A pipe that merely mentions the agent is not the service's.
        assert_eq!(
            read_pipes(["openssh-ssh-agent-1password", "pageantish"], Some("jane")),
            (false, None)
        );
    }

    #[test]
    fn registry_start_values_map_to_start_types() {
        assert_eq!(AgentStart::from_registry(2), AgentStart::Automatic);
        assert_eq!(AgentStart::from_registry(3), AgentStart::Manual);
        assert_eq!(AgentStart::from_registry(4), AgentStart::Disabled);
        assert_eq!(AgentStart::from_registry(0), AgentStart::Other);
    }

    /// The live listing sees a pipe this process serves, so the agent's and
    /// Pageant's pipes are found the same way.
    #[cfg(windows)]
    #[tokio::test]
    async fn the_pipe_listing_sees_a_live_pipe() {
        let name = format!("chimaera-key-agent-test-{}", std::process::id());
        let _server = tokio::net::windows::named_pipe::ServerOptions::new()
            .first_pipe_instance(true)
            .create(format!(r"\\.\pipe\{name}"))
            .unwrap();
        assert!(pipe_names().iter().any(|p| p == &name));
        // Reading the service's start type never fails loudly, installed or not.
        let _ = service_start();
    }
}
