#!/usr/bin/env bash
# Lays out the installed file tree:
#   stage.sh <dir holding sysman, sysmand, sysman-helper and sysmanctl> <destdir> <package name> [helper group, default wheel] [prefix, default /usr]
set -euo pipefail
bin=$1 dest=$2 name=$3 group=${4:-wheel} prefix=${5:-/usr}
root=$(cd "$(dirname "$0")/.." && pwd)

# where only a build for tests keeps its settings
if grep -la /dev/null/ui.toml "$bin"/{sysman,sysmand,sysman-helper,sysmanctl}; then
  echo "built for tests, not to be packaged" >&2
  exit 1
fi

d=$dest$prefix

install -Dm755 "$bin/sysmand" "$bin/sysman" "$bin/sysman-helper" "$bin/sysmanctl" -t "$d/bin/"
sed "s|^ExecStart=.*|ExecStart=$prefix/bin/sysmand|" "$root/dist/sysmand.service" \
  | install -Dm644 /dev/stdin "$d/lib/systemd/user/sysmand.service"
sed -e "s|^ExecStart=.*|ExecStart=$prefix/bin/sysman-helper --group $group|" -e "s|^Group=.*|Group=$group|" \
  "$root/dist/sysman-helper.service" | install -Dm644 /dev/stdin "$d/lib/systemd/system/sysman-helper.service"
install -Dm644 "$root/dist/sysman.desktop" "$root/dist/sysman-ask.desktop" -t "$d/share/applications/"
for icon in logo:sysman logo-ask:sysman-ask; do
  svg=$root/assets/${icon%:*}.svg app=${icon#*:}
  install -Dm644 "$svg" "$d/share/icons/hicolor/scalable/apps/$app.svg"
  for size in 16 22 24 32 48 64 128 256 512; do
    install -dm755 "$d/share/icons/hicolor/${size}x${size}/apps"
    rsvg-convert -w "$size" -h "$size" "$svg" -o "$d/share/icons/hicolor/${size}x${size}/apps/$app.png"
  done
done
for p in sysman sysmand sysmanctl; do
  install -Dm644 "$root/dist/completions/$p.bash" "$d/share/bash-completion/completions/$p"
  install -Dm644 "$root/dist/completions/_$p" -t "$d/share/zsh/site-functions/"
  install -Dm644 "$root/dist/completions/$p.fish" -t "$d/share/fish/vendor_completions.d/"
done
install -Dm644 "$root/dist/sysmanctl.1" -t "$d/share/man/man1/"
install -Dm644 "$root/LICENSE" -t "$d/share/licenses/$name/"
install -Dm644 "$root/README.md" -t "$d/share/doc/$name/"
