#!/usr/bin/env python3
import argparse
import os
import re
import subprocess
import sys

def run_cmd(cmd):
    return subprocess.check_output(cmd, shell=True).decode('utf-8').strip()

def get_repo_slug():
    try:
        url = run_cmd("git remote get-url origin")
        m = re.search(r"github\.com[:/]([^/]+/[^/.]+)(?:\.git)?", url)
        if m:
            return m.group(1)
    except Exception:
        pass
    return "nicholaswilde/tfa"

def format_special_thanks(thanks, reason=None):
    if not thanks:
        return None
    thanks = thanks.strip()
    if thanks.startswith("###"):
        return thanks
    if thanks.startswith("Huge thanks") or "\n" in thanks:
        return thanks
    name = thanks.strip("*")
    if reason:
        reason = reason.strip()
        if not reason.endswith("!"):
            reason += "!"
        return f"Huge thanks to **{name}** for {reason}"
    else:
        return f"Huge thanks to **{name}**!"

REF_RE = re.compile(
    r"(?<![A-Za-z0-9_/])#(\d+)\b|https?://github\.com/[^/\s]+/[^/\s]+/(?:issues|pull)/(\d+)\b"
)
TRAILING_REFS_RE = re.compile(r"\s*\((#\d+(?:,\s*#\d+)*)\)$")


def extract_refs(text):
    refs = []
    seen = set()
    for m in REF_RE.finditer(text or ""):
        num = m.group(1) or m.group(2)
        ref = f"#{num}"
        if ref not in seen:
            seen.add(ref)
            refs.append(ref)
    return refs


def append_refs(msg, body):
    subject_refs = extract_refs(msg)
    body_refs = extract_refs(body)
    all_refs = list(dict.fromkeys(subject_refs + body_refs))
    extra_refs = [r for r in body_refs if r not in subject_refs]
    if extra_refs:
        m = TRAILING_REFS_RE.search(msg)
        if m:
            existing = [r.strip() for r in m.group(1).split(",")]
            merged = list(dict.fromkeys(existing + extra_refs))
            msg = f"{msg[:m.start()]} ({', '.join(merged)})"
        else:
            msg = f"{msg} ({', '.join(extra_refs)})"
    return msg, all_refs


def parse_git_commits(git_range):
    raw = subprocess.check_output(
        ["git", "log", "--pretty=format:%s%x1f%b%x1e", git_range]
    ).decode("utf-8")
    commits = []
    for record in raw.split("\x1e"):
        if not record.strip():
            continue
        subject, _, body = record.partition("\x1f")
        commits.append((subject.strip(), body.strip()))
    return commits


def build_summary(commits, git_range, repo_slug, thanks=None, thanks_reason=None):
    sections = {
        'feat': [],
        'fix': [],
        'improve': [],
        'docs': []
    }
    all_range_refs = []
    all_range_seen = set()
    shown_refs = set()

    for subject, body in commits:
        if "conductor" in subject.lower() or "checkpoint" in subject.lower():
            continue

        for ref in extract_refs(f"{subject}\n{body}"):
            if ref not in all_range_seen:
                all_range_seen.add(ref)
                all_range_refs.append(ref)

        match = re.match(r'(\w+)(\([^)]+\))?:\s*(.*)', subject)
        if not match:
            continue

        type_str, scope, msg = match.groups()
        msg = msg.strip()
        msg = msg[0].upper() + msg[1:] if msg else msg
        msg, entry_refs = append_refs(msg, body)

        if scope:
            scope = scope[1:-1]  # remove parens
            entry = f"- `{scope}`: {msg}"
        else:
            entry = f"- {msg}"

        bucket = None
        if type_str == 'feat':
            bucket = 'feat'
        elif type_str == 'fix':
            bucket = 'fix'
        elif type_str in ['refactor', 'perf', 'style']:
            bucket = 'improve'
        elif type_str == 'docs':
            bucket = 'docs'

        if bucket:
            sections[bucket].append(entry)
            shown_refs.update(entry_refs)

    summary = []
    if sections['feat']:
        summary.append("### 🚀 **New Features**\n\n" + "\n".join(sections['feat']) + "\n")
    if sections['fix']:
        summary.append("### 🐛 **Bug Fixes**\n\n" + "\n".join(sections['fix']) + "\n")
    if sections['improve']:
        summary.append("### ✨ **Improvements**\n\n" + "\n".join(sections['improve']) + "\n")
    if sections['docs']:
        summary.append("### 📝 **Documentation**\n\n" + "\n".join(sections['docs']) + "\n")

    thanks_entry = format_special_thanks(thanks, thanks_reason)
    if thanks_entry:
        summary.append(f"### 🙏 **Special Thanks**\n\n{thanks_entry}\n")

    unlisted_refs = [r for r in all_range_refs if r not in shown_refs]
    if unlisted_refs:
        summary.append(f"**Related Issues & PRs**: {', '.join(unlisted_refs)}\n")

    if ".." in git_range:
        url_range = git_range.replace("..", "...")
        summary.append(f"**Full Changelog**: https://github.com/{repo_slug}/compare/{url_range}\n")
    else:
        summary.append(f"**Full Changelog**: https://github.com/{repo_slug}/commits/{git_range}\n")

    return "\n".join(summary)


def main():
    parser = argparse.ArgumentParser(description="Generate release summary")
    parser.add_argument("range", nargs="*", default=None, help="Git commit or tag range (e.g. v0.1.0..v0.1.1 or 'v0.1.0 to v0.1.1')")
    parser.add_argument("--thanks", "--special-thanks", dest="thanks", default=None, help="Person to thank or full thanks message")
    parser.add_argument("--for", "--reason", dest="thanks_reason", default=None, help="Reason or contribution to thank the person for")
    parser.add_argument("--dry-run", action="store_true", help="Print summary without updating GitHub release")
    parser.add_argument("--draft", action="store_true", help="Mark the release as a draft when editing")
    parser.add_argument("--prerelease", action="store_true", help="Mark the release as a pre-release when editing")
    args = parser.parse_args()

    repo_slug = get_repo_slug()

    raw_range = " ".join(args.range).strip() if args.range else None
    if raw_range:
        if " to " in raw_range:
            parts = raw_range.split(" to ")
            git_range = f"{parts[0].strip()}..{parts[1].strip()}"
        else:
            git_range = raw_range.replace("...", "..")
        tags = git_range.split("..")
        if len(tags) == 2:
            latest = tags[1]
        else:
            latest = tags[0]
            raw_tags = run_cmd("git tag --sort=-v:refname")
            all_tags = [t for t in raw_tags.splitlines() if t]
            if latest in all_tags:
                idx = all_tags.index(latest)
                if idx + 1 < len(all_tags):
                    git_range = f"{all_tags[idx+1]}..{latest}"
                else:
                    git_range = latest
            else:
                latest = run_cmd("git tag --sort=-v:refname | head -n 1") or "HEAD"
    else:
        raw_tags = run_cmd("git tag --sort=-v:refname | head -n 2")
        tags = [t for t in raw_tags.splitlines() if t]
        if len(tags) < 2:
            latest = tags[0] if tags else "HEAD"
            git_range = "HEAD"
        else:
            latest = tags[0]
            git_range = f"{tags[1]}..{tags[0]}"

    print(f"Using range: {git_range}")

    commits = parse_git_commits(git_range)
    notes = build_summary(
        commits,
        git_range,
        repo_slug,
        thanks=args.thanks,
        thanks_reason=args.thanks_reason,
    )
    
    if args.dry_run:
        print("Dry run summary output:\n")
        print(notes)
        return

    with open('/tmp/release_notes.md', 'w') as f:
        f.write(notes)
        
    print(f"Updating GitHub release for {latest}...")
    try:
        edit_flags = ""
        if args.draft:
            edit_flags += " --draft"
        if args.prerelease:
            edit_flags += " --prerelease"
        url = run_cmd(f"gh release edit {latest}{edit_flags} -F /tmp/release_notes.md")
        print(f"Release updated: {url}")
    except Exception as e:
        print(f"Failed to edit release ({e}), attempting to create draft release...")
        try:
            title = latest.lstrip("v")
            url = run_cmd(f"gh release create {latest} --draft --title {title} -F /tmp/release_notes.md")
            print(f"Draft release created: {url}")
        except Exception as e_create:
            print(f"Failed to create release: {e_create}")
    finally:
        if os.path.exists('/tmp/release_notes.md'):
            os.remove('/tmp/release_notes.md')

if __name__ == "__main__":
    main()
