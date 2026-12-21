import type { ScanFinding } from "./api";

/**
 * Friendly text for JagaPC `reason.*` codes (mirrors JagaPC's en.json;
 * MangCopy's UI is English). Raw codes are never shown to the user.
 */
const REASON_TEXT: Record<string, string> = {
  "reason.hashKnownBad": "File fingerprint matches a known virus",
  "reason.shortcutWorm": "Virus shortcut — the real folder is hidden",
  "reason.autorunLaunch": "autorun.inf launches a program when the drive is plugged in",
  "reason.autorunPresent": "autorun.inf present at drive root",
  "reason.hiddenOriginal": "Your real file was hidden by a virus — it can be restored",
  "reason.doubleExtension": "Deceptive double extension, e.g. invoice.pdf.exe",
  "reason.scriptDropper": "Dangerous script in a download/temp location",
  "reason.execMasquerade": "Program disguised as a document in a temp folder",
  "reason.execInTemp": "Program running from a temp folder",
  "reason.docNameExecutable": "Program using a document name — this is not a document",
  "reason.unknownExecutable": "This program is not recognized yet",
  "reason.clamavFound": "Detected by the ClamAV engine",
  "reason.autostartScript": "Script that runs automatically when Windows starts",
  "reason.signatureBroken":
    "Publisher signature is broken — the file may have been tampered with",
  "reason.ownInstaller": "JagaPC's own installer, not publisher-signed yet",
};

export function scanReasonText(findings: ScanFinding[]): string {
  for (const finding of findings) {
    const text = REASON_TEXT[finding.reasonCode];
    if (text) return text;
  }
  return "Flagged by JagaPC";
}
