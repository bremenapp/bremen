//! A conservative screen for commands whose writers could outlive their owned
//! process group: background jobs, service managers, containers and remote
//! changes. Commands without such a trace can have their termination confirmed
//! by Sitta itself. The screen reads command text only, so it cannot prove that
//! nothing detached; a positive match keeps the user confirmation.

/// Programs that start background services, sessions or remote changes.
const PROGRAMS: &[&str] = &[
    "nohup",
    "setsid",
    "disown",
    "daemonize",
    "start-stop-daemon",
    "screen",
    "tmux",
    "at",
    "batch",
    "crontab",
    "launchctl",
    "systemctl",
    "service",
    "open",
    "osascript",
    "pm2",
    "forever",
    "docker",
    "podman",
    "nerdctl",
    "kubectl",
    "helm",
    "ssh",
    "scp",
    "sftp",
    "rsync",
    "gh",
    "aws",
    "gcloud",
    "az",
    "terraform",
    "pulumi",
    "vercel",
    "netlify",
    "fly",
    "flyctl",
    "heroku",
    "firebase",
    "twine",
];

/// Returns the first trace that a command could leave writers running or change
/// something remote, or None when its text shows no such trace.
pub(crate) fn outliving_trace(command: &str) -> Option<String> {
    if has_background_job(command) {
        return Some("background job (&)".into());
    }
    let (words, calls) = words(command);
    for (index, word) in words.iter().enumerate() {
        let name = word.rsplit('/').next().unwrap_or(word);
        // `open(...)` in inline code is a function call, not the program.
        if PROGRAMS.contains(&name) && !calls[index] {
            return Some(format!("{name} can start detached or remote work"));
        }
        let next = words.get(index + 1).copied();
        match (name, next) {
            ("git", Some("push")) => return Some("git push changes a remote".into()),
            ("npm" | "pnpm" | "yarn" | "cargo", Some("publish")) => {
                return Some(format!("{name} publish changes a registry"));
            }
            ("curl" | "wget", _)
                if words[index + 1..].iter().any(|w| {
                    matches!(
                        *w,
                        "-X" | "--request"
                            | "-d"
                            | "--data"
                            | "--data-raw"
                            | "-F"
                            | "--form"
                            | "-T"
                            | "--upload-file"
                            | "--post-data"
                            | "--method"
                    )
                }) =>
            {
                return Some(format!("{name} may send a remote change"));
            }
            _ => {}
        }
    }
    None
}

/// Splits command text into words and marks each word directly followed by `(`.
fn words(command: &str) -> (Vec<&str>, Vec<bool>) {
    let (mut words, mut calls, mut start) = (Vec::new(), Vec::new(), None);
    for (i, c) in command.char_indices() {
        if c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/') {
            start.get_or_insert(i);
        } else if let Some(s) = start.take() {
            words.push(&command[s..i]);
            calls.push(c == '(');
        }
    }
    if let Some(s) = start {
        words.push(&command[s..]);
        calls.push(false);
    }
    (words, calls)
}

/// A lone `&` ends a shell job in the background. `&&`, `&>`, `>&` and `2>&1`
/// are not background jobs.
fn has_background_job(command: &str) -> bool {
    let bytes = command.as_bytes();
    bytes.iter().enumerate().any(|(i, &b)| {
        b == b'&'
            && bytes.get(i + 1).is_none_or(|n| !matches!(n, b'&' | b'>'))
            && i.checked_sub(1)
                .and_then(|p| bytes.get(p))
                .is_none_or(|p| !matches!(p, b'&' | b'>' | b'<' | b'|'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_build_test_and_file_commands_show_no_trace() {
        for command in [
            "pnpm vitest run tests/payments",
            "cargo test --workspace 2>&1 | tail -20",
            "bash -lc 'npm test && npm run lint'",
            "python3 -m pytest tests &> out.txt",
            "git status --short; git diff --stat",
            "curl -s https://example.test/health",
            "printf started > started; sleep 2; printf late > late",
            "python3 -c \"open('out','w').write('x')\"",
            "ls -la src/ && cat README.md",
        ] {
            assert_eq!(outliving_trace(command), None, "{command}");
        }
    }

    #[test]
    fn detached_service_container_and_remote_commands_need_confirmation() {
        for command in [
            "npm run dev &",
            "bash -lc 'sleep 60 & echo started'",
            "nohup python3 server.py",
            "docker compose up -d db",
            "/usr/local/bin/docker run --rm image",
            "launchctl load ~/Library/LaunchAgents/x.plist",
            "git push origin feature",
            "pnpm publish",
            "gh pr create --fill",
            "curl -X POST https://example.test/deploy",
            "ssh host 'touch file'",
            "tmux new -d 'npm start'",
        ] {
            assert!(outliving_trace(command).is_some(), "{command}");
        }
    }
}
