use super::{
    ensure, fs, json, AccountLabel, AccountUse, AppHost, Client, Context, Deserialize, File, Path,
    Provider, Result, Serialize, Settings, SystemTime, Value, UNIX_EPOCH,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RemovalIntent {
    client: Client,
}

/// Profiles Add account creates start with this, so an unsaved one is known.
const ADDED_PREFIX: &str = "added-";

fn labels(settings: &Settings) -> Vec<AccountLabel> {
    settings
        .runtime
        .clients
        .iter()
        .filter_map(|client| {
            Some(AccountLabel {
                provider: client.provider.identity().0.into(),
                account: client.account.clone()?,
                product: client.provider.identity().1.into(),
                label: client.label.clone()?,
            })
        })
        .collect()
}

/// Each subscription's connected accounts, the CLI's own sign-in first so a
/// subscription without a default takes it.
fn connected(settings: &Settings) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    let mut clients: Vec<_> = settings.runtime.clients.iter().collect();
    clients.sort_by_key(|client| client.profile.is_some());
    for client in clients {
        let Some(account) = &client.account else {
            continue;
        };
        let provider = client.provider.identity().0;
        match out.iter_mut().find(|(p, _)| p == provider) {
            Some((_, accounts)) => accounts.push(account.clone()),
            None => out.push((provider.into(), vec![account.clone()])),
        }
    }
    out
}

/// The account that becomes its subscription's default once `client` is
/// removed, as `connected` orders them.
fn next_default(settings: &Settings, client: &Client) -> Option<String> {
    let mut rest = settings.clone();
    rest.runtime.clients.retain(|c| {
        !(c.provider == client.provider
            && c.account == client.account
            && c.profile == client.profile)
    });
    let provider = client.provider.identity().0;
    connected(&rest)
        .into_iter()
        .find(|(p, _)| p == provider)
        .and_then(|(_, accounts)| accounts.into_iter().next())
}

/// Only direct, real directories under the app's account root may be deleted.
/// `remove_dir_all` removes nested symlinks themselves, never their targets.
fn managed_profile(directory: &Path, profile: Option<&Path>) -> Result<()> {
    let Some(profile) = profile else {
        return Ok(());
    };
    let root = directory.join("accounts");
    ensure!(
        profile.parent() == Some(root.as_path()),
        "The account profile is outside the app's account directory."
    );
    match fs::symlink_metadata(&root) {
        Ok(metadata) => ensure!(
            metadata.file_type().is_dir() && root.canonicalize()? == root,
            "The app's account directory has moved or is a symbolic link."
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    match fs::symlink_metadata(profile) {
        Ok(metadata) => ensure!(
            metadata.file_type().is_dir() && profile.canonicalize()? == profile,
            "The account profile has moved or is a symbolic link."
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

impl AppHost {
    // A preference like task extensions can change while a worker creates
    // a task. Leave the task database alone unless the account inputs changed.
    pub(super) fn sync_changed_accounts(&self, next: &Settings) -> Result<()> {
        if labels(next) != labels(&self.settings) || connected(next) != connected(&self.settings) {
            self.sync_account_labels(next)?;
        }
        Ok(())
    }

    /// Labels and default accounts follow the connected clients.
    pub(super) fn sync_account_labels(&self, settings: &Settings) -> Result<()> {
        self.store.set_account_labels(&labels(settings))?;
        self.store.sync_default_accounts(&connected(settings))
    }

    /// Bremen's copy of the CLI signs a new account in; tests sign in through
    /// the fixture CLI already connected.
    fn added_executable(&self, provider: Provider) -> Result<std::path::PathBuf> {
        if let Some(copy) = self.cli_copies.executable(provider) {
            return Ok(copy);
        }
        let saved = self
            .settings
            .runtime
            .clients
            .iter()
            .find(|c| c.provider == provider)
            .filter(|_| cfg!(test));
        saved.map(|c| c.executable.clone()).with_context(|| {
            format!(
                "Bremen is still installing {}. Try again when it finishes.",
                provider.properties().cli_name
            )
        })
    }

    /// Start the CLI's sign-in in a new profile under the app's account
    /// folder. The account is saved only once its check connects it; a
    /// profile left by a sign-in that never connected is removed by the next
    /// Add account.
    pub(super) fn add_account(&mut self, provider: Provider) -> Result<Value> {
        ensure!(
            provider.properties().multiple_accounts,
            "This provider does not support multiple registered accounts"
        );
        // Asked again while it waits, the same sign-in opens the browser again.
        let profile = match self.sign_in.adding(provider) {
            Some(profile) => profile,
            None => {
                ensure!(
                    !self.sign_in.busy() && !self.connection.busy(),
                    "Finish the sign-in or account check under way first."
                );
                self.new_profile()?
            }
        };
        let mut client = Client::new(provider, self.added_executable(provider)?);
        client.profile = Some(profile);
        let workspace = self.directory.join("discovery");
        fs::create_dir_all(&workspace)?;
        self.sign_in.start(&client, &workspace)?;
        self.cli_logins.forget(provider);
        self.home(None)
    }

    /// A new profile for Add account, after removing the ones earlier Add
    /// account sign-ins left without connecting.
    fn new_profile(&self) -> Result<std::path::PathBuf> {
        let root = self.directory.join("accounts");
        fs::create_dir_all(&root)?;
        for entry in fs::read_dir(&root)? {
            let path = entry?.path();
            let unsaved = !self
                .settings
                .runtime
                .clients
                .iter()
                .any(|c| c.profile.as_deref() == Some(path.as_path()));
            let added = path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(ADDED_PREFIX));
            if unsaved && added {
                managed_profile(&self.directory, Some(&path))?;
                fs::remove_dir_all(&path)?;
            }
        }
        // Only this user reads the CLI's credentials in it.
        let profile = root.join(format!(
            "{ADDED_PREFIX}{}",
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        ));
        std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700)
            .create(&profile)?;
        Ok(profile)
    }

    /// Check the account an Add account sign-in left in `profile`, as a new
    /// connection beside the provider's other accounts.
    pub(super) fn connect_added_account(
        &mut self,
        provider: Provider,
        profile: std::path::PathBuf,
    ) -> Result<()> {
        managed_profile(&self.directory, Some(&profile))?;
        self.runtime.end_limit_waits()?;
        ensure!(
            !self.runtime.has_active_work(),
            "Finish or cancel running tasks before changing connection settings"
        );
        let workspace = self.directory.join("discovery");
        fs::create_dir_all(&workspace)?;
        self.connection.start(
            crate::connections::Pending {
                provider,
                account: None,
                profile: Some(profile),
                label: None,
                executable: Some(self.added_executable(provider)?),
                workspace: workspace.canonicalize()?,
                max_percent: 100.0,
                limits: std::collections::BTreeMap::new(),
                policy_revision: self.settings.runtime.policy.revision.clone(),
                preserve_policy: false,
                rehearsal: None,
            },
            self.directory.join("tasks.sqlite"),
        )
    }

    /// Make a connected account its subscription's default.
    pub(super) fn set_default_account(
        &mut self,
        provider: &str,
        account: &str,
        confirmed_missing: Option<&[String]>,
    ) -> Result<Value> {
        ensure!(
            self.settings.runtime.clients.iter().any(|c| {
                c.provider.identity().0 == provider && c.account.as_deref() == Some(account)
            }),
            "The registered account was not found."
        );
        let missing = self.runtime.missing_default_models(
            provider,
            account,
            &self.settings.runtime.catalog,
        )?;
        if !missing.is_empty() && confirmed_missing != Some(missing.as_slice()) {
            return Ok(json!({"missing_models": missing}));
        }
        self.store.set_default_account(provider, account)?;
        self.home(None)
    }

    fn account_index(
        &self,
        provider: Provider,
        account: Option<&str>,
        profile: Option<&Path>,
    ) -> Result<usize> {
        ensure!(
            account.is_some() || profile.is_some(),
            "Select a registered account or pending profile."
        );
        self.settings
            .runtime
            .clients
            .iter()
            .position(|client| {
                client.provider == provider
                    && account.is_none_or(|id| client.account.as_deref() == Some(id))
                    && profile.is_none_or(|path| client.profile.as_deref() == Some(path))
            })
            .context("The registered account was not found.")
    }

    pub(super) fn remove_account(
        &mut self,
        provider: Provider,
        account: Option<&str>,
        profile: Option<&Path>,
        confirmed_uses: Option<&[AccountUse]>,
    ) -> Result<Value> {
        ensure!(
            !self.connection.busy(),
            "Finish or cancel the account connection before removing it."
        );
        ensure!(
            self.creation.as_ref().is_none_or(|c| c.response.is_some()),
            "Wait for workspace creation before removing an account."
        );
        let client =
            self.settings.runtime.clients[self.account_index(provider, account, profile)?].clone();
        if let Some(account) = &client.account {
            self.runtime
                .ensure_account_idle(provider.identity().0, account)?;
            ensure!(
                !self.usage_refresh.reading(provider.identity().0, account),
                "Wait for this account's usage to finish refreshing before removing it."
            );
        }
        managed_profile(&self.directory, client.profile.as_deref())?;
        let uses = match &client.account {
            Some(account) => self.store.account_uses(
                provider.identity().0,
                account,
                next_default(&self.settings, &client).as_deref(),
            )?,
            None => vec![],
        };
        let Some(expected) = confirmed_uses else {
            return Ok(json!({"removed": false, "uses": uses, "home": self.home(None)?}));
        };
        ensure!(
            uses == expected,
            "Account uses changed. Review them again before removing the account."
        );
        self.complete_account_removal(&client, Some(expected), true)?;
        Ok(json!({"removed": true, "uses": uses, "home": self.home(None)?}))
    }

    /// A confirmed removal is durable before any settings/profile are removed.
    /// Retry it before accepting more work, including after an app restart.
    pub(super) fn finish_account_removal(&mut self) -> Result<()> {
        let path = self.directory.join("account-removal.json");
        if !path.try_exists()? {
            return Ok(());
        }
        let saved: Value = serde_json::from_slice(&fs::read(&path)?)?;
        // Retired connections are already excluded from settings. Discard their
        // old removal intent without clearing saved role models or task history.
        if saved.pointer("/client/provider").and_then(Value::as_str) == Some("antigravity") {
            fs::remove_file(path)?;
            return Ok(());
        }
        let intent: RemovalIntent = serde_json::from_value(saved)?;
        self.complete_account_removal(&intent.client, None, false)
    }

    fn complete_account_removal(
        &mut self,
        client: &Client,
        expected: Option<&[AccountUse]>,
        new_intent: bool,
    ) -> Result<()> {
        managed_profile(&self.directory, client.profile.as_deref())?;
        let provider = client.provider.identity().0;
        let mut next = self.settings.clone();
        next.runtime.clients.retain(|c| {
            !(c.provider == client.provider
                && c.account == client.account
                && c.profile == client.profile)
        });
        if let Some(account) = &client.account {
            if let Some(accounts) = next.quota_overrides.get_mut(provider) {
                accounts.remove(account);
            }
            next.runtime
                .catalog
                .retain(|m| m.model.provider != provider || &m.model.account != account);
            next.runtime
                .policy
                .models
                .retain(|m| m.model.provider != provider || &m.model.account != account);
        }
        next.runtime.policy.revision = format!(
            "desktop-{}",
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        );
        let path = self.directory.join("account-removal.json");
        self.runtime.edit_accounts(
            &next.runtime,
            client.account.as_deref().map(|a| (provider, a)),
            |runtime| {
                // Keep the account and recovery UI available if a provider's
                // deletion API fails. Successful per-thread receipts survive a
                // retry; durable settings/profile removal begins only after it.
                if new_intent {
                    self.store.remove_codex_profile_conversations(client)?;
                }
                let persist = || -> Result<()> {
                    if new_intent {
                        app_core::durable_file::replace(
                            &path,
                            &serde_json::to_vec(&RemovalIntent {
                                client: client.clone(),
                            })?,
                        )?;
                    }
                    Ok(())
                };
                if let Some(account) = &client.account {
                    self.store.remove_account_models(
                        provider,
                        account,
                        next_default(&self.settings, client).as_deref(),
                        expected,
                        persist,
                    )?;
                } else {
                    persist()?;
                }
                let mut saved = next.clone();
                saved.runtime = runtime.clone();
                Self::write_settings(&self.directory, &saved)?;
                self.store.set_account_labels(&labels(&next))?;
                self.store.sync_default_accounts(&connected(&next))?;
                if let Some(profile) = &client.profile {
                    managed_profile(&self.directory, Some(profile))?;
                    match fs::remove_dir_all(profile) {
                        Ok(()) => {
                            File::open(profile.parent().expect(
                                "Managed profiles are created inside the accounts directory",
                            ))?
                            .sync_all()?
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                        Err(error) => return Err(error.into()),
                    }
                }
                fs::remove_file(&path)?;
                // A stale intent after a crash is safe to replay. Once unlinked,
                // install the new runtime state even if this final sync fails.
                let _ = File::open(&self.directory).and_then(|dir| dir.sync_all());
                Ok(())
            },
        )?;
        self.replace_settings(next)?;
        self.connection.account_changed(client, true);
        if let Some(account) = &client.account {
            self.usage_refresh.forget(provider, account);
        }
        Ok(())
    }
}
