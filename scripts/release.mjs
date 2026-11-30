#!/usr/bin/env node
/**
 * Cuts a release: `pnpm release 0.2.0`.
 *
 * Sets the version in tauri.conf.json, package.json, Cargo.toml and
 * Cargo.lock, commits that, tags it v0.2.0 and pushes the branch and the tag.
 * The tag starts the Release workflow, which drafts a GitHub release; publish
 * the draft to make running copies offer the update.
 *
 * `--no-push` stops after the commit and tag, for checking them first.
 */
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const args = process.argv.slice(2);
const push = !args.includes("--no-push");
const version = args.find((a) => !a.startsWith("--"))?.replace(/^v/, "");

function fail(message) {
  console.error(message);
  process.exit(1);
}

const git = (...a) => execFileSync("git", a, { cwd: root, encoding: "utf8" }).trim();
const run = (...a) => execFileSync("git", a, { cwd: root, stdio: "inherit" });

if (!version || !/^\d+\.\d+\.\d+$/.test(version)) fail("Usage: pnpm release <version>, e.g. pnpm release 0.2.0");

const confPath = join(root, "src-tauri/tauri.conf.json");
const conf = JSON.parse(readFileSync(confPath, "utf8"));
const parts = (v) => v.split(".").map(Number);
const newer = (a, b) => {
  const [x, y] = [parts(a), parts(b)];
  for (let i = 0; i < 3; i++) if (x[i] !== y[i]) return x[i] > y[i];
  return false;
};
if (!newer(version, conf.version)) fail(`${version} isn't newer than the current version, ${conf.version}.`);

if (git("status", "--porcelain")) fail("Commit or stash your changes first; the release commit should only bump the version.");
const tag = `v${version}`;
if (git("tag", "--list", tag)) fail(`Tag ${tag} already exists.`);

// tauri.conf.json is what the workflow checks the tag against.
conf.version = version;
writeFileSync(confPath, JSON.stringify(conf, null, 2) + "\n");

const pkgPath = join(root, "package.json");
const pkg = readFileSync(pkgPath, "utf8");
writeFileSync(pkgPath, pkg.replace(/("version":\s*")[^"]+(")/, `$1${version}$2`));

// Only the [package] version, which comes before any dependency table.
const cargoPath = join(root, "src-tauri/Cargo.toml");
const cargo = readFileSync(cargoPath, "utf8");
writeFileSync(cargoPath, cargo.replace(/^version = "[^"]+"/m, `version = "${version}"`));

const lockPath = join(root, "src-tauri/Cargo.lock");
const lock = readFileSync(lockPath, "utf8");
const bumped = lock.replace(/(\[\[package\]\]\nname = "productor"\nversion = )"[^"]+"/, `$1"${version}"`);
if (bumped === lock) fail("Couldn't find productor in Cargo.lock; nothing was committed.");
writeFileSync(lockPath, bumped);

run("add", "src-tauri/tauri.conf.json", "package.json", "src-tauri/Cargo.toml", "src-tauri/Cargo.lock");
run("commit", "-m", `Release ${tag}`);
run("tag", "-a", tag, "-m", `Productor ${version}`);

if (!push) {
  console.log(`\nCommitted and tagged ${tag}. Push both to start the release: git push origin HEAD ${tag}`);
  process.exit(0);
}

run("push", "origin", "HEAD", tag);
console.log(`\nPushed ${tag}. The Release workflow is drafting it now:`);
console.log("https://github.com/georgemunyoro/productor/actions/workflows/release.yml");
console.log("When it finishes, check the draft and publish it at https://github.com/georgemunyoro/productor/releases");
