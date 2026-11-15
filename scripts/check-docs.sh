#!/bin/sh
set -eu

# Usage: scripts/check-docs.sh
#
# Checks the documents that AGENTS.md lists: the repository has only those
# Markdown files; their relative links, anchors and images exist; every path
# docs/architecture.md names in backticks exists; docs/architecture.md stays
# within ARCHITECTURE_LIMIT bytes; no document carries a date or a pull
# request link; and each product-contract bullet has at most two sentences. Code comments that cite docs/*.md#anchor must resolve too.
# Prints one line, or file:line: problem for each failure.

cd "$(dirname "$0")/.."
exec python3 -I - <<'PY'
import re
import subprocess
import sys
from pathlib import Path

DOCS = ["README.md", "README.ko.md", "AGENTS.md", "docs/product-contract.md", "docs/architecture.md"]
# The architecture document holds only layers and invariants; module detail
# belongs in each file's header comment, so a growing document is a sign of drift.
ARCHITECTURE_LIMIT = 8 * 1024
problems = []


def report(path, line, message):
    problems.append(f"{path}:{line}: {message}")


def git_files(*patterns):
    out = subprocess.run(["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z", "--", *patterns],
                         check=True, capture_output=True).stdout.decode()
    return [p for p in out.split("\0") if p and Path(p).exists()]


def slug(heading):
    # GitHub keeps letters (Hangul too), digits, spaces, hyphens and underscores.
    text = re.sub(r"`|\[([^\]]*)\]\([^)]*\)", r"\1", heading).strip().lower()
    return re.sub(r"[^\w\- ]", "", text).replace(" ", "-")


def anchors(path):
    seen, found, fenced = {}, set(), False
    for line in Path(path).read_text().splitlines():
        if line.startswith("```"):
            fenced = not fenced
        match = None if fenced else re.match(r"#{1,6} (.+)", line)
        if match:
            base = slug(match.group(1))
            count = seen.get(base, 0)
            seen[base] = count + 1
            found.add(base if count == 0 else f"{base}-{count}")
    return found


def check_target(doc, number, target):
    if re.match(r"[a-z]+:", target):
        return
    file, _, anchor = target.partition("#")
    resolved = (Path(doc).parent / file).resolve() if file else Path(doc).resolve()
    if not resolved.exists():
        report(doc, number, f"missing {target}")
    elif anchor and resolved.suffix == ".md" and anchor not in anchors(resolved):
        report(doc, number, f"missing anchor {target}")


markdown = set(git_files("*.md", ":!:.claude/"))
for extra in sorted(markdown - set(DOCS)):
    report(extra, 1, "not one of the documents AGENTS.md lists; fold it in or delete it")
for missing in sorted(set(DOCS) - markdown):
    report(missing, 1, "listed document is missing")

for doc in sorted(set(DOCS) & markdown):
    fenced = False
    for number, line in enumerate(Path(doc).read_text().splitlines(), 1):
        if line.startswith("```"):
            fenced = not fenced
            continue
        if fenced:
            continue
        prose = re.sub(r"`[^`]*`", "", line)
        for target in re.findall(r"\]\(([^)\s]+)\)", prose):
            check_target(doc, number, target)
        for target in re.findall(r"(?:src|srcset)=\"([^\"]+)\"", line):
            check_target(doc, number, target)
        if re.search(r"\b20\d\d-[01]\d\b", line):
            report(doc, number, "date; dates belong in the PR description")
        if re.search(r"github\.com/[^/\s]+/[^/\s]+/pull/|(?:^|[\s(])#\d+\b", line):
            report(doc, number, "pull request reference; it belongs in the PR description")
        if doc == "docs/architecture.md":
            for path in re.findall(r"`([^`\s]*/[^`\s]*)`", line):
                if not Path(path).exists():
                    report(doc, number, f"names {path}, which does not exist")
        if doc == "docs/product-contract.md" and line.startswith("- "):
            text = re.sub(r"\]\([^)]*\)", "]", prose)
            sentences = len(re.findall(r"(?<!\d)[.!?](?=\s|$)", text))
            if sentences > 2:
                report(doc, number, f"bullet has {sentences} sentences; keep one decision in at most two")

architecture = Path("docs/architecture.md")
if architecture.exists() and (size := architecture.stat().st_size) > ARCHITECTURE_LIMIT:
    report(architecture, 1, f"{size} bytes, over {ARCHITECTURE_LIMIT}; move module detail into its header comment")

for source in git_files("*.rs", "*.ts", "*.tsx", "*.sh"):
    for number, line in enumerate(Path(source).read_text(errors="replace").splitlines(), 1):
        comment = re.search(r"//.*|^\s*#.*", line)
        for target in re.findall(r"\b(docs/[\w-]+\.md(?:#[^\s).,]+)?)", comment.group() if comment else ""):
            file, _, anchor = target.partition("#")
            if not Path(file).exists():
                report(source, number, f"cites missing {file}")
            elif anchor and anchor not in anchors(file):
                report(source, number, f"cites missing anchor {target}")

for problem in problems:
    print(problem)
print(f"{len(problems)} document problems" if problems else f"documents ok: {len(DOCS)} files")
sys.exit(1 if problems else 0)
PY
