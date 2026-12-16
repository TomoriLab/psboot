// How a boot ended, read from its console, for login.mjs.

// What psboot-init, host.mjs's rootfs-init, dracut, systemd, Alpine's initramfs and the kernel say when a boot fails.
const FAILED = /dropping to a shell|(emergency|rescue) mode|emergency recovery shell|rootfs: cannot mount|has neither an init nor|Kernel panic/;

/**
 * A function that takes the console's text piece by piece and says where it stands: "ok" when the text ends at
 * the prompt `expected` names ("login" or "shell"), "wrong" at the other prompt, "failed" from the first line that
 * says the boot failed. A shell after such a line is the failure's own and never "ok".
 */
export function judge(expected) {
  let tail = "";
  let failed = false;
  return (text) => {
    tail = (tail + text).slice(-300);
    failed ||= FAILED.test(tail);
    if (failed) return "failed";
    const at = tail.endsWith("login: ") ? "login" : /# (\x1b\[6n)?$/.test(tail) ? "shell" : null;
    return at && (at === expected ? "ok" : "wrong");
  };
}
