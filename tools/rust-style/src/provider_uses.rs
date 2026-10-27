//! Keeps provider differences inside `providers` (docs/architecture.md): core
//! modules outside it, and each adapter outside its own module, do not name
//! the `codex`, `claude` or `antigravity` modules.
use proc_macro2::Span;
use syn::visit::{self, Visit};
use syn::{ItemMod, ItemUse, Path, UseTree};

const CORE_SOURCE: &str = "crates/sitta-core/src/";
const PROVIDERS: [&str; 3] = ["codex", "claude", "antigravity"];

/// Core files that still name a provider module outside `providers`, and why.
/// An entry whose file no longer needs it fails the check, so the list only shrinks.
pub const EXCEPTIONS: &[(&str, &str)] = &[
    (
        "crates/sitta-core/src/orchestration/workflow.rs",
        "the lead's run observer takes each provider's approval type",
    ),
    (
        "crates/sitta-core/src/timeline/capture.rs",
        "the timeline matches each provider's events; there is no shared event model yet",
    ),
    (
        "crates/sitta-core/src/trash.rs",
        "permanent deletion calls Codex's conversation cleanup directly",
    ),
    (
        "crates/sitta-core/src/timeline/tests.rs",
        "builds provider events for the timeline capture above",
    ),
    (
        "crates/sitta-core/src/git_protection/tests.rs",
        "runs each CLI's Git sandbox fixture by name",
    ),
    (
        "crates/sitta-core/src/workspace_observation/tests.rs",
        "decodes a stored Codex state",
    ),
];

/// Provider modules a core file may name: every one in `lib.rs` and
/// `providers`, its own in an adapter, none elsewhere. None outside the core.
fn allowed(path: &str) -> Option<Vec<&'static str>> {
    let relative = path.strip_prefix(CORE_SOURCE)?;
    let top = relative.split('/').next().unwrap_or(relative);
    let top = top.strip_suffix(".rs").unwrap_or(top);
    Some(match top {
        "lib" | "providers" => PROVIDERS.to_vec(),
        name => PROVIDERS.into_iter().filter(|p| *p == name).collect(),
    })
}

/// The module path of a core source file: `timeline/capture.rs` is `timeline::capture`.
fn module_of(relative: &str) -> Vec<String> {
    let mut module: Vec<String> = relative
        .trim_end_matches(".rs")
        .split('/')
        .map(String::from)
        .collect();
    if matches!(module.last().map(String::as_str), Some("lib" | "mod")) {
        module.pop();
    }
    module
}

pub struct ProviderUses {
    module: Vec<String>,
    allowed: Vec<&'static str>,
    pub errors: Vec<(usize, String)>,
}

impl ProviderUses {
    /// None for a file outside the core, which this check does not cover.
    pub fn for_file(path: &str) -> Option<Self> {
        let allowed = allowed(path)?;
        let relative = path.strip_prefix(CORE_SOURCE)?;
        Some(Self {
            module: module_of(relative),
            allowed,
            errors: Vec::new(),
        })
    }

    // Resolves a crate-relative path to its first segment below the crate root.
    fn root_segment<'a>(&'a self, segments: &'a [String]) -> Option<&'a str> {
        let mut base = self.module.len();
        let mut rest = segments;
        match segments.first().map(String::as_str) {
            Some("crate") => {
                base = 0;
                rest = &segments[1..];
            }
            Some("self") => rest = &segments[1..],
            Some("super") => {
                while rest.first().is_some_and(|s| s == "super") {
                    base = base.saturating_sub(1);
                    rest = &rest[1..];
                }
            }
            // A bare path reaches a sibling module only from the crate root.
            Some(_) if self.module.is_empty() => {}
            _ => return None,
        }
        if base == 0 {
            rest.first().map(String::as_str)
        } else {
            self.module.first().map(String::as_str)
        }
    }

    fn check(&mut self, segments: &[String], span: Span) {
        let Some(first) = self.root_segment(segments) else {
            return;
        };
        if PROVIDERS.contains(&first) && !self.allowed.contains(&first) {
            let message = format!(
                "reach `{first}` through providers; only providers and the {first} adapter name it"
            );
            self.errors.push((span.start().line, message));
        }
    }

    fn use_tree(&mut self, tree: &UseTree, prefix: &mut Vec<String>) {
        match tree {
            UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                self.use_tree(&path.tree, prefix);
                prefix.pop();
            }
            UseTree::Name(name) => {
                prefix.push(name.ident.to_string());
                self.check(&prefix.clone(), name.ident.span());
                prefix.pop();
            }
            UseTree::Rename(rename) => {
                prefix.push(rename.ident.to_string());
                self.check(&prefix.clone(), rename.ident.span());
                prefix.pop();
            }
            UseTree::Glob(glob) => self.check(&prefix.clone(), glob.star_token.span),
            UseTree::Group(group) => {
                for item in &group.items {
                    self.use_tree(item, prefix);
                }
            }
        }
    }
}

impl<'ast> Visit<'ast> for ProviderUses {
    fn visit_item_mod(&mut self, node: &'ast ItemMod) {
        if node.content.is_none() {
            return;
        }
        self.module.push(node.ident.to_string());
        visit::visit_item_mod(self, node);
        self.module.pop();
    }

    fn visit_item_use(&mut self, node: &'ast ItemUse) {
        if node.leading_colon.is_none() {
            self.use_tree(&node.tree, &mut Vec::new());
        }
    }

    fn visit_path(&mut self, node: &'ast Path) {
        if node.leading_colon.is_none() {
            let segments: Vec<String> = node.segments.iter().map(|s| s.ident.to_string()).collect();
            let span = node
                .segments
                .first()
                .map_or_else(Span::call_site, |s| s.ident.span());
            self.check(&segments, span);
        }
        visit::visit_path(self, node);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn errors(path: &str, source: &str) -> usize {
        let mut uses = ProviderUses::for_file(path).unwrap();
        uses.visit_file(&syn::parse_file(source).unwrap());
        uses.errors.len()
    }

    #[test]
    fn rejects_provider_modules_outside_providers() {
        let source = "use crate::codex::CodexEvent; use crate::{claude, roles};
            fn f(_: &crate::antigravity::Approval) { super::codex::purge(); }";
        assert_eq!(errors("crates/sitta-core/src/trash.rs", source), 4);
        // Nested modules resolve `super` from their own depth.
        let nested = "mod tests { use super::super::codex::X; use super::helper; }";
        assert_eq!(errors("crates/sitta-core/src/trash.rs", nested), 1);
        assert_eq!(
            errors("crates/sitta-core/src/timeline/capture.rs", nested),
            0
        );
    }

    #[test]
    fn allows_providers_own_adapters_and_unrelated_paths() {
        let source = "use crate::codex::X; use crate::claude::Y; use crate::antigravity::Z;";
        assert_eq!(
            errors("crates/sitta-core/src/providers/client.rs", source),
            0
        );
        assert_eq!(errors("crates/sitta-core/src/lib.rs", "use codex::X;"), 0);
        assert_eq!(errors("crates/sitta-core/src/codex/session.rs", source), 2);
        let unrelated =
            "use super::codex::X; use std::codex; fn f() { let codex = 1; codex::g(); }";
        assert_eq!(
            errors("crates/sitta-core/src/timeline/capture.rs", unrelated),
            0
        );
        assert!(ProviderUses::for_file("crates/sitta-desktop/src/lib.rs").is_none());
    }
}
