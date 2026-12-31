#!/usr/bin/env bash
# Installs the built assets in fresh containers: test.sh <assets dir>
set -euo pipefail

assets=$(cd "$1" && pwd)
deb=$(basename "$assets"/sysman_*_amd64.deb)

for image in ubuntu:22.04 debian:12 ubuntu:24.04; do
  echo "== deb on $image"
  docker run --rm --name "sysman-rel-deb-${image//[:.]/-}-$$" -v "$assets:/assets:ro" -e DEB="$deb" "$image" sh -ec '
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq "/assets/$DEB" >/dev/null
    for b in sysman sysmand sysman-helper sysmanctl; do
      if ldd "/usr/bin/$b" | grep "not found"; then echo "error: $b has missing libraries" >&2; exit 1; fi
    done
    grep -q "^Group=sudo$" /usr/lib/systemd/system/sysman-helper.service
    sysmand --help | head -3
    sysmanctl --help | head -3
    test -f /usr/share/bash-completion/completions/sysman
    test -f /usr/share/bash-completion/completions/sysmand
    test -f /usr/share/bash-completion/completions/sysmanctl
    test -f /usr/share/zsh/vendor-completions/_sysman
    test -f /usr/share/zsh/vendor-completions/_sysmand
    test -f /usr/share/zsh/vendor-completions/_sysmanctl
    test -f /usr/share/fish/vendor_completions.d/sysman.fish
    test -f /usr/share/fish/vendor_completions.d/sysmand.fish
    test -f /usr/share/fish/vendor_completions.d/sysmanctl.fish
    # container images leave manual pages out when installing
    dpkg-deb -c "/assets/$DEB" | grep -q "usr/share/man/man1/sysmanctl.1.gz$"
    test -f /usr/share/applications/sysman-ask.desktop
    test -s /usr/share/icons/hicolor/48x48/apps/sysman-ask.png
    apt-get remove -y -qq sysman >/dev/null
    test ! -e /usr/bin/sysmand
    test ! -e /usr/bin/sysmanctl
    test ! -e /usr/share/bash-completion/completions/sysman
    test ! -e /usr/share/bash-completion/completions/sysmand
    test ! -e /usr/share/bash-completion/completions/sysmanctl
    test ! -e /usr/share/zsh/vendor-completions/_sysman
    test ! -e /usr/share/zsh/vendor-completions/_sysmand
    test ! -e /usr/share/zsh/vendor-completions/_sysmanctl
    test ! -e /usr/share/fish/vendor_completions.d/sysman.fish
    test ! -e /usr/share/fish/vendor_completions.d/sysmand.fish
    test ! -e /usr/share/fish/vendor_completions.d/sysmanctl.fish
    test ! -e /usr/share/applications/sysman-ask.desktop
    test ! -e /usr/share/icons/hicolor/48x48/apps/sysman-ask.png
  '
done

echo "== install.sh from the tarball, then --uninstall"
docker run --rm --name "sysman-rel-installsh-$$" -v "$assets:/assets:ro" ubuntu:22.04 sh -ec '
  mkdir /tmp/x
  tar -C /tmp/x -xzf /assets/sysman-*-x86_64.tar.gz
  /tmp/x/sysman-*-x86_64/install.sh | tee /tmp/install.log
  grep -q "systemd is not running" /tmp/install.log
  grep -q "^Group=sudo$" /usr/local/lib/systemd/system/sysman-helper.service
  grep -q "^ExecStart=/usr/local/bin/sysman-helper --group sudo$" /usr/local/lib/systemd/system/sysman-helper.service
  grep -q "^ExecStart=/usr/local/bin/sysmand$" /usr/local/lib/systemd/user/sysmand.service
  test -x /usr/local/bin/sysman
  test -f /usr/local/share/applications/sysman-ask.desktop
  test -s /usr/local/share/icons/hicolor/48x48/apps/sysman-ask.png
  /usr/local/bin/sysmand --help | head -3
  /usr/local/bin/sysmanctl --help | head -3
  test -f /usr/local/share/man/man1/sysmanctl.1
  test -f /usr/local/share/bash-completion/completions/sysman
  test -f /usr/local/share/bash-completion/completions/sysmand
  test -f /usr/local/share/bash-completion/completions/sysmanctl
  test -f /usr/local/share/zsh/site-functions/_sysmanctl
  test -f /usr/local/share/fish/vendor_completions.d/sysman.fish
  test -f /usr/local/share/fish/vendor_completions.d/sysmand.fish
  test -f /usr/local/share/fish/vendor_completions.d/sysmanctl.fish
  mkdir -p /root/.local/share/sysman
  /tmp/x/sysman-*-x86_64/install.sh --uninstall | tee /tmp/uninstall.log
  grep -q "systemd is not running" /tmp/uninstall.log
  test ! -e /usr/local/bin/sysmand
  test ! -e /usr/local/bin/sysmanctl
  test ! -e /usr/local/share/man/man1/sysmanctl.1
  test ! -e /usr/local/share/bash-completion/completions/sysman
  test ! -e /usr/local/share/bash-completion/completions/sysmand
  test ! -e /usr/local/share/bash-completion/completions/sysmanctl
  test ! -e /usr/local/share/zsh/site-functions/_sysmanctl
  test ! -e /usr/local/share/fish/vendor_completions.d/sysman.fish
  test ! -e /usr/local/share/fish/vendor_completions.d/sysmand.fish
  test ! -e /usr/local/share/fish/vendor_completions.d/sysmanctl.fish
  test ! -e /usr/local/lib/systemd/system/sysman-helper.service
  test ! -e /usr/local/share/sysman
  test ! -e /usr/local/share/applications/sysman-ask.desktop
  test ! -e /usr/local/share/icons/hicolor/48x48/apps/sysman-ask.png
  test -d /root/.local/share/sysman
'
echo "all container tests passed"
