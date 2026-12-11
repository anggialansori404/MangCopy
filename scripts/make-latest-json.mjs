#!/usr/bin/env node
/**
 * Generate the Tauri updater manifest (latest.json) for a GitHub
 * Release. The app polls:
 *   https://github.com/anggialansori404/MangCopy/releases/latest/download/latest.json
 *
 * Usage:
 *   node scripts/make-latest-json.mjs \
 *     --version 0.5.0 \
 *     --notes "Release notes text" \
 *     --url https://github.com/anggialansori404/MangCopy/releases/download/v0.5.0/MangCopy_0.5.0_x64-setup.nsis.zip \
 *     --signature-file path/to/MangCopy_0.5.0_x64-setup.nsis.zip.sig \
 *     --out latest.json
 * (--pub-date defaults to now, RFC 3339.)
 */
import { readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

export function buildLatestJson({ version, notes, pubDate, url, signature }) {
  if (!/^\d+\.\d+\.\d+$/.test(version ?? "")) {
    throw new Error(`version must be x.y.z, got: ${version}`);
  }
  if (!url?.startsWith("https://")) {
    throw new Error(`url must be https, got: ${url}`);
  }
  if (!signature?.trim()) {
    throw new Error("signature is empty — was the updater artifact signed?");
  }
  return {
    version,
    notes: notes ?? "",
    pub_date: pubDate ?? new Date().toISOString(),
    platforms: {
      "windows-x86_64": {
        signature: signature.trim(),
        url,
      },
    },
  };
}

function parseArgs(argv) {
  const args = {};
  for (let i = 0; i < argv.length; i += 2) {
    const key = argv[i]?.replace(/^--/, "");
    if (!key || argv[i + 1] === undefined) {
      throw new Error(`expected --key value pairs, got: ${argv.join(" ")}`);
    }
    args[key] = argv[i + 1];
  }
  return args;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const args = parseArgs(process.argv.slice(2));
  const manifest = buildLatestJson({
    version: args.version,
    notes: args.notes,
    pubDate: args["pub-date"],
    url: args.url,
    signature: readFileSync(args["signature-file"], "utf8"),
  });
  const out = args.out ?? "latest.json";
  writeFileSync(out, JSON.stringify(manifest, null, 2) + "\n");
  console.log(`wrote ${out} for v${manifest.version}`);
}
