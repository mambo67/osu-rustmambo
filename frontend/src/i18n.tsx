import { createContext, useContext, useState, type ReactNode } from "react";

export type Lang = "en" | "th";

const dict = {
  en: {
    leaderboard: "Leaderboard",
    liveFeed: "Live Score Feed",
    waitingForScores: "Waiting for scores…",
    staff: "Staff Panel",
    account: "Account Settings",
    watchReplay: "Watch Replay",
    inspectReplay: "Inspect Replay",
    replayViewer: "Replay Viewer",
    close: "Close",
    play: "Play",
    pause: "Pause",
    overview: "Overview",
    beatmaps: "Beatmaps",
    clans: "Clans",
    multiplayer: "Multiplayer",
    howToConnect: "How to Connect",
    refresh: "Refresh",
    refreshing: "Refreshing...",
    logout: "Logout",
    online: "Online",
    offline: "Offline",
    checking: "Checking...",
    login: "Login",
    register: "Register",
    exportData: "Export Data",
    dangerZone: "Danger Zone — Delete Account",
    deleteAccount: "Delete Account",
  },
  th: {
    leaderboard: "อันดับ",
    liveFeed: "คะแนนสด",
    waitingForScores: "กำลังรอคะแนนใหม่…",
    staff: "แผงเจ้าหน้าที่",
    account: "ตั้งค่าบัญชี",
    watchReplay: "ดูรีเพลย์",
    inspectReplay: "ตรวจรีเพลย์",
    replayViewer: "ตัวดูรีเพลย์",
    close: "ปิด",
    play: "เล่น",
    pause: "หยุด",
    overview: "ภาพรวม",
    beatmaps: "แผนที่",
    clans: "แคลน",
    multiplayer: "หลายผู้เล่น",
    howToConnect: "วิธีเชื่อมต่อ",
    refresh: "รีเฟรช",
    refreshing: "กำลังรีเฟรช...",
    logout: "ออกจากระบบ",
    online: "ออนไลน์",
    offline: "ออฟไลน์",
    checking: "กำลังตรวจ...",
    login: "เข้าสู่ระบบ",
    register: "สมัครสมาชิก",
    exportData: "ส่งออกข้อมูล",
    dangerZone: "โซนอันตราย — ลบบัญชี",
    deleteAccount: "ลบบัญชี",
  },
} as const;

export type I18nKey = keyof typeof dict.en;

export function translate(lang: Lang, key: I18nKey): string {
  return dict[lang][key] ?? dict.en[key] ?? key;
}

const Ctx = createContext<{ lang: Lang; setLang: (l: Lang) => void; t: (k: I18nKey) => string }>({
  lang: "en",
  setLang: () => {},
  t: (k) => translate("en", k),
});

export function I18nProvider({ children }: { children: ReactNode }) {
  const [lang, setLangState] = useState<Lang>(() =>
    typeof localStorage !== "undefined" && localStorage.getItem("osu_lang") === "th" ? "th" : "en",
  );
  const setLang = (l: Lang) => {
    setLangState(l);
    try {
      localStorage.setItem("osu_lang", l);
    } catch {
      // ignore storage quota / privacy mode errors
    }
  };
  return (
    <Ctx.Provider value={{ lang, setLang, t: (k) => translate(lang, k) }}>
      {children}
    </Ctx.Provider>
  );
}

export const useI18n = () => useContext(Ctx);
