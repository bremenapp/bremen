use super::*;

fn cap(
    provider: Provider,
    model: &str,
    levels: &[&str],
    default: Option<&str>,
) -> ModelCapabilities {
    ModelCapabilities {
        model: ModelId {
            provider: provider.identity().0.into(),
            product: provider.identity().1.into(),
            account: format!("{provider:?}-account"),
            model: model.into(),
        },
        effort: if levels.is_empty() {
            EffortSupport::ModelDefined
        } else {
            EffortSupport::Levels(levels.iter().map(|v| (*v).into()).collect())
        },
        default_effort: default.map(Effort::from),
        unavailable_efforts: vec![],
        speeds: vec![Speed::Standard, Speed::Fast],
        unavailable_speeds: vec![],
    }
}
fn client(provider: Provider) -> Client {
    let mut c = Client::new(provider, "/fixture/cli".into());
    c.account = Some(format!("{provider:?}-account"));
    c.cli_version = Some("1.2.3".into());
    c
}
fn prefs(config: &ExecutionConfig, name: &str) -> Result<ExecutionPreferences> {
    let role = config
        .roles
        .iter()
        .find(|r| r.name == name)
        .context("role")?;
    config.execution_preferences(&role.id, None)
}

pub(super) fn contract_replies() -> Result<BTreeMap<String, Value>> {
    let root = tempfile::tempdir()?;
    let mut host = AppHost::open(root.path())?;
    let mut replies = BTreeMap::new();
    replies.insert("recommendations_disconnected".into(), host.home(None)?);
    let catalog = vec![
        cap(
            Provider::Codex,
            "gpt-6.1-sol",
            &["low", "high"],
            Some("low"),
        ),
        cap(
            Provider::Claude,
            "claude-opus-5-5",
            &["medium", "high"],
            None,
        ),
        cap(Provider::Claude, "claude-fable-5-1", &["high"], None),
        cap(Provider::Gemini, "gemini-3.8-flash-medium", &[], None),
    ];
    host.settings.runtime.clients = vec![
        client(Provider::Codex),
        client(Provider::Claude),
        client(Provider::Gemini),
    ];
    host.settings.catalog = catalog.clone();
    let lead = host
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap();
    let mut definition = lead.definition;
    // A saved role keeps its explicit model, effort, speed, prose and Replies.
    definition.model = Some(catalog[0].model.clone());
    definition.effort = Some(Effort::from("high"));
    definition.speed = Speed::Fast;
    definition.instructions = "Keep this instruction.".into();
    definition.functions.push(RoleFunction {
        id: "respond".into(),
        name: "Respond".into(),
        instructions: "Keep the function instruction.".into(),
        calls_model: true,
    });
    definition.functions.push(RoleFunction {
        id: "format".into(),
        name: "Format".into(),
        instructions: "Keep a separate function speed.".into(),
        calls_model: true,
    });
    definition.functions.push(RoleFunction {
        id: "inspect".into(),
        name: "Inspect".into(),
        instructions: "This function does not call a model.".into(),
        calls_model: false,
    });
    definition.conversation = Some(ConversationModel {
        model: catalog[0].model.clone(),
        effort: Effort::from("low"),
    });
    host.store
        .update_role(lead.reference, definition.clone(), &catalog)?;
    host.fill_recommended_roles()?;
    let roles = host.store.roles()?;
    assert_eq!(
        roles
            .iter()
            .find(|r| r.reference.id == lead.reference.id)
            .unwrap()
            .definition,
        definition
    );
    assert_eq!(
        roles
            .iter()
            .find(|r| r.definition.name == "Implementation")
            .unwrap()
            .definition
            .effort,
        Some(Effort::from("low"))
    );
    let all = host.store.create_role_team(
        "All roles",
        &roles
            .iter()
            .map(|r| RoleBinding {
                role: r.reference,
                model_unset: false,
                model: None,
                effort: None,
                speed: None,
                required: false,
            })
            .collect::<Vec<_>>(),
        None,
        &catalog,
    )?;
    let all = host.store.set_role_execution_with_speed(
        all.reference,
        lead.reference.id,
        Some(catalog[0].model.clone()),
        Some(Effort::from("high")),
        Some(Speed::Standard),
        &catalog,
    )?;
    let mut config = all.config;
    config.functions[0].execution = Some(ExecutionOverrides {
        model: Some(Preference::Fixed(catalog[0].model.clone())),
        effort: Some(Preference::Fixed(Effort::from("high"))),
        speed: Some(Speed::Fast),
    });
    config.functions[1].execution = Some(ExecutionOverrides {
        speed: Some(Speed::Fast),
        ..ExecutionOverrides::default()
    });
    // Both an overridden function and a speed-only function can be shared with
    // an unselected role. Apply and undo must preserve that role's choices.
    let shared: Vec<_> = config
        .functions
        .iter()
        .take(2)
        .map(|f| f.id.clone())
        .collect();
    let all = host.store.update_team(all.reference, config)?;
    let other = host.store.copy_team(all.reference, "Other crew")?;
    let mut config = all.config;
    config
        .roles
        .iter_mut()
        .find(|r| r.name == "Architecture")
        .unwrap()
        .functions
        .extend(shared.clone());
    // Historical teams may share functions; current composition edits do not
    // create this shape, so install it as a persisted legacy fixture.
    rusqlite::Connection::open(root.path().join("tasks.sqlite"))?.execute(
        "UPDATE team_revisions SET data=?3 WHERE team_id=?1 AND revision=?2",
        rusqlite::params![
            all.reference.id,
            all.reference.revision,
            serde_json::to_string(&config)?
        ],
    )?;
    let all = ExecutionSnapshot {
        reference: all.reference,
        config,
    };
    let original = all.clone();
    let role = |name: &str| {
        original
            .config
            .roles
            .iter()
            .find(|r| r.name == name)
            .unwrap()
            .definition
            .unwrap()
            .id
    };
    let lead_id = role("Lead");
    let impl_id = role("Implementation");
    let saved_roles = serde_json::to_value(host.store.roles()?)?;
    replies.insert("recommendations_home".into(), host.home(None)?);
    replies.insert("recommendations_before".into(), original.display_value()?);
    let applied: ExecutionSnapshot =
        serde_json::from_value(host.dispatch(Request::ApplyRoleRecommendations {
            expected: all.reference,
            roles: vec![lead_id, impl_id],
        })?)?;
    assert_eq!(
        prefs(&applied.config, "Lead")?.model,
        Preference::Fixed(catalog[1].model.clone())
    );
    assert_eq!(
        prefs(&applied.config, "Lead")?.effort,
        Preference::Fixed(Effort::from("medium"))
    );
    assert_eq!(prefs(&applied.config, "Lead")?.speed, Speed::Standard);
    let applied_lead = applied
        .config
        .roles
        .iter()
        .find(|r| r.name == "Lead")
        .unwrap();
    let function = applied
        .config
        .execution_preferences(&applied_lead.id, Some(&applied_lead.functions[0]))?;
    assert_eq!(function.model, Preference::Fixed(catalog[1].model.clone()));
    assert_eq!(function.effort, Preference::Fixed(Effort::from("medium")));
    assert_eq!(function.speed, Speed::Fast);
    assert_eq!(
        prefs(&applied.config, "Implementation")?.effort,
        Preference::Fixed(Effort::from("low"))
    );
    for (old, new) in original.config.roles.iter().zip(&applied.config.roles) {
        assert_eq!(old.instructions, new.instructions);
        assert_eq!(old.conversation, new.conversation);
        assert_eq!(old.execution.speed, new.execution.speed);
        assert_eq!(old.inherits_role_speed, new.inherits_role_speed);
        if ![lead_id, impl_id].contains(&old.definition.unwrap().id) {
            assert_eq!(old, new);
        }
    }
    assert_eq!(serde_json::to_value(host.store.roles()?)?, saved_roles);
    assert_eq!(
        host.store.execution_snapshot(other.reference)?.config,
        other.config
    );
    assert_eq!(
        host.store.execution_snapshot(original.reference)?.config,
        original.config
    );
    replies.insert("recommendations_applied".into(), applied.display_value()?);
    // Validate every requested role before writing a revision.
    assert!(host
        .dispatch(Request::ApplyRoleRecommendations {
            expected: applied.reference,
            roles: vec![lead_id, i64::MAX]
        })
        .is_err());
    assert!(host
        .dispatch(Request::ApplyRoleRecommendations {
            expected: applied.reference,
            roles: vec![lead_id, lead_id]
        })
        .is_err());
    assert!(host
        .dispatch(Request::ApplyRoleRecommendations {
            expected: original.reference,
            roles: vec![lead_id]
        })
        .is_err());
    assert_eq!(
        host.store
            .teams()?
            .into_iter()
            .find(|t| t.reference.id == applied.reference.id)
            .unwrap()
            .reference,
        applied.reference
    );
    // One-role request and the established undo request use the same concrete values.
    let one: ExecutionSnapshot =
        serde_json::from_value(host.dispatch(Request::ApplyRoleRecommendations {
            expected: applied.reference,
            roles: vec![lead_id],
        })?)?;
    let undone: ExecutionSnapshot =
        serde_json::from_value(host.dispatch(Request::SetRoleExecution {
            expected: one.reference,
            role: lead_id,
            model: Some(catalog[0].model.clone()),
            effort: Some(Effort::from("high")),
            speed: Some(Speed::Standard),
        })?)?;
    assert_eq!(
        prefs(&undone.config, "Lead")?,
        prefs(&original.config, "Lead")?
    );
    let undone_lead = undone
        .config
        .roles
        .iter()
        .find(|r| r.name == "Lead")
        .unwrap();
    for id in undone_lead.functions.iter().take(2) {
        assert_eq!(
            undone
                .config
                .execution_preferences(&undone_lead.id, Some(id))?
                .speed,
            Speed::Fast
        );
    }
    for id in &shared {
        assert_eq!(
            original.config.functions.iter().find(|f| &f.id == id),
            undone.config.functions.iter().find(|f| &f.id == id)
        );
    }
    // Undo cannot keep a function speed unsupported by the restored model.
    host.settings.catalog[0].speeds = vec![Speed::Standard];
    assert!(host
        .dispatch(Request::SetRoleExecution {
            expected: undone.reference,
            role: lead_id,
            model: Some(catalog[0].model.clone()),
            effort: Some(Effort::from("high")),
            speed: Some(Speed::Standard),
        })
        .is_err());
    assert_eq!(
        host.store
            .teams()?
            .into_iter()
            .find(|t| t.reference.id == undone.reference.id)
            .unwrap()
            .reference,
        undone.reference
    );
    host.settings.catalog = catalog.clone();
    replies.insert("recommendations_undone".into(), undone.display_value()?);
    // Preserving an unsupported saved speed rejects the whole request.
    host.settings.catalog[1].speeds = vec![Speed::Standard];
    assert!(host
        .dispatch(Request::ApplyRoleRecommendations {
            expected: undone.reference,
            roles: vec![impl_id, lead_id]
        })
        .is_err());
    assert_eq!(
        host.store
            .teams()?
            .into_iter()
            .find(|t| t.reference.id == undone.reference.id)
            .unwrap()
            .reference,
        undone.reference
    );
    host.settings.catalog = catalog.clone();
    let clients = std::mem::take(&mut host.settings.runtime.clients);
    let unavailable: ExecutionSnapshot =
        serde_json::from_value(host.dispatch(Request::ApplyRoleRecommendations {
            expected: undone.reference,
            roles: vec![lead_id],
        })?)?;
    assert_eq!(unavailable.reference, undone.reference);
    assert_eq!(unavailable.config, undone.config);
    host.settings.runtime.clients = clients;

    // Account-specific absence and known exclusions are distinct from no connection.
    host.settings.runtime.clients[1].model_catalog = Some(serde_json::from_value(json!({
        "source":"claude_initialize","observed":true,"missing_model_reason":"cli_version_and_account",
        "excluded":[{"model":"claude-fable-5-1","reason":"disabled_by_cli"}]
    }))?);
    host.settings
        .catalog
        .retain(|c| c.model.model != "claude-fable-5-1");
    replies.insert("recommendations_excluded".into(), host.home(None)?);
    // A high variant is required for Verification; a medium ID is not substituted.
    let r =
        sitta_core::recommendations::calculate(&[client(Provider::Gemini)], &host.settings.catalog);
    assert!(r.for_role("Verification").is_none());
    host.settings
        .catalog
        .push(cap(Provider::Gemini, "gemini-4-argon-high", &[], None));
    replies.insert("recommendations_argon".into(), host.home(None)?);
    // An explicit role speed change still retires its function speeds, while
    // shared functions in other roles remain unchanged.
    let changed_speed: ExecutionSnapshot =
        serde_json::from_value(host.dispatch(Request::SetRoleExecution {
            expected: undone.reference,
            role: lead_id,
            model: Some(catalog[0].model.clone()),
            effort: Some(Effort::from("high")),
            speed: Some(Speed::Fast),
        })?)?;
    let changed_lead = changed_speed
        .config
        .roles
        .iter()
        .find(|r| r.name == "Lead")
        .unwrap();
    for function in changed_speed
        .config
        .functions
        .iter()
        .filter(|f| changed_lead.functions.contains(&f.id))
    {
        assert!(function
            .execution
            .as_ref()
            .is_none_or(|e| e.speed.is_none()));
    }
    for id in &shared {
        assert_eq!(
            original.config.functions.iter().find(|f| &f.id == id),
            changed_speed.config.functions.iter().find(|f| &f.id == id)
        );
    }
    // Filling a cleared role default must not rebuild or rename the crew's
    // historical shared functions, including copies made during recommendation.
    host.store
        .remove_account_models("openai", "Codex-account", None, || Ok(()))?;
    let before_fill = host
        .store
        .teams()?
        .into_iter()
        .find(|t| t.reference.id == changed_speed.reference.id)
        .unwrap();
    host.fill_recommended_roles()?;
    let after_fill = host
        .store
        .teams()?
        .into_iter()
        .find(|t| t.reference.id == before_fill.reference.id)
        .unwrap();
    assert_eq!(before_fill.config.functions, after_fill.config.functions);
    for (before, after) in before_fill
        .config
        .roles
        .iter()
        .zip(&after_fill.config.roles)
    {
        assert_eq!(before.functions, after.functions);
    }
    Ok(replies)
}

#[test]
fn recommendations_preserve_saved_choices_and_apply_only_selected_crew_roles() -> Result<()> {
    contract_replies()?;
    Ok(())
}

#[test]
fn connection_and_first_open_fill_only_empty_roles_without_model_turns() -> Result<()> {
    let p = Project::new()?;
    let fixture = p.fixture(FixtureProvider::Codex)?;
    p.mode(FixtureProvider::Codex, "recommendation-models")?;
    let mut host = AppHost::open(p.root.path())?;
    host.dispatch(Request::Connect {
        client: Client::new(Provider::Codex, fixture.executable.clone()),
        workspace: Some(p.workspace.clone()),
        max_percent: 90.,
        limits: BTreeMap::new(),
    })?;
    let filled = host.store.roles()?;
    assert!(filled.iter().all(|r| r
        .definition
        .model
        .as_ref()
        .is_some_and(|m| m.model == "gpt-6.1-sol")));
    assert!(filled
        .iter()
        .filter(|r| matches!(r.definition.name.as_str(), "Lead" | "Implementation"))
        .all(|r| r.definition.effort == Some(Effort::from("low"))));
    assert!(filled.iter().all(|r| r.definition.conversation.is_none()));
    assert!(!fixture
        .executable
        .parent()
        .unwrap()
        .join("turn-requests")
        .exists());
    let before = serde_json::to_value(&filled)?;
    drop(host);
    let mut host = AppHost::open(p.root.path())?;
    assert_eq!(serde_json::to_value(host.store.roles()?)?, before);
    // Existing settings without the initialization marker are initialized once.
    host.settings.role_defaults_initialized = false;
    host.save_settings(&host.settings)?;
    drop(host);
    let host = AppHost::open(p.root.path())?;
    assert!(host.settings.role_defaults_initialized);
    assert_eq!(serde_json::to_value(host.store.roles()?)?, before);
    let initial = tempfile::tempdir()?;
    let mut uninitialized = AppHost::open(initial.path())?;
    assert!(uninitialized
        .store
        .roles()?
        .iter()
        .all(|r| r.definition.model.is_none()));
    uninitialized.settings.runtime.clients = host.settings.runtime.clients.clone();
    uninitialized.settings.catalog = host.settings.catalog.clone();
    uninitialized.settings.role_defaults_initialized = false;
    uninitialized.save_settings(&uninitialized.settings)?;
    drop(uninitialized);
    let initialized = AppHost::open(initial.path())?;
    assert!(initialized
        .store
        .roles()?
        .iter()
        .all(|r| r.definition.model.is_some()));
    assert!(initialized.settings.role_defaults_initialized);
    Ok(())
}

#[test]
fn filling_a_removed_account_does_not_invalidate_a_crews_saved_speed() -> Result<()> {
    for function_speed in [false, true] {
        let root = tempfile::tempdir()?;
        let mut host = AppHost::open(root.path())?;
        let mut catalog = vec![
            cap(
                Provider::Claude,
                "claude-opus-5-5",
                &["medium", "high"],
                None,
            ),
            cap(
                Provider::Codex,
                "gpt-6.1-sol",
                &["medium", "high"],
                Some("medium"),
            ),
        ];
        host.settings.runtime.clients = vec![client(Provider::Claude), client(Provider::Codex)];
        host.settings.catalog = catalog.clone();
        host.fill_recommended_roles()?;
        let implementation = host
            .store
            .roles()?
            .into_iter()
            .find(|r| r.definition.name == "Implementation")
            .unwrap();
        let mut definition = implementation.definition;
        definition.functions.push(RoleFunction {
            id: "change".into(),
            name: "Change".into(),
            instructions: "Apply a change.".into(),
            calls_model: true,
        });
        host.store
            .update_role(implementation.reference, definition, &catalog)?;
        let roles = host.store.roles()?;
        let selected: Vec<_> = roles
            .iter()
            .filter(|r| matches!(r.definition.name.as_str(), "Lead" | "Implementation"))
            .collect();
        let team = host.store.create_role_team(
            "Saved fast crew",
            &selected
                .iter()
                .map(|r| RoleBinding {
                    role: r.reference,
                    model_unset: false,
                    model: None,
                    effort: None,
                    speed: (r.definition.name == "Implementation").then_some(if function_speed {
                        Speed::Standard
                    } else {
                        Speed::Fast
                    }),
                    required: false,
                })
                .collect::<Vec<_>>(),
            None,
            &catalog,
        )?;
        let team = if function_speed {
            let mut config = team.config;
            config.functions[0].execution.as_mut().unwrap().speed = Some(Speed::Fast);
            host.store.update_team(team.reference, config)?
        } else {
            team
        };
        host.store
            .remove_account_models("openai", "Codex-account", None, || Ok(()))?;
        catalog[1].speeds = vec![Speed::Standard];
        host.settings.catalog = catalog;
        host.fill_recommended_roles()?;
        let team = host
            .store
            .teams()?
            .into_iter()
            .find(|t| t.reference.id == team.reference.id)
            .unwrap();
        let saved = prefs(&team.config, "Implementation")?;
        assert_eq!(saved.model, Preference::Sitta);
        assert_eq!(
            saved.speed,
            if function_speed {
                Speed::Standard
            } else {
                Speed::Fast
            }
        );
        let implementation = team
            .config
            .roles
            .iter()
            .find(|r| r.name == "Implementation")
            .unwrap();
        assert_eq!(
            team.config
                .execution_preferences(&implementation.id, Some(&implementation.functions[0]))?
                .speed,
            Speed::Fast
        );
        assert_eq!(saved.effort, Preference::Fixed(Effort::from("medium")));
    }
    Ok(())
}
