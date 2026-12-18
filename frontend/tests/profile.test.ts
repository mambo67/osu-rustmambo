import assert from "node:assert/strict";
import test from "node:test";

import { ProfileRequests, type ProfileFetcher } from "../src/profile.ts";
import type { UserProfile } from "../src/types.ts";

function makeProfile(userId: number, mode: number): UserProfile {
  return {
    user: {
      id: userId,
      username: `player-${userId}`,
      safe_name: `player_${userId}`,
      country: "TH",
      privileges: 1,
      role: "player",
      created_at: "2026-01-01 00:00:00",
    },
    mode,
    global_rank: 1,
    online: false,
    stats: null,
    top_scores: [],
    recent_scores: [],
  };
}

function deferred<T>() {
  let resolvePromise!: (value: T) => void;
  let rejectPromise!: (error: unknown) => void;
  const promise = new Promise<T>((resolve, reject) => {
    resolvePromise = resolve;
    rejectPromise = reject;
  });
  return { promise, resolve: resolvePromise, reject: rejectPromise };
}

test("switches profile modes Standard, Taiko, Catch, and Mania without stale overwrites", async () => {
  const calls: Array<[number, number]> = [];
  const fetcher: ProfileFetcher = async (userId, mode) => {
    calls.push([userId, mode]);
    return makeProfile(userId, mode);
  };
  const store = new ProfileRequests(fetcher);

  await store.load(2, 0);
  assert.equal(store.getState().profile?.mode, 0);

  await store.load(2, 1);
  assert.equal(store.getState().profile?.mode, 1);
  assert.equal(store.getState().mode, 1);

  await store.load(2, 2);
  assert.equal(store.getState().profile?.mode, 2);

  await store.load(2, 3);
  assert.equal(store.getState().profile?.mode, 3);
  assert.equal(store.getState().loading, false);
  assert.equal(store.getState().error, null);
  assert.deepEqual(calls, [
    [2, 0],
    [2, 1],
    [2, 2],
    [2, 3],
  ]);
});

test("does not fetch the same player/mode twice while it is loading or already loaded", async () => {
  let calls = 0;
  const pending = deferred<UserProfile>();
  const fetcher: ProfileFetcher = () => {
    calls += 1;
    return pending.promise;
  };
  const store = new ProfileRequests(fetcher);

  const first = store.load(2, 0);
  const duplicate = store.load(2, 0);
  assert.equal(calls, 1);

  pending.resolve(makeProfile(2, 0));
  await Promise.all([first, duplicate]);
  await store.load(2, 0);
  assert.equal(calls, 1);
});

test("ignores a slow response after a newer mode was selected", async () => {
  const slowStandard = deferred<UserProfile>();
  const fetcher: ProfileFetcher = async (_userId, mode) => {
    if (mode === 0) return slowStandard.promise;
    return makeProfile(2, mode);
  };
  const store = new ProfileRequests(fetcher);

  const first = store.load(2, 0);
  await store.load(2, 1);
  assert.equal(store.getState().profile?.mode, 1);

  slowStandard.resolve(makeProfile(2, 0));
  await first;
  assert.equal(store.getState().profile?.mode, 1, "stale Standard response must be ignored");
  assert.equal(store.getState().mode, 1);
});

test("aborts previous requests during rapid profile switching and finishes loading", async () => {
  const signals: AbortSignal[] = [];
  const fetcher: ProfileFetcher = (_userId, mode, signal) => {
    signals.push(signal);
    return new Promise<UserProfile>((resolve, reject) => {
      signal.addEventListener("abort", () => {
        reject(new DOMException("Aborted", "AbortError"));
      });
      queueMicrotask(() => resolve(makeProfile(2, mode)));
    });
  };
  const store = new ProfileRequests(fetcher);

  const requests = [
    store.load(2, 0),
    store.load(2, 1),
    store.load(2, 2),
    store.load(2, 3),
  ];
  await Promise.all(requests);

  assert.equal(signals[0]?.aborted, true);
  assert.equal(signals[1]?.aborted, true);
  assert.equal(signals[2]?.aborted, true);
  assert.equal(store.getState().profile?.mode, 3);
  assert.equal(store.getState().loading, false);
  assert.equal(store.getState().error, null);
});

test("surfaces an error once and allows an explicit retry", async () => {
  let fail = true;
  const fetcher: ProfileFetcher = async (userId, mode) => {
    if (fail) throw new Error("temporary failure");
    return makeProfile(userId, mode);
  };
  const store = new ProfileRequests(fetcher);

  await store.load(2, 0);
  assert.equal(store.getState().error, "temporary failure");
  assert.equal(store.getState().loading, false);

  fail = false;
  await store.retry();
  assert.equal(store.getState().error, null);
  assert.equal(store.getState().profile?.mode, 0);
});

test("reset hides the profile and prevents a late response from reappearing", async () => {
  const pending = deferred<UserProfile>();
  const store = new ProfileRequests(() => pending.promise);

  const load = store.load(2, 0);
  store.reset();
  assert.equal(store.getState().profile, null);
  assert.equal(store.getState().loading, false);

  pending.resolve(makeProfile(2, 0));
  await load;
  assert.equal(store.getState().profile, null);
  assert.equal(store.getState().userId, null);
});

test("tracks Vanilla and osu!standard (RX) profiles independently without stale cache", async () => {
  const seenCalls: Array<{ userId: number; mode: number; rx: boolean }> = [];
  const fetcher: ProfileFetcher = async (userId, mode, _signal, rx = false) => {
    seenCalls.push({ userId, mode, rx });
    return {
      ...makeProfile(userId, mode),
      rx,
    };
  };
  const store = new ProfileRequests(fetcher);

  await store.load(2, 0, { rx: false });
  assert.equal(store.getState().rx, false);
  assert.equal(store.getState().profile?.rx, false);

  await store.load(2, 0, { rx: true });
  assert.equal(store.getState().rx, true);
  assert.equal(store.getState().profile?.rx, true);

  await store.retry();
  assert.deepEqual(seenCalls, [
    { userId: 2, mode: 0, rx: false },
    { userId: 2, mode: 0, rx: true },
    { userId: 2, mode: 0, rx: true },
  ]);
});

test("profile requests carry session token and identity change clears cache", async () => {
  const tokens: Array<string | undefined> = [];
  const fetcher: ProfileFetcher = async (userId, mode, _signal, _rx, token) => {
    tokens.push(token);
    const profile = makeProfile(userId, mode);
    if (!token) throw new Error("Player not found");
    profile.user.restricted = true;
    return profile;
  };
  const store = new ProfileRequests(fetcher);
  await store.load(9, 0);
  assert.equal(store.getState().profile, null);
  store.setToken("owner-token");
  await store.load(9, 0, { force: true });
  assert.equal(store.getState().profile?.user.restricted, true);
  store.setToken("");
  assert.equal(store.getState().profile, null, "logout clears restricted profile");
  assert.deepEqual(tokens, [undefined, "owner-token"]);
});

test("identity change during loading does not strand the skeleton", async () => {
  const pending = deferred<UserProfile>();
  let calls = 0;
  const fetcher: ProfileFetcher = async (userId, mode, _signal, _rx, token) => {
    calls += 1;
    if (calls === 1) return pending.promise;
    const profile = makeProfile(userId, mode);
    profile.user.restricted = Boolean(token);
    return profile;
  };
  const store = new ProfileRequests(fetcher);
  const first = store.load(9, 0);
  assert.equal(store.getState().loading, true);
  // auth/me resolves mid-flight: identity changes, request aborted.
  store.setToken("owner-token", "9:player");
  assert.equal(store.getState().loading, false);
  await store.load(9, 0);
  assert.equal(calls, 2);
  assert.equal(store.getState().loading, false);
  assert.equal(store.getState().profile?.user.restricted, true);
  // Late stale response must not overwrite.
  pending.resolve(makeProfile(9, 0));
  await first;
  assert.equal(store.getState().profile?.user.restricted, true);
  // Logout during loading also recovers.
  store.setToken("", "0:");
  assert.equal(store.getState().profile, null);
  await store.load(9, 0, { force: true });
  assert.equal(store.getState().loading, false);
});

test("identity change mid-load never shows previous player", async () => {
  const pending = deferred<UserProfile>();
  let calls = 0;
  const fetcher: ProfileFetcher = async (userId, mode) => {
    calls += 1;
    if (calls === 2) return pending.promise;
    return makeProfile(userId, mode);
  };
  const store = new ProfileRequests(fetcher);
  await store.load(2, 0);
  assert.equal(store.getState().profile?.user.id, 2);
  const second = store.load(3, 0);
  assert.equal(store.getState().profile, null, "old profile cleared on switch");
  store.setToken("new-token", "5:player");
  await store.load(3, 0);
  assert.equal(calls, 3);
  assert.equal(store.getState().profile?.user.id, 3);
  assert.equal(store.getState().loading, false);
  pending.resolve(makeProfile(3, 0));
  await second;
  assert.equal(store.getState().profile?.user.id, 3);
});
