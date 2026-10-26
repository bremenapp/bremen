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
    /// Earlier default names; roles saved under them keep their recommendation.
    #[serde(default)]
    previous_names: Vec<String>,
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
    pub previous_names: Vec<String>,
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
        let role = self
            .roles
            .iter()
            .find(|r| r.name == name || r.previous_names.iter().any(|n| n == name))?;
        role.candidates.get(role.selected?)
    }
}
fn allowed(effort: &Effort) -> bool {
    !matches!(effort, Effort::Level(v) if ["xhigh", "max", "ultra"].iter().any(|s| v.eq_ignore_ascii_case(s)))
}
fn supported(cap: &ModelCapabilities, effort: &Effort) -> bool {
    allowed(effort)
        && match (&cap.effort, effort) {
            (EffortSupport::ModelDefined, Effort::ModelDefined) => true,
            (EffortSupport::Levels(levels), Effort::Level(v)) => {
                levels.contains(v) && !cap.unavailable_efforts.iter().any(|e| &e.value == v)
            }
            _ => false,
        }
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
            "Bremen does not support this model through this provider.",
        ),
        NoSupportedEffort => (
            "no_supported_effort",
            "This model has no effort supported by Bremen.",
        ),
        ConflictingMetadata => (
            "conflicting_metadata",
            "The CLI returned conflicting settings for this model.",
        ),
        NotEnabledInSitta => (
            "not_enabled_in_sitta",
            "This model is not enabled in this account's saved Bremen limits.",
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
    } else {
        used_default_effort = true;
        let default = cap.default_effort.clone().or_else(|| match &cap.effort {
            EffortSupport::ModelDefined => Some(Effort::ModelDefined),
            _ => data
                .documented_default
                .as_ref()
                .map(|v| Effort::Level(v.clone())),
        });
        default.filter(|e| supported(cap, e))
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
                    previous_names: role.previous_names.clone(),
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
    fn order_efforts_and_excluded_models_match_the_user_table() {
        let r = super::calculate(&[], &[]);
        assert_eq!(
            r.roles
                .iter()
                .map(|r| r.candidates.len())
                .collect::<Vec<_>>(),
            [4, 5, 4, 6, 4, 5, 4, 0]
        );
        assert_eq!(
            r.roles[0]
                .candidates
                .iter()
                .map(|c| c.model_id.as_str())
                .collect::<Vec<_>>(),
            [
                "claude-opus-5-5",
                "gpt-6.1-sol",
                "gemini-4-argon",
                "gemini-3.8-flash"
            ]
        );
        assert_eq!(
            r.roles[1].candidates[0].requested_effort,
            Effort::from("high")
        );
        for role in r.roles {
            assert!(role.selected.is_none());
            for candidate in role.candidates {
                assert!(super::allowed(&candidate.requested_effort));
                assert_eq!(candidate.speed, Speed::Standard);
                assert!(!["haiku", "luna", "flash-lite"]
                    .iter()
                    .any(|s| candidate.model_id.contains(s)));
                assert_eq!(
                    candidate.unavailable.unwrap().code,
                    "provider_not_connected"
                );
            }
        }
    }
    #[test]
    fn chooses_each_roles_first_available_candidate_and_resolves_defaults() {
        let clients = [client(Provider::Codex, "a"), client(Provider::Claude, "b")];
        let catalog = [
            cap(
                Provider::Codex,
                "a",
                "gpt-6.1-sol",
                &["low", "high"],
                Some("low"),
            ),
            cap(
                Provider::Claude,
                "b",
                "claude-opus-5-5",
                &["medium", "high"],
                None,
            ),
        ];
        let r = super::calculate(&clients, &catalog);
        assert_eq!(
            r.for_role("Lead").unwrap().model.as_ref().unwrap().model,
            "claude-opus-5-5"
        );
        let implementation = r.for_role("Coding").unwrap();
        assert_eq!(
            r.for_role("Implementation").unwrap().model,
            implementation.model,
            "a role saved under the previous default name keeps its recommendation"
        );
        assert_eq!(implementation.effort, Some(Effort::from("low")));
        assert!(implementation.used_default_effort);
        assert_eq!(
            r.for_role("Review").unwrap().effort,
            Some(Effort::from("high"))
        );
        let r2 = super::calculate(
            &clients,
            &[cap(
                Provider::Codex,
                "a",
                "gpt-6.1-sol",
                &["xhigh"],
                Some("xhigh"),
            )],
        );
        assert!(r2.for_role("Coding").is_none());
        assert!(!r2.roles[2].candidates[0].used_default_effort);
        assert!(r2.roles[2].candidates[0].effort.is_none());
        assert_eq!(
            r2.roles[2].candidates[0].unavailable.as_ref().unwrap().code,
            "default_effort_unavailable"
        );
    }
    #[test]
    fn claude_uses_documented_model_default_only_when_catalog_supports_it() {
        let clients = [client(Provider::Claude, "a")];
        let catalog = [cap(
            Provider::Claude,
            "a",
            "claude-opus-5-5",
            &["medium"],
            None,
        )];
        let r = super::calculate(&clients, &catalog);
        let verification = r.for_role("Review").unwrap();
        assert_eq!(verification.requested_effort, Effort::from("high"));
        assert_eq!(verification.effort, Some(Effort::from("medium")));
        assert!(verification.used_default_effort);
        let catalog = [cap(
            Provider::Claude,
            "a",
            "claude-opus-5-5",
            &["low"],
            None,
        )];
        assert!(super::calculate(&clients, &catalog)
            .for_role("Review")
            .is_none());
    }

    #[test]
    fn antigravity_requires_exact_effort_variant_and_keeps_model_defined_execution() {
        let clients = [client(Provider::Antigravity, "g")];
        let catalog = [cap(
            Provider::Antigravity,
            "g",
            "gemini-3.8-flash-medium",
            &[],
            None,
        )];
        let r = super::calculate(&clients, &catalog);
        let diagram = r.for_role("Diagrams").unwrap();
        assert_eq!(
            diagram.model.as_ref().unwrap().model,
            "gemini-3.8-flash-medium"
        );
        assert_eq!(diagram.requested_effort, Effort::from("medium"));
        assert_eq!(diagram.effort, Some(Effort::ModelDefined));
        assert!(r.for_role("Review").is_none());
        let r = super::calculate(
            &clients,
            &[cap(
                Provider::Antigravity,
                "g",
                "gemini-4-argon-high",
                &[],
                None,
            )],
        );
        assert_eq!(
            r.for_role("Architecture").unwrap().effort,
            Some(Effort::ModelDefined)
        );
    }
    #[test]
    fn defaults_to_existing_login_and_preserves_account_and_exclusion_evidence() {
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
        let r = super::calculate(&clients, &catalog);
        let c = &r.roles[2].candidates[0];
        assert_eq!(c.account.as_deref(), Some("default"));
        assert_eq!(c.unavailable.as_ref().unwrap().code, "account_unavailable");
        clients[1].model_catalog = Some(Provider::Codex.model_catalog());
        clients[1]
            .model_catalog
            .as_mut()
            .unwrap()
            .exclude(Some("gpt-6.1-sol"), ModelExclusionReason::NotEnabledInSitta);
        let r = super::calculate(&clients, &catalog);
        assert_eq!(
            r.roles[2].candidates[0].unavailable.as_ref().unwrap().code,
            "not_enabled_in_sitta"
        );
        let c = &r.roles[3].candidates[0];
        assert_eq!(
            c.unavailable.as_ref().unwrap().code,
            "cli_model_unavailable"
        );
        assert!(c.unavailable.as_ref().unwrap().message.contains("1.2.3"));
    }
}
