//! Bundled starting choices only. Never used to switch a running assignment.
//!
//! A Claude entry names a family (`claude-fable-`), not one release, and takes
//! the newest release of it in the account's catalog. A new release then needs
//! no table change, and a CLI that has dropped an old one still offers its
//! newest. A candidate falls through to the next one only when the account has
//! no release of the family, never because a release was renamed or retired.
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
    name: String,
    /// One exact model ID, or...
    model: Option<String>,
    /// ...an ID prefix whose remainder is the release number, such as
    /// `claude-fable-` for `claude-fable-5-2`.
    family: Option<String>,
    /// Effort the vendor documents for the family when the CLI reports none.
    documented_default: Option<String>,
}
impl Model {
    /// Where `id` ranks among this entry's releases, or `None` when it is not
    /// one. A release number is dash-separated one- or two-digit parts, which
    /// keeps dated snapshots (`...-20251001`) out of a family.
    fn release(&self, id: &str) -> Option<Vec<u32>> {
        if let Some(model) = &self.model {
            return (model == id).then(Vec::new);
        }
        id.strip_prefix(self.family.as_deref()?)?
            .split('-')
            .map(|part| {
                if (1..=2).contains(&part.len()) {
                    part.parse().ok()
                } else {
                    None
                }
            })
            .collect()
    }
    /// The family name plus the release, such as "Fable 5.2".
    fn release_name(&self, id: &str) -> String {
        match self.release(id) {
            Some(release) if !release.is_empty() => {
                let parts: Vec<_> = release.iter().map(u32::to_string).collect();
                format!("{} {}", self.name, parts.join("."))
            }
            _ => self.name.clone(),
        }
    }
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
    pub name: String,
    pub account: Option<String>,
    /// Concrete identity/effort to save.
    pub model: Option<ModelId>,
    pub effort: Option<Effort>,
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
/// Whether the model offers the effort, as the role card checks a kept one.
pub(crate) fn supported(cap: &ModelCapabilities, effort: &Effort) -> bool {
    match (&cap.effort, effort) {
        (EffortSupport::ModelDefined, Effort::ModelDefined) => true,
        (EffortSupport::Levels(_), Effort::Level(v)) => cap.offered_efforts().contains(&v.as_str()),
        _ => false,
    }
}

/// Concrete default reported by the CLI, or a bundled documented default that
/// the connected CLI's effort catalog also supports.
#[must_use]
pub fn default_effort(cap: &ModelCapabilities) -> Option<Effort> {
    let entry = table().models.values().find(|m| {
        m.provider.identity().0 == cap.model.provider && m.release(&cap.model.model).is_some()
    });
    default_effort_in(cap, entry)
}
fn default_effort_in(cap: &ModelCapabilities, entry: Option<&Model>) -> Option<Effort> {
    cap.default_effort
        .clone()
        .or_else(|| match &cap.effort {
            EffortSupport::ModelDefined => Some(Effort::ModelDefined),
            _ => entry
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
        name: data.name.clone(),
        account: client.and_then(|c| c.account.clone()),
        model: None,
        effort: None,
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
    let matching = |cap: &&ModelCapabilities| {
        data.provider.matches(&cap.model) && data.release(&cap.model.model).is_some()
    };
    let cap = catalog
        .iter()
        .filter(matching)
        .filter(|cap| Some(&cap.model.account) == client.account.as_ref())
        .max_by_key(|cap| data.release(&cap.model.model));
    let Some(cap) = cap else {
        if let Some(entry) = client.model_catalog.as_ref().and_then(|report| {
            report.excluded.iter().find(|e| {
                e.model
                    .as_ref()
                    .is_some_and(|id| data.release(id).is_some())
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
    result.name = data.release_name(&cap.model.model);
    let effort = if supported(cap, &requested) {
        Some(requested)
    } else if spec.effort == "default" {
        default_effort_in(cap, Some(data))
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
    fn requested_defaults_and_review_high_use_only_claude_and_codex() {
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
            ("Review", "gpt-6-astra", "high"),
        ] {
            let choice = r.for_role(role).unwrap();
            assert_eq!(choice.model.as_ref().unwrap().model, model);
            assert_eq!(choice.effort, Some(effort.into()));
        }
        assert!(calculate(&[], &[])
            .roles
            .iter()
            .all(|r| r.selected.is_none()));
    }

    fn claude_catalog(models: &[&str]) -> Vec<ModelCapabilities> {
        models
            .iter()
            .map(|m| cap(Provider::Claude, "b", m, &["medium", "high", "max"], None))
            .chain([cap(
                Provider::Codex,
                "a",
                "gpt-6-astra",
                &["medium", "high"],
                Some("medium"),
            )])
            .collect()
    }
    fn architecture(clients: &[Client], catalog: &[ModelCapabilities]) -> (String, String, Effort) {
        let r = calculate(clients, catalog);
        let choice = r.for_role("Architecture").unwrap();
        (
            choice.model.as_ref().unwrap().model.clone(),
            choice.name.clone(),
            choice.effort.clone().unwrap(),
        )
    }

    #[test]
    fn architecture_follows_the_newest_fable_the_account_has() {
        let clients = [client(Provider::Codex, "a"), client(Provider::Claude, "b")];
        let high = Effort::from("high");
        // Fable 5.2 beats 5.1 and the unnumbered 5, in any catalog order.
        assert_eq!(
            architecture(
                &clients,
                &claude_catalog(&["claude-fable-5-1", "claude-fable-5-2", "claude-fable-5"])
            ),
            ("claude-fable-5-2".into(), "Fable 5.2".into(), high.clone())
        );
        // A CLI that only offers 5.1 gets 5.1.
        assert_eq!(
            architecture(&clients, &claude_catalog(&["claude-fable-5-1"])),
            ("claude-fable-5-1".into(), "Fable 5.1".into(), high.clone())
        );
        // A release the table has never heard of needs no table change.
        assert_eq!(
            architecture(
                &clients,
                &claude_catalog(&["claude-fable-5-2", "claude-fable-5-3"])
            ),
            ("claude-fable-5-3".into(), "Fable 5.3".into(), high)
        );
        // Another family or a dated snapshot is not a Fable release.
        assert_eq!(
            architecture(
                &clients,
                &claude_catalog(&["claude-opus-5-5", "claude-fable-5-20260101"])
            )
            .0,
            "gpt-6-astra"
        );
    }

    #[test]
    fn documented_defaults_apply_to_every_listed_release() {
        for model in ["claude-fable-5-2", "claude-fable-5-1", "claude-fable-6"] {
            let fable = cap(Provider::Claude, "b", model, &["high", "max"], None);
            assert_eq!(default_effort(&fable), Some("high".into()));
        }
    }

    #[test]
    fn a_single_provider_uses_supported_fallbacks_without_lowering_review_high() {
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
            assert_eq!(r.for_role("Review").unwrap().effort, Some("high".into()));
            let mut limited = catalog;
            for c in &mut limited {
                c.effort = EffortSupport::Levels(vec!["low".into(), "medium".into()]);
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
