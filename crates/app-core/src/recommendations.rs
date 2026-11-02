//! Bundled starting choices only. Never used to switch a running assignment.
use crate::providers::{Client, ModelExclusionReason, Provider};
use crate::{Effort, EffortSupport, ModelCapabilities, ModelId, Speed};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::OnceLock;

#[derive(Deserialize)]
struct Table {
    version: String,
    models: BTreeMap<String, Model>,
    roles: Vec<Role>,
}
#[derive(Deserialize)]
struct Model {
    provider: Provider,
    model: String,
    name: String,
    documented_default: Option<String>,
    #[serde(default)]
    default_ids: Vec<String>,
}
#[derive(Deserialize)]
struct Role {
    role: String,
    name: String,
    reason: Option<String>,
    candidates: Vec<Candidate>,
}
#[derive(Deserialize)]
struct Candidate {
    model: String,
    effort: String,
}
fn table() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| {
        serde_json::from_str(include_str!("../data/role-recommendations.json"))
            .expect("valid bundled recommendation data")
    })
}

#[derive(Clone, Debug, Serialize)]
pub struct Recommendations {
    pub version: String,
    pub roles: Vec<RoleRecommendation>,
}
#[derive(Clone, Debug, Serialize)]
pub struct RoleRecommendation {
    pub role: String,
    pub name: String,
    pub reason: Option<String>,
    pub candidates: Vec<RecommendationCandidate>,
    /// Zero-based candidate position; null when none can be selected.
    pub selected: Option<usize>,
}
#[derive(Clone, Debug, Serialize)]
pub struct RecommendationCandidate {
    pub provider: Provider,
    pub model_id: String,
    pub name: String,
    pub account: Option<String>,
    pub cli_version: Option<String>,
    pub requested_effort: Effort,
    /// Concrete identity/effort to save. Antigravity's effort is encoded in model.model.
    pub model: Option<ModelId>,
    pub effort: Option<Effort>,
    pub used_default_effort: bool,
    pub speed: Speed,
    pub available: bool,
    pub unavailable: Option<RecommendationUnavailable>,
}
#[derive(Clone, Debug, Serialize)]
pub struct RecommendationUnavailable {
    pub code: &'static str,
    pub message: String,
}
impl Recommendations {
    #[must_use]
    pub fn for_role(&self, name: &str) -> Option<&RecommendationCandidate> {
        let role = self.roles.iter().find(|r| r.name == name)?;
        role.candidates.get(role.selected?)
    }
}
fn supported(cap: &ModelCapabilities, effort: &Effort) -> bool {
    match (&cap.effort, effort) {
        (EffortSupport::ModelDefined, Effort::ModelDefined) => true,
        (EffortSupport::Levels(levels), Effort::Level(v)) => {
            levels.contains(v) && !cap.unavailable_efforts.iter().any(|e| &e.value == v)
        }
        _ => false,
    }
}

/// Concrete default reported by the CLI, or a bundled documented default that
/// the connected CLI's effort catalog also supports.
#[must_use]
pub fn default_effort(cap: &ModelCapabilities) -> Option<Effort> {
    cap.default_effort
        .clone()
        .or_else(|| match &cap.effort {
            EffortSupport::ModelDefined => Some(Effort::ModelDefined),
            _ => table()
                .models
                .values()
                .find(|m| {
                    m.provider.identity().0 == cap.model.provider && m.model == cap.model.model
                })
                .and_then(|m| m.documented_default.as_ref())
                .map(|v| Effort::Level(v.clone())),
        })
        .filter(|e| supported(cap, e))
}
fn exclusion(reason: ModelExclusionReason) -> (&'static str, &'static str) {
    #[allow(
        clippy::wildcard_imports,
        reason = "This function names each variant of ModelExclusionReason."
    )]
    use ModelExclusionReason::*;
    match reason {
        InvalidMetadata => (
            "invalid_metadata",
            "The CLI returned invalid model metadata.",
        ),
        UnresolvedAlias => (
            "unresolved_alias",
            "The CLI did not resolve this model's alias.",
        ),
        DisabledByCli => (
            "account_unavailable",
            "The CLI disabled this model for this account.",
        ),
        HiddenByCli => (
            "hidden_by_cli",
            "The CLI hides this model from its selectable catalog.",
        ),
        UnsupportedProvider => (
            "unsupported_provider",
            "The app does not support this model through this provider.",
        ),
        NoSupportedEffort => (
            "no_supported_effort",
            "This model has no effort supported by the app.",
        ),
        ConflictingMetadata => (
            "conflicting_metadata",
            "The CLI returned conflicting settings for this model.",
        ),
        NotEnabledByPolicy => (
            "not_enabled_by_policy",
            "This model is not enabled in this account's saved app limits.",
        ),
    }
}
fn candidate(
    spec: &Candidate,
    clients: &[Client],
    catalog: &[ModelCapabilities],
) -> RecommendationCandidate {
    let data = &table().models[&spec.model];
    // The existing CLI login is the default; otherwise keep registration order.
    let client = clients
        .iter()
        .filter(|c| c.provider == data.provider && c.account.is_some())
        .find(|c| c.profile.is_none())
        .or_else(|| {
            clients
                .iter()
                .find(|c| c.provider == data.provider && c.account.is_some())
        });
    let requested = if spec.effort == "default" {
        Effort::ModelDefined
    } else {
        Effort::Level(spec.effort.clone())
    };
    let mut result = RecommendationCandidate {
        provider: data.provider,
        model_id: data.model.clone(),
        name: data.name.clone(),
        account: client.and_then(|c| c.account.clone()),
        cli_version: client.and_then(|c| c.cli_version.clone()),
        requested_effort: requested.clone(),
        model: None,
        effort: None,
        used_default_effort: false,
        speed: Speed::Standard,
        available: false,
        unavailable: None,
    };
    let mut reject = |code, message: String| {
        result.unavailable = Some(RecommendationUnavailable { code, message });
        result.clone()
    };
    let Some(client) = client else {
        return reject(
            "provider_not_connected",
            "Connect this provider to use this model.".into(),
        );
    };
    let ids = if data.provider.properties().effort_in_model_id && spec.effort != "default" {
        vec![format!("{}-{}", data.model, spec.effort)]
    } else if !data.default_ids.is_empty() {
        data.default_ids.clone()
    } else {
        vec![data.model.clone()]
    };
    let matching = |cap: &&ModelCapabilities| {
        data.provider.matches(&cap.model) && ids.contains(&cap.model.model)
    };
    let cap = ids.iter().find_map(|id| {
        catalog.iter().find(|cap| {
            data.provider.matches(&cap.model)
                && cap.model.model == *id
                && Some(&cap.model.account) == client.account.as_ref()
        })
    });
    let Some(cap) = cap else {
        if let Some(entry) = client.model_catalog.as_ref().and_then(|report| {
            report.excluded.iter().find(|e| {
                e.model
                    .as_ref()
                    .is_some_and(|id| ids.contains(id) || id == &data.model)
            })
        }) {
            let (code, message) = exclusion(entry.reason);
            return reject(code, message.into());
        }
        if catalog
            .iter()
            .filter(matching)
            .any(|c| Some(&c.model.account) != client.account.as_ref())
        {
            return reject(
                "account_unavailable",
                "This model is not available in this account's CLI catalog.".into(),
            );
        }
        let version = client.cli_version.as_deref().unwrap_or("unknown version");
        return reject(
            "cli_model_unavailable",
            format!("CLI {version} does not provide this model for this account."),
        );
    };
    result.model = Some(cap.model.clone());
    let mut used_default_effort = false;
    let effort = if data.provider.properties().effort_in_model_id {
        Some(Effort::ModelDefined)
    } else if supported(cap, &requested) {
        Some(requested)
    } else if spec.effort == "default" {
        used_default_effort = true;
        default_effort(cap)
    } else {
        None
    };
    let Some(effort) = effort else {
        result.unavailable = Some(RecommendationUnavailable {
            code: "default_effort_unavailable",
            message: "No supported model default effort is available for this recommendation."
                .into(),
        });
        return result;
    };
    if cap.validate_speed(Speed::Standard).is_err() {
        result.unavailable = Some(RecommendationUnavailable {
            code: "standard_speed_unavailable",
            message: "Standard speed is unavailable for this model.".into(),
        });
        return result;
    }
    result.effort = Some(effort);
    result.used_default_effort = used_default_effort;
    result.available = true;
    result
}
/// Pure calculation over accepted local evidence: no IO, quota refresh or model call.
#[must_use]
pub fn calculate(clients: &[Client], catalog: &[ModelCapabilities]) -> Recommendations {
    Recommendations {
        version: table().version.clone(),
        roles: table()
            .roles
            .iter()
            .map(|role| {
                let candidates: Vec<_> = role
                    .candidates
                    .iter()
                    .map(|c| candidate(c, clients, catalog))
                    .collect();
                let selected = candidates.iter().position(|c| c.available);
                RoleRecommendation {
                    role: role.role.clone(),
                    name: role.name.clone(),
                    reason: role.reason.clone(),
                    candidates,
                    selected,
                }
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn client(provider: Provider, account: &str) -> Client {
        let mut client = Client::new(provider, "/fixture/cli".into());
        client.account = Some(account.into());
        client.cli_version = Some("1.2.3".into());
        client
    }
    fn cap(
        provider: Provider,
        account: &str,
        model: &str,
        levels: &[&str],
        default: Option<&str>,
    ) -> ModelCapabilities {
        ModelCapabilities {
            model: ModelId {
                provider: provider.identity().0.into(),
                product: provider.identity().1.into(),
                account: account.into(),
                model: model.into(),
            },
            effort: if levels.is_empty() {
                EffortSupport::ModelDefined
            } else {
                EffortSupport::Levels(levels.iter().map(|s| (*s).into()).collect())
            },
            default_effort: default.map(Effort::from),
            unavailable_efforts: vec![],
            speeds: vec![Speed::Standard],
            unavailable_speeds: vec![],
        }
    }
    #[test]
    fn requested_defaults_and_review_max_use_only_claude_and_codex() {
        let clients = [client(Provider::Codex, "a"), client(Provider::Claude, "b")];
        let catalog = [
            cap(
                Provider::Codex,
                "a",
                "gpt-6.1-sol",
                &["low", "high", "max"],
                Some("low"),
            ),
            cap(
                Provider::Codex,
                "a",
                "gpt-6.1-terra",
                &["low", "high", "max"],
                Some("low"),
            ),
            cap(
                Provider::Codex,
                "a",
                "gpt-6-astra",
                &["medium", "high", "max"],
                Some("medium"),
            ),
            cap(
                Provider::Claude,
                "b",
                "claude-opus-5-5",
                &["medium", "high", "max"],
                None,
            ),
            cap(
                Provider::Claude,
                "b",
                "claude-fable-5-1",
                &["high", "max"],
                None,
            ),
        ];
        let r = calculate(&clients, &catalog);
        for (role, model, effort) in [
            ("Lead", "claude-opus-5-5", "medium"),
            ("Product", "claude-opus-5-5", "medium"),
            ("Design", "claude-opus-5-5", "medium"),
            ("Architecture", "claude-fable-5-1", "high"),
            ("Quick", "gpt-6.1-terra", "low"),
            ("Research", "gpt-6-astra", "medium"),
            ("Coding", "gpt-6.1-sol", "low"),
            ("Review", "gpt-6-astra", "max"),
        ] {
            let choice = r.for_role(role).unwrap();
            assert_eq!(choice.model.as_ref().unwrap().model, model);
            assert_eq!(choice.effort, Some(effort.into()));
        }
        assert!(r
            .roles
            .iter()
            .flat_map(|r| &r.candidates)
            .all(|c| c.provider != Provider::Antigravity));
        assert!(calculate(&[], &[])
            .roles
            .iter()
            .all(|r| r.selected.is_none()));
    }

    #[test]
    fn a_single_provider_uses_supported_fallbacks_without_lowering_review_max() {
        for provider in [Provider::Claude, Provider::Codex] {
            let clients = [client(provider, "a")];
            let models = if provider == Provider::Claude {
                vec!["claude-opus-5-5", "claude-fable-5-1", "claude-sonnet-5-5"]
            } else {
                vec!["gpt-6-astra", "gpt-6.1-sol", "gpt-6.1-terra"]
            };
            let catalog = models
                .iter()
                .map(|m| {
                    cap(
                        provider,
                        "a",
                        m,
                        &["low", "medium", "high", "max"],
                        Some("medium"),
                    )
                })
                .collect::<Vec<_>>();
            let r = calculate(&clients, &catalog);
            assert!(r.roles.iter().all(|role| role.selected.is_some()));
            assert_eq!(r.for_role("Review").unwrap().effort, Some("max".into()));
            let mut limited = catalog;
            for c in &mut limited {
                c.effort = EffortSupport::Levels(vec!["medium".into(), "high".into()]);
            }
            assert!(calculate(&clients, &limited).for_role("Review").is_none());
        }
    }

    #[test]
    fn catalog_defaults_accept_advertised_effort_and_reject_missing_defaults() {
        let clients = [client(Provider::Codex, "a")];
        let r = calculate(
            &clients,
            &[cap(
                Provider::Codex,
                "a",
                "gpt-6.1-sol",
                &["xhigh"],
                Some("xhigh"),
            )],
        );
        assert_eq!(r.for_role("Coding").unwrap().effort, Some("xhigh".into()));
        assert!(calculate(
            &clients,
            &[cap(Provider::Codex, "a", "gpt-6.1-sol", &["high"], None)]
        )
        .for_role("Coding")
        .is_none());
    }

    #[test]
    fn existing_login_and_cli_exclusion_evidence_remain_authoritative() {
        let default = client(Provider::Codex, "default");
        let mut additional = client(Provider::Codex, "additional");
        additional.profile = Some("/fixture/managed".into());
        let catalog = [cap(
            Provider::Codex,
            "additional",
            "gpt-6.1-sol",
            &["medium"],
            Some("medium"),
        )];
        let mut clients = vec![additional, default];
        let r = calculate(&clients, &catalog);
        let c = &r
            .roles
            .iter()
            .find(|r| r.name == "Coding")
            .unwrap()
            .candidates[0];
        assert_eq!(c.account.as_deref(), Some("default"));
        assert_eq!(c.unavailable.as_ref().unwrap().code, "account_unavailable");
        clients[1].model_catalog = Some(Provider::Codex.model_catalog());
        clients[1].model_catalog.as_mut().unwrap().exclude(
            Some("gpt-6.1-sol"),
            ModelExclusionReason::NotEnabledByPolicy,
        );
        let r = calculate(&clients, &catalog);
        assert_eq!(
            r.roles
                .iter()
                .find(|r| r.name == "Coding")
                .unwrap()
                .candidates[0]
                .unavailable
                .as_ref()
                .unwrap()
                .code,
            "not_enabled_by_policy"
        );
    }
}
