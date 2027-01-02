#!/usr/bin/env python3
"""Determine which CI gates are affected by the changed files in a commit or PR.

Design principles (inspired by pingdotgg/t3code's ci-changes.cjs):
- Fail open: if git diff fails, the file list is empty, or any unrecognised path
  changed, every gate defaults to `true`.
- On `push` to `main`, any code/config change enables every gate; only strictly
  docs/meta-only pushes skip heavy Rust/web/digest builds (while still running
  `xtask lint` and `xtask review`).
"""

from __future__ import annotations

import os
import subprocess
import sys

# Strictly non-code files that cannot change Rust compilation, test outcomes,
# web bundles, or engine numerical digests. Note: `docs/conformance.md` and
# `CITATION.cff` are intentionally excluded here so edits to them trigger full
# checks (`xtask conformance` / `xtask review`).
DOCS_ONLY_EXACT = {
    "AGENTS.md",
    "ATTRIBUTION.md",
    "CLAUDE.md",
    "LICENSE-APACHE",
    "LICENSE-MIT",
    "README.md",
    ".gitattributes",
    ".gitignore",
}
DOCS_ONLY_PREFIXES = (
    ".agents/",
    "docs/",
    "specs/",
    "wiki/",
)

# Paths that affect Rust crates/apps but do NOT affect the browser web bundle
# (`caladrius-web` depends on L0..L3 + `assets/icons/`).
NON_WEB_CODE_PREFIXES = (
    "apps/caladrius/",
    "apps/caladrius-cli/",
    "apps/caladrius-mcp/",
    "crates/caladrius-digest/",
    "crates/caladrius-testkit/",
    "oracle/",
)

# Paths that affect Rust crates/apps/assets but do NOT affect `Engine::execute`
# numerical bit-identity (`digest` exercises L0..L2 + `caladrius-digest` + `oracle/`).
NON_DIGEST_CODE_PREFIXES = (
    "apps/caladrius/",
    "apps/caladrius-cli/",
    "apps/caladrius-mcp/",
    "apps/caladrius-web/",
    "assets/",
    "crates/caladrius-ui/",
)


def is_docs_only(path: str) -> bool:
    if path == "docs/conformance.md":
        return False
    if path in DOCS_ONLY_EXACT:
        return True
    return any(path.startswith(prefix) for prefix in DOCS_ONLY_PREFIXES)


def affects_web(path: str) -> bool:
    if is_docs_only(path):
        return False
    if path.startswith("assets/") and not path.startswith("assets/icons/"):
        return False
    if any(path.startswith(prefix) for prefix in NON_WEB_CODE_PREFIXES):
        return False
    return True


def affects_digest(path: str) -> bool:
    if is_docs_only(path):
        return False
    if any(path.startswith(prefix) for prefix in NON_DIGEST_CODE_PREFIXES):
        return False
    return True


def classify(files: list[str], event_name: str) -> dict[str, bool]:
    # Fail open if we cannot determine the changed files.
    if not files:
        return {"rust": True, "web": True, "digest": True}

    rust = any(not is_docs_only(p) for p in files)
    if not rust:
        return {"rust": False, "web": False, "digest": False}

    # On pushes to main, run the full cross-platform suite whenever code/config changed.
    if event_name == "push":
        return {"rust": True, "web": True, "digest": True}

    web = any(affects_web(p) for p in files)
    digest = any(affects_digest(p) for p in files)
    return {"rust": True, "web": web, "digest": digest}


def changed_files(base_ref: str, head_ref: str) -> list[str] | None:
    try:
        out = subprocess.check_output(
            ["git", "diff", "--name-only", f"{base_ref}...{head_ref}"],
            text=True,
            stderr=subprocess.PIPE,
        )
    except subprocess.CalledProcessError:
        try:
            out = subprocess.check_output(
                ["git", "diff", "--name-only", base_ref, head_ref],
                text=True,
                stderr=subprocess.PIPE,
            )
        except subprocess.CalledProcessError:
            return None
    return [line.strip() for line in out.splitlines() if line.strip()]


def self_test() -> None:
    assert classify(["AGENTS.md", "wiki/open.md"], "pull_request") == {
        "rust": False,
        "web": False,
        "digest": False,
    }
    assert classify([".agents/environment.json", ".agents/setup.sh"], "push") == {
        "rust": False,
        "web": False,
        "digest": False,
    }
    assert classify(["docs/conformance.md"], "pull_request") == {
        "rust": True,
        "web": True,
        "digest": True,
    }
    assert classify(["crates/caladrius-ui/src/lib.rs"], "pull_request") == {
        "rust": True,
        "web": True,
        "digest": False,
    }
    assert classify(["apps/caladrius-cli/src/main.rs"], "pull_request") == {
        "rust": True,
        "web": False,
        "digest": False,
    }
    assert classify(["crates/caladrius-fit/src/lib.rs"], "pull_request") == {
        "rust": True,
        "web": True,
        "digest": True,
    }
    assert classify(["crates/caladrius-ui/src/lib.rs"], "push") == {
        "rust": True,
        "web": True,
        "digest": True,
    }
    assert classify(["Cargo.lock"], "pull_request") == {
        "rust": True,
        "web": True,
        "digest": True,
    }
    assert classify([], "pull_request") == {
        "rust": True,
        "web": True,
        "digest": True,
    }
    print("ci-changes self-test: ok")


def main() -> int:
    if len(sys.argv) > 1 and sys.argv[1] == "--self-test":
        self_test()
        return 0

    event_name = os.environ.get("GITHUB_EVENT_NAME", "")
    base_ref = os.environ.get("BASE_SHA", "")
    head_ref = os.environ.get("HEAD_SHA", "HEAD")

    files = changed_files(base_ref, head_ref) if base_ref else None
    if files is None:
        print("ci-changes: could not compute git diff; failing open (all gates enabled)")
        gates = {"rust": True, "web": True, "digest": True}
    else:
        print(f"ci-changes: {len(files)} changed file(s) ({event_name})")
        for path in files[:50]:
            print(f"  - {path}")
        if len(files) > 50:
            print(f"  ... and {len(files) - 50} more")
        gates = classify(files, event_name)

    for key, value in gates.items():
        val = "true" if value else "false"
        print(f"gate {key}={val}")
        output_path = os.environ.get("GITHUB_OUTPUT")
        if output_path:
            with open(output_path, "a", encoding="utf-8") as fh:
                fh.write(f"{key}={val}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
