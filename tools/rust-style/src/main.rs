//! Syntax checks that stable rustfmt and Clippy do not cover.
//! Operates on source before cfg expansion; macros and type aliases still need review.
mod crate_deps;
mod provider_uses;

use proc_macro2::Span;
use provider_uses::ProviderUses;
use std::collections::BTreeSet;
use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::{Command, ExitCode};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Attribute, ImplItemFn, ItemImpl, ItemUse, ReturnType, Type, UseTree, Visibility};

#[derive(Default)]
struct Check {
    errors: Vec<(usize, &'static str)>,
    trait_impl: bool,
}

impl Check {
    fn reject(&mut self, span: Span, message: &'static str) {
        self.errors.push((span.start().line, message));
    }

    fn imports(&mut self, tree: &UseTree, parent: &str, exported: bool, exception: bool) {
        match tree {
            UseTree::Path(path) => {
                let path_name = if parent.is_empty() {
                    path.ident.to_string()
                } else {
                    format!("{parent}::{}", path.ident)
                };
                self.imports(&path.tree, &path_name, exported, exception);
            }
            UseTree::Group(group) => {
                if group
                    .items
                    .iter()
                    .any(|item| matches!(item, UseTree::Path(_) | UseTree::Group(_)))
                {
                    self.reject(group.span(), "import each module in its own use statement");
                }
                for item in &group.items {
                    self.imports(item, parent, exported, exception);
                }
            }
            UseTree::Glob(glob) if !exported && parent != "super" && !exception => {
                self.reject(glob.span(), "name imports explicitly; an enum/prelude glob needs a local allow(clippy::wildcard_imports, reason = ...) and review");
            }
            _ => {}
        }
    }
}

// Reuse an existing lint attribute rather than inventing a second suppression syntax.
// The reason is mandatory, including for enum globs that Clippy itself permits.
fn glob_exception(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("allow") {
            return false;
        }
        let mut wildcard = false;
        let mut reason = false;
        let parsed = attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("reason") {
                let value: syn::LitStr = meta.value()?.parse()?;
                reason = !value.value().trim().is_empty();
            } else {
                let names: Vec<_> = meta
                    .path
                    .segments
                    .iter()
                    .map(|s| s.ident.to_string())
                    .collect();
                wildcard |= names == ["clippy", "wildcard_imports"];
            }
            Ok(())
        });
        parsed.is_ok() && wildcard && reason
    })
}

impl<'ast> Visit<'ast> for Check {
    fn visit_item_use(&mut self, node: &'ast ItemUse) {
        self.imports(
            &node.tree,
            "",
            !matches!(node.vis, Visibility::Inherited),
            glob_exception(&node.attrs),
        );
        visit::visit_item_use(self, node);
    }

    fn visit_item_impl(&mut self, node: &'ast ItemImpl) {
        let previous = self.trait_impl;
        self.trait_impl = node.trait_.is_some();
        visit::visit_item_impl(self, node);
        self.trait_impl = previous;
    }

    fn visit_impl_item_fn(&mut self, node: &'ast ImplItemFn) {
        let name = node.sig.ident.to_string();
        if !self.trait_impl
            && node.sig.receiver().is_none()
            && (name == "new" || name.starts_with("new_"))
        {
            if let ReturnType::Type(_, ty) = &node.sig.output {
                if matches!(&**ty, Type::Path(path) if path.path.segments.last().is_some_and(|s| s.ident == "Result"))
                {
                    self.reject(
                        node.sig.ident.span(),
                        "name a Result-returning constructor try_new or try_new_with_...",
                    );
                }
            }
        }
        visit::visit_impl_item_fn(self, node);
    }
}

fn check_source(source: &str) -> Result<Check, syn::Error> {
    let file = syn::parse_file(source)?;
    let mut check = Check::default();
    check.visit_file(&file);
    Ok(check)
}

fn run() -> Result<bool, Box<dyn Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let files = Command::new("git")
        .current_dir(&root)
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            "*.rs",
        ])
        .output()?;
    if !files.status.success() {
        return Err("Could not list Rust sources with git ls-files".into());
    }
    let paths = std::str::from_utf8(&files.stdout)?;
    let mut failed = false;
    // Excepted files that still name a provider module.
    let mut excepted_uses = BTreeSet::new();
    for path in paths.split('\0').filter(|path| !path.is_empty()) {
        let absolute = root.join(path);
        // A tracked source may have been deleted in the working tree.
        if !absolute.try_exists()? {
            continue;
        }
        let source = fs::read_to_string(absolute)?;
        match check_source(&source) {
            Ok(check) => {
                for (line, message) in check.errors {
                    eprintln!("{path}:{line}: {message}");
                    failed = true;
                }
            }
            Err(error) => {
                eprintln!("{path}:{}: {error}", error.span().start().line);
                failed = true;
                continue;
            }
        }
        if let Some(mut uses) = ProviderUses::for_file(path) {
            uses.visit_file(&syn::parse_file(&source)?);
            if provider_uses::EXCEPTIONS
                .iter()
                .any(|(file, _)| *file == path)
            {
                if !uses.errors.is_empty() {
                    excepted_uses.insert(path.to_owned());
                }
                continue;
            }
            for (line, message) in uses.errors {
                eprintln!("{path}:{line}: {message}");
                failed = true;
            }
        }
    }
    for (file, _) in provider_uses::EXCEPTIONS {
        if !excepted_uses.contains(*file) {
            eprintln!("{file}: no longer names a provider module; remove its exception");
            failed = true;
        }
    }
    for (manifest, allowed) in crate_deps::LAYERS {
        let source = fs::read_to_string(root.join(manifest))?;
        for (line, path) in crate_deps::path_dependencies(&source) {
            if !allowed.contains(&path.as_str()) {
                eprintln!("{manifest}:{line}: depends on {path}; the host depends only on the core, and the core on no workspace crate");
                failed = true;
            }
        }
    }
    Ok(!failed)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("Rust style check failed: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_grouped_module_paths_and_private_globs_even_in_tests() {
        let source = "#[cfg(test)] mod tests { use a::{B, c::D}; use a::*; }";
        assert_eq!(check_source(source).unwrap().errors.len(), 2);
        assert!(check_source("use a::{self, B}; use a::c::D;")
            .unwrap()
            .errors
            .is_empty());
    }

    #[test]
    fn allows_parent_imports_reexports_and_reasoned_enum_imports() {
        let source = r#"
            pub use child::*;
            mod tests { use super::*; }
            fn f() {
                #[allow(clippy::wildcard_imports, reason = "This function matches enum variants.")]
                use Kind::*;
            }
        "#;
        assert!(check_source(source).unwrap().errors.is_empty());
        assert_eq!(
            check_source("#[allow(clippy::wildcard_imports)] use a::*;")
                .unwrap()
                .errors
                .len(),
            1
        );
    }

    #[test]
    fn checks_fallible_constructors_without_renaming_trait_contracts() {
        let source = r#"
            impl Thing {
                fn new() -> Result<Self, Error> { todo!() }
                fn new_with_path() -> std::result::Result<Self, Error> { todo!() }
                fn try_new() -> Result<Self, Error> { todo!() }
                fn new_unchecked() -> Self { todo!() }
            }
            impl ForeignTrait for Thing {
                fn new() -> Result<Self, Error> { todo!() }
            }
        "#;
        assert_eq!(check_source(source).unwrap().errors.len(), 2);
    }

    #[test]
    fn ignores_comments_and_literals_but_reports_unparseable_sources() {
        let source = r##"// use bad::{a::B};
            const SOURCE: &str = r#"impl Thing { fn new() -> Result<Self> {} }"#;
        "##;
        assert!(check_source(source).unwrap().errors.is_empty());
        assert!(check_source("use {").is_err());
    }
}
