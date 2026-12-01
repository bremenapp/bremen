use super::{
    ensure, fs, json, AccountLabel, AccountUse, AppHost, Client, Context, Deserialize, File, Path,
    Provider, Result, Serialize, Settings, SystemTime, Value, UNIX_EPOCH,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RemovalIntent {
    client: Client,
}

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
    pub(super) fn sync_account_labels(&self, settings: &Settings) -> Result<()> {
        self.store.set_account_labels(&labels(settings))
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
            Some(account) => self.store.account_uses(provider.identity().0, account)?,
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
                    self.store
                        .remove_account_models(provider, account, expected, persist)?;
                } else {
                    persist()?;
                }
                let mut saved = next.clone();
                saved.runtime = runtime.clone();
                Self::write_settings(&self.directory, &saved)?;
                self.store.set_account_labels(&labels(&next))?;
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
