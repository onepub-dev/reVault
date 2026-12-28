use crate::agent_config::{AgentConfig, PreventSleep};
use crate::agent_log::log_agent_event;
use crate::agent_protocol::SecretActivityKind;
use crate::sleep_watcher::InteractiveAuthorizationRequired;
use crate::sleep_watcher::SleepInhibitor;
use std::collections::BTreeMap;
use std::io;
use std::time::Instant;

#[derive(Debug)]
pub(crate) struct ActiveSecretProcess {
    pub(crate) pid: u32,
    pub(crate) kind: SecretActivityKind,
    started_at: Instant,
}

pub(crate) struct ActiveSecretRegistry {
    config: AgentConfig,
    processes: BTreeMap<u64, ActiveSecretProcess>,
    sleep_inhibitor: Option<SleepInhibitor>,
}

impl ActiveSecretRegistry {
    pub(crate) fn new(config: AgentConfig) -> Self {
        Self {
            config,
            processes: BTreeMap::new(),
            sleep_inhibitor: None,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.processes.is_empty()
    }

    pub(crate) fn terminate_on_suspend(&self) -> bool {
        self.config.terminate_on_suspend
    }

    pub(crate) fn register(&mut self, pid: u32, kind: SecretActivityKind) -> io::Result<u64> {
        validate_pid(pid)?;
        let token = next_token(&self.processes)?;
        self.ensure_inhibitor()?;

        self.processes.insert(
            token,
            ActiveSecretProcess {
                pid,
                kind,
                started_at: Instant::now(),
            },
        );
        log_agent_event(format!(
            "secret activity registered pid={pid} kind={}",
            kind.as_str()
        ));
        Ok(token)
    }

    fn ensure_inhibitor(&mut self) -> io::Result<()> {
        self.ensure_inhibitor_with(|| {
            SleepInhibitor::acquire_active("reVault secret operation in progress")
        })
    }

    fn ensure_inhibitor_with(
        &mut self,
        acquire: impl FnOnce() -> io::Result<SleepInhibitor>,
    ) -> io::Result<()> {
        if self.sleep_inhibitor.is_none() && self.config.prevent_sleep != PreventSleep::Off {
            match acquire() {
                Ok(inhibitor) => {
                    self.sleep_inhibitor = Some(inhibitor);
                    log_agent_event("active secret suspend inhibitor acquired");
                }
                Err(err)
                    if self.config.prevent_sleep == PreventSleep::Auto
                        && err
                            .get_ref()
                            .is_some_and(|e| e.is::<InteractiveAuthorizationRequired>()) =>
                {
                    log_agent_event("Warning: sleep inhibition requires interactive authorization; continuing without inhibition in auto mode");
                }
                Err(err) => {
                    let guidance = if err
                        .get_ref()
                        .is_some_and(|e| e.is::<InteractiveAuthorizationRequired>())
                    {
                        "Use `lbx session protection prevent-sleep auto` to allow this operation when interactive authorization is unavailable."
                    } else {
                        "Check `lbx session protection status` and the system sleep service. To explicitly allow sleep, run `lbx session protection prevent-sleep off`."
                    };
                    return Err(io::Error::other(format!(
                        "requested sleep inhibition unavailable: {err}. {guidance}"
                    )));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn resumed(&mut self) -> io::Result<()> {
        if !self.processes.is_empty() {
            self.ensure_inhibitor()?;
        }
        Ok(())
    }

    pub(crate) fn unregister(&mut self, pid: u32, token: u64) {
        let Some(process) = self.processes.get(&token) else {
            log_agent_event(format!("secret activity unregister missed pid={pid}"));
            return;
        };
        if process.pid != pid {
            log_agent_event(format!(
                "secret activity unregister rejected pid={pid} token={token}"
            ));
            return;
        }
        if let Some(process) = self.processes.remove(&token) {
            log_agent_event(format!(
                "secret activity unregistered pid={} kind={} age_ms={}",
                process.pid,
                process.kind.as_str(),
                elapsed_ms(process.started_at)
            ));
        }
        self.release_inhibitor_if_idle();
    }

    pub(crate) fn suspend_requested(&mut self) {
        let count = self.processes.len();
        if count == 0 {
            self.sleep_inhibitor.take();
            return;
        }
        if !self.config.terminate_on_suspend {
            log_agent_event(format!(
                "suspend requested; active secret processes retained count={count}"
            ));
            self.sleep_inhibitor.take();
            return;
        }

        // Active clients own their suspend watcher and self-termination. The
        // agent never sends signals to reusable numeric process identifiers.
        self.processes.clear();
        self.sleep_inhibitor.take();
    }

    fn release_inhibitor_if_idle(&mut self) {
        if self.processes.is_empty() && self.sleep_inhibitor.take().is_some() {
            log_agent_event("active secret suspend inhibitor released");
        }
    }
}

fn next_token(processes: &BTreeMap<u64, ActiveSecretProcess>) -> io::Result<u64> {
    loop {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).map_err(|err| io::Error::other(err.to_string()))?;
        let token = u64::from_le_bytes(bytes);
        if token != 0 && !processes.contains_key(&token) {
            return Ok(token);
        }
    }
}

fn elapsed_ms(started_at: Instant) -> u128 {
    started_at.elapsed().as_millis()
}

fn validate_pid(pid: u32) -> io::Result<()> {
    if pid == 0 || pid > i32::MAX as u32 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid individual process ID",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn registration_validates_individual_pid_before_state_changes() {
        let config = AgentConfig {
            prevent_sleep: PreventSleep::Off,
            terminate_on_suspend: false,
        };
        let mut registry = ActiveSecretRegistry::new(config);
        for pid in [0, i32::MAX as u32 + 1, u32::MAX] {
            assert_eq!(
                registry
                    .register(pid, SecretActivityKind::Open)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidInput
            );
            assert!(registry.is_empty());
        }
        assert!(validate_pid(1).is_ok());
        assert!(validate_pid(i32::MAX as u32).is_ok());
    }

    #[test]
    fn registry_registers_and_unregisters_without_inhibitor() {
        let config = AgentConfig {
            prevent_sleep: PreventSleep::Off,
            terminate_on_suspend: false,
        };
        let mut registry = ActiveSecretRegistry::new(config);
        let token = registry.register(1234, SecretActivityKind::Open).unwrap();
        assert!(!registry.is_empty());
        registry.unregister(1234, token);
        assert!(registry.is_empty());
    }

    #[test]
    fn suspend_clears_registry_when_termination_disabled() {
        let config = AgentConfig {
            prevent_sleep: PreventSleep::Off,
            terminate_on_suspend: false,
        };
        let mut registry = ActiveSecretRegistry::new(config);
        registry
            .register(1234, SecretActivityKind::Variables)
            .unwrap();
        registry.suspend_requested();
        assert!(!registry.is_empty());
    }

    #[test]
    fn auto_retries_only_interactive_authorization_and_respects_explicit_policy() {
        let mut registry = ActiveSecretRegistry::new(AgentConfig {
            prevent_sleep: PreventSleep::Auto,
            terminate_on_suspend: true,
        });
        let denied = || {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                InteractiveAuthorizationRequired,
            ))
        };
        registry.ensure_inhibitor_with(denied).unwrap();
        assert!(registry.terminate_on_suspend());
        assert!(registry
            .ensure_inhibitor_with(|| Err(io::ErrorKind::PermissionDenied.into()))
            .is_err());
        registry.config.prevent_sleep = PreventSleep::On;
        assert!(registry.ensure_inhibitor_with(denied).is_err());
        registry.config.prevent_sleep = PreventSleep::Off;
        registry
            .ensure_inhibitor_with(|| panic!("unexpected inhibitor request"))
            .unwrap();
    }

    #[test]
    fn elapsed_ms_is_monotonic_enough_for_logs() {
        let started = Instant::now() - Duration::from_millis(5);
        assert!(elapsed_ms(started) >= 5);
    }
}
