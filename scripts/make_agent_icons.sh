#!/bin/sh
# Rebuilds assets/agents/*.png: agent and model logos from LobeHub icons
# (MIT, https://github.com/lobehub/lobe-icons), rendered at 64 px by
# AppKit (scripts/svg2png.swift). The brands are their owners' trademarks.
# Usage: scripts/make_agent_icons.sh
set -eu
cd "$(dirname "$0")/.."
VERSION=1.106.0
OUT=assets/agents
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

(cd "$TMP" && npm pack "@lobehub/icons-static-svg@$VERSION" --silent >/dev/null && tar -xzf ./*.tgz)
swiftc -O scripts/svg2png.swift -o "$TMP/svg2png"
curl -fsSL https://raw.githubusercontent.com/lobehub/lobe-icons/master/LICENSE -o "$OUT/LICENSE-LobeHub.txt"

# <silk id> <lobehub file>   (ids are used in src/icons.rs)
while read -r id file; do
  [ -z "$id" ] && continue
  python3 scripts/svg_arcs.py "$TMP/package/icons/$file.svg" "$TMP/$id.svg"
  "$TMP/svg2png" "$TMP/$id.svg" "$OUT/$id.png" 64 2>/dev/null
done <<'LIST'
claude-code claudecode-color
codex codex-color
opencode opencode
cursor cursor
pi pi
gemini-cli geminicli-color
copilot githubcopilot
amp amp-color
goose goose
grok grok
kimi kimi-color
qwen qwen-color
kiro kiro-color
qoder qoder-color
antigravity antigravity-color
hermes hermesagent
cline cline
roo roocode
windsurf windsurf
trae trae-color
claude claude-color
openai openai
gemini gemini-color
deepseek deepseek-color
mistral mistral-color
ollama ollama
xai xai
meta meta-color
minimax minimax-color
zhipu zhipu-color
LIST
echo "LobeHub icons $VERSION -> $OUT"
