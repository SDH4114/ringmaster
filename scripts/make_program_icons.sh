#!/bin/sh
# Rebuilds assets/programs/*.png: marks of programs that aren't agents
# (git, node, cargo...), rendered at 64 px by AppKit (scripts/svg2png.swift).
# Brand marks come from Simple Icons (CC0 1.0, https://simpleicons.org),
# glyphs for generic tools from Lucide (ISC, https://lucide.dev). The brands
# are their owners' trademarks.
# Usage: scripts/make_program_icons.sh
set -eu
cd "$(dirname "$0")/.."
SIMPLE=16.39.0
LUCIDE=1.87.0
OUT=assets/programs
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$OUT" "$TMP/si" "$TMP/lu"

(cd "$TMP" && npm pack "simple-icons@$SIMPLE" "lucide-static@$LUCIDE" --silent >/dev/null)
tar -xzf "$TMP/simple-icons-$SIMPLE.tgz" -C "$TMP/si"
tar -xzf "$TMP/lucide-static-$LUCIDE.tgz" -C "$TMP/lu"
cp "$TMP/si/package/LICENSE.md" "$OUT/LICENSE-SimpleIcons.md"
cp "$TMP/lu/package/LICENSE" "$OUT/LICENSE-Lucide.txt"
swiftc -O scripts/svg2png.swift -o "$TMP/svg2png"

# <ring id> si|lu <file>   (ids are used in src/icons.rs)
while read -r id src file; do
  [ -z "$id" ] && continue
  svg="$TMP/$src/package/icons/$file.svg"
  # Lucide draws with currentColor strokes: make them black for AppKit.
  sed 's/currentColor/#000000/g' "$svg" > "$TMP/$id.svg"
  "$TMP/svg2png" "$TMP/$id.svg" "$OUT/$id.png" 64 2>/dev/null
done <<'LIST'
git si git
gh si github
glab si gitlab
vim si vim
nvim si neovim
emacs si gnuemacs
helix si helix
tmux si tmux
node si nodedotjs
bun si bun
deno si deno
python si python
uv si uv
poetry si poetry
ruby si ruby
go si go
cargo si rust
java si openjdk
gradle si gradle
mvn si apachemaven
dotnet si dotnet
php si php
composer si composer
elixir si elixir
erlang si erlang
haskell si haskell
ocaml si ocaml
zig si zig
swift si swift
kotlin si kotlin
scala si scala
lua si lua
perl si perl
r si r
julia si julia
dart si dart
flutter si flutter
typescript si typescript
npm si npm
pnpm si pnpm
yarn si yarn
vite si vite
next si nextdotjs
astro si astro
nuxt si nuxt
turbo si turborepo
webpack si webpack
esbuild si esbuild
vitest si vitest
jest si jest
pytest si pytest
eslint si eslint
prettier si prettier
biome si biome
ruff si ruff
expo si expo
tauri si tauri
electron si electron
prisma si prisma
supabase si supabase
django si django
flask si flask
fastapi si fastapi
postgres si postgresql
mysql si mysql
sqlite si sqlite
redis si redis
mongodb si mongodb
docker si docker
podman si podman
kubernetes si kubernetes
helm si helm
terraform si terraform
opentofu si opentofu
ansible si ansible
gcloud si googlecloud
vercel si vercel
netlify si netlify
wrangler si cloudflare
fly si flydotio
caddy si caddy
nginx si nginx
nix si nixos
brew si homebrew
apt si debian
dnf si fedora
pacman si archlinux
ffmpeg si ffmpeg
cmake si cmake
make lu hammer
jupyter si jupyter
curl si curl
less lu file-text
htop lu activity
ssh lu server
search lu search
nano lu file-pen-line
lazygit lu git-branch
mux lu square-terminal
LIST
echo "Simple Icons $SIMPLE + Lucide $LUCIDE -> $OUT"
