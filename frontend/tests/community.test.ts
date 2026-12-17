import assert from "node:assert/strict";
import test from "node:test";
import { avatarError, bannerError, changeAvatar, changeBanner, loadBeatmap, searchBeatmaps, searchPlayers } from "../src/api.ts";
import { assertNoForbiddenKeys } from "./privacy-assert.ts";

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

test("beatmap search encodes filters, supports cancellation and stays public", async () => {
  const controller = new AbortController();
  const payload = {
    items: [{
      id: 75, set_id: 1, md5: "a".repeat(32), title: "Blue Sky", artist: "Aurora",
      version: "Insane", creator: "MapperOne", mode: 0, status: 2, stars: 5.5,
      bpm: 180, max_combo: 1000, score_count: 2,
    }],
    total: 1, limit: 24, offset: 0,
  };
  const result = await searchBeatmaps(
    { q: "  blue &%_  ", mode: 0, status: 2, minStars: 5, maxStars: 6.5, limit: 24, offset: 0 },
    {
      signal: controller.signal,
      fetcher: async (url, options) => {
        assert.equal(
          url,
          "/api/beatmaps/search?q=blue+%26%25_&mode=0&status=2&min_stars=5&max_stars=6.5&limit=24&offset=0",
        );
        assert.equal(options?.signal, controller.signal);
        return Response.json(payload);
      },
    },
  );
  assert.ok(result.ok);
  assert.deepEqual(result.data, payload);
  assertNoForbiddenKeys(result.data, "/api/beatmaps/search");
  for (const key of ["email", "password_hash", "token", "secret"]) {
    assert.throws(() => assertNoForbiddenKeys(
      { ...payload, items: [{ ...payload.items[0], [key]: null }] },
      "/api/beatmaps/search",
    ));
  }

  const cancelled = await searchBeatmaps({ q: "blue" }, {
    signal: controller.signal,
    fetcher: async () => {
      controller.abort();
      throw controller.signal.reason;
    },
  });
  assert.ok(!cancelled.ok && cancelled.error.kind === "aborted");

  const bare = await searchBeatmaps({}, {
    fetcher: async url => {
      assert.equal(url, "/api/beatmaps/search");
      return Response.json({ items: [], total: 0, limit: 24, offset: 0 });
    },
  });
  assert.ok(bare.ok && bare.data.total === 0);
});

test("beatmap search omits default sort and sends explicit sort parameters", async () => {
  const empty = { items: [], total: 0, limit: 24, offset: 0 };
  const rDefault = await searchBeatmaps(
    { sort: "default" },
    {
      fetcher: async (url) => {
        assert.equal(url, "/api/beatmaps/search");
        return Response.json(empty);
      },
    },
  );
  assert.ok(rDefault.ok);

  for (const sort of ["stars_desc", "bpm_desc"] as const) {
    const rSorted = await searchBeatmaps(
      { sort },
      {
        fetcher: async (url) => {
          assert.equal(url, `/api/beatmaps/search?sort=${sort}`);
          return Response.json(empty);
        },
      },
    );
    assert.ok(rSorted.ok);
  }
});

test("beatmap search sends has_scores only when requested", async () => {
  const empty = { items: [], total: 0, limit: 24, offset: 0 };
  const withScores = await searchBeatmaps(
    { hasScores: true },
    {
      fetcher: async (url) => {
        assert.equal(url, "/api/beatmaps/search?has_scores=1");
        return Response.json(empty);
      },
    },
  );
  assert.ok(withScores.ok);
  const without = await searchBeatmaps(
    { hasScores: false },
    {
      fetcher: async (url) => {
        assert.equal(url, "/api/beatmaps/search");
        return Response.json(empty);
      },
    },
  );
  assert.ok(without.ok);
});

test("banner validation and changes mirror the avatar flow at 4 MiB", async () => {
  const size = 4 * 1024 * 1024;
  for (const type of ["image/png", "image/jpeg", "image/webp"]) {
    assert.equal(bannerError({ type, size }), null);
    assert.ok(bannerError({ type, size: size + 1 }));
  }
  assert.ok(bannerError({ type: "image/svg+xml", size: 100 }));

  for (const file of [new File(["mock"], "b.png", { type: "image/png" }), null]) {
    const banner_url = file ? "/b/2?v=123" : undefined;
    const result = await changeBanner("mock", file, async (url, init) => {
      assert.equal(url, "/api/users/me/banner");
      assert.equal(init?.method, file ? "POST" : "DELETE");
      assert.equal(new Headers(init?.headers).get("Authorization"), "Bearer mock");
      assert.equal(init?.body, file);
      return Response.json({ ok: true, banner_url });
    });
    assert.ok(result.ok);
    assert.equal(result.data.banner_url, banner_url);
  }
});
