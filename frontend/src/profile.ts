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
) => Promise<UserProfile>;

export interface ProfileState {
  profile: UserProfile | null;
  loading: boolean;
  error: string | null;
  userId: number | null;
  mode: number | null;
  rx: boolean;
}

const EMPTY_STATE: ProfileState = {
  profile: null,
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
) => fetchUserProfile(userId, mode, { signal, rx });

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
  private readonly fetcher: ProfileFetcher;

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
    if (
      !options.force &&
      sameTarget &&
      (this.state.loading || this.state.profile !== null)
    ) {
      return;
    }

    this.requestId += 1;
    const requestId = this.requestId;
    this.controller?.abort();
    const controller = new AbortController();
    this.controller = controller;

    this.emit({ userId, mode, rx, loading: true, error: null });

    try {
      const profile = await this.fetcher(userId, mode, controller.signal, rx);
      if (requestId !== this.requestId) return;
      this.emit({ profile, loading: false, error: null });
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
