#!/bin/sh
set -eu
id vaulttest >/dev/null 2>&1 || useradd --system --no-create-home vaulttest
printf '%s\n' 'VaultFixture2026!' 'VaultFixture2026!' | smbpasswd -s -a vaulttest
install -d -o vaulttest -g "$(id -gn vaulttest)" -m 0700 /srv/vault-fixture
exec smbd --foreground --no-process-group
