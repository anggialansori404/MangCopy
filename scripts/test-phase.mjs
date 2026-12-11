#!/usr/bin/env node
// Tests for src/lib/phase.ts (Node >= 22 type stripping).
// Run: node scripts/test-phase.mjs
import assert from "node:assert";
import { phaseForQueueSnapshot, progressVisible } from "../src/lib/phase.ts";

const running = { running: { id: 1 } };
const idle = { running: null };

// A running job always switches to the progress phase, from any
// starting phase (the v0.9.0 "still old UI" paths).
assert.equal(phaseForQueueSnapshot(running, "setup"), "running");
assert.equal(phaseForQueueSnapshot(running, "done"), "running");
assert.equal(phaseForQueueSnapshot(running, "running"), "running");
// Idle snapshots never move the phase (done summary persists).
assert.equal(phaseForQueueSnapshot(idle, "done"), "done");
assert.equal(phaseForQueueSnapshot(idle, "setup"), "setup");
assert.equal(phaseForQueueSnapshot(idle, "running"), "running");

// Progress view: running always; done only with a report; copy view only.
assert.equal(progressVisible("copy", "running", false), true);
assert.equal(progressVisible("copy", "done", true), true);
assert.equal(progressVisible("copy", "done", false), false);
assert.equal(progressVisible("copy", "setup", true), false);
assert.equal(progressVisible("settings", "running", true), false);

console.log("phase tests passed");
