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
 * Looks for a newer release on GitHub and offers to install it. Only release
 * builds do this: `pnpm tauri dev` and the browser mock never ask.
 */
export function watchForUpdates() {
  if (import.meta.env.DEV) return;
  void lookForUpdate();
  setInterval(() => void lookForUpdate(), INTERVAL);
}

async function lookForUpdate() {
  if (asking) return;
  let update: Update | null;
  try {
    update = await check();
  } catch {
    // Offline, or GitHub is unreachable: try again next time.
    return;
  }
  if (!update || declined.has(update.version)) return;
  asking = true;
  try {
    await offer(update);
  } finally {
    asking = false;
  }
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
