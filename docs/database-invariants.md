# Database invariants for regression checks

The frontend passes must leave crates/core/migrations and SQL unchanged. Use a separate SQLite database for every server integration run. Registration creates one account, login opens a session and targeted logout leaves other sessions intact.

Keep Vanilla and RX rankings separate. Preserve duplicate submission handling, personal best selection, grade totals and medal reconciliation. The core round_a_duplicate_and_totals, round_a1_medal_correctness and round_b11_grade_reconciliation suites cover these rules. Never use live player data as a test fixture.
