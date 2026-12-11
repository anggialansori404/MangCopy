#!/usr/bin/env node
// Tests for src/lib/windowSize.ts (Node >= 22 type stripping).
// Run: node scripts/test-window-size.mjs
import assert from "node:assert";
import { sizeForTransition, windowModeFor } from "../src/lib/windowSize.ts";

// Mode mapping: progress visible drives compact/expanded.
assert.equal(windowModeFor(false, false), "normal");
assert.equal(windowModeFor(false, true), "normal");
assert.equal(windowModeFor(true, false), "compact");
assert.equal(windowModeFor(true, true), "expanded");

// Same mode: never resize (manual resize inside a phase is respected).
assert.deepEqual(
  sizeForTransition("compact", "compact", { width: 700, height: 420 }, null).target,
  null,
);

// Setup 680x560 -> compact fits mockup height, remembers normal.
let t = sizeForTransition("normal", "compact", { width: 680, height: 560 }, null);
assert.deepEqual(t.target, { width: 820, height: 300 });
assert.deepEqual(t.savedNormal, { width: 680, height: 560 });

// Compact -> expanded grows to at least 1000x620, keeps memory.
t = sizeForTransition("compact", "expanded", t.target, t.savedNormal);
assert.deepEqual(t.target, { width: 1000, height: 620 });
assert.deepEqual(t.savedNormal, { width: 680, height: 560 });

// Expanded -> compact collapse returns to fitted height.
t = sizeForTransition("expanded", "compact", t.target, t.savedNormal);
assert.deepEqual(t.target, { width: 820, height: 300 });

// Compact -> normal restores the user's exact setup size.
t = sizeForTransition("compact", "normal", t.target, t.savedNormal);
assert.deepEqual(t.target, { width: 680, height: 560 });
assert.equal(t.savedNormal, null);

// A wider user normal window keeps its width in compact (capped).
t = sizeForTransition("normal", "compact", { width: 950, height: 700 }, null);
assert.deepEqual(t.target, { width: 900, height: 300 });
assert.deepEqual(t.savedNormal, { width: 950, height: 700 });

// Done summary is compact too; New job returns to normal.
t = sizeForTransition("expanded", "normal", { width: 1100, height: 700 }, { width: 680, height: 560 });
assert.deepEqual(t.target, { width: 680, height: 560 });

// No memory (e.g. job started before first normal measurement):
// normal falls back to the default size.
t = sizeForTransition("compact", "normal", { width: 820, height: 300 }, null);
assert.deepEqual(t.target, { width: 680, height: 560 });

console.log("window-size tests passed");
