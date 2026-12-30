# RustMambo architecture

The workspace ships one Axum executable. The React client calls /api over HTTP, subscribes to the score feed via EventSource and requests avatars via /a. Vite builds frontend/dist before rust-embed packages it. An unknown browser route may return index.html. API callers must still reject HTML where JSON is expected.

The osu!stable client uses Bancho packets and /web routes. crates/bancho-protocol owns the packet codec. crates/server owns routing, live state, score submission and replay file lifecycle. crates/core owns configuration, domain models, SQLite persistence and replay analysis. The frontend refactor changes none of these Rust interfaces.

See [the pass plan](refactoring-plan.md), [browser contracts](behavior-contracts.md), [frontend boundaries](frontend-architecture.md), [database invariants](database-invariants.md), [replay lifecycle](replay-lifecycle.md) and [validation](testing-matrix.md).
