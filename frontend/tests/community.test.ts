import assert from "node:assert/strict";
import test from "node:test";
import { avatarError, changeAvatar, loadBeatmap, searchPlayers } from "../src/api.ts";

test("search encodes literal wildcard characters and supports cancellation", async () => {
  const controller = new AbortController();
  const result = await searchPlayers("  a &%_  ", {
    signal: controller.signal,
    fetcher: async (url, options) => {
      assert.equal(url, "/api/users/search?q=a%20%26%25_");
      assert.equal(options?.signal, controller.signal);
      controller.abort();
      throw controller.signal.reason;
    },
  });
  assert.ok(!result.ok && result.error.kind === "aborted");
});

test("map requests keep RX exclusive to Standard and surface missing maps", async () => {
  const md5 = "a".repeat(32);
  for (const [mode, rx, expected] of [[0, true, 1], [0, false, 0], [2, true, 0]] as const) {
    const result = await loadBeatmap(md5, mode, rx, {
      fetcher: async url => {
        assert.equal(url, "/api/beatmaps/" + md5 + "?mode=" + mode + "&rx=" + expected);
        return Response.json({ error: "Beatmap not found" }, { status: 404 });
      },
    });
    assert.ok(!result.ok && result.error.status === 404);
    assert.match(result.error.message, /Beatmap not found/);
  }
});

test("avatar validation accepts the exact size limit for supported formats only", () => {
  const size = 2 * 1024 * 1024;
  for (const type of ["image/png", "image/jpeg", "image/webp"]) {
    assert.equal(avatarError({ type, size }), null);
    assert.ok(avatarError({ type, size: size + 1 }));
  }
  assert.ok(avatarError({ type: "image/svg+xml", size: 100 }));
});

test("avatar changes send owner credentials and return the versioned URL", async () => {
  for (const file of [new File(["mock"], "a.png", { type: "image/png" }), null]) {
    const avatar_url = file ? "/a/2?v=123" : undefined;
    const result = await changeAvatar("mock", file, async (url, init) => {
      assert.equal(url, "/api/users/me/avatar");
      assert.equal(init?.method, file ? "POST" : "DELETE");
      assert.equal(new Headers(init?.headers).get("Authorization"), "Bearer mock");
      assert.equal(init?.body, file);
      return Response.json({ ok: true, avatar_url });
    });
    assert.ok(result.ok);
    assert.equal(result.data.avatar_url, avatar_url);
  }
});
