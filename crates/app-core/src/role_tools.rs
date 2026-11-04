//! Team tools transport plain instructions and reports. The CLI owns planning.
pub(crate) mod http;
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::collections::VecDeque;
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_must_be_files_inside_the_workspace() -> Result<()> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("project");
        std::fs::create_dir_all(workspace.join("design"))?;
        std::fs::write(workspace.join("design/a.html"), "<p>a</p>")?;
        std::fs::write(root.path().join("outside.png"), "x")?;
        std::os::unix::fs::symlink(root.path().join("outside.png"), workspace.join("link.png"))?;
        let ask = |preview: &str| -> Ask {
            serde_json::from_value(json!({"question":"Which?","options":[
                {"label":"A","description":"a","preview":preview},
                {"label":"B","description":"b"}],"recommended":1}))
            .unwrap()
        };
        let (_, choices) = ask("design/a.html").choices(&workspace)?;
        assert_eq!(choices[1].preview.as_deref(), Some("design/a.html"));
        assert!(choices[0].recommended && choices[0].preview.is_none());
        for bad in [
            "../outside.png",
            "/etc/hosts",
            "link.png",
            "design",
            "missing.png",
        ] {
            assert!(ask(bad).choices(&workspace).is_err(), "{bad}");
        }
        Ok(())
    }
}
mod tools;
pub(crate) use tools::{
    is_lead, metadata, name, result, Ask, Call, Finish, Instructions, Title, Tools, ASK,
    CAPABILITY, FINISH, PLAN, SERVER, TITLE,
};

#[cfg(test)]
pub(crate) use tools::specs;

mod history;
pub(crate) use history::{History, HISTORY};
