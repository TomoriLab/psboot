#!/bin/sh
# The modules, firmware and the updater labeled as the image's own (SELinux; a no-op without it), the kernel's modprobe
# where this system has it, then the modules over the image's /usr/lib/modules, a directory of its read-only /usr.
r=/run/psboot-kernel
chcon -R --reference=/usr/lib/modules "$r/modules" 2>/dev/null || :
chcon -R --reference=/usr/lib/firmware "$r/firmware" 2>/dev/null || :
chcon --reference=/usr/bin/true "$r/update" 2>/dev/null || :
m="$(command -v modprobe || :)"
[ -z "$m" ] || [ -x "$(cat /proc/sys/kernel/modprobe)" ] || echo "$m" > /proc/sys/kernel/modprobe
exec mount --bind "$r/modules" /usr/lib/modules
