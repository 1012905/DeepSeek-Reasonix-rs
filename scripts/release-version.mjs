// Single source for the shipped Studio version: the Tauri shell's
// `gui/desktop-tauri/src-tauri/tauri.conf.json`. Release tags, the updater manifest
// (`latest.json`) and its validator all read this file instead of duplicating a
// hardcoded version string, so the shipped product and the catalog cannot drift.

import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const CONF_PATH = join(here, "..", "gui/desktop-tauri", "src-tauri", "tauri.conf.json");

/** The shipped Studio semver, e.g. `1.0.0`. */
export function studioVersion() {
  const conf = JSON.parse(readFileSync(CONF_PATH, "utf8"));
  if (typeof conf.version !== "string" || conf.version === "") {
    throw new Error(`missing version in ${CONF_PATH}`);
  }
  return conf.version;
}
