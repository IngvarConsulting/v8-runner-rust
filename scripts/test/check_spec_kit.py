"""Check the Git index, including ignored files brought in by older branches."""

import argparse
import hashlib
import json
import subprocess


PRESET = ".specify/presets/v8-runner"
COMMANDS = "specify clarify plan tasks checklist analyze implement converge".split()


def git(*args):
    return subprocess.check_output(["git", *args])


def check_outgoing(base):
    if git("rev-parse", "--is-shallow-repository").strip() != b"false":
        raise SystemExit("Full history required before publication")
    if git("diff", "--cached", "--name-only", "HEAD", "--"):
        raise SystemExit("Check the outgoing HEAD with a matching index")
    commit = git("rev-parse", "--verify", "--end-of-options", base + "^{commit}").decode().strip()
    if git("log", "--format=%H", "--full-history", "-m", "--no-renames",
           "--diff-filter=AMT", f"{commit}..HEAD", "--", ":(icase)specs", ":(icase).specify/feature.json"):
        raise SystemExit("Local task material in outgoing history. Do not publish")


def check_private_files():
    for path in git("ls-files", "-z").decode("utf-8").casefold().split("\0"):
        if path.split("/")[0] in {"specs", "ai_dev.md"} or path == ".specify/feature.json":
            raise SystemExit("Local task material or retired entry point in Git")
    if b"/specs/" not in git("show", ":.gitignore").splitlines():
        raise SystemExit("Missing private task directory exclusion")
    if b"feature.json" not in git("show", ":.specify/.gitignore").splitlines():
        raise SystemExit("Missing private feature pointer exclusion")


def check_integration():
    def read(path):
        return git("show", ":" + path).decode("utf-8")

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


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--integration", action="store_true", help="verify the staged Spec Kit installation")
    parser.add_argument("--outgoing-base", help="check all commits from this published base to HEAD before push")
    args = parser.parse_args()
    check_private_files()
    if args.outgoing_base:
        check_outgoing(args.outgoing_base)
    if args.integration:
        check_integration()
