import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { commands, filterCommands, visibleCommands } from "../src/commands.ts";
import { parseRoute } from "../src/routing/parseRoute.ts";
import { buildUrl } from "../src/routing/buildUrl.ts";

test("commands deep links, route priority and leaving the command page", () => {
  const href = "https://mock.invalid/?mode=2&q=map&keep=1";
  const base = { playerId: null, country: "" };
  const url = buildUrl(href, { ...base, tab: "commands" });
  assert.equal(url.href, "https://mock.invalid/commands?keep=1");
  assert.equal(parseRoute(url.search, url.pathname).tab, "commands");
  assert.equal(parseRoute("", "/commands/").tab, "commands");
  assert.equal(parseRoute("?view=commands").tab, "commands");
  assert.equal(parseRoute("?player=4", "/commands").tab, "profile");
  assert.equal(buildUrl(url.href, { ...base, tab: "overview" }).href, "https://mock.invalid/?keep=1");
});

test("command discovery follows the live privilege bits and restrictions", () => {
  const allowed = (privileges: number, restricted = false) =>
    visibleCommands({privileges, restricted}).map(c => c.syntax.split(" ")[0]);
  assert.equal(visibleCommands(null).some(c => c.group === "Staff"), false);
  assert.ok(allowed(4).includes("!changename"));
  assert.ok(!allowed(4).includes("!map"));
  for (const bit of [2, 8, 16]) {
    assert.ok(allowed(bit).includes("!requests"));
    assert.ok(!allowed(bit).includes("!restrict"));
  }
  assert.ok(allowed(32).includes("!alert"));
  assert.ok(!allowed(32).includes("!recalc"));
  assert.ok(allowed(64).includes("!recalc"));
  assert.equal(allowed(64, true).includes("!request"), false);
  const restricted = visibleCommands({privileges: 127, restricted: true});
  assert.ok(restricted.every(c => c.access === "Player"));
  assert.equal(restricted.filter(c => c.group === "Multiplayer").length, 3);
});

test("search matches examples and aliases within a category", () => {
  const list = visibleCommands(null);
  assert.equal(filterCommands(list, "Player", " !LAST ")[0].example, "!rs");
  assert.equal(filterCommands(list, "Multiplayer", "bo5 scrim")[0].example, "!mp scrim bo5");
  assert.deepEqual(filterCommands(list, "Clan", "scrim"), []);
  assert.equal(filterCommands(list, "All", "").length, list.length);
});

test("every Bancho command and alias is documented and examples have no placeholders", () => {
  const read = (name: string) => readFileSync(new URL(
    `../../crates/server/src/bancho/commands/${name}.rs`, import.meta.url), "utf8");
  const names = new Set<string>();
  for (const command of commands) {
    const key = command.syntax.split(/\s/).slice(0, /^(?:!mp|!clan) /.test(command.syntax) ? 2 : 1).join(" ");
    names.add(key);
    for (const alias of command.aliases.match(/!(?:(?:mp|clan) )?\w*/g) ?? []) names.add(alias);
    assert.ok(command.example.startsWith(key));
    assert.doesNotMatch(command.example, /[<>[\]]/);
  }
  const sources = [
    ["", read("mod").split("async fn dispatch_command(")[1].split("pub(super) async fn handle_chat_command")[0]],
    ["!mp ", read("mp").split("fn mp_help_text")[0]],
    ["!clan ", read("clan").split("fn clan_help")[0]],
  ];
  for (const [prefix, src] of sources) {
    const arms = [...src.matchAll(/^        ("[!\w]+"(?: \| "[!\w]+")*) =>/gm)];
    assert.ok(arms.length >= 8, "expected a command dispatch table");
    for (const arm of arms) {
      for (const [, word] of arm[1].matchAll(/"([!\w]+)"/g)) {
        if (word !== "!clan") assert.ok(names.has(prefix + word), prefix + word);
      }
    }
  }
});
