import type { AuthUser } from "./types";

type Access = "Player" | "Active" | "Supporter" | "Nominator" | "Admin" | "Owner";
export type Group = "Player" | "Multiplayer" | "Clan" | "Staff";
export interface Command {
  group: Group;
  syntax: string;
  description: string;
  example: string;
  aliases: string;
  access: Access;
}

function section(group: Group, access: Access, rows: [string, string, string?, string?][]): Command[] {
  return rows.map(([syntax, description, example = syntax, aliases = ""]) =>
    ({ group, access, syntax, description, example, aliases }));
}

export const commands = [
  ...section("Player", "Player", [
    ["!help", "List commands available to your account.", "!help", "!h !"],
    ["!roll [max]", "Roll up to 100 by default, or choose a limit up to 32767.", "!roll 50"],
    ["!block <user>", "Block private messages for this session.", "!block PlayerName"],
    ["!unblock <user>", "Allow private messages again.", "!unblock PlayerName"],
    ["!reconnect [user]", "Reconnect yourself. Only admins can reconnect another user.", "!reconnect"],
    ["!maplink", "Get the download link for the current map.", "!maplink", "!bloodcat !beatconnect !chimu !q"],
    ["!rs [user] [rx]", "Show the most recent score.", "!rs", "!recent !last !r"],
    ["!top <mode> [user]", "List top plays. Use vn!std, vn!taiko, vn!catch, vn!mania or rx!std.", "!top vn!std"],
    ["!stats [user] [rx]", "Show rank, PP, accuracy and play count.", "!stats rx"],
    ["!np [mods]", "Preview difficulty and full combo PP.", "!np HD", "!pp"],
    ["!with <accuracy/misses/combo/mods ...>", "Estimate PP for the map selected with /np.", "!with 98% 1m 500x HD", "!w"],
    ["!server", "Check the server status."],
  ]),
  ...section("Player", "Active", [
    ["!request", "Request ranking for a pending map.", "!request", "!req"],
  ]),
  ...section("Player", "Supporter", [
    ["!changename <new_name>", "Change your username and reconnect.", "!changename NewName"],
  ]),
  ...section("Multiplayer", "Player", [
    ["!mp help", "List room commands.", "!mp help", "!mp h"],
    ["!mp settings", "Inspect the current room."],
    ["!mp listref", "List the room referees."],
  ]),
  ...section("Multiplayer", "Active", [
    ["!mp map <id>", "Select a beatmap by ID.", "!mp map 12345"],
    ["!mp mods <mods|freemod>", "Set room modifiers.", "!mp mods HDHR"],
    ["!mp freemods <on|off>", "Allow players to pick their own mods.", "!mp freemods on", "!mp fm, !mp freemod, !mp fmods"],
    ["!mp start [force|cancel|seconds]", "Start when ready, force a start, or schedule a countdown of 1–300 seconds.", "!mp start 30", "!mp st"],
    ["!mp start cancel", "Cancel the pending start without cancelling a reminder."],
    ["!mp abort", "Stop the active round.", "!mp abort", "!mp a"],
    ["!mp timer <seconds>", "Set a reminder without starting the match.", "!mp timer 60"],
    ["!mp aborttimer", "Cancel the reminder without cancelling a scheduled start."],
    ["!mp host <user>", "Transfer the host role and cancel any pending start.", "!mp host PlayerName"],
    ["!mp kick <user>", "Remove a player from the room.", "!mp kick PlayerName"],
    ["!mp hostrotate <on|off>", "Rotate the host after a game.", "!mp hostrotate on"],
    ["!mp randpw", "Generate a new room password."],
    ["!mp invite <user>", "Invite an online player.", "!mp invite PlayerName", "!mp inv"],
    ["!mp addref <user>", "Grant referee rights in this room.", "!mp addref PlayerName"],
    ["!mp rmref <user>", "Remove a room referee.", "!mp rmref PlayerName"],
    ["!mp lock", "Lock open slots."],
    ["!mp unlock", "Reopen locked slots."],
    ["!mp teams <ffa|tag|teams|tag-teams>", "Choose a team format.", "!mp teams teams"],
    ["!mp condition <score|acc|combo|scorev2>", "Choose how to decide the winner. Accuracy follows the room mode.", "!mp condition acc", "!mp cond"],
    ["!mp scrim <bo#>", "Start a best-of series with an odd length from 1 to 15.", "!mp scrim bo5", "!mp autoref"],
    ["!mp endscrim", "End the series and clear the scores.", "!mp endscrim", "!mp end"],
    ["!mp rematch", "Undo the last round or restart a finished series.", "!mp rematch", "!mp rm"],
  ]),
  ...section("Multiplayer", "Admin", [
    ["!mp force <user>", "Move an online player into your room.", "!mp force PlayerName", "!mp f"],
  ]),
  ...section("Clan", "Player", [
    ["!clan help", "List clan commands.", "!clan help", "!clan h"],
    ["!clan info <tag>", "View clan details and members.", "!clan info MBO", "!clan i"],
    ["!clan list [page]", "Browse clans.", "!clan list 1", "!clan l"],
  ]),
  ...section("Clan", "Active", [
    ["!clan create <tag> <name>", "Create a new clan.", "!clan create MBO Mambo", "!clan c"],
    ["!clan join <tag>", "Join an existing clan.", "!clan join MBO"],
    ["!clan leave", "Leave your clan."],
    ["!clan transfer <user>", "As clan owner, pass ownership to a member.", "!clan transfer PlayerName", "!clan t"],
    ["!clan disband [tag]", "Disband your clan as owner. Staff may specify another clan.", "!clan disband", "!clan delete, !clan d"],
  ]),
  ...section("Staff", "Nominator", [
    ["!requests", "Review pending ranking requests.", "!requests", "!reqs"],
    ["!map <rank|approved|qualified|love|unrank> <map|set>", "Update a map or its entire set.", "!map rank map"],
  ]),
  ...section("Staff", "Admin", [
    ["!sync", "Refresh the selected beatmap from mirrors."],
    ["!rank <status>", "Update the selected map's ranking status.", "!rank ranked"],
    ["!user [name]", "Inspect a player summary.", "!user PlayerName", "!u"],
    ["!restrict <user> <reason>", "Restrict a player account.", "!restrict PlayerName reason"],
    ["!unrestrict <user> <reason>", "Lift an account restriction.", "!unrestrict PlayerName reason"],
    ["!alert <message>", "Send a server-wide alert.", "!alert Maintenance soon"],
    ["!alertuser <user> <message>", "Send an alert to one user.", "!alertuser PlayerName Welcome", "!alertu"],
    ["!announce <message|clear>", "Publish or clear the site announcement.", "!announce Maintenance soon"],
  ]),
  ...section("Staff", "Owner", [
    ["!recalc [all]", "Recalculate PP for the selected map or all ranked maps.", "!recalc"],
    ["!addpriv <user> <priv...>", "Grant privileges.", "!addpriv PlayerName supporter"],
    ["!rmpriv <user> <priv...>", "Remove privileges.", "!rmpriv PlayerName supporter"],
    ["!setrole <user> <role>", "Assign an account role.", "!setrole PlayerName player"],
    ["!stealth", "Toggle stealth mode."],
    ["!debug", "Toggle debug mode and inspect counters."],
  ]),
];

// Mirror core/src/models privileges for discovery only. Bancho authorizes each command.
export function visibleCommands(user: Pick<AuthUser, "privileges" | "restricted"> | null) {
  const bits = user?.restricted ? 0 : user?.privileges ?? 0;
  const admin = (bits & (32 | 64)) !== 0;
  const nominator = admin || (bits & (2 | 8 | 16)) !== 0;
  const access: Record<Access, boolean> = {
    Player: true, Active: !user?.restricted, Supporter: nominator || (bits & 4) !== 0,
    Nominator: nominator, Admin: admin, Owner: (bits & 64) !== 0,
  };
  return commands.filter(command => access[command.access]);
}

export function filterCommands(list: Command[], group: Group | "All", query: string) {
  const terms = query.trim().toLowerCase().split(/\s+/);
  return list.filter(c => {
    if (group !== "All" && group !== c.group) return false;
    const text = [c.syntax, c.description, c.aliases, c.example].join(" ").toLowerCase();
    return terms.every(term => text.includes(term));
  });
}
