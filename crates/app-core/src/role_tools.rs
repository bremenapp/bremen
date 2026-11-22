//! Team tools transport plain instructions and reports. The CLI owns planning.
//! The Lead's tools name no role, because Codex fixes a thread's tools when it starts. The
//! roster travels in the Lead's input instead, so a session keeps working when the team
//! changes. `team_call` takes a role id, or a name only one callable role has, never the Lead.
//! While a browser driver is attached, a new run also gets the browser: the Lead with its team
//! tools, a team's role alone. A role working alone gets no app tools, and a role whose CLI
//! cannot take host tools runs without the browser.
#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;
    use serde_json::json;

    #[test]
    fn previews_must_be_files_inside_the_workspace() -> Result<()> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("project");
        std::fs::create_dir_all(workspace.join("design"))?;
        std::fs::write(workspace.join("design/a.html"), "<p>a</p>")?;
        std::fs::write(root.path().join("outside.png"), "x")?;
        std::os::unix::fs::symlink(root.path().join("outside.png"), workspace.join("link.png"))?;
        // A file the preview cannot draw would run when opened.
        std::fs::write(workspace.join("choice.command"), "#!/bin/sh")?;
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
            "choice.command",
        ] {
            assert!(ask(bad).choices(&workspace).is_err(), "{bad}");
        }
        Ok(())
    }
}
mod tools;
pub(crate) use tools::{
    is_lead, metadata, result, Ask, Call, Finish, Instructions, Title, Tools, ASK, BLOCK, CALL,
    CAPABILITY, FINISH, PLAN, PROPOSE, SERVER, TITLE,
};

#[cfg(test)]
pub(crate) use tools::{block_spec, specs};

mod history;
pub(crate) use history::{History, HISTORY};
