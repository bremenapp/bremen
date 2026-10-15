//! User-invoked provider login in Terminal. No prompt or model request is sent.
//! Authentication remains owned by the official CLI and its credential store.
use super::*;

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

fn provider_environment(
    provider: Provider,
    codex_home: Option<&std::ffi::OsStr>,
) -> Result<String> {
    if provider == Provider::Codex {
        if let Some(home) = codex_home {
            return Ok(format!(
                "CODEX_HOME={} ",
                quote(
                    home.to_str()
                        .context("Codex 로그인 경로를 읽지 못했습니다")?
                )
            ));
        }
    }
    Ok(String::new())
}

pub(super) fn launcher(root: &Path, provider: Provider, executable: &Path) -> Result<PathBuf> {
    let directory = root.join("login").join(key(provider));
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)?;
    let home = std::env::var("HOME").context("로그인 저장 위치를 확인하지 못했습니다")?;
    // Discovery inherits CODEX_HOME. Login must use that same credential store.
    let environment = provider_environment(provider, std::env::var_os("CODEX_HOME").as_deref())?;
    let executable = quote(executable.to_str().context("실행 경로를 읽지 못했습니다")?);
    let arguments = match provider {
        Provider::Codex => "login".into(),
        Provider::Claude => "auth login --claudeai".into(),
        Provider::Gemini => {
            let settings = directory.join("gemini/antigravity-cli");
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&settings)?;
            fs::write(
                settings.join("settings.json"),
                br#"{"useG1Credits":false,"toolPermission":"strict"}"#,
            )?;
            format!(
                "--gemini_dir={} --app_data_dir=antigravity-cli",
                quote(
                    directory
                        .join("gemini")
                        .to_str()
                        .context("로그인 경로를 읽지 못했습니다")?
                )
            )
        }
    };
    let directory_text = quote(
        directory
            .to_str()
            .context("로그인 경로를 읽지 못했습니다")?,
    );
    let script = format!(
        "#!/bin/sh\ncd {directory_text} || exit 1\nprintf '%s\\n' '제공사 로그인을 완료한 뒤 이 창을 닫고 Sitta에서 연결을 확인하세요.'\n/usr/bin/env -i HOME={} PATH=/usr/bin:/bin:/usr/sbin:/sbin TERM=xterm-256color DISABLE_AUTOUPDATER=1 AGY_CLI_DISABLE_AUTO_UPDATE=true {environment}{executable} {arguments}\n",
        quote(&home)
    );
    let path = directory.join("Sitta Login.command");
    let mut file = tempfile::NamedTempFile::new_in(&directory)?;
    use std::io::Write;
    file.write_all(script.as_bytes())?;
    fs::set_permissions(file.path(), fs::Permissions::from_mode(0o700))?;
    file.persist(&path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codex_login_preserves_its_configured_credential_store() -> Result<()> {
        let home = std::ffi::OsStr::new("/tmp/Codex ' $(touch unexpected)");
        assert_eq!(
            provider_environment(Provider::Codex, Some(home))?,
            format!("CODEX_HOME={} ", quote(home.to_str().unwrap()))
        );
        assert_eq!(provider_environment(Provider::Codex, None)?, "");
        assert_eq!(provider_environment(Provider::Claude, Some(home))?, "");
        Ok(())
    }
    #[test]
    fn login_launchers_quote_paths_and_only_request_subscription_login() -> Result<()> {
        let root = tempfile::tempdir()?;
        let executable = root.path().join("cli ' $(touch unexpected)");
        fs::write(&executable, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n[ -z \"${ANTHROPIC_API_KEY+x}\" ] && [ -z \"${OPENAI_API_KEY+x}\" ]\n")?;
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700))?;
        for provider in PROVIDERS {
            let path = launcher(root.path(), provider, &executable)?;
            let script = fs::read_to_string(&path)?;
            assert!(script.contains(&quote(executable.to_str().unwrap())));
            assert!(script.contains("/usr/bin/env -i HOME="));
            assert!(!script.contains("--console"));
            assert!(!script.contains("--with-api-key"));
            assert!(!script.contains("--print"));
            assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o700);
            assert!(Command::new("/bin/sh")
                .arg("-n")
                .arg(
                    root.path()
                        .join("login")
                        .join(key(provider))
                        .join("Sitta Login.command")
                )
                .status()?
                .success());
            let output = Command::new("/bin/sh")
                .arg(&path)
                .env("OPENAI_API_KEY", "fixture-not-a-key")
                .env("ANTHROPIC_API_KEY", "fixture-not-a-key")
                .output()?;
            assert!(output.status.success());
            let output = String::from_utf8(output.stdout)?;
            match provider {
                Provider::Codex => assert!(output.ends_with("login\n")),
                Provider::Claude => assert!(output.ends_with("auth\nlogin\n--claudeai\n")),
                Provider::Gemini => assert!(output.ends_with("--app_data_dir=antigravity-cli\n")),
            }
        }
        assert!(!root.path().join("unexpected").exists());
        Ok(())
    }
}
