// psboot in unkernel finds a disk's default entry and hands it over;
// the host boots it on unkernel's kernel, until a login prompt. Given a
// container image instead of a disk, it pulls the image onto a new disk
// first, through the registry proxy (registry-proxy/), as the page does,
// and says where the boot's time went. The boot passes at the prompt asked
// for and at no other, and never after it has said that it failed.
// Usage: node login.mjs <psboot for aarch64, static> <disk.img | image> <minutes> [login|shell] [proxy]
//   (login or shell: the prompt the boot must reach; default login for a disk, and shell for an image, where
//   pull logs root in on the console. The proxy: REGISTRY_PROXY, else registry-proxy/url; REGISTRY_ORIGIN:
//   a page the proxy answers, default https://psboot.dev)
import { existsSync, mkdtempSync, readFileSync, truncateSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { bundledBoot, createImageFromKwsparse, openDisk } from "unkernel/node";
import { pull, relabel } from "./container.mjs";
import { pullStage, stage1 as stage1Of } from "./cpio.mjs";
import { boot } from "./host.mjs";
import { judge } from "./prompt.mjs";

const [psboot, what, minutes, ...more] = process.argv.slice(2);
const expected = ["login", "shell"].includes(more[0]) ? more.shift() : existsSync(what) ? "login" : "shell";
const proxy = more[0] || process.env.REGISTRY_PROXY || readFileSync(new URL("registry-proxy/url", import.meta.url), "utf8").trim();
const kernel = await WebAssembly.compile(readFileSync(new URL(import.meta.resolve("unkernel/unkernel.wasm"))));
const stage1 = stage1Of(psboot);
const t0 = Date.now();
const s = () => ((Date.now() - t0) / 1000).toFixed(0);
let vm, ok = false;
// What waits on the guest; none outlasts the boot.
const timers = new Set();
const after = (f, ms) => {
  const t = setTimeout(f, ms);
  timers.add(t);
  return t;
};
const timer = setTimeout(() => {
  console.error(`\n[login] stopped after ${minutes} min`);
  vm?.stop();
}, minutes * 60000);

let disk;
if (existsSync(what)) disk = await openDisk(what, { readOnly: false });
else {
  // The proxy answers pages: a browser would send the Origin.
  const origin = process.env.REGISTRY_ORIGIN || "https://psboot.dev";
  const fetch0 = globalThis.fetch;
  globalThis.fetch = (u, o = {}) => fetch0(u, { ...o, headers: { ...o.headers, origin } });
  const path = join(mkdtempSync(join(tmpdir(), "psboot-image-")), "disk.img");
  await createImageFromKwsparse(path, bundledBoot(kernel).datadisk);
  truncateSync(path, 32 * 2 ** 30);
  disk = await openDisk(path);
  await relabel(disk, "psb-login");
  const stage = pullStage();
  const digest = await pull({
    kernel, stage, disk, ref: what, proxy, label: "psb-login",
    attach: (v) => ((vm = v), v.onOutput((x) => process.stdout.write(x))),
    log: (m) => console.error(`[login] ${m} at ${s()} s`),
  });
  console.error(`[login] ${what} (${digest}) unpacked at ${s()} s`);
}
const end = await boot({
  kernel,
  stage1,
  cmdline: existsSync(what) ? "" : "psboot.root=LABEL=psb-login",
  opts: { memoryMiB: 2048, disks: [disk] },
  osOpts: { gpu: true },
  attach(v, what) {
    vm = v;
    console.error(`\n[login] ${what} at ${s()} s`);
    const prompts = { login: "login prompt", shell: "shell" };
    const says = judge(expected);
    let tail = "";
    let failed = false;
    let wrong;
    v.onOutput((x) => {
      process.stdout.write(x);
      const text = new TextDecoder().decode(x);
      tail = (tail + text).slice(-300);
      const state = says(text);
      if (!ok && state === "failed" && !failed) {
        failed = true;
        console.error(`\n[login] the boot failed at ${s()} s`);
        if (/Entering emergency mode/.test(tail)) {
          // What failed, from the emergency shell (root has no password).
          after(() => v.write("\n"), 2000);
          after(() => v.write("systemctl --failed --no-pager; journalctl -b --no-pager -p warning | tail -n 60; echo DONE-\"\"-BLAME\n"), 5000);
          after(() => v.stop(), 60000);
        } else after(() => v.stop(), 2000);
      }
      // The other prompt counts once the console has stayed at it: text that only looks like one goes on.
      clearTimeout(wrong);
      if (!ok && state === "wrong") {
        wrong = after(() => {
          console.error(`\n[login] a ${prompts[expected === "login" ? "shell" : "login"]}, not the ${prompts[expected]} asked for, at ${s()} s`);
          v.stop();
        }, 10000);
      }
      if (!ok && state === "ok") {
        console.error(`\n[login] ${prompts[expected]} at ${s()} s`);
        ok = true;
        // Where the boot's time went, when root has no password (a pulled image) and systemd booted it.
        if (expected === "login") v.write("root\n");
        after(() => v.write("ls /dev/dri; if command -v systemctl > /dev/null; then sleep 30; systemctl status gdm --no-pager -n 30; journalctl -b --no-pager -o cat _COMM=gnome-shell | tail -n 30; loginctl list-sessions --no-pager; systemd-analyze; systemd-analyze blame | head -n 20; fi; echo DONE-\"\"-BLAME\n"), 3000);
        after(() => v.stop(), 240000);
      }
      if (/DONE--BLAME/.test(tail)) v.stop();
    });
  },
});
clearTimeout(timer);
timers.forEach(clearTimeout);
console.error(`[login] ${JSON.stringify(end)} at ${s()} s`);
process.exitCode = ok ? 0 : 1;
