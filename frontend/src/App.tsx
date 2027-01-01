import { useEffect, useState } from "react";
import { useAdminActions } from "./hooks/useAdminActions";
import { useRouting } from "./hooks/useRouting";
import { useDashboard } from "./hooks/useDashboard";
import { useAuth } from "./hooks/useAuth";
import { useProfileRequests } from "./hooks/useProfileRequests";
import { SiteHeader } from "./components/SiteHeader";
import { MainContent } from "./components/MainContent";
import { Sidebar } from "./components/Sidebar";
import { PpDashboard } from "./components/PpDashboard";
import { StaffPanel } from "./components/StaffPanel";
import { buildDevserverCommand } from "./utils";

export default function App() {
  const route = useRouting();
  const { mode, rx, activeView, selectedPlayerId, closeProfile, openProfile } = route;
  const dashboard = useDashboard(mode, rx, route.leaderboardCountry);
  const { stats, serverOnline, lastUpdated, refreshing, boardError, dashboardWarnings,
    refreshView, refreshStats, dismissedAnnouncement, setDismissedAnnouncement } = dashboard;
  const auth = useAuth(refreshView);
  const { token, currentUser, isStaff, isOwner, loadMe, clearSession, resetAdminRef } = auth;
  const profile = useProfileRequests(route, token, currentUser, dashboard.refreshRevision);
  const [avatarUrls, setAvatarUrls] = useState<Record<number, string>>({});
  const avatar = (id: number) => avatarUrls[id] ?? "/a/" + id;
  const devserverCmd = buildDevserverCommand(
    stats?.domain,
    typeof window !== "undefined" ? window.location.host : undefined,
  );

  const {
    invites,
    issuedResetToken,
    setIssuedResetToken,
    adminUsers,
    adminUsersQuery,
    adminUsersMeta,
    adminUsersLoading,
    updateAdminUsersQuery,
    setAdminUsersPage,
    auditLog,
    beatmaps,
    adminStatus,
    adminBusy,
    setAdminStatus,
    setAdminBusy,
    resetAdminState,
    loadStaffData,
    handleRoleChange,
    handleCreateInvite,
    handleRevokeInvite,
    handleIssueResetToken,
    handleRestrictChange,
    handleBeatmapStatusChange,
    handleSyncAllBeatmaps,
    handleReverifyLegacyScores,
  } = useAdminActions({
    token,
    clearSession,
    refreshView,
    loadMe,
  });
  resetAdminRef.current = resetAdminState;

  useEffect(() => {
    loadMe(token);
  }, [token, loadMe]);

  useEffect(() => {
    if (isStaff && token) {
      loadStaffData(token);
    } else {
      resetAdminState();
    }
  }, [isStaff, token, loadStaffData]);

  async function handleLogout() {
    await auth.handleLogout();
    setAdminStatus(null);
    setAdminBusy(null);
  }

  const shared = { route, dashboard, avatar, devserverCmd };
  const viewer = { token, currentUser, isOwner, isStaff };
  return (
    <SiteHeader
      stats={stats}
      serverOnline={serverOnline}
      lastUpdated={lastUpdated}
      activeView={activeView}
      selectedPlayerId={selectedPlayerId}
      currentUser={currentUser}
      mode={mode}
      rx={rx}
      refreshing={refreshing}
      boardError={boardError}
      dashboardWarnings={dashboardWarnings}
      dismissedAnnouncement={dismissedAnnouncement}
      avatar={avatar}
      onCloseProfile={closeProfile}
      onNavigate={route.navigate}
      onOpenProfile={openProfile}
      onRefresh={refreshView}
      onLogout={handleLogout}
      onDismissAnnouncement={setDismissedAnnouncement}
    >
      <div className="layout">
        <main className="main-col">
          <MainContent
            {...shared}
            auth={{ ...viewer, clearSession, setCurrentUser: auth.setCurrentUser }}
            profile={profile}
            onAvatar={(id, url) => setAvatarUrls(prev => ({ ...prev, [id]: url }))}
          />
          {isOwner && token && currentUser && !currentUser.restricted && currentUser.id !== 1 && (
            <PpDashboard key={currentUser.id} token={token} onFinished={() => {
              void loadStaffData(token);
              refreshView();
            }} />
          )}
          {isStaff && (
            <StaffPanel
              isOwner={isOwner}
              currentUserId={currentUser?.id ?? null}
              adminUsers={adminUsers}
              adminUsersQuery={adminUsersQuery}
              adminUsersMeta={adminUsersMeta}
              adminUsersLoading={adminUsersLoading}
              onAdminUsersQueryChange={updateAdminUsersQuery}
              onAdminUsersPageChange={setAdminUsersPage}
              auditLog={auditLog}
              onRestrictChange={handleRestrictChange}
              beatmaps={beatmaps}
              adminStatus={adminStatus}
              adminBusy={adminBusy}
              onRoleChange={handleRoleChange}
              onBeatmapStatusChange={handleBeatmapStatusChange}
              onSyncAllBeatmaps={handleSyncAllBeatmaps}
              onReverifyLegacyScores={handleReverifyLegacyScores}
              invites={invites}
              issuedResetToken={issuedResetToken}
              onCreateInvite={handleCreateInvite}
              onRevokeInvite={handleRevokeInvite}
              onIssueResetToken={handleIssueResetToken}
              onDismissResetToken={() => setIssuedResetToken(null)}
              token={token}
              currentAnnouncement={stats?.live_announcement}
              onAnnouncementChanged={refreshStats}
              onQueueResolved={() => {
                if (token) void loadStaffData(token);
                void refreshStats();
              }}
            />
          )}
        </main>
        <Sidebar {...shared} auth={{ ...viewer, form: auth.form }} />
      </div>
    </SiteHeader>
  );
}
