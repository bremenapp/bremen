use super::*;
use app_core::ModelCapabilities;
use app_core::RoleBinding;
use app_core::{Effort, EffortSupport, ModelId, RoleRevision, Speed};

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
fn catalog_contract_replies() -> Result<BTreeMap<String, Value>> {
    let root = tempfile::tempdir()?;
    let mut host = AppHost::open(root.path())?;
    let mut replies = BTreeMap::new();
    replies.insert("recommendations_disconnected".into(), host.home(None)?);
    host.settings.runtime.clients = vec![
        client(Provider::Codex),
        client(Provider::Claude),
        client(Provider::Antigravity),
    ];
    host.settings.runtime.catalog = vec![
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
        cap(Provider::Antigravity, "gemini-3.8-flash-medium", &[], None),
    ];
    replies.insert("recommendations_home".into(), host.home(None)?);
    host.settings.runtime.clients[1].model_catalog = Some(serde_json::from_value(json!({
        "source":"claude_initialize","observed":true,"missing_model_reason":"cli_version_and_account",
        "excluded":[{"model":"claude-fable-5-1","reason":"disabled_by_cli"}]
    }))?);
    host.settings
        .runtime
        .catalog
        .retain(|c| c.model.model != "claude-fable-5-1");
    replies.insert("recommendations_excluded".into(), host.home(None)?);
    host.settings.runtime.catalog.push(cap(
        Provider::Antigravity,
        "gemini-4-argon-high",
        &[],
        None,
    ));
    replies.insert("recommendations_argon".into(), host.home(None)?);
    Ok(replies)
}

fn catalog() -> Vec<ModelCapabilities> {
    ["gpt-6.1-sol", "gpt-6-astra", "gpt-6.1-terra"]
        .into_iter()
        .map(|model| ModelCapabilities {
            model: ModelId {
                provider: "openai".into(),
                product: "codex".into(),
                account: "fixture".into(),
                model: model.into(),
            },
            effort: EffortSupport::Levels(vec![
                "low".into(),
                "medium".into(),
                "high".into(),
                "max".into(),
            ]),
            default_effort: Some("medium".into()),
            unavailable_efforts: vec![],
            speeds: vec![Speed::Standard, Speed::Fast],
            unavailable_speeds: vec![],
        })
        .collect()
}
fn host() -> Result<(tempfile::TempDir, AppHost)> {
    let root = tempfile::tempdir()?;
    let mut host = AppHost::open(root.path())?;
    let mut client = Client::new(Provider::Codex, root.path().join("must-not-launch"));
    client.account = Some("fixture".into());
    host.settings.runtime.clients = vec![client];
    host.settings.runtime.catalog = catalog();
    Ok((root, host))
}

pub(super) fn contract_replies() -> Result<BTreeMap<String, Value>> {
    let (root, mut host) = host()?;
    let lead = host
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap();
    let mut definition = lead.definition;
    definition.model = Some(host.settings.runtime.catalog[0].model.clone());
    definition.effort = Some("low".into());
    definition.speed = Speed::Fast;
    definition.instructions = "Keep these instructions".into();
    let before =
        host.store
            .update_role(lead.reference, definition, &host.settings.runtime.catalog)?;
    let crew = host.store.default_crew()?;
    let copy = host.store.copy_crew(crew.reference, "Second crew".into())?;
    let workspace = root.path().join("work");
    fs::create_dir(&workspace)?;
    let task = host
        .store
        .create_task("Pinned before recommendations", &workspace)?;
    let pinned = host.store.task_crew_revision(task.id)?;
    let others: Vec<_> = host
        .store
        .roles()?
        .into_iter()
        .filter(|r| r.reference.id != before.reference.id)
        .collect();
    let value = host.dispatch(Request::ApplyRoleRecommendations {
        roles: vec![before.reference.id],
    })?;
    let after: RoleRevision = serde_json::from_value(value["roles"][0].clone())?;
    assert_ne!(after.definition.model, before.definition.model);
    assert_eq!(after.definition.speed, before.definition.speed);
    assert_eq!(
        after.definition.instructions,
        before.definition.instructions
    );
    assert_eq!(after.definition.functions, before.definition.functions);
    assert_eq!(
        host.store
            .roles()?
            .into_iter()
            .filter(|r| r.reference.id != before.reference.id)
            .collect::<Vec<_>>(),
        others
    );
    for id in [crew.reference.id, copy.reference.id] {
        let current = host
            .store
            .saved_crews()?
            .into_iter()
            .find(|t| t.reference.id == id)
            .unwrap();
        let member = current
            .config
            .roles
            .iter()
            .find(|r| r.definition.is_some_and(|d| d.id == before.reference.id))
            .unwrap();
        assert_eq!(member.definition, Some(after.reference));
        assert_eq!(
            current.config.configured_execution(&member.id, None)?.0,
            after.definition.model.clone().unwrap()
        );
        let wire = current.crew_display_value()?;
        assert!(wire["config"]["roles"][0].get("execution").is_none());
        assert!(wire["config"]["roles"][0]
            .get("inherits_role_model")
            .is_none());
    }
    let restored = host.dispatch(Request::UpdateRole {
        expected: after.reference,
        definition: before.definition.clone(),
    })?;
    let restored_role: RoleRevision = serde_json::from_value(restored.clone())?;
    assert_eq!(restored_role.definition, before.definition);
    assert_eq!(host.store.task_crew_revision(task.id)?, pinned);
    assert!(host.store.report(task.id)?.attempts.is_empty());
    let home = host.home(None)?;
    host.dispatch(Request::Shutdown {})?;
    let mut replies = catalog_contract_replies()?;
    replies.extend([
        ("recommendation_applied".into(), value),
        ("recommendation_restored".into(), restored),
        ("recommendation_home".into(), home),
    ]);
    Ok(replies)
}

#[test]
fn role_recommendations_apply_and_restore_without_changing_other_settings_or_task_history(
) -> Result<()> {
    contract_replies()?;
    Ok(())
}

#[test]
fn recommendation_batch_rolls_back_invalid_ids_or_speed_and_restores_empty_roles() -> Result<()> {
    let (_root, mut host) = host()?;
    let original = host.store.roles()?;
    let lead = original
        .iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap();
    for ids in [
        vec![],
        vec![lead.reference.id, lead.reference.id],
        vec![lead.reference.id, i64::MAX],
    ] {
        assert!(host
            .dispatch(Request::ApplyRoleRecommendations { roles: ids })
            .is_err());
        assert_eq!(host.store.roles()?, original);
    }
    let applied = host.dispatch(Request::ApplyRoleRecommendations {
        roles: vec![lead.reference.id],
    })?;
    let after: RoleRevision = serde_json::from_value(applied["roles"][0].clone())?;
    host.dispatch(Request::UpdateRole {
        expected: after.reference,
        definition: lead.definition.clone(),
    })?;
    assert_eq!(
        host.store
            .roles()?
            .into_iter()
            .find(|r| r.reference.id == lead.reference.id)
            .unwrap()
            .definition,
        lead.definition
    );
    let lead = host
        .store
        .roles()?
        .into_iter()
        .find(|r| r.reference.id == lead.reference.id)
        .unwrap();
    let mut def = lead.definition;
    def.model = Some(host.settings.runtime.catalog[1].model.clone());
    def.effort = Some("low".into());
    def.speed = Speed::Fast;
    let lead = host
        .store
        .update_role(lead.reference, def, &host.settings.runtime.catalog)?;
    host.settings.runtime.catalog[1].speeds = vec![Speed::Standard];
    let before = host.store.roles()?;
    let architecture = before
        .iter()
        .find(|r| r.definition.name == "Architecture")
        .unwrap();
    assert!(host
        .dispatch(Request::ApplyRoleRecommendations {
            roles: vec![architecture.reference.id, lead.reference.id]
        })
        .is_err());
    assert_eq!(host.store.roles()?, before);
    for op in [
        "set_role_execution",
        "set_role_model",
        "set_role_speed",
        "set_role_conversation",
        "configure_team",
    ] {
        assert!(serde_json::from_value::<Request>(json!({"op": op})).is_err());
    }
    assert!(serde_json::from_value::<Request>(json!({"op":"apply_role_recommendations","roles":[lead.reference.id],"expected":{"id":1,"revision":1}})).is_err());
    for field in ["model", "model_unset", "effort", "speed", "conversation"] {
        let mut binding = json!({"role":lead.reference,"required":false});
        binding[field] = Value::Null;
        assert!(serde_json::from_value::<RoleBinding>(binding).is_err());
    }
    Ok(())
}

#[test]
fn initialization_fills_only_empty_role_models_and_preserves_existing_values() -> Result<()> {
    let (_root, mut host) = host()?;
    let lead = host
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap();
    let mut definition = lead.definition;
    definition.effort = Some("low".into());
    definition.instructions = "Keep me".into();
    let lead =
        host.store
            .update_role(lead.reference, definition, &host.settings.runtime.catalog)?;
    let recommendations = app_core::recommendations::calculate(
        &host.settings.runtime.clients,
        &host.settings.runtime.catalog,
    );
    host.store
        .fill_recommended_roles(&recommendations, &host.settings.runtime.catalog)?;
    let filled = host
        .store
        .roles()?
        .into_iter()
        .find(|r| r.reference.id == lead.reference.id)
        .unwrap();
    assert!(filled.definition.model.is_some());
    assert_eq!(filled.definition.effort, Some("low".into()));
    assert_eq!(filled.definition.instructions, "Keep me");
    let before = host.store.roles()?;
    host.store
        .fill_recommended_roles(&recommendations, &host.settings.runtime.catalog)?;
    assert_eq!(host.store.roles()?, before);
    Ok(())
}

#[test]
fn connection_and_first_open_fill_only_empty_roles_without_model_turns() -> Result<()> {
    let p = Project::try_new()?;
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
    assert!(filled.iter().all(|r| r.definition.model.is_some()));
    assert_eq!(
        filled
            .iter()
            .find(|r| r.definition.name == "Review")
            .unwrap()
            .definition
            .effort,
        Some("max".into())
    );
    assert_eq!(
        filled
            .iter()
            .find(|r| r.definition.name == "Quick")
            .unwrap()
            .definition
            .model
            .as_ref()
            .unwrap()
            .model,
        "gpt-6.1-terra"
    );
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
    uninitialized.settings.runtime.catalog = host.settings.runtime.catalog.clone();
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
fn a_second_provider_refreshes_only_untouched_automatic_roles() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut host = AppHost::open(root.path())?;
    host.settings.runtime.clients = vec![client(Provider::Claude)];
    host.settings.runtime.catalog = [
        "claude-opus-5-5",
        "claude-fable-5-1",
        "claude-haiku-5-5",
        "claude-sonnet-5-5",
    ]
    .map(|model| {
        cap(
            Provider::Claude,
            model,
            &["low", "medium", "high", "xhigh", "max"],
            None,
        )
    })
    .to_vec();
    host.fill_recommended_roles()?;
    let roles = host.store.roles()?;
    let coding = roles
        .iter()
        .find(|r| r.definition.name == "Coding")
        .unwrap();
    assert_eq!(
        coding.definition.model.as_ref().unwrap().provider,
        "anthropic"
    );
    let review = roles
        .iter()
        .find(|r| r.definition.name == "Review")
        .unwrap();
    // Even choosing the same displayed model is an explicit user edit.
    let chosen = host.store.update_role(
        review.reference,
        review.definition.clone(),
        &host.settings.runtime.catalog,
    )?;
    host.settings.runtime.clients.push(client(Provider::Codex));
    host.settings
        .runtime
        .catalog
        .extend(
            ["gpt-6.1-sol", "gpt-6-astra", "gpt-6.1-terra"].map(|model| {
                cap(
                    Provider::Codex,
                    model,
                    &["low", "medium", "high", "xhigh", "max"],
                    Some("medium"),
                )
            }),
        );
    host.fill_recommended_roles()?;
    let after = host.store.roles()?;
    assert_eq!(
        after
            .iter()
            .find(|r| r.definition.name == "Coding")
            .unwrap()
            .definition
            .model
            .as_ref()
            .unwrap()
            .model,
        "gpt-6.1-sol"
    );
    assert_eq!(
        serde_json::to_value(
            after
                .iter()
                .find(|r| r.reference.id == chosen.reference.id)
                .unwrap()
        )?,
        serde_json::to_value(chosen)?
    );
    let before = serde_json::to_value(&after)?;
    host.fill_recommended_roles()?;
    assert_eq!(serde_json::to_value(host.store.roles()?)?, before);
    Ok(())
}

#[test]
fn batch_recommendations_refresh_each_crew_once_and_skip_unchanged_roles() -> Result<()> {
    let (_root, mut host) = host()?;
    let before = host.store.default_crew()?;
    let ids: Vec<_> = before
        .config
        .roles
        .iter()
        .map(|r| r.definition.unwrap().id)
        .collect();
    let applied = host.dispatch(Request::ApplyRoleRecommendations { roles: ids.clone() })?;
    assert_eq!(applied["roles"].as_array().unwrap().len(), ids.len());
    let current = host.store.default_crew()?;
    assert_eq!(current.reference.revision, before.reference.revision + 1);
    host.dispatch(Request::ApplyRoleRecommendations { roles: ids.clone() })?;
    assert_eq!(host.store.default_crew()?, current);
    host.settings.runtime.catalog.clear();
    let roles = host.store.roles()?;
    host.dispatch(Request::ApplyRoleRecommendations { roles: ids })?;
    assert_eq!(host.store.roles()?, roles);
    assert_eq!(host.store.default_crew()?, current);
    Ok(())
}
