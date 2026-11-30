import { ask } from "@tauri-apps/plugin-dialog";
import { relaunch } from "@tauri-apps/plugin-process";
import { check, type Update } from "@tauri-apps/plugin-updater";
import { useStore } from "./store";

/** How often a running copy looks for a new release. */
const INTERVAL = 6 * 3600_000;

/** Versions the user said "Later" to, so they are not asked again until the next launch. */
const declined = new Set<string>();
let asking = false;

/**
 * Looks for a newer release on GitHub now and then, and offers to install
 * it. Only release builds do this: `pnpm tauri dev` and the browser mock never
 * ask by themselves, though Settings can still check on request.
 */
export function watchForUpdates() {
  if (import.meta.env.DEV) return;
  const quietly = () => void checkForUpdates({ quiet: true }).catch(() => {});
  quietly();
  setInterval(quietly, INTERVAL);
}

/** What a check found: nothing newer, or the version that was offered. */
export type CheckResult = { kind: "latest" } | { kind: "offered"; version: string } | { kind: "busy" };

/**
 * Checks GitHub for a newer release and, if there is one, asks whether to
 * install it. A `quiet` check doesn't ask again about a version the user put
 * off. Failures (offline, GitHub unreachable) are thrown to the caller.
 */
export async function checkForUpdates({ quiet = false } = {}): Promise<CheckResult> {
  if (asking) return { kind: "busy" };
  const update = await check();
  if (!update) return { kind: "latest" };
  if (quiet && declined.has(update.version)) return { kind: "offered", version: update.version };
  asking = true;
  try {
    await offer(update);
  } finally {
    asking = false;
  }
  return { kind: "offered", version: update.version };
}

async function offer(update: Update) {
  const working = Object.values(useStore.getState().statuses).filter((s) => s !== "idle").length;
  const warning =
    working === 0
      ? ""
      : `\n\nRestarting stops the ${working === 1 ? "agent that is" : `${working} agents that are`} working now.`;
  const install = await ask(`Productor ${update.version} is available. You have ${update.currentVersion}.${warning}`, {
    title: "Update Productor",
    kind: "info",
    okLabel: "Install and restart",
    cancelLabel: "Later",
  });
  if (!install) {
    declined.add(update.version);
    return;
  }
  try {
    await update.downloadAndInstall();
    await relaunch();
  } catch (e) {
    useStore.setState({ error: `Couldn't install Productor ${update.version}: ${e}` });
  }
}
