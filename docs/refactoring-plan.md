# Refactor passes for 0.4.16

The starting point includes the local English-only RustMambo UI, Autumn artwork, chibi home button, dashboard timeout and Windows test support. The previous release tag does not contain these changes.

| Pass | Existing behavior | Permitted change | Proof |
| --- | --- | --- | --- |
| 0 | Existing UI and API shapes | Record contracts and add characterization tests | Compare the original build, exported names, request samples, browser history and screenshots |
| 1 | English text, chart coordinates and header | Remove unreferenced internals and enable unused checks | Type check, chart and interface tests, screenshots |
| 2 | Identical responsive styles | Separate tokens, layout and theme, preserve cascade | Compare mobile, tablet and desktop screenshots |
| 3 | Existing imports, JSON and binary bodies, abort semantics | Split API modules behind api.ts and share request helpers | API surface, unit tests and temporary-server integration |
| 4 | Same route priority, history, sessions, refresh cycles and rendering | Extract route functions, hooks and view components | Back/forward, refresh, profile, staff, authentication and visual checks |

Review each pass separately. Revert the corresponding source and generated assets together if its checks regress. Router changes, polling policy, package upgrades, database migrations and backend restructuring require separate work.
