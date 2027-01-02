//! Update check, download, checksum verification, and two-step install task state machine.

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateTaskState {
    Idle,
    Checking { request_id: u64 },
    UpToDate,
    Available { version: String },
    Downloading { request_id: u64, version: String },
    Verifying { request_id: u64, version: String },
    ReadyToInstall { version: String, confirmed: bool },
    Failed { message: String },
}

/// Guards update lifecycle transitions so stale network/download failures cannot overwrite
/// newer update requests and installer launch strictly requires verification + confirmation.
#[derive(Debug)]
pub struct UpdateTaskGuard {
    next_id: u64,
    active_id: u64,
    state: UpdateTaskState,
}

impl Default for UpdateTaskGuard {
    fn default() -> Self {
        Self {
            next_id: 0,
            active_id: 0,
            state: UpdateTaskState::Idle,
        }
    }
}

impl UpdateTaskGuard {
    pub fn state(&self) -> &UpdateTaskState {
        &self.state
    }

    pub fn begin_check(&mut self) -> u64 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.active_id = self.next_id;
        self.state = UpdateTaskState::Checking {
            request_id: self.active_id,
        };
        self.active_id
    }

    pub fn finish_check(&mut self, request_id: u64, available_version: Option<String>) -> bool {
        if request_id != self.active_id {
            return false;
        }
        self.state = match available_version {
            Some(v) => UpdateTaskState::Available { version: v },
            None => UpdateTaskState::UpToDate,
        };
        true
    }

    pub fn begin_download(&mut self, version: String) -> u64 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.active_id = self.next_id;
        self.state = UpdateTaskState::Downloading {
            request_id: self.active_id,
            version,
        };
        self.active_id
    }

    pub fn mark_verifying(&mut self, request_id: u64, version: String) -> bool {
        if request_id != self.active_id {
            return false;
        }
        self.state = UpdateTaskState::Verifying {
            request_id,
            version,
        };
        true
    }

    pub fn mark_verified_ready(&mut self, request_id: u64, version: String) -> bool {
        if request_id != self.active_id {
            return false;
        }
        self.state = UpdateTaskState::ReadyToInstall {
            version,
            confirmed: false,
        };
        true
    }

    pub fn fail(&mut self, request_id: u64, message: String) -> bool {
        if request_id != self.active_id {
            return false;
        }
        self.state = UpdateTaskState::Failed { message };
        true
    }

    /// Two-step confirmation gate before launching a downloaded installer.
    /// First click arms confirmation (returns `false`); second click approves launch (`true`).
    pub fn request_install_launch(&mut self) -> bool {
        match &mut self.state {
            UpdateTaskState::ReadyToInstall { confirmed, .. } if !*confirmed => {
                *confirmed = true;
                false
            }
            UpdateTaskState::ReadyToInstall { confirmed, .. } if *confirmed => true,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_task_guard_rejects_stale_failures_and_requires_verification_and_two_step_install() {
        let mut guard = UpdateTaskGuard::default();
        let req1 = guard.begin_check();
        let req2 = guard.begin_check();

        // Stale req1 failure must be ignored
        assert!(!guard.fail(req1, "network timeout".into()));
        assert!(matches!(guard.state(), UpdateTaskState::Checking { request_id } if *request_id == req2));

        assert!(guard.finish_check(req2, Some("1.0.1".into())));
        let dl = guard.begin_download("1.0.1".into());
        // Cannot launch before verification
        assert!(!guard.request_install_launch());

        assert!(guard.mark_verifying(dl, "1.0.1".into()));
        assert!(!guard.request_install_launch());

        assert!(guard.mark_verified_ready(dl, "1.0.1".into()));
        // First click arms confirmation, second click launches
        assert!(!guard.request_install_launch());
        assert!(guard.request_install_launch());
    }
}
