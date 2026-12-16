"""Check the Git index, including ignored files brought in by older branches."""

import argparse
import hashlib
import json
import subprocess


LOCK = ".specify/process.sha256"
PRESET = ".specify/presets/v8-runner"
COMMANDS = "specify clarify plan tasks checklist analyze implement converge".split()


def git(*args):
    return subprocess.check_output(["git", *args])


def process_file(path):
    if path in {"AGENTS.md", "scripts/test/check_spec_kit.py"}:
        return True
    return path.startswith((".agents/skills/speckit-", ".specify/")) and not path.startswith(
        ".specify/memory/arc42/"
    )


def check_outgoing(base):
    if git("rev-parse", "--is-shallow-repository").strip() != b"false":
        raise SystemExit("Full history required before publication")
    if git("diff", "--cached", "--name-only", "HEAD", "--"):
        raise SystemExit("Check the outgoing HEAD with a matching index")
    commit = git("rev-parse", "--verify", "--end-of-options", base + "^{commit}").decode().strip()
    if git("log", "--format=%H", "--full-history", "-m", "--no-renames",
           "--diff-filter=AMT", f"{commit}..HEAD", "--", ":(icase)specs", ":(icase).specify/feature.json"):
        raise SystemExit("Local task material in outgoing history. Do not publish")


def check(base, print_digest):
    entries = git("ls-files", "--stage", "-z").split(b"\0")
    digest = hashlib.sha256()
    tracked = set()
    for entry in filter(None, entries):
        path = entry.split(b"\t", 1)[1].decode("utf-8")
        tracked.add(path)
        if path.casefold().split("/")[0] in {"specs", "ai_dev.md"} or path.casefold() == ".specify/feature.json":
            raise SystemExit("Local task material or retired entry point in Git")
        if process_file(path) and path != LOCK:
            digest.update(entry + b"\0")

    def read(path):
        if path not in tracked:
            raise SystemExit("Incomplete Spec Kit installation")
        return git("show", ":" + path).decode("utf-8")

    if "/specs/" not in read(".gitignore").splitlines():
        raise SystemExit("Missing private task directory exclusion")
    # Only the Spec Kit step belongs to this process. Other CI jobs evolve independently.
    workflow = read(".github/workflows/ci.yml")
    _, marker, tail = workflow.partition("      - name: Check Spec Kit process and private task files\n")
    step = tail.partition("\n      - ")[0]
    if not marker or "python3 scripts/test/check_spec_kit.py" not in step:
        raise SystemExit("Spec Kit CI check missing")
    digest.update(step.encode())
    version = json.loads(read(".specify/init-options.json"))["speckit_version"]
    if version != json.loads(read(".specify/integration.json"))["version"]:
        raise SystemExit("Spec Kit versions differ")
    manifest = read(PRESET + "/preset.yml")
    registry = json.loads(read(".specify/presets/.registry"))["presets"]["v8-runner"]
    if (not registry["enabled"] or f'=={version}"' not in manifest
            or registry["manifest_hash"] != "sha256:" + hashlib.sha256(manifest.encode()).hexdigest()):
        raise SystemExit("Preset registration or version mismatch")
    for command in COMMANDS:
        source = read(f"{PRESET}/commands/speckit.{command}.md")
        skill = read(f".agents/skills/speckit-{command}/SKILL.md")
        body = source.split("\n---\n", 1)[1].strip()
        if (f"speckit.{command}" not in registry["registered_commands"]["codex"]
                or "source: preset:v8-runner" not in skill or not skill.strip().endswith(body)):
            raise SystemExit(f"Regenerate speckit-{command} from the project preset")
    if print_digest:
        print(digest.hexdigest())
        return
    if read(LOCK).strip() != digest.hexdigest():
        raise SystemExit("Spec Kit process changed. Review separately with the owner")
    if base:
        changed = git("diff", "--cached", "--no-renames", "--name-only", "-z", base, "--")
        paths = changed.decode("utf-8").split("\0")
        if any(map(process_file, paths)) and any(
            p.startswith(("src/", "SKILL/", "examples/")) or p in {"Cargo.toml", "Cargo.lock", "build.rs"}
            for p in paths
        ):
            raise SystemExit("Separate process and product changes")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", help="base commit of a single pull request")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--print-digest", action="store_true", help="print the staged process fingerprint")
    mode.add_argument("--outgoing-base", help="check all commits from this published base to HEAD before push")
    args = parser.parse_args()
    if args.outgoing_base:
        check_outgoing(args.outgoing_base)
    check(args.base, args.print_digest)
