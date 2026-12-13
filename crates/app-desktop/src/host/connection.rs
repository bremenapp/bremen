//! Register, reconnect and configure provider accounts for desktop use.
use super::app_host::ensure_percent;
use super::AppHost;
use anyhow::{bail, ensure, Context, Result};
use app_core::orchestration::{Client, Provider};
use app_core::ModelPolicy;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
#[cfg(test)]
use std::os::unix::fs::DirBuilderExt;
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
impl AppHost {
    #[cfg(test)]
    pub(super) fn connect(
        &mut self,
        mut client: Client,
        workspace: Option<&Path>,
        max_percent: f64,
        overrides: &BTreeMap<String, f64>,
    ) -> Result<Value> {
        ensure!(
            !self.connection.busy(),
            "Wait for CLI connection verification before changing settings"
        );
        self.runtime.end_limit_waits()?;
        ensure!(
            !self.runtime.has_active_work(),
            "Finish or cancel running tasks before changing connection settings"
        );
        crate::connections::find_executable(client.provider, Some(&client.executable))?;
        let percentages = std::iter::once(&max_percent).chain(overrides.values());
        for value in percentages {
            ensure_percent(*value)?;
        }
        // Discovery reads account metadata only. Without a project it runs in an
        // empty app-owned directory, never in the user's home or a project.
        let workspace = match workspace {
            Some(path) => path.canonicalize()?,
            None => {
                let path = self.directory.join("discovery");
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(&path)?;
                path.canonicalize()?
            }
        };
        ensure!(workspace.is_dir(), "Select a project folder");
        // Legacy Connect requests omit account. Bind an existing profile before
        // reading its permission; discovery still verifies the actual login.
        if client.account.is_none() {
            client.account = self
                .settings
                .runtime
                .clients
                .iter()
                .find(|saved| saved.provider == client.provider && saved.profile == client.profile)
                .and_then(|saved| saved.account.clone());
        }
        let discovery = client.discover(&mut self.store, &workspace)?;
        self.accept_connection(client, &discovery, max_percent, overrides)
    }

    pub(super) fn accept_connection(
        &mut self,
        client: Client,
        discovery: &app_core::providers::Discovery,
        max_percent: f64,
        overrides: &BTreeMap<String, f64>,
    ) -> Result<Value> {
        let catalog = discovery.capabilities();
        ensure!(
            !catalog.is_empty(),
            "Could not find supported models for the connected account"
        );
        self.runtime.end_limit_waits()?;
        ensure!(
            !self.runtime.has_active_work(),
            "Finish or cancel running tasks before changing connection settings"
        );
        let observations = discovery.observations();
        self.store.observe_quota_metadata(observations)?;
        self.runtime
            .refresh_configuration(&mut self.settings.runtime)?;
        let client = self.bind_client(client, discovery)?;
        let provider = client.provider.identity().0;
        let account = discovery.account();
        let mut next = self.settings.clone();
        if let Some(saved) = next.runtime.clients.iter_mut().find(|c| {
            c.provider == client.provider
                && (c.account.as_deref() == Some(account) || c.profile == client.profile)
        }) {
            *saved = client.clone();
        } else {
            next.runtime.clients.push(client.clone());
        }
        next.runtime
            .catalog
            .retain(|c| c.model.provider != provider || c.model.account != account);
        next.runtime.catalog.extend(catalog.clone());
        let previous = next.runtime.policy.clone();
        next.runtime
            .policy
            .models
            .retain(|p| p.model.provider != provider || p.model.account != account);
        for entry in catalog {
            next.runtime.policy.models.push(ModelPolicy {
                model: entry.model,
                allow_workspace_write: true,
                limits: Vec::new(),
            });
        }
        next.runtime.policy.retain_quota_limits(&previous);
        next.quota_overrides
            .entry(provider.into())
            .or_default()
            .entry(account.into())
            .or_default()
            .extend(overrides.clone());
        next.add_quota_limits(observations, max_percent);
        next.runtime.policy.revision = format!(
            "desktop-{}",
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        );
        self.runtime.edit_accounts(&next.runtime, None, |runtime| {
            let mut saved = next.clone();
            saved.runtime = runtime.clone();
            Self::write_settings(&self.directory, &saved)
        })?;
        self.sync_account_labels(&next)?;
        self.views.clear();
        self.replace_settings(next)?;
        self.fill_recommended_roles()?;
        Ok(json!({ "home": self.home(None)? }))
    }

    pub(super) fn bind_client(
        &self,
        mut client: Client,
        discovery: &app_core::providers::Discovery,
    ) -> Result<Client> {
        let account = discovery.account();
        ensure!(
            client.account.as_deref().is_none_or(|id| id == account),
            app_core::providers::AccountChanged(client.provider)
        );
        let provider_clients = self
            .settings
            .runtime
            .clients
            .iter()
            .filter(|c| c.provider == client.provider);
        for saved in provider_clients {
            if saved.profile == client.profile {
                ensure!(
                    saved.account.as_deref().is_none_or(|id| id == account),
                    "This connection's account changed. Use Add Account to register a different account."
                );
                if client.label.is_none() {
                    client.label = saved.label.clone();
                }
            } else {
                ensure!(
                    saved.account.as_deref() != Some(account),
                    "This account is already registered. Sign in with a different account."
                );
                ensure!(
                    client.provider.properties().multiple_accounts,
                    "This provider does not support multiple registered accounts"
                );
            }
        }
        client.accept_discovery(discovery)?;
        if client.label.is_none() {
            // An added account is named by its sign-in, not "Existing".
            client.label = Some(match &client.profile {
                Some(_) => client
                    .account_email
                    .clone()
                    .unwrap_or_else(|| account.to_owned()),
                None => "Existing account".into(),
            });
        }
        Ok(client)
    }

    pub(super) fn accept_reconnection(
        &mut self,
        client: Client,
        discovery: &app_core::providers::Discovery,
        model_catalog: &mut app_core::providers::ModelCatalogDiagnostics,
    ) -> Result<()> {
        self.runtime.ensure_provider_idle(client.provider)?;
        self.store
            .observe_quota_metadata(discovery.observations())?;
        self.runtime
            .refresh_configuration(&mut self.settings.runtime)?;
        let catalog = discovery.capabilities();
        let client = self.bind_client(client, discovery)?;
        let provider = client.provider.identity().0;
        let account = discovery.account();
        let existing: Vec<_> = self
            .settings
            .runtime
            .catalog
            .iter()
            .filter(|m| m.model.provider == provider && m.model.account == account)
            .collect();
        ensure!(
            !catalog.is_empty()
                && catalog.iter().all(|m| existing
                    .iter()
                    .any(|old| old.model.account == m.model.account)),
            "The signed-in account differs. The existing connection is preserved. Check the account in Settings."
        );
        let mut next = self.settings.clone();
        if let Some(saved) = next
            .runtime
            .clients
            .iter_mut()
            .find(|c| c.provider == client.provider && c.account.as_deref() == Some(account))
        {
            *saved = client.clone();
        } else {
            next.runtime.clients.push(client.clone());
        }
        // Updating a runtime does not grant new spending or quota permissions.
        // Keep policies intact; expose only models that already have a policy.
        next.runtime
            .catalog
            .retain(|m| m.model.provider != provider || m.model.account != account);
        next.runtime.catalog.extend(catalog.into_iter().filter(|m| {
            let enabled = next
                .runtime
                .policy
                .models
                .iter()
                .any(|p| p.model == m.model);
            if !enabled {
                model_catalog
                    .excluded
                    .push(app_core::providers::ModelExclusion {
                        model: Some(m.model.model.clone()),
                        reason: app_core::providers::ModelExclusionReason::NotEnabledByPolicy,
                    });
            }
            enabled
        }));
        ensure!(
            next.runtime
                .catalog
                .iter()
                .any(|m| m.model.provider == provider && m.model.account == account),
            "No models support the saved usage limits. The existing connection is preserved."
        );
        if let Some(saved) = next
            .runtime
            .clients
            .iter_mut()
            .find(|c| c.provider == client.provider && c.account == client.account)
        {
            saved.model_catalog = Some(model_catalog.clone());
        }
        self.runtime.edit_accounts(&next.runtime, None, |runtime| {
            let mut saved = next.clone();
            saved.runtime = runtime.clone();
            Self::write_settings(&self.directory, &saved)
        })?;
        self.sync_account_labels(&next)?;
        self.replace_settings(next)?;
        self.fill_recommended_roles()?;
        Ok(())
    }

    pub(super) fn fill_recommended_roles(&mut self) -> Result<()> {
        let recommendations = app_core::recommendations::calculate(
            &self.settings.runtime.clients,
            &self.settings.runtime.catalog,
        );
        self.store
            .fill_recommended_roles(&recommendations, &self.settings.runtime.catalog)
    }

    pub(super) fn begin_connection(
        &mut self,
        provider: Provider,
        account: Option<String>,
        executable: Option<PathBuf>,
        workspace: Option<PathBuf>,
        max_percent: f64,
        limits: BTreeMap<String, f64>,
    ) -> Result<Value> {
        // A refused request must not end a task's wait for its usage reset.
        let percentages = std::iter::once(&max_percent).chain(limits.values());
        for percent in percentages {
            ensure_percent(*percent)?;
        }
        let workspace = match workspace {
            Some(workspace) => workspace,
            None => {
                let path = self.directory.join("discovery");
                fs::create_dir_all(&path)?;
                path
            }
        };
        let workspace = workspace.canonicalize()?;
        ensure!(workspace.is_dir(), "Select a project folder");
        let saved = self.settings.runtime.clients.iter().find(|c| {
            c.provider == provider
                && match account.as_deref() {
                    Some(id) => c.account.as_deref() == Some(id),
                    None => c.profile.is_none(),
                }
        });
        ensure!(
            account.is_none() || saved.is_some(),
            "The registered account was not found"
        );
        self.runtime.end_limit_waits()?;
        ensure!(
            !self.runtime.has_active_work(),
            "Finish or cancel running tasks before changing connection settings"
        );
        self.connection.start(
            crate::connections::Pending {
                provider,
                account: saved.and_then(|c| c.account.clone()),
                profile: saved.and_then(|c| c.profile.clone()),
                label: saved.and_then(|c| c.label.clone()),
                // Tasks run Bremen's copy. Tests connect fixture CLIs by path.
                executable: Some(match executable.filter(|_| cfg!(test)) {
                    Some(chosen) => chosen,
                    None => match (self.cli_copies.executable(provider), saved) {
                        (Some(copy), _) => copy,
                        (None, Some(saved)) if cfg!(test) => saved.executable.clone(),
                        (None, _) => bail!(
                            "Bremen is still installing {}. Try again when it finishes.",
                            provider.properties().cli_name
                        ),
                    },
                }),
                workspace,
                max_percent,
                limits,
                policy_revision: self.settings.runtime.policy.revision.clone(),
                preserve_policy: saved.is_some(),
                rehearsal: saved.and_then(|client| client.rehearsal.clone()),
            },
            self.directory.join("tasks.sqlite"),
        )?;
        self.home(None)
    }

    /// Start the CLI's sign-in for `account`, saved, or the CLI's default
    /// login when none is given.
    pub(super) fn sign_in(&mut self, provider: Provider, account: Option<String>) -> Result<Value> {
        let saved = self.settings.runtime.clients.iter().find(|c| {
            c.provider == provider
                && match account.as_deref() {
                    Some(id) => c.account.as_deref() == Some(id),
                    None => c.profile.is_none(),
                }
        });
        ensure!(
            account.is_none() || saved.is_some(),
            "The registered account was not found"
        );
        let client = match saved {
            Some(saved) => {
                let mut client = saved.clone();
                if let Some(executable) =
                    crate::connections::launcher(None, Some(saved.executable.clone()))
                {
                    client.executable = executable;
                }
                client
            }
            // A CLI with no saved account signs in through Bremen's copy, as
            // Connect checks it; the user may have no CLI of their own.
            None => Client::new(
                provider,
                self.cli_copies.executable(provider).with_context(|| {
                    format!(
                        "Bremen is still installing {}. Try again when it finishes.",
                        provider.properties().cli_name
                    )
                })?,
            ),
        };
        let workspace = self.directory.join("discovery");
        fs::create_dir_all(&workspace)?;
        self.sign_in.start(&client, &workspace)?;
        self.cli_logins.forget(provider);
        self.home(None)
    }

    /// A finished sign-in checks its account again, as I've signed in does.
    pub(super) fn finish_sign_in(&mut self) {
        let Some(signed_in) = self.sign_in.poll() else {
            return;
        };
        if let Some(profile) = signed_in
            .profile
            .clone()
            .filter(|_| signed_in.account.is_none())
        {
            if let Err(error) = self.connect_added_account(signed_in.provider, profile) {
                self.sign_in.fail(signed_in, &error);
            }
            return;
        }
        if let Err(error) = self.begin_connection(
            signed_in.provider,
            signed_in.account.clone(),
            None,
            None,
            100.0,
            BTreeMap::new(),
        ) {
            self.sign_in.fail(signed_in, &error);
        }
    }

    pub(super) fn finish_connection(&mut self) {
        let Some(result) = self.connection.take_finished() else {
            return;
        };
        // Only a failed discovery is a failed required check, not a refused
        // acceptance; the error passes through `and_then` unchanged.
        let check_failed = result.is_err();
        let mut connected_account = None;
        let mut version = None;
        let mut compatibility = None;
        let mut model_catalog = None;
        let previous_revision = self.settings.runtime.policy.revision.clone();
        let result = result.and_then(|connected| {
            ensure!(!self.connection.cancelled(), "Account connection cancelled");
            connected_account = Some(connected.discovery.account().to_owned());
            version = Some(connected.discovery.cli_version().to_owned());
            compatibility = Some(connected.discovery.compatibility());
            model_catalog = Some(connected.discovery.model_catalog().clone());
            ensure!(
                connected.pending.policy_revision == self.settings.runtime.policy.revision,
                "Usage or billing settings changed during verification."
            );
            if connected.pending.preserve_policy {
                let mut report = connected.discovery.model_catalog().clone();
                let result =
                    self.accept_reconnection(connected.client, &connected.discovery, &mut report);
                model_catalog = Some(report);
                result
            } else {
                self.accept_connection(
                    connected.client,
                    &connected.discovery,
                    connected.pending.max_percent,
                    &connected.pending.limits,
                )
                .map(drop)
            }
        });
        if result.is_ok() {
            self.connection
                .accepted_policy(&previous_revision, &self.settings.runtime.policy.revision);
            if let Some(account) = connected_account {
                self.connection.connected_account(&account);
            }
        }
        self.connection
            .finish(&result, version, compatibility, model_catalog);
        self.record_cli_connection(result.as_ref().err().filter(|_| check_failed));
        if let Err(error) = self.connection.start_next() {
            self.connection.finish(&Err(error), None, None, None);
        }
    }

    /// Change saved ceilings without rediscovery. Running tasks keep working
    /// and admit their next model call or command under the new limits.
    pub(super) fn set_limits(
        &mut self,
        provider: Provider,
        account: Option<&str>,
        limits: &BTreeMap<String, f64>,
    ) -> Result<Value> {
        self.runtime
            .refresh_configuration(&mut self.settings.runtime)?;
        let provider = provider.identity().0;
        let mut next = self.settings.clone();
        let mut found = Vec::new();
        for model in &mut next.runtime.policy.models {
            if model.model.provider != provider || account.is_some_and(|a| model.model.account != a)
            {
                continue;
            }
            for limit in &mut model.limits {
                if let Some(value) = limits.get(&limit.window) {
                    ensure_percent(*value)?;
                    limit.max_percent = *value;
                    found.push(limit.window.clone());
                }
            }
        }
        ensure!(
            limits.keys().all(|window| found.contains(window)),
            "This account has not reported that usage window"
        );
        for model in &next.runtime.policy.models {
            if model.model.provider == provider && account.is_none_or(|a| model.model.account == a)
            {
                next.quota_overrides
                    .entry(provider.into())
                    .or_default()
                    .entry(model.model.account.clone())
                    .or_default()
                    .extend(limits.clone());
            }
        }
        next.runtime.policy.revision = format!(
            "desktop-{}",
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        );
        self.save_settings(&next)?;
        self.replace_settings(next)?;
        self.home(None)
    }
}
