use super::{AppHost, Result};
use crate::cli_checks::{Observation, Recovery};

impl AppHost {
    pub(super) fn finish_usage_refresh(&mut self) -> Result<()> {
        let mut next = self.settings.clone();
        let mut changed = false;
        for (observed, email) in self.usage_refresh.take_accounts() {
            if let Some(client) = next.runtime.clients.iter_mut().find(|client| {
                client.provider == observed.provider
                    && client.account == observed.account
                    && client.profile == observed.profile
                    && client.executable == observed.executable
                    // A failed check can finish before this email is drained.
                    // Fill a missing display value without replacing newer evidence.
                    && (client.account_email.is_none()
                        || client.connection_checked_at_ns <= observed.connection_checked_at_ns)
            }) {
                if client.account_email.as_ref() != Some(&email) {
                    client.account_email = Some(email);
                    changed = true;
                }
            }
        }
        if changed {
            self.save_and_apply_settings(next)?;
        }
        Ok(())
    }

    pub(super) fn finish_cli_checks(&mut self) -> Result<()> {
        self.cli_checks.finish();
        for row in &mut self.cli_checks.rows {
            if std::mem::take(&mut row.copy_failed) {
                if let Some(path) = &row.recovery.executable {
                    self.cli_copies.reject_current(row.recovery.provider, path);
                }
            }
        }
        let mut next = self.settings.clone();
        let mut changed = false;
        for row in &self.cli_checks.rows {
            let Some(update) = &row.connection else {
                continue;
            };
            if let Some(client) = next.runtime.clients.iter_mut().find(|client| {
                // The saved path the check started from: a moved CLI comes
                // back with the path it was found at.
                client.provider == update.provider
                    && client.account == update.account
                    && client.profile == update.profile
                    && Some(&client.executable) == row.recovery.executable.as_ref()
            }) {
                // The usage handshake or a rename may finish during this check.
                let mut refreshed = update.clone();
                refreshed.retain_display_metadata(client);
                *client = refreshed;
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
        if self.connection.busy() {
            return;
        }
        let clients = self
            .settings
            .runtime
            .clients
            .iter()
            .filter(|c| c.account.is_some())
            .cloned()
            .collect();
        self.cli_checks.start(
            clients,
            self.directory.clone(),
            self.runtime.metadata_policy(),
        );
    }

    pub(super) fn record_cli_connection(&mut self, required_error: Option<&anyhow::Error>) {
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
        let mut row = Observation::new(recovery, required_error.map(ToString::to_string));
        if let Some(error) = required_error {
            if let Some(client) = self.settings.runtime.clients.iter().find(|client| {
                client.provider == row.recovery.provider
                    && client.account == row.recovery.account
                    && client.profile == row.recovery.profile
                    && Some(&client.executable) == row.recovery.executable.as_ref()
            }) {
                let mut rejected = client.clone();
                match rejected.reject_connection(error) {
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
