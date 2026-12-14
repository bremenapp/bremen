use super::{AppHost, Result};
use crate::cli_copies::Verifier;
use app_core::providers::{ConnectionFailure, Provider};

impl AppHost {
    /// Collect the copy worker's results, switch a ready copy in when nothing
    /// runs its CLI, point saved accounts at the copy tasks run, and start the
    /// next download or check. Runs before each request.
    pub(super) fn tend_cli_copies(&mut self) -> Result<()> {
        self.cli_copies.poll();
        for provider in Provider::ALL {
            let idle = self
                .cli_copies
                .needs_maintenance(provider, self.settings.cli_auto_update)
                && self.cli_idle(provider)?;
            if let Some(switched) =
                self.cli_copies
                    .switch_if_ready(provider, self.settings.cli_auto_update, idle)
            {
                let name = provider.properties().cli_name;
                let text = match &switched.from {
                    Some(from) if crate::cli_release::newer(from, &switched.to) => format!(
                        "Restored {name} {} after {from} failed its check",
                        switched.to
                    ),
                    Some(from) => format!("Updated {name} {from} → {}", switched.to),
                    None => format!("Installed {name} {}", switched.to),
                };
                self.store.record_cli_update(provider.identity().0, &text)?;
                app_core::diagnostic!(
                    "cli copy",
                    "{:?} now runs {}",
                    switched.provider,
                    switched.to
                );
            }
            if idle {
                if self.cli_copies_scheduled {
                    self.cli_copies.repair_if_needed(provider);
                }
                let recheck = self.cli_copies.take_recheck(provider);
                self.point_clients_at_copy(provider, recheck)?;
                self.cli_copies.prune_unused(provider);
            }
            // E84: a CLI not connected yet says whether its copy finds a sign-in.
            let connected = self
                .settings
                .runtime
                .clients
                .iter()
                .any(|c| c.provider == provider);
            if let Some(executable) = self.cli_copies.executable(provider) {
                if !connected && !self.sign_in.busy_for(provider) {
                    self.cli_logins.read(provider, &executable);
                }
            }
            if self.cli_copies_scheduled
                && self.cli_copies.due(provider)
                && (connected
                    || self
                        .cli_copies
                        .status(provider)
                        .failure
                        .is_some_and(|f| f.retry_at_ms.is_some()))
            {
                self.cli_copies
                    .schedule(provider, self.cli_verifier(provider));
            }
        }
        Ok(())
    }

    /// No task, connection check, sign-in or usage read is running this CLI.
    pub(super) fn cli_idle(&self, provider: Provider) -> Result<bool> {
        Ok(!self.store.cli_running(provider.identity().0)?
            && !self.cli_logins.busy_for(provider)
            && !self.connection.busy_for(provider)
            && !self.sign_in.busy_for(provider)
            && !self.cli_checks.busy_for(provider)
            && self
                .usage_refresh
                .running()
                .iter()
                .all(|(p, _)| *p != provider.identity().0))
    }

    /// Saved accounts run the current copy; a check of the new file follows
    /// because its path no longer matches the saved connection evidence.
    fn point_clients_at_copy(&mut self, provider: Provider, recheck: bool) -> Result<()> {
        let Some(executable) = self.cli_copies.executable(provider) else {
            return Ok(());
        };
        if self
            .settings
            .runtime
            .clients
            .iter()
            .filter(|c| c.provider == provider)
            .all(|c| c.executable == executable)
        {
            if recheck
                && self
                    .settings
                    .runtime
                    .clients
                    .iter()
                    .any(|c| c.provider == provider)
            {
                self.cli_checks.reset_started();
                self.check_cli_versions();
            }
            return Ok(());
        }
        let mut next = self.settings.clone();
        for client in next
            .runtime
            .clients
            .iter_mut()
            .filter(|c| c.provider == provider)
        {
            client.executable = executable.clone();
        }
        self.save_and_apply_settings(next)?;
        self.cli_checks.reset_started();
        self.check_cli_versions();
        Ok(())
    }

    /// The first signed-in account checks the provider's new release.
    fn cli_verifier(&self, provider: Provider) -> Option<Verifier> {
        let client = self
            .settings
            .runtime
            .clients
            .iter()
            .find(|c| c.provider == provider && c.account.is_some())?
            .clone();
        Some(Verifier {
            catalog: self
                .settings
                .runtime
                .catalog
                .iter()
                .filter(|c| c.model.provider == provider.identity().0)
                .cloned()
                .collect(),
            client,
            database: self.directory.join("tasks.sqlite"),
            workspace: self
                .directory
                .join("discovery")
                .join(crate::cli_release::key(provider)),
            policy: self.runtime.metadata_policy(),
        })
    }

    pub(super) fn set_cli_auto_update(&mut self, enabled: bool) -> Result<()> {
        let mut next = self.settings.clone();
        next.cli_auto_update = enabled;
        self.save_and_apply_settings(next)
    }

    pub(super) fn retry_cli_copy(&mut self, provider: Provider) {
        let verifier = self.cli_verifier(provider);
        self.cli_copies.retry(provider, verifier);
    }
}

impl AppHost {
    /// The Terminal command that signs the CLI in, run through Bremen's copy so
    /// it works without a `claude` or `codex` of the user's own.
    pub(super) fn login_command(&self, provider: Provider) -> String {
        let command = provider.login_command();
        match self.cli_copies.executable(provider) {
            Some(path) => {
                let args = command.split_once(' ').map_or("", |(_, args)| args);
                format!(
                    "'{}' {args}",
                    path.display().to_string().replace('\'', r"'\''")
                )
            }
            None => command.into(),
        }
    }

    /// A check's fix names the bare `claude` or `codex` login; the copy chip
    /// gets Bremen's copy instead, since the user may have no CLI of their own.
    pub(super) fn copy_login(&self, provider: Provider, failure: &mut ConnectionFailure) {
        if failure.command.as_deref() == Some(provider.login_command()) {
            failure.command = Some(self.login_command(provider));
        }
    }
}
