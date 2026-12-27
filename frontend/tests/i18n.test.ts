import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";

function extractDictKeys(src: string, lang: "en" | "th"): Map<string, string> {
  const startMarker = lang === "en" ? "  en: {" : "  th: {";
  const startIdx = src.indexOf(startMarker);
  assert.ok(startIdx >= 0, `missing ${lang} block in i18n.tsx`);
  const endMarker = lang === "en" ? "\n  },\n  th: {" : "\n  },\n} as const;";
  const endIdx = src.indexOf(endMarker, startIdx);
  assert.ok(endIdx > startIdx, `missing end of ${lang} block in i18n.tsx`);
  const block = src.slice(startIdx, endIdx);
  const map = new Map<string, string>();
  const re = /^\s*([a-zA-Z0-9_]+):\s*(?:"([^"]*)"|\n\s*"([^"]*)"),?$/gm;
  let m: RegExpExecArray | null;
  while ((m = re.exec(block)) !== null) {
    map.set(m[1], m[2] ?? m[3] ?? "");
  }
  return map;
}

test("i18n dictionary has 100% EN/TH key parity and non-empty values", () => {
  const src = readFileSync(new URL("../src/i18n.tsx", import.meta.url), "utf8");
  const en = extractDictKeys(src, "en");
  const th = extractDictKeys(src, "th");

  assert.ok(en.size >= 100, `expected >=100 i18n keys, got ${en.size}`);
  const missingInTh = [...en.keys()].filter((k) => !th.has(k));
  const missingInEn = [...th.keys()].filter((k) => !en.has(k));
  assert.deepEqual(missingInTh, [], `keys missing in th: ${missingInTh.join(", ")}`);
  assert.deepEqual(missingInEn, [], `keys missing in en: ${missingInEn.join(", ")}`);

  for (const [k, v] of en) {
    assert.ok(v.trim().length > 0, `empty en value for ${k}`);
  }
  for (const [k, v] of th) {
    assert.ok(v.trim().length > 0, `empty th value for ${k}`);
  }

  assert.equal(th.get("globalLeaderboard"), "อันดับโลก");
  assert.equal(th.get("beatmaps"), "แผนที่");
  assert.equal(th.get("replayViewer"), "ตัวดูรีเพลย์");
  assert.equal(th.get("reverifyLegacyScores"), "ย้อนตรวจคะแนนเก่า");
});
