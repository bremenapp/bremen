//! One bounded line for a recorded command in the Lead's recorded-work block. It unwraps a
//! `<shell> -c` script, splits it into steps at top-level `&&`, `||`, `;`, `|` and line
//! breaks, and makes each heredoc body line a step. When the steps are too long together,
//! long steps are cut to one shared width so each keeps its start; when that width would
//! be unreadable, steps after the first are left out, oldest first, and counted. A test or
//! build step stays visible in the middle of a short chain and at the end of a long one.
//! It reads only the command text.

// Product decision: a recorded command line is at most 200 bytes, and a shortened step
// keeps at least its first 32 bytes.
const LIMIT: usize = 200;
const MIN_STEP: usize = 32;
const CUT: &str = "…";

pub(super) fn summary(command: &str) -> String {
    let command = command.trim();
    let script = unwrap_shell(command).unwrap_or_else(|| command.to_owned());
    fit(&steps(&script))
}

/// The steps of a command, its `<shell> -c` script unwrapped, without separators.
pub(crate) fn command_steps(command: &str) -> Vec<String> {
    let command = command.trim();
    let script = unwrap_shell(command).unwrap_or_else(|| command.to_owned());
    steps(&script).into_iter().map(|(_, step)| step).collect()
}

/// The script of `sh -c '...'`, `/bin/zsh -lc "..."` and the like, unquoted.
pub(crate) fn unwrap_shell(command: &str) -> Option<String> {
    let (program, rest) = command.split_once(' ')?;
    let shell = program.rsplit('/').next().unwrap_or(program);
    if !matches!(shell, "sh" | "bash" | "zsh" | "dash") {
        return None;
    }
    let (flag, word) = rest.trim_start().split_once(' ')?;
    let letters = flag.strip_prefix('-')?;
    if !letters.contains('c') || !letters.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    shell_word(word.trim())
}

/// Removes the quoting of a single shell word; `None` when `text` is not exactly one word.
fn shell_word(text: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => loop {
                match chars.next()? {
                    '\'' => break,
                    c => out.push(c),
                }
            },
            '"' => loop {
                match chars.next()? {
                    '"' => break,
                    '\\' => {
                        let next = chars.next()?;
                        if !matches!(next, '$' | '`' | '"' | '\\' | '\n') {
                            out.push('\\');
                        }
                        out.push(next);
                    }
                    c => out.push(c),
                }
            },
            '\\' => out.push(chars.next()?),
            c if c.is_whitespace() => return None,
            c => out.push(c),
        }
    }
    Some(out)
}

type Step = (&'static str, String);

/// Steps with the separator written before each; the first has none.
fn steps(script: &str) -> Vec<Step> {
    let mut steps = Vec::new();
    let mut step = String::new();
    let mut separator = "";
    let mut quote = None;
    let mut heredocs = Vec::new();
    let mut rest = script;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        if let Some(open) = quote {
            step.push(c);
            if c == '\\' && open == '"' {
                rest = take_char(rest, &mut step);
            } else if c == open {
                quote = None;
            }
            continue;
        }
        let next = match c {
            '&' | '|' if rest.starts_with(c) => {
                rest = &rest[1..];
                if c == '&' {
                    " && "
                } else {
                    " || "
                }
            }
            '|' => " | ",
            ';' | '\n' => "; ",
            _ => {
                step.push(c);
                match c {
                    '\\' => rest = take_char(rest, &mut step),
                    '\'' | '"' => quote = Some(c),
                    // A here-string, `<<<`, has no body.
                    '<' if rest.starts_with("<<") => {
                        step.push_str("<<");
                        rest = &rest[2..];
                    }
                    '<' if rest.starts_with('<') => {
                        let (delimiter, read) = heredoc_delimiter(rest);
                        step.push_str(&rest[..read]);
                        rest = &rest[read..];
                        heredocs.extend(delimiter);
                    }
                    _ => {}
                }
                continue;
            }
        };
        push_step(&mut steps, &step, separator);
        step.clear();
        separator = next;
        if c == '\n' {
            rest = heredoc_bodies(rest, &mut heredocs, &mut steps);
        }
    }
    push_step(&mut steps, &step, separator);
    steps
}

/// Adds `step` with runs of whitespace, quoted line breaks included, made one space.
fn push_step(steps: &mut Vec<Step>, step: &str, separator: &'static str) {
    let step = super::auto_team::squash(step);
    if !step.is_empty() {
        let separator = if steps.is_empty() { "" } else { separator };
        steps.push((separator, step));
    }
}

/// Moves the next character of `text`, if any, to `step`.
fn take_char<'a>(text: &'a str, step: &mut String) -> &'a str {
    let Some(c) = text.chars().next() else {
        return text;
    };
    step.push(c);
    &text[c.len_utf8()..]
}

/// The delimiter of a heredoc whose `<<` starts `text` after its first `<`, and the bytes
/// of `text` up to the end of the delimiter.
fn heredoc_delimiter(text: &str) -> (Option<String>, usize) {
    let after = &text[1..];
    let word = after
        .strip_prefix('-')
        .unwrap_or(after)
        .trim_start_matches([' ', '\t']);
    let len = word
        .find(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '<' | '>' | ')'))
        .unwrap_or(word.len());
    let delimiter: String = word[..len]
        .chars()
        .filter(|c| !matches!(c, '\'' | '"' | '\\'))
        .collect();
    let read = text.len() - word.len() + len;
    ((!delimiter.is_empty()).then_some(delimiter), read)
}

/// Turns the pending heredoc bodies at the start of `text` into steps, one per non-empty
/// line, and returns the text after them.
fn heredoc_bodies<'a>(
    mut text: &'a str,
    heredocs: &mut Vec<String>,
    steps: &mut Vec<Step>,
) -> &'a str {
    for delimiter in heredocs.drain(..) {
        while !text.is_empty() {
            let (line, after) = text.split_once('\n').unwrap_or((text, ""));
            text = after;
            if line.trim() == delimiter {
                break;
            }
            push_step(steps, line, "; ");
        }
    }
    text
}

fn fit(steps: &[Step]) -> String {
    // Keep the first step and as many of the last as fit; checks usually come last. A
    // step takes at least 3 bytes, so fewer than LIMIT / 3 of the last can fit.
    let fewest = steps.len().saturating_sub(1 + LIMIT / 3).max(1);
    widest(steps)
        .or_else(|| {
            (fewest..steps.len().saturating_sub(1)).find_map(|omitted| {
                let mut kept = vec![
                    steps[0].clone(),
                    ("; ", format!("({omitted} steps omitted)")),
                ];
                kept.extend_from_slice(&steps[1 + omitted..]);
                widest(&kept)
            })
        })
        .expect("two shortened steps and the omission note fit LIMIT")
}

/// The line with every step cut to the widest width that fits `LIMIT`, if one of at least
/// `MIN_STEP` does. Narrower steps only shorten the line, so that width is a partition point.
fn widest(steps: &[Step]) -> Option<String> {
    let widths: Vec<usize> = (MIN_STEP..=LIMIT).collect();
    let fitting = widths.partition_point(|&width| line(steps, width).len() <= LIMIT);
    (fitting > 0).then(|| line(steps, widths[fitting - 1]))
}

fn line(steps: &[Step], width: usize) -> String {
    steps
        .iter()
        .map(|(separator, step)| {
            if step.len() <= width {
                format!("{separator}{step}")
            } else {
                let (step, _) = crate::timeline::clip(step, width - CUT.len());
                format!("{separator}{step}{CUT}")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_command_stays_as_written() {
        assert_eq!(
            summary("  python3 -m unittest -v  "),
            "python3 -m unittest -v"
        );
        assert_eq!(summary("ls\nwc -l notes.md"), "ls; wc -l notes.md");
    }

    #[test]
    fn a_shell_wrapper_is_unwrapped() {
        assert_eq!(
            summary(r#"/bin/zsh -lc 'cat cart.py && python -m unittest -v'"#),
            "cat cart.py && python -m unittest -v"
        );
        // Codex quotes the script with mixed quoting, as recorded.
        assert_eq!(
            summary(
                r#"/bin/zsh -lc "git status --short && git rev-parse 'HEAD''^' && echo \"\$X\"""#
            ),
            r#"git status --short && git rev-parse 'HEAD''^' && echo "$X""#
        );
        // Not a single word: kept as written.
        assert_eq!(summary("bash -c echo hi"), "bash -c echo hi");
    }

    #[test]
    fn a_test_in_the_middle_of_a_long_one_line_command_stays_visible() {
        // Shape of a recorded Codex fix: a long inline edit, then the test, then the commit.
        let edit = format!(
            "python3 -c 'from pathlib import Path; p=Path(\"cart.py\"); {}'",
            "s=s.replace(\"a\", \"b\"); ".repeat(12)
        );
        let script = format!("{edit} && python -m unittest -v && git add cart.py && git commit -m \"Count item quantities in cart total\" && git rev-parse HEAD && git status --short");
        let quoted = format!("/bin/zsh -lc '{}'", script.replace('\'', r#"'"'"'"#));
        let line = summary(&quoted);
        assert!(line.len() <= LIMIT, "{}", line.len());
        assert!(line.starts_with("python3 -c 'from pathlib"), "{line}");
        for step in [
            " && python -m unittest -v && ",
            " && git add cart.py && ",
            " && git status --short",
        ] {
            assert!(line.contains(step), "{line}");
        }
    }

    #[test]
    fn a_test_after_a_long_command_stays_visible() {
        let line = summary(&format!(
            "python -c \"{}\" && python -m unittest -v",
            "x = 1; ".repeat(40)
        ));
        assert!(line.len() <= LIMIT);
        assert!(line.ends_with("… && python -m unittest -v"), "{line}");
    }

    #[test]
    fn a_heredoc_body_line_becomes_a_step() {
        let script = "python - <<'PY'\nfrom pathlib import Path\ntext = Path(\"cart.py\").read_text()  # don't keep\nimport subprocess\nsubprocess.run([\"python\", \"-m\", \"unittest\"], check=True)\nPY\ngit add cart.py && git commit -m 'Add coupons'";
        let line = summary(script);
        assert!(line.len() <= LIMIT, "{}", line.len());
        assert!(line.starts_with("python - <<'PY'; from pathlib"), "{line}");
        assert!(line.contains("\"-m\", \"unittest"), "{line}");
        // The apostrophe in the body does not hide the commands after the terminator.
        assert!(
            line.ends_with("; git add cart.py && git commit -m 'Add coupons'"),
            "{line}"
        );
        assert!(!line.contains("; PY"), "{line}");
    }

    #[test]
    fn a_recorded_heredoc_fix_shows_the_test_after_it() {
        // A Codex fix recorded in a measurement run; its first line alone hid the test.
        let command = r#"/bin/zsh -lc "python - <<'PY'
p='cart.py'
s=open(p).read().replace('subtotal = sum(item[\"price\"] for item in items)','subtotal = sum(item[\"price\"] * item[\"quantity\"] for item in items)')
open(p,'w').write(s)
PY
python -m unittest -v""#;
        let line = summary(command);
        assert!(line.len() <= LIMIT, "{}", line.len());
        assert!(
            line.starts_with("python - <<'PY'; p='cart.py'; s=open(p)"),
            "{line}"
        );
        assert!(
            line.ends_with("; open(p,'w').write(s); python -m unittest -v"),
            "{line}"
        );
    }

    #[test]
    fn a_long_heredoc_keeps_the_commands_after_it() {
        let body = "text = text.replace(\"old\", \"new\")\n".repeat(8);
        let line = summary(&format!(
            "python - <<PY\n{body}PY\npython -m unittest -v && git status --short"
        ));
        assert!(line.len() <= LIMIT, "{}", line.len());
        assert!(
            line.starts_with("python - <<PY; (5 steps omitted); text = "),
            "{line}"
        );
        assert!(
            line.ends_with("; python -m unittest -v && git status --short"),
            "{line}"
        );
    }

    #[test]
    fn a_command_with_too_many_steps_keeps_its_first_and_last_steps() {
        let command = (0..40)
            .map(|i| format!("echo step-{i}"))
            .collect::<Vec<_>>()
            .join(" && ");
        let line = summary(&format!("{command} && cargo test"));
        assert!(line.len() <= LIMIT, "{}", line.len());
        assert!(line.starts_with("echo step-0; ("), "{line}");
        assert!(line.contains(" steps omitted) && echo step-"), "{line}");
        assert!(line.ends_with(" && echo step-39 && cargo test"), "{line}");
    }

    #[test]
    fn a_heredoc_of_thousands_of_lines_stays_cheap() {
        let body = "x = 1\n".repeat(5_000);
        let line = summary(&format!("python - <<PY\n{body}PY\ncargo test"));
        assert!(line.starts_with("python - <<PY; (4"), "{line}");
        assert!(line.ends_with("; x = 1; cargo test"), "{line}");
    }

    #[test]
    fn a_quoted_line_break_stays_on_one_line() {
        assert_eq!(
            summary("python -c 'import cart\nprint(cart.total([]))' && cargo test"),
            "python -c 'import cart print(cart.total([]))' && cargo test"
        );
    }

    #[test]
    fn quoted_separators_and_here_strings_do_not_split() {
        assert_eq!(
            summary("git commit -m 'a && b; c | d' && cat <<< 'x;y'"),
            "git commit -m 'a && b; c | d' && cat <<< 'x;y'"
        );
    }
}
