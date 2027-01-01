import { BeatmapBrowser } from "./BeatmapBrowser";
import { BeatmapView } from "./BeatmapView";
import { ClansView } from "./ClansView";
import { CommandsView } from "./CommandsView";
import { CommunityPanel } from "./CommunityPanel";
import { ConnectGuideCard } from "./ConnectGuideCard";
import { LeaderboardCard } from "./LeaderboardCard";
import { MultiplayerView } from "./MultiplayerView";
import { ProfileView } from "./ProfileView";
import type { useAuth } from "../hooks/useAuth";
import type { useRouting } from "../hooks/useRouting";
import type { useDashboard } from "../hooks/useDashboard";
import type { useProfileRequests } from "../hooks/useProfileRequests";

interface MainContentProps {
  route: ReturnType<typeof useRouting>;
  dashboard: ReturnType<typeof useDashboard>;
  auth: Pick<ReturnType<typeof useAuth>, "currentUser" | "token" | "isStaff" | "isOwner" | "clearSession" | "setCurrentUser">;
  profile: ReturnType<typeof useProfileRequests>;
  avatar: (id: number) => string;
  onAvatar: (id: number, url: string) => void;
  devserverCmd: string;
}

export function MainContent({ route, dashboard, auth, profile, avatar, onAvatar, devserverCmd }: MainContentProps) {
  const { activeView, mapMd5, selectedPlayerId, profileMode, profileRx, mode, rx,
    leaderboardCountry, openMap, openProfile, closeProfile, changeProfileMode } = route;
  const { currentUser, token, isOwner, isStaff, setCurrentUser, clearSession } = auth;
  const { profileState, profileRequests } = profile;
  const { refreshRevision, stats, leaderboard, recentActivity, loadingBoard, recentUnavailable } = dashboard;

  if (activeView === "beatmap" && mapMd5) {
    return (
      <BeatmapView
        key={[mapMd5, profileMode, profileRx, refreshRevision].join("-")}
        md5={mapMd5}
        mode={profileMode}
        rx={profileRx}
        onMode={(m, relax) => openMap(mapMd5, m, relax)}
        onOpenDifficulty={(diffMd5, diffMode) =>
          openMap(diffMd5, diffMode, diffMode === 0 && profileRx)
        }
        onPlayer={id => openProfile(id, profileMode, profileRx)}
        viewerToken={currentUser ? token : ""}
        onBack={() => window.history.state?.fromScore ? window.history.back() : closeProfile()}
      />
    );
  }

  if (activeView === "profile" && selectedPlayerId) {
    return (
      <ProfileView
        profile={profileState.profile}
        onOpenMap={openMap}
        avatar={avatar}
        ownerToken={currentUser && currentUser.id === profileState.profile?.user.id ? token : ""}
        onAvatar={onAvatar}
        loading={profileState.loading}
        error={profileState.error}
        mode={profileMode}
        rx={profileRx}
        onModeChange={changeProfileMode}
        onClose={closeProfile}
        onRetry={() => void profileRequests.retry()}
        viewerToken={currentUser ? token : ""}
        viewerId={currentUser?.id ?? null}
        onProfileUpdated={(user) => {
          setCurrentUser((prev) => (prev ? { ...prev, ...user } : prev));
          if (selectedPlayerId) {
            void profileRequests.load(selectedPlayerId, profileMode, {
              force: true,
              rx: profileRx,
            });
          }
        }}
        onAccountDeleted={() => {
          clearSession();
          closeProfile();
        }}
      />
    );
  }

  if (activeView === "beatmaps") {
    return (
      <BeatmapBrowser
        refreshRevision={refreshRevision}
        onOpenMap={(md5, mapMode) => openMap(md5, mapMode, false)}
      />
    );
  }

  if (activeView === "clans") {
    return (
      <ClansView
        token={currentUser ? token : ""}
        currentUserId={currentUser?.id ?? null}
        refreshRevision={refreshRevision}
        onOpenPlayer={(id) => openProfile(id, 0, false)}
      />
    );
  }

  if (activeView === "multiplayer") {
    return (
      <MultiplayerView
        refreshRevision={refreshRevision}
        onOpenPlayer={(id) => openProfile(id, 0, false)}
        onOpenMap={(md5, mapMode) => openMap(md5, mapMode, false)}
      />
    );
  }

  if (activeView === "commands") {
    return <CommandsView user={currentUser} />;
  }

  if (activeView === "connect") {
    return (
      <>
        <ConnectGuideCard
          command={devserverCmd}
          isStaff={isStaff}
          isOwner={isOwner}
          expandedDefault
        />
        <CommunityPanel stats={stats} />
      </>
    );
  }

  return (
    <LeaderboardCard
      mode={mode}
      rx={rx}
      leaderboardCountry={leaderboardCountry}
      leaderboard={leaderboard}
      recentActivity={recentActivity}
      loadingBoard={loadingBoard}
      recentUnavailable={recentUnavailable}
      avatar={avatar}
      onSelectRuleset={(nextMode, nextRx) => {
        dashboard.invalidateBoard();
        route.selectRuleset(nextMode, nextRx);
      }}
      onCountryChange={route.changeCountry}
      onOpenProfile={openProfile}
      onOpenMap={openMap}
    />
  );
}
