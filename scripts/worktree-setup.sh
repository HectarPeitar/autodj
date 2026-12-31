#!/usr/bin/env bash
set -euo pipefail

usage() {
    echo "usage: $0 <path> <branch> [<start-point>]" >&2
    echo "  existing branch: git worktree add <path> <branch>" >&2
    echo "  new branch:      git worktree add -b <branch> <path> <start-point>" >&2
    exit 2
}

[ $# -ge 2 ] || usage
path=$1
branch=$2
base=${3-}

script_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
common_dir=$(git -C "$script_dir" rev-parse --path-format=absolute --git-common-dir)
main_repo=$(dirname "$common_dir")
opendj=$(cd "$main_repo/../opendj" && pwd)

if git -C "$main_repo" show-ref --verify --quiet "refs/heads/$branch"; then
    git -C "$main_repo" worktree add "$path" "$branch"
else
    [ -n "$base" ] || usage
    git -C "$main_repo" worktree add -b "$branch" "$path" "$base"
fi

mkdir -p "$path/.cargo"
cat > "$path/.cargo/config.toml" <<EOF
paths = [
    "$opendj/crates/engine",
    "$opendj/crates/library",
    "$opendj/crates/app-core",
]

[build]
jobs = 1
target-dir = "$main_repo/target"
EOF

echo "worktree ready: $path (branch $branch)"
