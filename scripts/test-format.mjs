#!/usr/bin/env node
// Tests for src/lib/format.ts display helpers (Node >= 22 type stripping).
// Run: node scripts/test-format.mjs
import assert from "node:assert";
import { baseName, displayPath, parentDir } from "../src/lib/format.ts";

// Extended-length drive paths lose the \\?\ prefix.
assert.equal(displayPath("\\\\?\\D:\\Film\\a.mkv"), "D:\\Film\\a.mkv");
assert.equal(displayPath("\\\\?\\C:\\Users\\anggi\\file.txt"), "C:\\Users\\anggi\\file.txt");
// Extended UNC becomes a plain UNC path.
assert.equal(displayPath("\\\\?\\UNC\\server\\share\\a.mkv"), "\\\\server\\share\\a.mkv");
assert.equal(displayPath("\\\\?\\unc\\server\\share"), "\\\\server\\share");
// Device prefix too.
assert.equal(displayPath("\\\\.\\D:\\Film\\a.mkv"), "D:\\Film\\a.mkv");
// Plain paths untouched.
assert.equal(displayPath("D:\\Film\\a.mkv"), "D:\\Film\\a.mkv");
assert.equal(displayPath("\\\\server\\share\\a.mkv"), "\\\\server\\share\\a.mkv");
assert.equal(displayPath("/home/anggi/a.mkv"), "/home/anggi/a.mkv");
assert.equal(displayPath(""), "");
// Embedded prefixes in notes/log lines are stripped too.
assert.equal(
  displayPath("failed: \\\\?\\D:\\Film\\a.mkv (locked)"),
  "failed: D:\\Film\\a.mkv (locked)",
);
// baseName/parentDir are clean for extended paths.
assert.equal(baseName("\\\\?\\D:\\Film\\a.mkv"), "a.mkv");
assert.equal(parentDir("\\\\?\\D:\\Film\\a.mkv"), "D:\\Film");
assert.equal(parentDir("\\\\?\\UNC\\server\\share\\a.mkv"), "\\\\server\\share");

console.log("format tests passed");
