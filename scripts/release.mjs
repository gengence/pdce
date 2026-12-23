import assert from "node:assert/strict";
import { appendFileSync } from "node:fs";
import { version } from "./artifacts.mjs";

const prefixes = { both: "v", cli: "cli-v", desktop: "desktop-v" };

export function components(component) {
  assert(Object.hasOwn(prefixes, component), "Expected both, cli or desktop");
  return component === "both" ? ["cli", "desktop"] : [component];
}

export function selection(ref, requested) {
  for (const [component, prefix] of Object.entries(prefixes)) {
    const tag = "refs/tags/" + prefix;
    if (!ref.startsWith(tag)) continue;
    assert.equal(ref, tag + version, "Version tag does not match Cargo.toml");
    assert(
      !requested || requested === component,
      "Selection conflicts with tag",
    );
    return component;
  }
  if (!requested) return "both";
  components(requested);
  return requested;
}

if (import.meta.main) {
  assert.equal(version, process.env.WORKSPACE_VERSION);
  const component = selection(process.env.GITHUB_REF, process.env.COMPONENT);
  appendFileSync(process.env.GITHUB_OUTPUT, "component=" + component + "\n");
}
