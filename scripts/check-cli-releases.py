#!/usr/bin/env python3
"""Compare official stable releases with the adapter allowlists. Never install or
expand support automatically: a new release is a request for compatibility work.
"""
import json
import os
from pathlib import Path
import re
import sys
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
# These are the same publisher feeds used by the desktop update manager.
SOURCES = {
    "codex": ("Codex", "https://releases.openai.com/codex/channels/latest", "rust-v"),
    "claude": ("Claude Code", "https://downloads.claude.ai/claude-code-releases/latest", ""),
    "gemini": ("Antigravity", "https://api.github.com/repos/google-antigravity/antigravity-cli/releases/latest", ""),
}


def stable(value):
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", value):
        raise ValueError("release is not an exact stable version")
    return tuple(map(int, value.split(".")))


def supported(provider):
    source = (ROOT / "crates/sitta-core/src" / f"{provider}.rs").read_text()
    declaration = re.search(r"const CLI_VERSIONS?\s*:[^=]+=(.*?);", source, re.S)
    if not declaration:
        raise ValueError("adapter allowlist declaration was not found")
    values = re.findall(r'"([0-9]+\.[0-9]+\.[0-9]+)"', declaration[1])
    if not values:
        raise ValueError("adapter allowlist is empty")
    return sorted(values, key=stable)


def latest(url, prefix):
    request = urllib.request.Request(url, headers={"User-Agent": "Sitta-CLI-Release-Check"})
    with urllib.request.urlopen(request, timeout=25) as response:
        if not response.url.startswith("https://"):
            raise ValueError("release feed redirected away from HTTPS")
        data = response.read(2 * 1024 * 1024 + 1)
        if len(data) > 2 * 1024 * 1024:
            raise ValueError("release response is too large")
    text = data.decode().strip()
    if text.startswith("{"):
        release = json.loads(text)
        if release.get("draft") or release.get("prerelease"):
            raise ValueError("release feed returned a draft or prerelease")
        text = release["tag_name"]
    value = text.removeprefix(prefix) if prefix else text
    stable(value)
    return value


def main():
    rows, needs_work, failed = [], False, False
    for provider, (name, url, prefix) in SOURCES.items():
        try:
            allowed = supported(provider)
            current = latest(url, prefix)
            newer = stable(current) > stable(allowed[-1])
            needs_work |= newer
            rows.append(f"| {name} | {', '.join(allowed)} | {current} | {'호환성 검증 필요' if newer else '새 지원 작업 없음'} |")
        except Exception as error:
            failed = True
            rows.append(f"| {name} | — | 확인 실패 | {str(error).replace('|', '/').replace(chr(10), ' ')} |")
    report = "\n".join(["# CLI 출시 확인", "", "| CLI | Sitta 지원 | 최신 출시 | 상태 |", "|---|---|---|---|", *rows, "", "새 버전은 자동 허용하지 않습니다. 연결·권한·과금·도구·종료·재개를 검증한 뒤 어댑터와 지원 버전을 함께 변경하세요.", ""])
    print(report)
    if path := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(path, "a") as summary:
            summary.write(report)
    return 2 if failed else 1 if needs_work else 0


if __name__ == "__main__":
    sys.exit(main())
