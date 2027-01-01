import { useState } from "react";
import type { AuthUser } from "../types";
import { filterCommands, visibleCommands, type Command, type Group } from "../commands";

function CommandRow({ command }: { command: Command }) {
  const [feedback, setFeedback] = useState("");
  async function copyExample() {
    try {
      await navigator.clipboard.writeText(command.example);
      setFeedback("Copied");
    } catch {
      setFeedback("Select the example to copy it manually.");
    }
  }
  const copy = (
    <button type="button" className="btn" aria-label={`Copy ${command.example}`}
      onClick={copyExample} onBlur={() => setFeedback("")}>Copy</button>
  );
  const hasExample = command.example !== command.syntax;
  return (
    <li className="command-row">
      <div className="command-line">
        <code>{command.syntax}</code>
        <span>{command.access === "Player" || command.access === "Active" ? command.group : command.access}</span>
        {!hasExample && copy}
      </div>
      <p>{command.description}</p>
      {command.aliases && <small className="muted">Aliases {command.aliases}</small>}
      {hasExample && (
        <div className="command-example">
          <code>{command.example}</code>
          {copy}
        </div>
      )}
      <div role="status">{feedback}</div>
    </li>
  );
}

export function CommandsView({ user }: { user: AuthUser | null }) {
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<Group | "All">("All");
  const available = visibleCommands(user);
  const groups = [...new Set(available.map(command => command.group))];
  const group = selected !== "All" && !groups.includes(selected) ? "All" : selected;
  const results = filterCommands(available, group, query);

  return (
    <section className="card command-guide" aria-labelledby="commands-title">
      <h2 id="commands-title">In-game commands</h2>
      <p className="muted">Copy an example into chat and edit it before sending. Only a host, referee or admin can run most room commands. Clan management requires ownership or staff rights.</p>
      <input type="search" aria-label="Search commands" placeholder="Search commands, aliases or examples…"
        value={query} onChange={event => setQuery(event.target.value)} />
      <div className="command-tabs" role="group" aria-label="Command category">
        <button type="button" className="btn" aria-pressed={group === "All"} onClick={() => setSelected("All")}>All</button>
        {groups.map(name => (
          <button key={name} type="button" className="btn" aria-pressed={group === name}
            onClick={() => setSelected(name)}>{name}</button>
        ))}
      </div>
      <p className="muted" role="status">{results.length} {results.length === 1 ? "command" : "commands"}</p>
      {results.length === 0 && (
        <div className="empty-state">
          <p>No commands match these filters.</p>
          <button className="btn" type="button" onClick={() => { setQuery(""); setSelected("All"); }}>Clear filters</button>
        </div>
      )}
      <ul className="command-list">
        {results.map(command => <CommandRow key={command.syntax} command={command} />)}
      </ul>
    </section>
  );
}
