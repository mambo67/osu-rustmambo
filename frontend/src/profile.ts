import {
  ApiRequestError,
  fetchUserProfile,
  isAbortError,
  type ApiFailure,
} from "./api.ts";
import type { UserProfile } from "./types";

export type ProfileFetcher = (
  userId: number,
  mode: number,
  signal: AbortSignal,
  rx?: boolean,
  token?: string,
) => Promise<UserProfile>;

export interface ProfileState {
  profile: UserProfile | null;
  /** Identity the cached profile was loaded for; cache is valid only
   * when this matches the requested target exactly. */
  loadedFor: string | null;
  loading: boolean;
  error: string | null;
  userId: number | null;
  mode: number | null;
  rx: boolean;
}

const EMPTY_STATE: ProfileState = {
  profile: null,
  loadedFor: null,
  loading: false,
  error: null,
  userId: null,
  mode: null,
  rx: false,
};

function profileErrorMessage(error: unknown): string {
  if (error instanceof ApiRequestError) {
    const failure: ApiFailure = error.failure;
    if (failure.kind === "http" && failure.status === 404) {
      return "Player not found";
    }
    return failure.message;
  }
  return error instanceof Error ? error.message : "Failed to load profile";
}

const defaultProfileFetcher: ProfileFetcher = (
  userId,
  mode,
  signal,
  rx = false,
  token,
) => fetchUserProfile(userId, mode, { signal, rx, token });

/**
 * Coordinates profile requests outside React so rapid mode/player switches can
 * be tested deterministically. Only the newest request may update state; older
 * requests are aborted and ignored even if their promise resolves late.
 */
export class ProfileRequests {
  private state: ProfileState = { ...EMPTY_STATE };
  private readonly listeners = new Set<(state: ProfileState) => void>();
  private requestId = 0;
  private controller: AbortController | null = null;
  private token = "";
  private identity = "";
  private readonly fetcher: ProfileFetcher;

  /**
   * Bind the session token used for profile requests. Changing identity
   * (login/logout/account switch) aborts in-flight requests and clears any
   * cached profile so restricted data never leaks across sessions.
   */
  setToken(token: string, identity = ""): void {
    if (token === this.token && identity === this.identity) return;
    this.token = token;
    this.identity = identity;
    this.requestId += 1;
    this.controller?.abort();
    this.controller = null;
    // The aborted request no longer counts as in-flight: loading must
    // reset or the next load() would skip itself and strand the skeleton.
    // Restricted data must never survive an identity change; ordinary
    // profiles stay visible while the refetch runs.
    if (this.state.profile?.user.restricted || this.state.error) {
      this.emit({ profile: null, loadedFor: null, loading: false, error: null });
    } else if (this.state.loading) {
      this.emit({ loading: false });
    }
  }

  constructor(fetcher: ProfileFetcher = defaultProfileFetcher) {
    this.fetcher = fetcher;
  }

  getState = (): ProfileState => this.state;

  subscribe = (listener: (state: ProfileState) => void): (() => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };

  private emit(patch: Partial<ProfileState>): void {
    this.state = { ...this.state, ...patch };
    for (const listener of this.listeners) {
      listener(this.state);
    }
  }

  async load(
    userId: number,
    mode: number,
    options: { force?: boolean; rx?: boolean } = {},
  ): Promise<void> {
    const rx = mode === 0 && Boolean(options.rx);
    const sameTarget =
      this.state.userId === userId &&
      this.state.mode === mode &&
      this.state.rx === rx;
    const targetKey = `${userId}:${mode}:${rx}:${this.identity}`;
    const cacheValid =
      this.state.profile?.user.id === userId &&
      (this.state.loadedFor === targetKey ||
        // Same player/mode/rx, non-restricted: identity change alone
        // does not invalidate (restricted data is cleared in setToken).
        (!this.state.profile.user.restricted &&
          this.state.loadedFor?.startsWith(`${userId}:${mode}:${rx}:`)));
    if (!options.force && sameTarget && (this.state.loading || cacheValid)) {
      return;
    }
    if (
      this.state.profile !== null &&
      this.state.profile.user.id !== userId
    ) {
      // Never show another player's profile; same-player refetch after
      // an identity change keeps the (non-restricted) profile visible.
      this.emit({ profile: null, loadedFor: null });
    }

    this.requestId += 1;
    const requestId = this.requestId;
    this.controller?.abort();
    const controller = new AbortController();
    this.controller = controller;

    this.emit({ userId, mode, rx, loading: true, error: null });

    try {
      const profile = await this.fetcher(
        userId,
        mode,
        controller.signal,
        rx,
        this.token || undefined,
      );
      if (requestId !== this.requestId) return;
      if (profile.user.id !== userId) {
        this.emit({
          profile: null,
          loadedFor: null,
          loading: false,
          error: "Player not found",
        });
        return;
      }
      this.emit({ profile, loadedFor: targetKey, loading: false, error: null });
    } catch (error) {
      if (
        requestId !== this.requestId ||
        controller.signal.aborted ||
        isAbortError(error)
      ) {
        return;
      }
      this.emit({
        profile: null,
        loadedFor: null,
        loading: false,
        error: profileErrorMessage(error),
      });
    } finally {
      if (requestId === this.requestId) {
        this.controller = null;
        if (this.state.loading) {
          this.emit({ loading: false });
        }
      }
    }
  }

  retry(): Promise<void> {
    const { userId, mode, rx } = this.state;
    if (userId === null || mode === null) return Promise.resolve();
    return this.load(userId, mode, { force: true, rx });
  }

  reset(): void {
    this.requestId += 1;
    this.controller?.abort();
    this.controller = null;
    this.emit({ ...EMPTY_STATE });
  }
}
