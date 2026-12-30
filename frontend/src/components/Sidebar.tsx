import { AuthCard } from "./AuthCard";
import { CommunityPanel } from "./CommunityPanel";
import { ConnectGuideCard } from "./ConnectGuideCard";
import { FriendsPanel } from "./FriendsPanel";
import { OnlinePlayersCard } from "./OnlinePlayersCard";
import { LiveScoreFeed } from "./LiveScoreFeed";
import type { useAuth } from "../hooks/useAuth";
import type { useDashboard } from "../hooks/useDashboard";
import type { useRouting } from "../hooks/useRouting";

interface SidebarProps {
  auth: Pick<ReturnType<typeof useAuth>, "currentUser" | "token" | "isStaff" | "isOwner" | "form">;
  route: Pick<ReturnType<typeof useRouting>, "activeView" | "openProfile" | "mode" | "rx">;
  dashboard: Pick<ReturnType<typeof useDashboard>, "stats" | "online" | "refreshRevision">;
  avatar: (id: number) => string;
  devserverCmd: string;
}

export function Sidebar({ auth, route, dashboard, avatar, devserverCmd }: SidebarProps) {
  const { currentUser, token, isStaff, isOwner, form } = auth;
  const { activeView, openProfile, mode, rx } = route;
  const { stats, online, refreshRevision } = dashboard;

  return (
    <aside className="side-col">
      {!currentUser && <AuthCard {...form} stats={stats} />}

      {activeView !== "connect" && (
        <ConnectGuideCard command={devserverCmd} isStaff={isStaff} isOwner={isOwner} />
      )}

      <OnlinePlayersCard
        online={online}
        mode={mode}
        avatar={avatar}
        onOpenProfile={(uid, m) => openProfile(uid, m)}
      />

      {currentUser && (
        <FriendsPanel
          token={token}
          avatar={avatar}
          refreshRevision={refreshRevision}
          onOpenPlayer={(uid) => openProfile(uid, mode, rx)}
        />
      )}
      {activeView !== "connect" && <CommunityPanel stats={stats} />}
      <LiveScoreFeed />
    </aside>
  );
}
