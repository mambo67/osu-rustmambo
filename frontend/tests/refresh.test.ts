import assert from "node:assert/strict";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { JSDOM } from "jsdom";
import { build } from "vite";

// Exercise the actual React app without a server, proxy or API connection.
const bundle = await build({ logLevel: "silent", build: { write: false } });
const code = bundle.output.find(asset => asset.type === "chunk" && asset.isEntry).code;
const md5 = "a".repeat(32);
const user = { id: 2, username: "Demo", country: "TH", role: "owner" };

async function until(check: () => boolean) {
  for (let i = 0; i < 200; i++) {
    if (check()) return;
    await delay(10);
  }
  assert.fail("Expected UI update did not arrive");
}

function app(t: test.TestContext, route: string, intercept?: (url: string, init: RequestInit) => Promise<Response> | undefined) {
  const { window } = new JSDOM('<div id="root"></div>', {
    url: "https://mock.invalid/?" + route, runScripts: "outside-only",
  });
  t.after(() => window.close());
  const doc = window.document;
  const calls: string[] = [];
  const beatmap = { title: "Test", md5, stars: 3, status: 2 };
  window.Headers = Headers;
  window.fetch = async (url: string, init: RequestInit) => {
    calls.push(url);
    const pending = intercept?.(url, init);
    if (pending) return pending;
    if (url.endsWith("/status")) {
      beatmap.status = JSON.parse(String(init.body)).status;
      return Response.json({ beatmap });
    }
    if (url.includes("auth/") || url.endsWith("/role")) return Response.json({ user, token: "mock" });
    if (url === "/api/admin/users") return Response.json([user]);
    if (url === "/api/beatmaps") return Response.json([beatmap]);
    if (url.includes("/beatmaps/")) return Response.json({ beatmap, scores: [] });
    if (url.includes("/users/2")) return Response.json({ user, top_scores: [], recent_scores: [] });
    return Response.json(url.endsWith("stats") ? {} : []);
  };
  window.eval(code);
  function refresh() {
    [...doc.querySelectorAll("button")].find(b => b.textContent === "Refresh")!.click();
  }
  function change(selector: string, value: string) {
    const select = doc.querySelector(selector) as HTMLSelectElement;
    select.value = value;
    select.dispatchEvent(new window.Event("change", { bubbles: true }));
  }
  function login() {
    doc.querySelector("form")!.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  }
  return { calls, doc, refresh, change, login };
}

test("login, role edit and manual refresh keep RX rankings and recent scores", async t => {
  const { calls, doc, login, change, refresh } = app(t, "rx=1");
  const role = '[aria-label="Role for Demo"]';
  await until(() => !!doc.querySelector("form") && !doc.querySelector(".skeleton-stack"));
  for (const action of [login, () => change(role, "admin"), refresh]) {
    calls.length = 0;
    action();
    await until(() => calls.some(u => u.includes("leaderboard")) &&
      !!doc.querySelector(role + ":enabled") && !doc.querySelector(".skeleton-stack"));
    const requests = calls.filter(u => u.includes("leaderboard") || u.includes("scores/recent"));
    assert.ok(requests.length >= 2 && requests.every(u => u.includes("rx=1")));
  }
});

test("refresh reloads the RX profile", async t => {
  const { calls, doc, refresh } = app(t, "player=2&rx=1");
  await until(() => !!doc.querySelector(".profile-username") && !doc.querySelector(".nav-actions button:disabled"));
  calls.length = 0;
  refresh();
  await until(() => calls.includes("/api/users/2?mode=0&rx=1"));
});

test("refresh and admin status edits reload the open RX map", async t => {
  const { calls, doc, refresh, login, change } = app(t, "beatmap=" + md5 + "&rx=1");
  const url = "/api/beatmaps/" + md5 + "?mode=0&rx=1";
  await until(() => !!doc.querySelector(".map-status") && !doc.querySelector(".nav-actions button:disabled"));
  calls.length = 0;
  refresh();
  await until(() => calls.includes(url));
  login();
  const selector = '[aria-label="Status for Test"]';
  await until(() => !!doc.querySelector(selector) && !!doc.querySelector(".map-status"));
  calls.length = 0;
  change(selector, "5");
  await until(() => doc.querySelector(".map-status")?.textContent === "Loved");
  assert.ok(calls.includes(url));
});

test("switching modes aborts the pending board without flashing an error", async t => {
  let aborted = false;
  const { calls, doc } = app(t, "", (url, init) => {
    if (!url.includes("/leaderboard?") || url.includes("rx=1")) return;
    return new Promise<Response>((_, reject) => {
      init.signal!.addEventListener("abort", () => {
        aborted = true;
        reject(init.signal!.reason);
      });
    });
  });
  await until(() => calls.some(url => url.includes("/leaderboard?")));
  doc.querySelector<HTMLButtonElement>(".tab-rx")!.click();
  await until(() => aborted && calls.some(url => url.includes("rx=1")) && !doc.querySelector(".skeleton-stack"));
  assert.doesNotMatch(doc.body.textContent ?? "", /request was cancelled|Leaderboard unavailable/i);
});
