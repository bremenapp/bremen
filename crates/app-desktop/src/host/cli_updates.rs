use super::{bail, ensure, fs, AppHost, BTreeMap, PathBuf, Provider, Result, Value};
use crate::cli_updates::{Health, Recovery};

impl AppHost {
    pub(super) fn finish_cli_checks(&mut self) -> Result<()> {
        self.cli_checks.finish();
        let mut next = self.settings.clone();
        let mut changed = false;
        for row in &self.cli_checks.rows {
            let Some(update) = &row.connection else {
                continue;
            };
            if let Some(client) = next.runtime.clients.iter_mut().find(|client| {
                client.provider == update.provider
                    && client.account == update.account
                    && client.profile == update.profile
                    && client.executable == update.executable
            }) {
                // The check captured metadata before the user may have renamed this account.
                let label = client.label.clone();
                *client = update.clone();
                client.label = label;
                if client.compatibility.is_some() {
                    next.runtime.catalog.retain(|entry| {
                        !(entry.model.provider == client.provider.identity().0
                            && Some(&entry.model.account) == client.account.as_ref())
                    });
                    next.runtime.catalog.extend_from_slice(&row.catalog);
                }
                changed = true;
            }
        }
        if changed {
            self.save_settings(&next)?;
            self.runtime
                .refresh_configuration(&mut self.settings.runtime)?;
        }
        for row in &mut self.cli_checks.rows {
            row.connection = None;
            row.catalog.clear();
        }
        Ok(())
    }

    pub(super) fn check_cli_versions(&mut self) {
        if self.cli_update.busy() || self.connection.busy() {
            return;
        }
        let clients = self
            .settings
            .runtime
            .clients
            .iter()
            .filter(|c| c.account.is_some())
            .map(|client| {
                (
                    client.clone(),
                    self.settings
                        .runtime
                        .policy
                        .allows_credits(client.provider, client.account.as_deref().unwrap_or("")),
                )
            })
            .collect();
        self.cli_checks.start(
            clients,
            self.directory.clone(),
            self.runtime.metadata_policy(),
        );
    }

    pub(super) fn cli_update_blocked(&self, provider: Provider) -> Option<String> {
        if self.cli_update.busy() {
            return Some("Wait for the CLI update and reconnection to finish.".into());
        }
        if self.connection.busy()
            || self.cli_checks.busy()
            || self
                .usage_refresh
                .running()
                .iter()
                .any(|(p, _)| p == provider.identity().0)
        {
            return Some("Wait for the CLI check to finish.".into());
        }
        if self.creation.as_ref().is_some_and(|c| c.response.is_none()) {
            return Some("Wait for workspace creation and stop confirmation.".into());
        }
        self.conversations
            .ensure_account_idle(provider.identity().0, None)
            .and_then(|()| self.runtime.ensure_provider_idle(provider))
            .err()
            .map(|_| "Wait for tasks using this CLI to finish.".into())
    }

    pub(super) fn cli_health(&self) -> Vec<Health> {
        self.cli_checks
            .rows
            .iter()
            .filter(|row| {
                self.settings.runtime.clients.iter().any(|client| {
                    client.provider == row.recovery.provider
                        && client.account == row.recovery.account
                        && client.profile == row.recovery.profile
                        && Some(&client.executable) == row.recovery.executable.as_ref()
                })
            })
            .cloned()
            .collect()
    }

    pub(super) fn prepare_cli_update(
        &mut self,
        provider: Provider,
        account: Option<String>,
        profile: Option<PathBuf>,
        executable: Option<PathBuf>,
    ) -> Result<Value> {
        let saved = self.settings.runtime.clients.iter().find(|client| {
            client.provider == provider
                && match (&account, &profile) {
                    (Some(account), _) => client.account.as_ref() == Some(account),
                    (_, Some(profile)) => client.profile.as_ref() == Some(profile),
                    _ => client.profile.is_none(),
                }
        });
        ensure!(
            account.is_none() && profile.is_none() || saved.is_some(),
            "The registered account was not found."
        );
        let path = executable.or_else(|| saved.map(|c| c.executable.clone()));
        // An explicit missing path stays visible for repair; never substitute a
        // different installation behind the confirmation dialog.
        let path = path.or_else(|| crate::connections::find_executable(provider, None).ok());
        let recovery = Recovery::new(
            provider,
            saved.and_then(|c| c.account.clone()).or(account),
            saved.and_then(|c| c.profile.clone()).or(profile),
            path,
        );
        let blocked = self.cli_update_blocked(provider);
        Ok(serde_json::to_value(
            self.cli_update.prepare(recovery, blocked)?,
        )?)
    }

    pub(super) fn confirm_cli_update(&mut self, confirmation: &str) -> Result<Value> {
        let recovery = self.cli_update.confirmed(confirmation)?;
        if let Some(reason) = self.cli_update_blocked(recovery.provider) {
            bail!("{reason}");
        }
        let workspace = self.directory.join("discovery");
        fs::create_dir_all(&workspace)?;
        self.runtime.set_cli_updating(Some(recovery.provider))?;
        if let Err(error) = self.cli_update.start(confirmation, workspace) {
            self.runtime.set_cli_updating(None)?;
            return Err(error);
        }
        self.home(None)
    }

    pub(super) fn finish_cli_update(&mut self) {
        let Some(result) = self.cli_update.take_finished() else {
            return;
        };
        if let Ok(recovery) = result {
            let result = self.reconnect_updated_cli(recovery);
            if result.is_err() {
                self.cli_update.reconnected(&result);
            }
        }
        if !self.cli_update.busy() {
            let _ = self.runtime.set_cli_updating(None);
        }
        crate::bridge::changed();
    }

    fn reconnect_updated_cli(&mut self, recovery: Recovery) -> Result<()> {
        let saved = self.settings.runtime.clients.iter().find(|client| {
            client.provider == recovery.provider
                && client.account == recovery.account
                && client.profile == recovery.profile
        });
        self.connection.start(
            crate::connections::Pending {
                provider: recovery.provider,
                account: recovery.account.clone(),
                profile: recovery.profile,
                label: saved.and_then(|c| c.label.clone()),
                login: false,
                executable: recovery.executable,
                workspace: self.directory.join("discovery"),
                max_percent: 90.0,
                limits: BTreeMap::new(),
                policy_revision: self.settings.runtime.policy.revision.clone(),
                rehearsal: None,
                preserve_policy: saved.is_some_and(|c| c.account.is_some()),
            },
            self.directory.join("tasks.sqlite"),
            self.settings
                .runtime
                .policy
                .allows_credits(recovery.provider, recovery.account.as_deref().unwrap_or("")),
        )
    }

    pub(super) fn record_cli_connection(&mut self, required_error: Option<String>) {
        let Some(snapshot) = self.connection.snapshot() else {
            return;
        };
        if snapshot.stage == app_core::providers::ConnectionStage::Cancelled {
            return;
        }
        let recovery = Recovery::new(
            snapshot.provider,
            snapshot.account,
            snapshot.profile,
            snapshot.executable,
        );
        let mut row = Health::new(recovery, snapshot.cli_version, required_error);
        if let Some(reason) = &row.required_error {
            if let Some(client) = self.settings.runtime.clients.iter().find(|client| {
                client.provider == row.recovery.provider
                    && client.account == row.recovery.account
                    && client.profile == row.recovery.profile
                    && Some(&client.executable) == row.recovery.executable.as_ref()
            }) {
                let mut rejected = client.clone();
                match rejected.reject_connection(reason.clone()) {
                    Ok(()) => row.connection = Some(rejected),
                    Err(error) => app_core::diagnostic!(
                        "connection",
                        "Could not record failed connection evidence: {error:#}"
                    ),
                }
            }
        }
        self.cli_checks.record(row);
    }
}
