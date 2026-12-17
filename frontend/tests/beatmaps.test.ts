import assert from "node:assert/strict";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { JSDOM } from "jsdom";
import { build } from "vite";
import { assertNoForbiddenKeys } from "./privacy-assert.ts";

// Exercise the actual React app without a server, proxy or API connection.
const bundle = await build({ logLevel: "silent", build: { write: false } });
const code = bundle.output.find(asset => asset.type === "chunk" && asset.isEntry).code;
const md5 = "a".repeat(32);
const missingMd5 = "b".repeat(32);
const brokenMd5 = "c".repeat(32);

const items = [
  {
    id: 920001, set_id: 920002, md5, title: "Blue Sky", artist: "Aurora",
    version: "Insane", creator: "MapperOne", mode: 0, status: 2, stars: 5.5,
    bpm: 180, max_combo: 1000, score_count: 2,
  },
  {
    id: 920003, set_id: 920004, md5: "d".repeat(32), title: "Quiet Rain",
    artist: "Aurora", version: "Easy", creator: "Calm", mode: 3, status: 0,
    stars: 1.2, bpm: 90, max_combo: 200, score_count: 0,
  },
];

async function until(check: () => boolean) {
  for (let i = 0; i < 300; i++) {
    if (check()) return;
    await delay(10);
  }
  assert.fail("Expected UI update did not arrive");
}

function app(t: test.TestContext, route: string) {
  const { window } = new JSDOM('<div id="root"></div>', {
    url: "https://mock.invalid/?" + route, runScripts: "outside-only",
  });
  t.after(() => window.close());
  const doc = window.document;
  const calls: string[] = [];
  window.Headers = Headers;
  window.fetch = async (url: string) => {
    calls.push(url);
    if (url.startsWith("/api/beatmaps/search")) {
      const params = new URLSearchParams(url.split("?")[1] ?? "");
      if ((params.get("q") ?? "").includes("nothing")) {
        return Response.json({ items: [], total: 0, limit: 24, offset: 0 });
      }
      const offset = Number(params.get("offset") ?? "0");
      const page = offset > 0 ? [items[1]] : items;
      const payload = { items: page, total: 25, limit: 24, offset };
      assertNoForbiddenKeys(payload, "/api/beatmaps/search");
      return Response.json(payload);
    }
    if (url.startsWith("/api/beatmaps/" + missingMd5)) {
      return Response.json({ error: "Beatmap not found" }, { status: 404 });
    }
    if (url.startsWith("/api/beatmaps/" + brokenMd5)) {
      return Response.json({ error: "Map unavailable" }, { status: 500 });
    }
    if (url.startsWith("/api/beatmaps/")) {
      return Response.json({
        beatmap: { ...items[0] },
        mode: 0, rx: false, scores: [],
      });
    }
    if (url === "/api/beatmaps") return Response.json([]);
    return Response.json(url.endsWith("stats") ? {} : []);
  };
  window.eval(code);
  return { calls, doc, window };
}

test("beatmaps tab searches, paginates and opens a map leaderboard", async t => {
  const { calls, doc, window } = app(t, "view=beatmaps");
  await until(() => doc.querySelectorAll(".beatmap-card").length === 2);
  assert.match(doc.body.textContent ?? "", /Aurora - Blue Sky \[Insane\]/);
  assert.match(doc.body.textContent ?? "", /Mapped by MapperOne/);
  assert.match(doc.body.textContent ?? "", /Ranked/);
  assert.match(doc.body.textContent ?? "", /2 scores on this server/);
  assert.ok(calls.some(u => u.startsWith("/api/beatmaps/search")));

  // Debounced search input.
  const input = doc.querySelector('[aria-label="Search beatmaps"]') as HTMLInputElement;
  const setter = Object.getOwnPropertyDescriptor(
    window.HTMLInputElement.prototype, "value",
  )!.set!;
  setter.call(input, "nothing");
  input.dispatchEvent(new window.Event("input", { bubbles: true }));
  await until(() => calls.some(u => u.includes("q=nothing")));
  await until(() => (doc.body.textContent ?? "").includes("No cached beatmaps match"));

  setter.call(input, "");
  input.dispatchEvent(new window.Event("input", { bubbles: true }));
  await until(() => doc.querySelectorAll(".beatmap-card").length === 2);

  // Pagination requests the next page.
  const next = [...doc.querySelectorAll("button")]
    .find(b => b.textContent?.includes("Next"))!;
  next.click();
  await until(() => calls.some(u => u.includes("offset=24")));
  await until(() => doc.querySelectorAll(".beatmap-card").length === 1);

  const prev = [...doc.querySelectorAll("button")]
    .find(b => b.textContent?.includes("Prev"))!;
  prev.click();
  await until(() => doc.querySelectorAll(".beatmap-card").length === 2);

  // Opening a card goes straight to that map's BeatmapView.
  (doc.querySelector(".beatmap-card") as HTMLButtonElement).click();
  await until(() => (doc.body.textContent ?? "").includes("Beatmap Leaderboard"));
  assert.ok(window.location.search.includes("beatmap=" + md5));
  await until(() => (doc.body.textContent ?? "").includes("No scores yet"));

  // Back returns to the browser (back/forward support).
  const back = [...doc.querySelectorAll("button")]
    .find(b => b.textContent?.includes("Back"))!;
  back.click();
  await until(() => doc.querySelectorAll(".beatmap-card").length === 2);
  assert.ok(window.location.search.includes("view=beatmaps"));
});

test("uncached beatmap shows a friendly state, distinct from server errors", async t => {
  const missing = app(t, "beatmap=" + missingMd5);
  await until(() =>
    (missing.doc.body.textContent ?? "").includes("Beatmap Metadata Not Cached / Unsubmitted"));
  assert.ok((missing.doc.body.textContent ?? "").includes(missingMd5));
  assert.match(missing.doc.body.textContent ?? "", /unsubmitted/i);
  assert.equal(missing.doc.querySelector('[role="alert"]'), null);
  const labels = [...missing.doc.querySelectorAll("button")]
    .map(b => b.textContent ?? "");
  assert.ok(labels.some(text => text.includes("Back")));
  assert.ok(labels.some(text => text.includes("Retry")));

  const before = missing.calls.filter(u => u.includes(missingMd5)).length;
  [...missing.doc.querySelectorAll("button")]
    .find(b => b.textContent?.includes("Retry"))!.click();
  await until(() => missing.calls.filter(u => u.includes(missingMd5)).length > before);

  const broken = app(t, "beatmap=" + brokenMd5);
  await until(() => !!broken.doc.querySelector('[role="alert"]'));
  assert.match(broken.doc.querySelector('[role="alert"]')?.textContent ?? "", /Map unavailable/);
  assert.ok(!(broken.doc.body.textContent ?? "")
    .includes("Beatmap Metadata Not Cached / Unsubmitted"));
});
