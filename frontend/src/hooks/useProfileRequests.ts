import { useEffect, useState, useRef } from "react";
import { ProfileRequests } from "../profile";
import type { AuthUser } from "../types";
import type { useRouting } from "./useRouting";

export function useProfileRequests(
  route: ReturnType<typeof useRouting>,
  token: string,
  currentUser: AuthUser | null,
  refreshRevision: number,
) {
  const { activeView, selectedPlayerId, profileMode, profileRx } = route;
  const [profileRequests] = useState(() => new ProfileRequests());
  const [profileState, setState] = useState(() => profileRequests.getState());
  const profileRefreshRef = useRef(0);

  useEffect(() => profileRequests.subscribe(setState), [profileRequests]);

  useEffect(() => {
    // Identity changes clear cached profile data before refetching with the
    // new session (restricted profiles require the owner's/admin's token).
    profileRequests.setToken(token, `${currentUser?.id ?? 0}:${currentUser?.role ?? ""}`);
    if (activeView === "profile" && selectedPlayerId !== null) {
      // Force only on explicit refresh; identity/target changes already
      // invalidate the cache, and redundant reloads flicker the profile.
      const force = refreshRevision !== profileRefreshRef.current;
      profileRefreshRef.current = refreshRevision;
      void profileRequests.load(selectedPlayerId, profileMode, {
        force,
        rx: profileRx,
      });
    } else {
      profileRequests.reset();
    }
  }, [
    activeView,
    selectedPlayerId,
    profileMode,
    profileRx,
    profileRequests,
    refreshRevision,
    token,
    currentUser?.id,
    currentUser?.role,
  ]);

  return { profileRequests, profileState };
}
