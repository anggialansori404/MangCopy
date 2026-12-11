#!/usr/bin/env node
/** Shape test for make-latest-json.mjs with dummy inputs. */
import assert from "node:assert/strict";
import { buildLatestJson } from "./make-latest-json.mjs";

const manifest = buildLatestJson({
  version: "0.5.0",
  notes: "OTA updates",
  pubDate: "2026-12-11T05:00:00.000Z",
  url: "https://github.com/anggialansori404/MangCopy/releases/download/v0.5.0/MangCopy_0.5.0_x64-setup.nsis.zip",
  signature: "dummy-signature\n",
});

assert.deepEqual(manifest, {
  version: "0.5.0",
  notes: "OTA updates",
  pub_date: "2026-12-11T05:00:00.000Z",
  platforms: {
    "windows-x86_64": {
      signature: "dummy-signature",
      url: "https://github.com/anggialansori404/MangCopy/releases/download/v0.5.0/MangCopy_0.5.0_x64-setup.nsis.zip",
    },
  },
});

assert.throws(
  () => buildLatestJson({ version: "v0.5", url: "https://x", signature: "s" }),
  /version must be x\.y\.z/,
);
assert.throws(
  () => buildLatestJson({ version: "0.5.0", url: "http://x", signature: "s" }),
  /url must be https/,
);
assert.throws(
  () => buildLatestJson({ version: "0.5.0", url: "https://x", signature: "  " }),
  /signature is empty/,
);

console.log("make-latest-json: shape OK");
